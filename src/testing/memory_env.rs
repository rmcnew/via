//! An in-memory [`Environment`] for tests.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use futures::future::BoxFuture;
use futures::{FutureExt, StreamExt};

use crate::env::{
    ByteStream, Child, ChildControl, ChildOutput, ChildStdin, CommandSpec, DirEntry, EnvError,
    EnvErrorKind, EnvId, EnvOp, EnvPath, Environment, FileKind, FileStat, ProcessStatus,
    RemoveKind,
};

/// A process that [`MemoryEnv`] pretends to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptedProcess {
    /// The program it answers to.
    pub program: String,
    /// The exact arguments it expects.
    pub args: Vec<String>,
    /// What it writes to standard output.
    pub stdout: Bytes,
    /// What it writes to standard error.
    pub stderr: Bytes,
    /// Its exit code.
    pub code: i32,
    /// How long it runs (in tokio time, so tests can pause it).
    pub delay: Duration,
}

#[derive(Debug, Clone)]
enum Node {
    File {
        data: Bytes,
        modified: u64,
        mode: u32,
    },
    Dir,
}

#[derive(Debug, Default)]
struct State {
    nodes: BTreeMap<Vec<u8>, Node>,
    tick: u64,
    chunk_size: Option<usize>,
    reads: BTreeMap<Vec<u8>, usize>,
    change_on_read: BTreeMap<Vec<u8>, usize>,
    grow_on_read: BTreeMap<Vec<u8>, Bytes>,
    failures: Vec<(EnvOp, EnvErrorKind)>,
    processes: Vec<ScriptedProcess>,
}

/// An in-memory file system with fault injection, read counting, and scripted processes.
///
/// Cloning shares the same file system.
#[derive(Debug, Clone, Default)]
pub struct MemoryEnv {
    state: Arc<Mutex<State>>,
}

fn parent_of(path: &[u8]) -> Option<&[u8]> {
    let cut = path.iter().rposition(|&b| b == b'/')?;
    Some(if cut == 0 { b"/" } else { path.get(..cut)? })
}

fn is_child_of(candidate: &[u8], dir: &[u8]) -> bool {
    let prefix: Vec<u8> = if dir == b"/" {
        b"/".to_vec()
    } else {
        [dir, b"/"].concat()
    };
    candidate.len() > prefix.len() && candidate.starts_with(&prefix)
}

impl MemoryEnv {
    /// Creates an empty file system with only `/`.
    #[must_use]
    pub fn new() -> Self {
        let env = Self::default();
        env.lock().nodes.insert(b"/".to_vec(), Node::Dir);
        env
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds or replaces a file, creating its parent directories.
    pub fn add_file(&self, path: &EnvPath, data: impl Into<Bytes>) {
        let mut state = self.lock();
        state.tick += 1;
        let tick = state.tick;
        let mut dir = parent_of(path.as_bytes()).map(<[u8]>::to_vec);
        while let Some(d) = dir {
            state.nodes.entry(d.clone()).or_insert(Node::Dir);
            dir = parent_of(&d)
                .filter(|p| *p != d.as_slice())
                .map(<[u8]>::to_vec);
        }
        state.nodes.insert(
            path.as_bytes().to_vec(),
            Node::File {
                data: data.into(),
                modified: tick,
                mode: 0o644,
            },
        );
    }

    /// Sets a file's permission bits.
    pub fn set_mode(&self, path: &EnvPath, new_mode: u32) {
        if let Some(Node::File { mode, .. }) = self.lock().nodes.get_mut(path.as_bytes()) {
            *mode = new_mode;
        }
    }

    /// Makes reads deliver chunks of `size` bytes (the whole file by default).
    pub fn set_chunk_size(&self, size: usize) {
        self.lock().chunk_size = Some(size.max(1));
    }

    /// Returns how many times a file was opened for reading.
    #[must_use]
    pub fn read_count(&self, path: &EnvPath) -> usize {
        self.lock().reads.get(path.as_bytes()).copied().unwrap_or(0)
    }

    /// Makes the next `times` reads of `path` change the file while it is being read.
    pub fn change_on_read(&self, path: &EnvPath, times: usize) {
        self.lock()
            .change_on_read
            .insert(path.as_bytes().to_vec(), times);
    }

    /// Makes the next read of `path` find `extra` appended to the file, as if a writer added
    /// it after the file was measured.
    pub fn grow_on_read(&self, path: &EnvPath, extra: impl Into<Bytes>) {
        self.lock()
            .grow_on_read
            .insert(path.as_bytes().to_vec(), extra.into());
    }

    /// Makes the next operation of kind `op` fail with `kind`.
    pub fn fail_next(&self, op: EnvOp, kind: EnvErrorKind) {
        self.lock().failures.push((op, kind));
    }

    /// Adds a process that [`Environment::spawn`] can start.
    pub fn script_process(&self, process: ScriptedProcess) {
        self.lock().processes.push(process);
    }

    fn injected(&self, op: EnvOp, path: Option<&EnvPath>) -> Result<(), EnvError> {
        let mut state = self.lock();
        if let Some(pos) = state.failures.iter().position(|(o, _)| *o == op) {
            let (_, kind) = state.failures.remove(pos);
            return Err(EnvError::new(op, path, kind, "injected failure"));
        }
        Ok(())
    }
}

fn not_found(op: EnvOp, path: &EnvPath) -> EnvError {
    EnvError::io(op, Some(path), io::Error::from(io::ErrorKind::NotFound))
}

impl Environment for MemoryEnv {
    fn id(&self) -> EnvId {
        EnvId::Local
    }

    fn read_stream<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<ByteStream, EnvError>> {
        async move {
            self.injected(EnvOp::Read, Some(path))?;
            let mut state = self.lock();
            let key = path.as_bytes().to_vec();
            let mut data = match state.nodes.get(&key) {
                Some(Node::File { data, .. }) => data.clone(),
                Some(Node::Dir) => {
                    return Err(EnvError::io(
                        EnvOp::Read,
                        Some(path),
                        io::Error::from(io::ErrorKind::IsADirectory),
                    ));
                }
                None => return Err(not_found(EnvOp::Read, path)),
            };
            *state.reads.entry(key.clone()).or_insert(0) += 1;
            // Simulate a writer that changes the file while vied reads it.
            if let Some(remaining) = state.change_on_read.get_mut(&key)
                && *remaining > 0
            {
                *remaining -= 1;
                state.tick += 1;
                let tick = state.tick;
                if let Some(Node::File { data, modified, .. }) = state.nodes.get_mut(&key) {
                    let mut changed = data.to_vec();
                    changed.push(b'!');
                    *data = Bytes::from(changed);
                    *modified = tick;
                }
            }
            if let Some(extra) = state.grow_on_read.remove(&key) {
                state.tick += 1;
                let tick = state.tick;
                if let Some(Node::File {
                    data: stored,
                    modified,
                    ..
                }) = state.nodes.get_mut(&key)
                {
                    *stored = Bytes::from([stored.as_ref(), extra.as_ref()].concat());
                    *modified = tick;
                    data = stored.clone();
                }
            }
            let size = state.chunk_size.unwrap_or(data.len().max(1));
            let chunks: Vec<Result<Bytes, EnvError>> = (0..data.len())
                .step_by(size)
                .map(|start| Ok(data.slice(start..(start + size).min(data.len()))))
                .collect();
            Ok(futures::stream::iter(chunks).boxed())
        }
        .boxed()
    }

    fn stat<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<FileStat, EnvError>> {
        async move {
            self.injected(EnvOp::Stat, Some(path))?;
            let state = self.lock();
            match state.nodes.get(path.as_bytes()) {
                Some(Node::File {
                    data,
                    modified,
                    mode,
                }) => Ok(FileStat {
                    kind: FileKind::File,
                    size: u64::try_from(data.len()).unwrap_or(u64::MAX),
                    modified: SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(*modified)),
                    mode: *mode,
                    read_only: mode & 0o222 == 0,
                }),
                Some(Node::Dir) => Ok(FileStat {
                    kind: FileKind::Directory,
                    size: 0,
                    modified: None,
                    mode: 0o755,
                    read_only: false,
                }),
                None => Err(not_found(EnvOp::Stat, path)),
            }
        }
        .boxed()
    }

    fn read_dir<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<Vec<DirEntry>, EnvError>> {
        async move {
            self.injected(EnvOp::ListDir, Some(path))?;
            let state = self.lock();
            match state.nodes.get(path.as_bytes()) {
                Some(Node::Dir) => {}
                Some(Node::File { .. }) => {
                    return Err(EnvError::io(
                        EnvOp::ListDir,
                        Some(path),
                        io::Error::from(io::ErrorKind::NotADirectory),
                    ));
                }
                None => return Err(not_found(EnvOp::ListDir, path)),
            }
            let dir = path.as_bytes();
            Ok(state
                .nodes
                .iter()
                .filter(|(key, _)| is_child_of(key, dir) && parent_of(key) == Some(dir))
                .map(|(key, node)| DirEntry {
                    name: key
                        .rsplit(|&b| b == b'/')
                        .next()
                        .unwrap_or_default()
                        .to_vec(),
                    kind: match node {
                        Node::File { .. } => FileKind::File,
                        Node::Dir => FileKind::Directory,
                    },
                })
                .collect())
        }
        .boxed()
    }

    fn create_dir<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<(), EnvError>> {
        async move {
            self.injected(EnvOp::CreateDir, Some(path))?;
            let mut state = self.lock();
            let key = path.as_bytes().to_vec();
            if state.nodes.contains_key(&key) {
                return Err(EnvError::io(
                    EnvOp::CreateDir,
                    Some(path),
                    io::Error::from(io::ErrorKind::AlreadyExists),
                ));
            }
            match parent_of(&key).and_then(|p| state.nodes.get(p)) {
                Some(Node::Dir) => {
                    state.nodes.insert(key, Node::Dir);
                    Ok(())
                }
                _ => Err(not_found(EnvOp::CreateDir, path)),
            }
        }
        .boxed()
    }

    fn rename<'a>(
        &'a self,
        from: &'a EnvPath,
        to: &'a EnvPath,
    ) -> BoxFuture<'a, Result<(), EnvError>> {
        async move {
            self.injected(EnvOp::Rename, Some(from))?;
            let mut state = self.lock();
            let from_key = from.as_bytes().to_vec();
            let Some(node) = state.nodes.remove(&from_key) else {
                return Err(not_found(EnvOp::Rename, from));
            };
            let moved: Vec<(Vec<u8>, Node)> = state
                .nodes
                .iter()
                .filter(|(key, _)| is_child_of(key, &from_key))
                .map(|(key, node)| (key.clone(), node.clone()))
                .collect();
            for (key, child) in moved {
                state.nodes.remove(&key);
                let suffix = key.get(from_key.len()..).unwrap_or_default();
                state.nodes.insert([to.as_bytes(), suffix].concat(), child);
            }
            state.nodes.insert(to.as_bytes().to_vec(), node);
            Ok(())
        }
        .boxed()
    }

    fn remove<'a>(
        &'a self,
        path: &'a EnvPath,
        kind: RemoveKind,
    ) -> BoxFuture<'a, Result<(), EnvError>> {
        async move {
            self.injected(EnvOp::Remove, Some(path))?;
            let mut state = self.lock();
            let key = path.as_bytes().to_vec();
            let has_children = state.nodes.keys().any(|k| is_child_of(k, &key));
            let wrong = |kind| {
                Err(EnvError::io(
                    EnvOp::Remove,
                    Some(path),
                    io::Error::from(kind),
                ))
            };
            match (state.nodes.get(&key), kind) {
                (None, _) => return Err(not_found(EnvOp::Remove, path)),
                (Some(Node::File { .. }), RemoveKind::File)
                | (Some(Node::Dir), RemoveKind::Tree) => {}
                (Some(Node::Dir), RemoveKind::EmptyDir) if !has_children => {}
                (Some(Node::Dir), RemoveKind::EmptyDir) => {
                    return wrong(io::ErrorKind::DirectoryNotEmpty);
                }
                (Some(Node::Dir), RemoveKind::File) => return wrong(io::ErrorKind::IsADirectory),
                (Some(Node::File { .. }), _) => return wrong(io::ErrorKind::NotADirectory),
            }
            state
                .nodes
                .retain(|k, _| *k != key && !is_child_of(k, &key));
            Ok(())
        }
        .boxed()
    }

    fn canonicalize<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<EnvPath, EnvError>> {
        async move {
            self.injected(EnvOp::Canonicalize, Some(path))?;
            if self.lock().nodes.contains_key(path.as_bytes()) {
                Ok(path.clone())
            } else {
                Err(not_found(EnvOp::Canonicalize, path))
            }
        }
        .boxed()
    }

    fn spawn<'a>(&'a self, command: &'a CommandSpec) -> BoxFuture<'a, Result<Child, EnvError>> {
        async move {
            self.injected(EnvOp::Spawn, None)?;
            let program = command.program().to_string_lossy().into_owned();
            let args: Vec<String> = command
                .arguments()
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            let script = self
                .lock()
                .processes
                .iter()
                .find(|p| p.program == program && p.args == args)
                .cloned()
                .ok_or_else(|| {
                    EnvError::io(EnvOp::Spawn, None, io::Error::from(io::ErrorKind::NotFound))
                })?;
            let stdout: ChildOutput = Box::new(std::io::Cursor::new(script.stdout.clone()));
            let stderr: ChildOutput = Box::new(std::io::Cursor::new(script.stderr.clone()));
            let stdin: ChildStdin = Box::new(tokio::io::sink());
            Ok(Child::new(
                Some(stdin),
                Some(stdout),
                Some(stderr),
                Box::new(ScriptedChild {
                    script,
                    killed: false,
                }),
            ))
        }
        .boxed()
    }
}

#[derive(Debug)]
struct ScriptedChild {
    script: ScriptedProcess,
    killed: bool,
}

/// The signal number of SIGKILL, reported for killed scripted processes.
const SIGKILL: i32 = 9;

impl ChildControl for ScriptedChild {
    fn wait(&mut self) -> BoxFuture<'_, Result<ProcessStatus, EnvError>> {
        async move {
            if self.killed {
                return Ok(ProcessStatus {
                    code: None,
                    signal: Some(SIGKILL),
                });
            }
            tokio::time::sleep(self.script.delay).await;
            Ok(ProcessStatus {
                code: Some(self.script.code),
                signal: None,
            })
        }
        .boxed()
    }

    fn kill(&mut self) -> BoxFuture<'_, Result<(), EnvError>> {
        self.killed = true;
        async { Ok(()) }.boxed()
    }

    fn id(&self) -> Option<u32> {
        None
    }
}
