//! Watching open local files for changes made by others (design §5.6).
//!
//! Each file's directory is watched rather than the file itself, because programs that save
//! by renaming a new file over the old one replace the file a watch would follow. Events
//! arrive on `notify`'s thread and are forwarded without blocking; the service debounces
//! them and reports each buffer at most once per burst.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};
use tokio::sync::mpsc;

use crate::core::buffer::BufferId;

/// How many events wait for the service; more are dropped, and every file is checked.
const EVENT_QUEUE: usize = 256;

/// What the watcher thread forwards.
#[derive(Debug)]
pub enum Activity {
    /// Something happened to these paths.
    Paths(Vec<PathBuf>),
    /// Events were lost: every watched file may have changed.
    Lost,
}

/// The watched files of the open buffers.
#[derive(Debug)]
pub struct Watches {
    watcher: Option<RecommendedWatcher>,
    events: mpsc::Sender<Activity>,
    files: HashMap<BufferId, PathBuf>,
    dirs: HashMap<PathBuf, usize>,
}

impl Watches {
    /// Creates an empty set, and the receiver of its activity.
    #[must_use]
    pub fn new() -> (Self, mpsc::Receiver<Activity>) {
        let (events, rx) = mpsc::channel(EVENT_QUEUE);
        (
            Self {
                watcher: None,
                events,
                files: HashMap::new(),
                dirs: HashMap::new(),
            },
            rx,
        )
    }

    fn watcher(&mut self) -> Option<&mut RecommendedWatcher> {
        if self.watcher.is_none() {
            let events = self.events.clone();
            let created =
                notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                    let activity = match event {
                        Ok(event) => Activity::Paths(event.paths),
                        Err(_) => Activity::Lost,
                    };
                    if events.try_send(activity).is_err() {
                        let _ = events.try_send(Activity::Lost);
                    }
                });
            match created {
                Ok(watcher) => self.watcher = Some(watcher),
                Err(error) => tracing::warn!(%error, "could not watch files for changes"),
            }
        }
        self.watcher.as_mut()
    }

    /// Watches a buffer's file.
    pub fn watch(&mut self, buffer: BufferId, file: PathBuf) {
        self.unwatch(buffer);
        let Some(dir) = file.parent().map(Path::to_path_buf) else {
            return;
        };
        let count = self.dirs.get(&dir).copied().unwrap_or(0);
        if count == 0 {
            let Some(watcher) = self.watcher() else {
                return;
            };
            if let Err(error) = watcher.watch(&dir, RecursiveMode::NonRecursive) {
                tracing::debug!(dir = %dir.display(), %error, "could not watch a directory");
                return;
            }
        }
        self.dirs.insert(dir, count + 1);
        self.files.insert(buffer, file);
    }

    /// Stops watching a buffer's file.
    pub fn unwatch(&mut self, buffer: BufferId) {
        let Some(file) = self.files.remove(&buffer) else {
            return;
        };
        let Some(dir) = file.parent().map(Path::to_path_buf) else {
            return;
        };
        match self.dirs.get(&dir).copied() {
            Some(1) => {
                self.dirs.remove(&dir);
                if let Some(watcher) = self.watcher.as_mut() {
                    let _ = watcher.unwatch(&dir);
                }
            }
            Some(n) => {
                self.dirs.insert(dir, n - 1);
            }
            None => {}
        }
    }

    /// Returns the buffers whose files `activity` concerns.
    #[must_use]
    pub fn affected(&self, activity: &Activity) -> HashSet<BufferId> {
        match activity {
            Activity::Lost => self.files.keys().copied().collect(),
            Activity::Paths(paths) => self
                .files
                .iter()
                .filter(|(_, file)| paths.iter().any(|p| p == *file))
                .map(|(buffer, _)| *buffer)
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn a_file_replaced_by_rename_is_noticed() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let file = root.join("watched.txt");
        std::fs::write(&file, "one")?;
        let (mut watches, mut rx) = Watches::new();
        let buffer = BufferId::default();
        watches.watch(buffer, file.clone());
        let temp = root.join("new.tmp");
        std::fs::write(&temp, "two")?;
        std::fs::rename(&temp, &file)?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let activity = tokio::time::timeout_at(deadline, rx.recv())
                .await?
                .ok_or("the watcher stopped")?;
            if watches.affected(&activity).contains(&buffer) {
                break;
            }
        }
        // Other files in the directory do not concern the buffer.
        let unrelated = Activity::Paths(vec![root.join("other.txt")]);
        assert!(watches.affected(&unrelated).is_empty());
        watches.unwatch(buffer);
        assert!(watches.affected(&Activity::Lost).is_empty());
        Ok(())
    }
}
