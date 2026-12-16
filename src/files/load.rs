//! Reading a file into buffer text (design §5.6, A11).

use bytes::Bytes;
use futures::StreamExt;
use tokio_util::sync::CancellationToken;

use super::decode::{Decoded, Decoder};
use crate::core::event::{LoadFailure, LoadFailureKind, LoadedFile};
use crate::env::{EnvError, EnvErrorKind, EnvHandle, EnvPath, FileKind, FileStat};

/// How many decoded chunks may wait for the decoder thread.
const DECODE_QUEUE: usize = 8;

/// Progress is reported each time this many more bytes have been read.
const PROGRESS_STEP: u64 = 1024 * 1024;

/// Why a file could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    /// The file does not exist.
    #[error("\"{path}\" does not exist")]
    NotFound {
        /// The file.
        path: EnvPath,
    },
    /// The path is a directory.
    #[error("\"{path}\" is a directory")]
    IsDirectory {
        /// The path.
        path: EnvPath,
    },
    /// The file is a device, socket, or pipe.
    #[error("\"{path}\" is not a regular file")]
    NotAFile {
        /// The path.
        path: EnvPath,
    },
    /// The file changed during two reads in a row.
    #[error("\"{path}\" kept changing while being read")]
    KeptChanging {
        /// The file.
        path: EnvPath,
    },
    /// The environment failed.
    #[error(transparent)]
    Env(#[from] EnvError),
    /// The load was cancelled.
    #[error("loading was cancelled")]
    Cancelled,
    /// The decoder thread failed.
    #[error("the decoder stopped unexpectedly")]
    Decoder,
}

impl LoadError {
    /// Converts the error into the form the core shows.
    #[must_use]
    pub fn to_failure(&self) -> LoadFailure {
        let kind = match self {
            LoadError::NotFound { .. } => LoadFailureKind::NotFound,
            LoadError::IsDirectory { .. } => LoadFailureKind::IsDirectory,
            LoadError::KeptChanging { .. } => LoadFailureKind::KeptChanging,
            LoadError::Env(e) if e.kind() == EnvErrorKind::NotFound => LoadFailureKind::NotFound,
            LoadError::Env(e) if e.kind() == EnvErrorKind::PermissionDenied => {
                LoadFailureKind::PermissionDenied
            }
            LoadError::Env(e) if e.kind() == EnvErrorKind::IsADirectory => {
                LoadFailureKind::IsDirectory
            }
            _ => LoadFailureKind::Other,
        };
        LoadFailure {
            kind,
            detail: self.to_string(),
        }
    }
}

/// Reads and decodes a file.
///
/// The file's metadata is taken before and after the read. If it changed meanwhile, the file
/// is read once more; if it changed again, loading fails. Decoding runs on a blocking thread fed
/// through a bounded channel, so it never occupies the async executor. `progress` is called
/// with the bytes read so far and the file size.
///
/// # Errors
///
/// Returns [`LoadError`] if the file is missing, not a regular file, unreadable, kept changing,
/// or the load was cancelled.
pub async fn load(
    env: &EnvHandle,
    path: &EnvPath,
    progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
    cancel: &CancellationToken,
) -> Result<LoadedFile, LoadError> {
    for _attempt in 0..2 {
        let before = stat_regular(env, path).await?;
        let (decoded, bytes) = read_once(env, path, before.size, progress, cancel).await?;
        let after = stat_regular(env, path).await?;
        if after.size == before.size && after.modified == before.modified {
            let mut metadata = decoded.metadata;
            metadata.read_only = after.read_only;
            return Ok(LoadedFile {
                text: decoded.text,
                metadata,
                bytes,
            });
        }
        tracing::debug!(path = %path, "file changed while being read; reading it again");
    }
    Err(LoadError::KeptChanging { path: path.clone() })
}

async fn stat_regular(env: &EnvHandle, path: &EnvPath) -> Result<FileStat, LoadError> {
    let stat = env.stat(path).await.map_err(|e| {
        if e.kind() == EnvErrorKind::NotFound {
            LoadError::NotFound { path: path.clone() }
        } else {
            LoadError::Env(e)
        }
    })?;
    match stat.kind {
        FileKind::File => Ok(stat),
        FileKind::Directory => Err(LoadError::IsDirectory { path: path.clone() }),
        FileKind::Symlink | FileKind::Other => Err(LoadError::NotAFile { path: path.clone() }),
    }
}

async fn read_once(
    env: &EnvHandle,
    path: &EnvPath,
    size: u64,
    progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
    cancel: &CancellationToken,
) -> Result<(Decoded, u64), LoadError> {
    let mut stream = env.read_stream(path).await?;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Bytes>(DECODE_QUEUE);
    let decoder = tokio::task::spawn_blocking(move || {
        let mut decoder = Decoder::new();
        while let Some(chunk) = rx.blocking_recv() {
            decoder.push(&chunk);
        }
        decoder.finish()
    });
    let mut bytes = 0u64;
    let mut next_report = PROGRESS_STEP;
    loop {
        // Cancellation is checked first, so a cancelled load stops even when data is ready.
        let chunk = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(LoadError::Cancelled),
            chunk = stream.next() => chunk,
        };
        let Some(chunk) = chunk else { break };
        let chunk = chunk?;
        bytes += u64::try_from(chunk.len()).unwrap_or(u64::MAX);
        if bytes >= next_report {
            progress(bytes, Some(size));
            next_report = bytes.saturating_add(PROGRESS_STEP);
        }
        if tx.send(chunk).await.is_err() {
            return Err(LoadError::Decoder);
        }
    }
    drop(tx);
    let decoded = decoder.await.map_err(|_| LoadError::Decoder)?;
    Ok((decoded, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::buffer::{Encoding, LineEnding};
    use crate::testing::MemoryEnv;
    use std::sync::Arc;

    fn setup(data: &[u8]) -> (MemoryEnv, EnvHandle, EnvPath) {
        let mem = MemoryEnv::new();
        let path = EnvPath::new("/f.txt").expect("absolute path");
        mem.add_file(&path, data.to_vec());
        let handle = EnvHandle::new(Arc::new(mem.clone()));
        (mem, handle, path)
    }

    fn no_progress(_: u64, _: Option<u64>) {}

    #[tokio::test]
    async fn every_fallback_reads_the_file_once() -> Result<(), LoadError> {
        let mut data = "x\r\n".repeat(5000).into_bytes();
        data.extend_from_slice(b"bare\n\xff\n");
        let (mem, env, path) = setup(&data);
        mem.set_chunk_size(1000);
        let file = load(&env, &path, &no_progress, &CancellationToken::new()).await?;
        assert_eq!(mem.read_count(&path), 1);
        assert_eq!(file.metadata.encoding, Encoding::Latin1);
        assert_eq!(file.metadata.line_ending, LineEnding::Unix);
        assert_eq!(file.bytes, u64::try_from(data.len()).unwrap_or(0));
        Ok(())
    }

    #[tokio::test]
    async fn a_file_that_changes_during_the_read_is_read_again_once() -> Result<(), LoadError> {
        let (mem, env, path) = setup(b"hello\n");
        mem.change_on_read(&path, 1);
        let file = load(&env, &path, &no_progress, &CancellationToken::new()).await?;
        assert_eq!(mem.read_count(&path), 2);
        assert_eq!(file.text.contents(), "hello\n!");

        mem.change_on_read(&path, 2);
        let result = load(&env, &path, &no_progress, &CancellationToken::new()).await;
        assert!(matches!(result, Err(LoadError::KeptChanging { .. })));
        Ok(())
    }

    #[tokio::test]
    async fn missing_files_and_directories_are_reported() {
        let (mem, env, _) = setup(b"");
        let missing = EnvPath::new("/nope").expect("absolute path");
        let err = load(&env, &missing, &no_progress, &CancellationToken::new()).await;
        assert!(matches!(err, Err(LoadError::NotFound { .. })));
        let dir = EnvPath::new("/d/f").expect("absolute path");
        mem.add_file(&dir, b"x".to_vec());
        let parent = EnvPath::new("/d").expect("absolute path");
        let err = load(&env, &parent, &no_progress, &CancellationToken::new()).await;
        assert_eq!(
            err.map_err(|e| e.to_failure().kind).err(),
            Some(LoadFailureKind::IsDirectory)
        );
    }

    #[tokio::test]
    async fn read_only_files_are_flagged() -> Result<(), LoadError> {
        let (mem, env, path) = setup(b"x");
        mem.set_mode(&path, 0o444);
        let file = load(&env, &path, &no_progress, &CancellationToken::new()).await?;
        assert!(file.metadata.read_only);
        Ok(())
    }

    #[tokio::test]
    async fn progress_is_reported_for_large_files() -> Result<(), LoadError> {
        let data = vec![b'a'; 3 * 1024 * 1024];
        let (mem, env, path) = setup(&data);
        mem.set_chunk_size(64 * 1024);
        let reports = std::sync::Mutex::new(Vec::new());
        let progress = |bytes: u64, total: Option<u64>| {
            if let Ok(mut r) = reports.lock() {
                r.push((bytes, total));
            }
        };
        let _ = load(&env, &path, &progress, &CancellationToken::new()).await?;
        let reports = reports.into_inner().unwrap_or_default();
        assert_eq!(reports.len(), 3);
        assert!(
            reports
                .iter()
                .all(|(_, total)| *total == Some(3 * 1024 * 1024))
        );
        Ok(())
    }

    #[tokio::test]
    async fn cancelled_loads_stop() {
        let (_, env, path) = setup(b"x");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let result = load(&env, &path, &no_progress, &cancel).await;
        assert!(matches!(result, Err(LoadError::Cancelled)));
    }
}
