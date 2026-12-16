//! The local machine as an [`Environment`] (design §10.2).

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::process::Stdio;

use futures::future::BoxFuture;
use futures::{FutureExt, StreamExt};
use tokio_util::io::ReaderStream;

use super::{
    ByteStream, Child, ChildControl, CommandSpec, DirEntry, EnvError, EnvId, EnvOp, EnvPath,
    Environment, FileKind, FileStat, ProcessStatus, RemoveKind, StdioSpec,
};

/// Size of the chunks a local file is read in.
const READ_CHUNK: usize = 64 * 1024;

/// The machine vied runs on: files through `tokio::fs`, processes through
/// `tokio::process::Command`.
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalEnv;

impl LocalEnv {
    /// Creates the local environment.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

fn kind_of(file_type: std::fs::FileType) -> FileKind {
    if file_type.is_file() {
        FileKind::File
    } else if file_type.is_dir() {
        FileKind::Directory
    } else if file_type.is_symlink() {
        FileKind::Symlink
    } else {
        FileKind::Other
    }
}

fn stdio(spec: StdioSpec) -> Stdio {
    match spec {
        StdioSpec::Null => Stdio::null(),
        StdioSpec::Piped => Stdio::piped(),
        StdioSpec::Inherit => Stdio::inherit(),
    }
}

impl Environment for LocalEnv {
    fn id(&self) -> EnvId {
        EnvId::Local
    }

    fn read_stream<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<ByteStream, EnvError>> {
        async move {
            let file = tokio::fs::File::open(path.to_local())
                .await
                .map_err(|e| EnvError::io(EnvOp::Read, Some(path), e))?;
            let owned = path.clone();
            let stream = ReaderStream::with_capacity(file, READ_CHUNK)
                .map(move |chunk| chunk.map_err(|e| EnvError::io(EnvOp::Read, Some(&owned), e)));
            Ok(stream.boxed())
        }
        .boxed()
    }

    fn stat<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<FileStat, EnvError>> {
        async move {
            let meta = tokio::fs::metadata(path.to_local())
                .await
                .map_err(|e| EnvError::io(EnvOp::Stat, Some(path), e))?;
            let mode = meta.permissions().mode();
            Ok(FileStat {
                kind: kind_of(meta.file_type()),
                size: meta.len(),
                modified: meta.modified().ok(),
                mode,
                read_only: mode & 0o222 == 0,
            })
        }
        .boxed()
    }

    fn read_dir<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<Vec<DirEntry>, EnvError>> {
        async move {
            let err = |e| EnvError::io(EnvOp::ListDir, Some(path), e);
            let mut entries = tokio::fs::read_dir(path.to_local()).await.map_err(err)?;
            let mut out = Vec::new();
            while let Some(entry) = entries.next_entry().await.map_err(err)? {
                let kind = entry.file_type().await.map_or(FileKind::Other, kind_of);
                out.push(DirEntry {
                    name: entry.file_name().as_bytes().to_vec(),
                    kind,
                });
            }
            Ok(out)
        }
        .boxed()
    }

    fn create_dir<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<(), EnvError>> {
        async move {
            tokio::fs::create_dir(path.to_local())
                .await
                .map_err(|e| EnvError::io(EnvOp::CreateDir, Some(path), e))
        }
        .boxed()
    }

    fn rename<'a>(
        &'a self,
        from: &'a EnvPath,
        to: &'a EnvPath,
    ) -> BoxFuture<'a, Result<(), EnvError>> {
        async move {
            tokio::fs::rename(from.to_local(), to.to_local())
                .await
                .map_err(|e| EnvError::io(EnvOp::Rename, Some(from), e))
        }
        .boxed()
    }

    fn remove<'a>(
        &'a self,
        path: &'a EnvPath,
        kind: RemoveKind,
    ) -> BoxFuture<'a, Result<(), EnvError>> {
        async move {
            let local = path.to_local();
            let result = match kind {
                RemoveKind::File => tokio::fs::remove_file(local).await,
                RemoveKind::EmptyDir => tokio::fs::remove_dir(local).await,
                RemoveKind::Tree => tokio::fs::remove_dir_all(local).await,
            };
            result.map_err(|e| EnvError::io(EnvOp::Remove, Some(path), e))
        }
        .boxed()
    }

    fn canonicalize<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<EnvPath, EnvError>> {
        async move {
            let resolved = tokio::fs::canonicalize(path.to_local())
                .await
                .map_err(|e| EnvError::io(EnvOp::Canonicalize, Some(path), e))?;
            EnvPath::from_local(&resolved).map_err(|e| {
                EnvError::new(
                    EnvOp::Canonicalize,
                    Some(path),
                    super::EnvErrorKind::InvalidInput,
                    &e.to_string(),
                )
            })
        }
        .boxed()
    }

    fn spawn<'a>(&'a self, command: &'a CommandSpec) -> BoxFuture<'a, Result<Child, EnvError>> {
        async move {
            let (stdin, stdout, stderr) = command.stdio();
            let mut cmd = tokio::process::Command::new(command.program());
            cmd.args(command.arguments())
                .envs(command.env_vars().iter().map(|(k, v)| (k, v)))
                .stdin(stdio(stdin))
                .stdout(stdio(stdout))
                .stderr(stdio(stderr))
                .kill_on_drop(true);
            if let Some(dir) = command.working_dir() {
                cmd.current_dir(dir.to_local());
            }
            let mut child = cmd
                .spawn()
                .map_err(|e| EnvError::io(EnvOp::Spawn, command.working_dir(), e))?;
            let stdin = child.stdin.take().map(|s| Box::new(s) as super::ChildStdin);
            let stdout = child
                .stdout
                .take()
                .map(|s| Box::new(s) as super::ChildOutput);
            let stderr = child
                .stderr
                .take()
                .map(|s| Box::new(s) as super::ChildOutput);
            Ok(Child::new(
                stdin,
                stdout,
                stderr,
                Box::new(LocalChild { child }),
            ))
        }
        .boxed()
    }
}

/// A local child process.
#[derive(Debug)]
struct LocalChild {
    child: tokio::process::Child,
}

impl ChildControl for LocalChild {
    fn wait(&mut self) -> BoxFuture<'_, Result<ProcessStatus, EnvError>> {
        async move {
            let status = self
                .child
                .wait()
                .await
                .map_err(|e| EnvError::io(EnvOp::Process, None, e))?;
            Ok(ProcessStatus {
                code: status.code(),
                signal: status.signal(),
            })
        }
        .boxed()
    }

    fn kill(&mut self) -> BoxFuture<'_, Result<(), EnvError>> {
        async move {
            self.child
                .kill()
                .await
                .map_err(|e| EnvError::io(EnvOp::Process, None, e))
        }
        .boxed()
    }

    fn id(&self) -> Option<u32> {
        self.child.id()
    }
}
