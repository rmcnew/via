//! The environment conformance suite (design §10.1, AGENTS §7.2).
//!
//! Every [`Environment`](crate::env::Environment) implementation must pass these checks, so
//! that the editor behaves the same on the local machine, SSH hosts, and containers. The
//! environment trait has no write operation yet (it arrives in M1.11), so the caller supplies a
//! function that creates fixture files.

use futures::StreamExt;
use tokio::io::AsyncReadExt;

use crate::env::{CommandSpec, EnvErrorKind, EnvHandle, EnvPath, FileKind, RemoveKind, StdioSpec};

/// A failed conformance check.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("conformance check `{check}` failed: {detail}")]
pub struct ConformanceError {
    /// The check that failed.
    pub check: &'static str,
    /// What went wrong.
    pub detail: String,
}

fn fail(check: &'static str, detail: impl Into<String>) -> ConformanceError {
    ConformanceError {
        check,
        detail: detail.into(),
    }
}

fn path(root: &EnvPath, name: &str, check: &'static str) -> Result<EnvPath, ConformanceError> {
    root.join(name.as_bytes())
        .map_err(|e| fail(check, e.to_string()))
}

/// Creates fixture files for the suite.
pub trait FixtureWriter {
    /// Creates or replaces a file, and its parent directories.
    ///
    /// # Errors
    ///
    /// Returns a description of the failure.
    fn write_file(&self, path: &EnvPath, data: &[u8]) -> Result<(), String>;
}

/// Runs the file-system checks in an empty directory `root` of the environment.
///
/// # Errors
///
/// Returns the first failed check.
pub async fn check_files(
    env: &EnvHandle,
    root: &EnvPath,
    fixtures: &dyn FixtureWriter,
) -> Result<(), ConformanceError> {
    // Missing files report NotFound.
    let check = "missing files are not found";
    let missing = path(root, "missing", check)?;
    match env.read_stream(&missing).await {
        Err(e) if e.kind() == EnvErrorKind::NotFound => {}
        Err(e) => return Err(fail(check, format!("wrong error: {e}"))),
        Ok(_) => return Err(fail(check, "reading a missing file succeeded")),
    }
    match env.stat(&missing).await {
        Err(e) if e.kind() == EnvErrorKind::NotFound => {}
        other => return Err(fail(check, format!("stat gave {other:?}"))),
    }

    // A file's contents come back exactly, through the stream and through read_to_end.
    let check = "files read back exactly";
    let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let file = path(root, "data.bin", check)?;
    fixtures
        .write_file(&file, &data)
        .map_err(|e| fail(check, e))?;
    let mut streamed = Vec::new();
    let mut stream = env
        .read_stream(&file)
        .await
        .map_err(|e| fail(check, e.to_string()))?;
    while let Some(chunk) = stream.next().await {
        streamed.extend_from_slice(&chunk.map_err(|e| fail(check, e.to_string()))?);
    }
    if streamed != data {
        return Err(fail(check, "streamed contents differ"));
    }
    let whole = env
        .read_to_end(&file, data.len())
        .await
        .map_err(|e| fail(check, e.to_string()))?;
    if whole != data {
        return Err(fail(check, "read_to_end contents differ"));
    }

    let check = "read_to_end enforces its limit";
    match env.read_to_end(&file, data.len() - 1).await {
        Err(e) if e.kind() == EnvErrorKind::TooLarge => {}
        other => return Err(fail(check, format!("gave {:?}", other.map(|d| d.len())))),
    }

    let check = "stat reports type and size";
    let stat = env
        .stat(&file)
        .await
        .map_err(|e| fail(check, e.to_string()))?;
    if stat.kind != FileKind::File || stat.size != data.len() as u64 {
        return Err(fail(check, format!("{stat:?}")));
    }
    let stat = env
        .stat(root)
        .await
        .map_err(|e| fail(check, e.to_string()))?;
    if stat.kind != FileKind::Directory {
        return Err(fail(check, format!("root is {stat:?}")));
    }

    let check = "directories are created and listed";
    let dir = path(root, "sub", check)?;
    env.create_dir(&dir)
        .await
        .map_err(|e| fail(check, e.to_string()))?;

    // A directory is refused when opened, not when its first chunk is read (finding M0-3.4).
    let check = "directories are not read as files";
    match env.read_stream(&dir).await {
        Err(e) if e.kind() == EnvErrorKind::IsADirectory => {}
        Err(e) => return Err(fail(check, format!("wrong error: {e}"))),
        Ok(_) => return Err(fail(check, "opening a directory for reading succeeded")),
    }

    let check = "directories are created and listed";
    match env.create_dir(&dir).await {
        Err(e) if e.kind() == EnvErrorKind::AlreadyExists => {}
        other => return Err(fail(check, format!("second create gave {other:?}"))),
    }
    let mut names: Vec<(Vec<u8>, FileKind)> = env
        .read_dir(root)
        .await
        .map_err(|e| fail(check, e.to_string()))?
        .into_iter()
        .map(|entry| (entry.name, entry.kind))
        .collect();
    names.sort();
    let expected = vec![
        (b"data.bin".to_vec(), FileKind::File),
        (b"sub".to_vec(), FileKind::Directory),
    ];
    if names != expected {
        return Err(fail(check, format!("listed {names:?}")));
    }

    let check = "files are renamed";
    let renamed = path(root, "sub/moved.bin", check)?;
    env.rename(&file, &renamed)
        .await
        .map_err(|e| fail(check, e.to_string()))?;
    if env.stat(&file).await.is_ok() || env.stat(&renamed).await.is_err() {
        return Err(fail(check, "rename did not move the file"));
    }

    let check = "files and directories are removed";
    match env.remove(&dir, RemoveKind::EmptyDir).await {
        Err(_) => {}
        Ok(()) => return Err(fail(check, "removed a non-empty directory as empty")),
    }
    env.remove(&renamed, RemoveKind::File)
        .await
        .map_err(|e| fail(check, e.to_string()))?;
    env.remove(&dir, RemoveKind::EmptyDir)
        .await
        .map_err(|e| fail(check, e.to_string()))?;
    let tree = path(root, "tree/a/b.txt", check)?;
    fixtures
        .write_file(&tree, b"x")
        .map_err(|e| fail(check, e))?;
    let tree_root = path(root, "tree", check)?;
    env.remove(&tree_root, RemoveKind::Tree)
        .await
        .map_err(|e| fail(check, e.to_string()))?;
    if env.stat(&tree_root).await.is_ok() {
        return Err(fail(check, "tree still exists"));
    }

    let check = "canonical paths are stable";
    let resolved = env
        .canonicalize(root)
        .await
        .map_err(|e| fail(check, e.to_string()))?;
    let again = env
        .canonicalize(&resolved)
        .await
        .map_err(|e| fail(check, e.to_string()))?;
    if resolved != again {
        return Err(fail(check, format!("{resolved} then {again}")));
    }
    Ok(())
}

/// The process [`check_processes`] runs; environments without a shell must script it.
#[must_use]
pub fn conformance_process() -> CommandSpec {
    CommandSpec::new("sh")
        .args(["-c", "printf out; printf err >&2; exit 3"])
        .stdout(StdioSpec::Piped)
        .stderr(StdioSpec::Piped)
}

/// Runs the process checks.
///
/// # Errors
///
/// Returns the first failed check.
pub async fn check_processes(env: &EnvHandle) -> Result<(), ConformanceError> {
    let check = "processes run with separate output streams";
    let mut child = env
        .spawn(&conformance_process())
        .await
        .map_err(|e| fail(check, e.to_string()))?;
    let mut out = String::new();
    let mut err = String::new();
    if let Some(mut stdout) = child.take_stdout() {
        stdout
            .read_to_string(&mut out)
            .await
            .map_err(|e| fail(check, e.to_string()))?;
    }
    if let Some(mut stderr) = child.take_stderr() {
        stderr
            .read_to_string(&mut err)
            .await
            .map_err(|e| fail(check, e.to_string()))?;
    }
    let status = child.wait().await.map_err(|e| fail(check, e.to_string()))?;
    if (out.as_str(), err.as_str(), status.code) != ("out", "err", Some(3)) {
        return Err(fail(check, format!("got {out:?}, {err:?}, {status:?}")));
    }

    let check = "missing programs are not found";
    match env
        .spawn(&CommandSpec::new("vied-no-such-program-for-conformance"))
        .await
    {
        Err(e) if e.kind() == EnvErrorKind::NotFound => Ok(()),
        Err(e) => Err(fail(check, format!("wrong error: {e}"))),
        Ok(_) => Err(fail(check, "a missing program started")),
    }
}
