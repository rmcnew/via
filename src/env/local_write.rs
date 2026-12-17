//! Writing local files safely (design §5.6, AGENTS §11, plan M1.11).
//!
//! The usual path writes a temporary file next to the target, syncs it, copies the original's
//! permissions and owner, renames it over the target, and syncs the directory (G14), so that
//! a crash or a full disk leaves either the old or the new file. A file with more than one
//! hard link, or in a directory that cannot be written, is written in place after a copy of
//! the original is made; a failed in-place write restores the original from that copy.
//! Guards undo a half-finished write when the future is dropped (cancellation).

use std::fs::Permissions;
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use futures::StreamExt;
use tokio::io::AsyncWriteExt;

use super::{
    ByteStream, EnvError, EnvErrorKind, EnvOp, EnvPath, FileStat, MAX_SYMLINKS, WriteMethod,
    WriteOptions, WriteReport,
};

/// Makes temporary and backup names unique within the process.
static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn unique_suffix() -> String {
    let n = UNIQUE.fetch_add(1, Ordering::Relaxed);
    format!("{}.{n}", std::process::id())
}

/// Runs blocking file-system work off the async threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|join| Err(io::Error::other(join.to_string())))
}

/// Follows symbolic links from `path` to the file they name, which need not exist.
async fn resolve_links(path: &Path) -> Result<PathBuf, io::ErrorKind> {
    let mut current = path.to_path_buf();
    for _ in 0..=MAX_SYMLINKS {
        match tokio::fs::symlink_metadata(&current).await {
            Ok(meta) if meta.file_type().is_symlink() => {
                let target = tokio::fs::read_link(&current).await.map_err(|e| e.kind())?;
                current = match current.parent() {
                    Some(dir) if target.is_relative() => dir.join(target),
                    _ => target,
                };
            }
            Ok(_) => return Ok(current),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(current),
            Err(e) => return Err(e.kind()),
        }
    }
    Err(io::ErrorKind::Other)
}

/// Removes a temporary file if the write does not finish, including on cancellation.
struct TempGuard(Option<PathBuf>);

impl TempGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            run_on_drop(move || {
                let _ = std::fs::remove_file(path);
            });
        }
    }
}

/// Restores the original from the backup if an in-place write does not finish.
struct InPlaceGuard(Option<(PathBuf, PathBuf)>);

impl InPlaceGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for InPlaceGuard {
    fn drop(&mut self) {
        if let Some((target, backup)) = self.0.take() {
            run_on_drop(move || {
                if let Err(error) = restore(&backup, &target) {
                    tracing::error!(
                        target = %target.display(),
                        backup = %backup.display(),
                        %error,
                        "could not restore a file after a cancelled write"
                    );
                }
            });
        }
    }
}

/// Runs clean-up work from a destructor: on the blocking pool when a runtime is running,
/// otherwise at once.
fn run_on_drop(work: impl FnOnce() + Send + 'static) {
    match tokio::runtime::Handle::try_current() {
        // Dropping the handle detaches the task; it still runs to the end.
        Ok(handle) => drop(handle.spawn_blocking(work)),
        Err(_) => work(),
    }
}

/// Copies `backup` over `target` in place and syncs it.
fn restore(backup: &Path, target: &Path) -> io::Result<()> {
    let mut from = std::fs::File::open(backup)?;
    let mut to = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(target)?;
    io::copy(&mut from, &mut to)?;
    to.sync_all()
}

fn stat_of(meta: &std::fs::Metadata, writable: bool) -> FileStat {
    let mode = meta.permissions().mode();
    FileStat {
        kind: super::local::kind_of(meta.file_type()),
        size: meta.len(),
        modified: meta.modified().ok(),
        mode,
        read_only: super::local::is_read_only(mode, writable),
    }
}

/// Writes every chunk of `data` to `file`, returning the number of bytes written.
async fn write_chunks(
    file: &mut tokio::fs::File,
    mut data: ByteStream,
    path: &EnvPath,
) -> Result<u64, EnvError> {
    let mut bytes = 0u64;
    while let Some(chunk) = data.next().await {
        let chunk = chunk?;
        file.write_all(&chunk)
            .await
            .map_err(|e| EnvError::io(EnvOp::Write, Some(path), e))?;
        bytes = bytes.saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
    }
    file.flush()
        .await
        .map_err(|e| EnvError::io(EnvOp::Write, Some(path), e))?;
    Ok(bytes)
}

/// Writes `path` from `data` as [`super::Environment::write_stream`] describes.
pub(super) async fn write(
    path: &EnvPath,
    data: ByteStream,
    options: &WriteOptions,
) -> Result<WriteReport, EnvError> {
    let io_err = |p: &EnvPath| {
        let p = p.clone();
        move |e: io::Error| EnvError::io(EnvOp::Write, Some(&p), e)
    };
    let target_local = resolve_links(&path.to_local()).await.map_err(|kind| {
        if kind == io::ErrorKind::Other {
            EnvError::new(
                EnvOp::Write,
                Some(path),
                EnvErrorKind::SymlinkLoop,
                "too many levels of symbolic links",
            )
        } else {
            EnvError::io(EnvOp::Write, Some(path), io::Error::from(kind))
        }
    })?;
    let target = EnvPath::from_local(&target_local).map_err(|e| {
        EnvError::new(
            EnvOp::Write,
            Some(path),
            EnvErrorKind::InvalidInput,
            &e.to_string(),
        )
    })?;
    let existing = match tokio::fs::metadata(&target_local).await {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(io_err(&target)(e)),
    };
    if let Some(meta) = &existing
        && !meta.is_file()
    {
        let kind = if meta.is_dir() {
            io::ErrorKind::IsADirectory
        } else {
            io::ErrorKind::InvalidInput
        };
        return Err(io_err(&target)(io::Error::from(kind)));
    }
    let dir = target_local
        .parent()
        .map_or_else(|| PathBuf::from("/"), Path::to_path_buf);
    let dir_for_access = dir.clone();
    let dir_writable = blocking(move || {
        Ok(rustix::fs::access(&dir_for_access, rustix::fs::Access::WRITE_OK).is_ok())
    })
    .await
    .unwrap_or(false);
    let in_place = existing
        .as_ref()
        .is_some_and(|meta| meta.nlink() > 1 || !dir_writable);
    let (method, bytes) = if in_place {
        let bytes = write_in_place(&target, &target_local, data, options).await?;
        (WriteMethod::InPlace, bytes)
    } else {
        let bytes = replace(&target, &target_local, &dir, data, existing.as_ref()).await?;
        (WriteMethod::Replaced, bytes)
    };
    let written = tokio::fs::metadata(&target_local)
        .await
        .map_err(io_err(&target))?;
    let check = target_local.clone();
    let writable =
        blocking(move || Ok(rustix::fs::access(&check, rustix::fs::Access::WRITE_OK).is_ok()))
            .await
            .unwrap_or(false);
    Ok(WriteReport {
        target,
        method,
        created: existing.is_none(),
        bytes,
        stat: stat_of(&written, writable),
    })
}

/// Writes a temporary file and renames it over the target.
async fn replace(
    target: &EnvPath,
    target_local: &Path,
    dir: &Path,
    data: ByteStream,
    existing: Option<&std::fs::Metadata>,
) -> Result<u64, EnvError> {
    let io_err = |e: io::Error| EnvError::io(EnvOp::Write, Some(target), e);
    let name = target_local
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = dir.join(format!(".{name}.vied-{}.tmp", unique_suffix()));
    // A new file gets the usual 0666 less the umask; an existing file's mode is copied after
    // the data is written, so the temporary file starts private.
    let mode = if existing.is_some() { 0o600 } else { 0o666 };
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&temp)
        .await
        .map_err(io_err)?;
    let mut guard = TempGuard(Some(temp.clone()));
    let result = async {
        let bytes = write_chunks(&mut file, data, target).await?;
        let std_file = file.into_std().await;
        let original = existing.map(|m| (m.uid(), m.gid(), m.permissions().mode() & 0o7777));
        blocking(move || {
            std_file.sync_all()?;
            if let Some((uid, gid, mode)) = original {
                // Only root may give a file away; for others this fails, as expected.
                let _ = std::os::unix::fs::fchown(&std_file, Some(uid), Some(gid));
                std_file.set_permissions(Permissions::from_mode(mode))?;
            }
            Ok(())
        })
        .await
        .map_err(io_err)?;
        tokio::fs::rename(&temp, target_local)
            .await
            .map_err(io_err)?;
        Ok::<u64, EnvError>(bytes)
    }
    .await;
    match result {
        Ok(bytes) => {
            guard.disarm();
            let dir = dir.to_path_buf();
            blocking(move || std::fs::File::open(dir)?.sync_all())
                .await
                .map_err(io_err)?;
            Ok(bytes)
        }
        Err(error) => {
            let _ = tokio::fs::remove_file(&temp).await;
            guard.disarm();
            Err(error)
        }
    }
}

/// Copies the original to the backup directory, then overwrites the target in place.
async fn write_in_place(
    target: &EnvPath,
    target_local: &Path,
    data: ByteStream,
    options: &WriteOptions,
) -> Result<u64, EnvError> {
    let io_err = |e: io::Error| EnvError::io(EnvOp::Write, Some(target), e);
    let Some(backup_dir) = &options.backup_dir else {
        return Err(EnvError::new(
            EnvOp::Write,
            Some(target),
            EnvErrorKind::PermissionDenied,
            "it must be written in place and there is no backup directory",
        ));
    };
    let name = target_local
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let backup_local = backup_dir
        .to_local()
        .join(format!("{name}.{}.bak", unique_suffix()));
    let backup = EnvPath::from_local(&backup_local).map_err(|e| {
        EnvError::new(
            EnvOp::Write,
            Some(target),
            EnvErrorKind::InvalidInput,
            &e.to_string(),
        )
    })?;
    let (from, to) = (target_local.to_path_buf(), backup_local.clone());
    let copied = blocking(move || {
        let mut source = std::fs::File::open(&from)?;
        let mut copy = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&to)?;
        let result = io::copy(&mut source, &mut copy).and_then(|_| copy.sync_all());
        if result.is_err() {
            let _ = std::fs::remove_file(&to);
        }
        result
    })
    .await;
    copied.map_err(|e| EnvError::io(EnvOp::Write, Some(&backup), e))?;

    let mut guard = InPlaceGuard(Some((target_local.to_path_buf(), backup_local.clone())));
    let result = async {
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(target_local)
            .await
            .map_err(io_err)?;
        let bytes = write_chunks(&mut file, data, target).await?;
        file.sync_all().await.map_err(io_err)?;
        Ok::<u64, EnvError>(bytes)
    }
    .await;
    guard.disarm();
    match result {
        Ok(bytes) => {
            let _ = tokio::fs::remove_file(&backup_local).await;
            Ok(bytes)
        }
        Err(error) => {
            let (from, to) = (backup_local.clone(), target_local.to_path_buf());
            if let Err(restore_error) = blocking(move || restore(&from, &to)).await {
                tracing::error!(%restore_error, "could not restore a file after a failed write");
            }
            Err(error.with_backup(backup))
        }
    }
}
