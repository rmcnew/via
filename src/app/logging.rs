//! Logging (design §19).
//!
//! Logs go to `$XDG_STATE_HOME/vied/log/vied.log`, opened with mode 0600 and rotated by size at
//! startup; writes happen on a background thread (`tracing-appender`'s non-blocking writer), so
//! logging never blocks the event loop. Initializing the subscriber also forwards records from
//! dependencies that use the `log` crate. A small layer keeps the latest lines in memory for
//! crash reports. Logs never contain file contents at levels below `trace`.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use tracing::Subscriber;
use tracing::field::{Field, Visit};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::reload;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{Registry, fmt};

use crate::config::LogLevel;

/// How many recent log lines crash reports include.
const RECENT_LINES: usize = 200;
/// A log file larger than this is rotated at startup.
const ROTATE_BYTES: u64 = 5 * 1024 * 1024;
/// How many rotated log files are kept.
const KEEP_FILES: usize = 3;

/// An error in setting up logging.
#[derive(Debug, thiserror::Error)]
pub enum LoggingError {
    /// The log file could not be opened.
    #[error("could not open log file {path}: {source}")]
    Open {
        /// The file.
        path: PathBuf,
        /// The cause.
        #[source]
        source: std::io::Error,
    },
    /// A global logger was already installed.
    #[error("logging was already initialized")]
    AlreadyInitialized,
}

/// Where the effective log level came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelSource {
    /// `--log-level`.
    CommandLine,
    /// `VIED_LOG`.
    Environment,
    /// The default, until configuration is read.
    Default,
}

/// Chooses the log level before configuration is read (G17: `--log-level`, then `VIED_LOG`,
/// then configuration, then `warn`). Returns the level, where it came from, and a warning if
/// `VIED_LOG` is invalid.
#[must_use]
pub fn initial_level(
    cli: Option<LogLevel>,
    env: Option<&OsStr>,
) -> (LogLevel, LevelSource, Option<String>) {
    if let Some(level) = cli {
        return (level, LevelSource::CommandLine, None);
    }
    match env.map(|v| v.to_string_lossy()) {
        Some(value) if !value.is_empty() => match value.parse() {
            Ok(level) => (level, LevelSource::Environment, None),
            Err(message) => (
                LogLevel::default(),
                LevelSource::Default,
                Some(format!("VIED_LOG: {message}")),
            ),
        },
        _ => (LogLevel::default(), LevelSource::Default, None),
    }
}

fn filter(level: LogLevel) -> LevelFilter {
    match level {
        LogLevel::Error => LevelFilter::ERROR,
        LogLevel::Warn => LevelFilter::WARN,
        LogLevel::Info => LevelFilter::INFO,
        LogLevel::Debug => LevelFilter::DEBUG,
        LogLevel::Trace => LevelFilter::TRACE,
    }
}

/// The most recent log lines, shared with the panic hook.
#[derive(Debug, Clone, Default)]
pub struct RecentLines {
    lines: Arc<Mutex<VecDeque<String>>>,
}

impl RecentLines {
    fn push(&self, line: String) {
        let mut lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        if lines.len() == RECENT_LINES {
            lines.pop_front();
        }
        lines.push_back(line);
    }

    /// Returns a copy of the lines without waiting: `None` if another thread holds the lock,
    /// as can happen in a panic hook.
    #[must_use]
    pub fn try_snapshot(&self) -> Option<Vec<String>> {
        match self.lines.try_lock() {
            Ok(lines) => Some(lines.iter().cloned().collect()),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                Some(poisoned.into_inner().iter().cloned().collect())
            }
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }
}

struct RecentLinesLayer {
    recent: RecentLines,
}

#[derive(Default)]
struct LineVisitor(String);

impl Visit for LineVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0.push_str(value);
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }
}

impl<S: Subscriber> Layer<S> for RecentLinesLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = LineVisitor::default();
        event.record(&mut visitor);
        let meta = event.metadata();
        self.recent
            .push(format!("{} {}: {}", meta.level(), meta.target(), visitor.0));
    }
}

/// The installed logger. Dropping it flushes the log file.
#[derive(Debug)]
pub struct Logging {
    reload: reload::Handle<LevelFilter, Registry>,
    recent: RecentLines,
    _guard: WorkerGuard,
}

impl Logging {
    /// Changes the log level.
    pub fn set_level(&self, level: LogLevel) {
        if let Err(error) = self.reload.modify(|f| *f = filter(level)) {
            tracing::warn!(%error, "could not change the log level");
        }
    }

    /// Returns the recent log lines, for crash reports.
    #[must_use]
    pub fn recent(&self) -> RecentLines {
        self.recent.clone()
    }
}

/// Opens a file for appending with mode 0600 (new files only; an existing file keeps its
/// mode, so it is also set explicitly).
async fn open_private(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::PermissionsExt;
    let file = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .await?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
        .await?;
    Ok(file.into_std().await)
}

/// Rotates `vied.log` to `vied.log.1` (and so on) if it has grown too large.
async fn rotate(dir: &Path) {
    let current = dir.join("vied.log");
    let Ok(meta) = tokio::fs::metadata(&current).await else {
        return;
    };
    if meta.len() < ROTATE_BYTES {
        return;
    }
    for n in (1..KEEP_FILES).rev() {
        let from = dir.join(format!("vied.log.{n}"));
        let to = dir.join(format!("vied.log.{}", n + 1));
        let _ = tokio::fs::rename(&from, &to).await;
    }
    let _ = tokio::fs::rename(&current, dir.join("vied.log.1")).await;
}

/// Installs the global logger, writing to `dir/vied.log` at `level`.
///
/// # Errors
///
/// Returns [`LoggingError`] if the log file cannot be opened or a logger is already installed.
pub async fn init(dir: &Path, level: LogLevel) -> Result<Logging, LoggingError> {
    rotate(dir).await;
    let path = dir.join("vied.log");
    let file = open_private(&path)
        .await
        .map_err(|source| LoggingError::Open { path, source })?;
    let (writer, guard) = tracing_appender::non_blocking(file);
    let (filter_layer, reload) = reload::Layer::new(filter(level));
    let recent = RecentLines::default();
    tracing_subscriber::registry()
        .with(filter_layer)
        .with(fmt::layer().with_writer(writer).with_ansi(false))
        .with(RecentLinesLayer {
            recent: recent.clone(),
        })
        .try_init()
        .map_err(|_| LoggingError::AlreadyInitialized)?;
    Ok(Logging {
        reload,
        recent,
        _guard: guard,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_beats_environment_beats_default() {
        let env = Some(OsStr::new("debug"));
        assert_eq!(initial_level(Some(LogLevel::Error), env).0, LogLevel::Error);
        assert_eq!(initial_level(None, env).0, LogLevel::Debug);
        assert_eq!(initial_level(None, env).1, LevelSource::Environment);
        assert_eq!(initial_level(None, None).0, LogLevel::Warn);
        let (level, source, warning) = initial_level(None, Some(OsStr::new("noisy")));
        assert_eq!((level, source), (LogLevel::Warn, LevelSource::Default));
        assert!(warning.is_some_and(|w| w.starts_with("VIED_LOG: unknown log level")));
    }

    #[test]
    fn recent_lines_keep_the_latest() {
        let recent = RecentLines::default();
        for i in 0..(RECENT_LINES + 5) {
            recent.push(i.to_string());
        }
        let lines = recent.try_snapshot().unwrap_or_default();
        assert_eq!(lines.len(), RECENT_LINES);
        assert_eq!(lines.first().map(String::as_str), Some("5"));
    }

    #[tokio::test]
    async fn log_files_are_private_and_rotate() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir()?;
        let log = tmp.path().join("vied.log");
        std::fs::write(&log, vec![b'x'; usize::try_from(ROTATE_BYTES)?])?;
        rotate(tmp.path()).await;
        assert!(tmp.path().join("vied.log.1").exists());
        let _file = open_private(&log).await?;
        assert_eq!(std::fs::metadata(&log)?.permissions().mode() & 0o777, 0o600);
        Ok(())
    }
}
