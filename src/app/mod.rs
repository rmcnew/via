//! The application: startup, the event loop, effect dispatch, and shutdown (design §4.3, §4.6).

pub mod args;
pub mod clock;
pub mod crash;
pub mod dispatch;
pub mod event_loop;
pub mod logging;
pub mod paths;
pub mod registry;

use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub use args::Args;

use self::dispatch::Dispatcher;
use self::event_loop::LoopChannels;
use self::logging::LevelSource;
use self::paths::{EnvLookup, PathsError, ProcessEnv};
use self::registry::EnvRegistry;
use crate::config::{self, Config};
use crate::core::editor::{Editor, EditorConfig};
use crate::core::event::{ExitStatus, ShutdownReason};
use crate::core::location::{EnvPath, Location, PathError};
use crate::env::{EnvHandle, LocalEnv};
use crate::files::{self, FileRequest};
use crate::ui;

/// Capacity of the queue of file requests.
const FILE_QUEUE: usize = 64;
/// Capacity of the channel that services report on.
const SERVICE_QUEUE: usize = 256;
/// Capacity of the terminal input channel.
const INPUT_QUEUE: usize = 1024;
/// How long shutdown waits for a background task.
const TASK_SHUTDOWN: Duration = Duration::from_secs(1);

/// An error that stops vied from starting.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// The directories could not be found or created.
    #[error(transparent)]
    Paths(#[from] PathsError),
    /// Logging could not be set up.
    #[error(transparent)]
    Logging(#[from] logging::LoggingError),
    /// The terminal could not be set up.
    #[error("could not set up the terminal: {0}")]
    Terminal(#[source] io::Error),
    /// The current directory is unknown, so relative file names cannot be resolved.
    #[error("could not find the current directory: {0}")]
    CurrentDir(#[source] io::Error),
    /// A file name given on the command line is not a valid path.
    #[error(transparent)]
    Path(#[from] PathError),
}

/// Removes `.` components and resolves `..` lexically, as Vim does for file names.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn file_locations(files: &[PathBuf]) -> Result<Vec<Location>, AppError> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let cwd = std::env::current_dir().map_err(AppError::CurrentDir)?;
    files
        .iter()
        .map(|file| {
            let absolute = normalize(&cwd.join(file));
            Ok(Location::local(EnvPath::from_local(&absolute)?))
        })
        .collect()
}

fn spawn_signals(
    tx: mpsc::Sender<ShutdownReason>,
    interrupt: Arc<AtomicBool>,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    use tokio::signal::unix::{SignalKind, signal};
    tokio::spawn(async move {
        let (Ok(mut term), Ok(mut hup), Ok(mut int)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::hangup()),
            signal(SignalKind::interrupt()),
        ) else {
            tracing::warn!("could not install signal handlers");
            return;
        };
        loop {
            let reason = tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                Some(()) = term.recv() => ShutdownReason::Terminate,
                Some(()) = hup.recv() => ShutdownReason::Hangup,
                Some(()) = int.recv() => {
                    // In raw mode CTRL-C is a key; an external SIGINT interrupts like it.
                    interrupt.store(true, Ordering::SeqCst);
                    continue;
                }
            };
            if tx.send(reason).await.is_err() {
                break;
            }
        }
    })
}

async fn stop_task(name: &str, handle: JoinHandle<()>) {
    match tokio::time::timeout(TASK_SHUTDOWN, handle).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(task = name, %error, "task ended abnormally"),
        Err(_) => tracing::warn!(task = name, "task did not stop in time"),
    }
}

/// Runs vied: the binary's whole job after parsing arguments.
///
/// The terminal is restored on every path out of this function, and by the panic hooks if it
/// panics.
///
/// # Errors
///
/// Returns an error if vied cannot start: its directories, logging, or the terminal cannot be
/// set up, or a file name is invalid.
pub async fn run(args: Args) -> Result<ExitCode, crate::Error> {
    let env = ProcessEnv;
    let dirs = paths::resolve(&env).map_err(AppError::from)?;
    paths::ensure_private_dir(&dirs.log_dir())
        .await
        .map_err(AppError::from)?;
    let (level, source, level_warning) =
        logging::initial_level(args.log_level, env.var_os("VIED_LOG").as_deref());
    let logging = logging::init(&dirs.log_dir(), level)
        .await
        .map_err(AppError::from)?;
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "vied starting");
    crash::install(dirs.crash_dir(), logging.recent());

    let registry = EnvRegistry::new(EnvHandle::new(Arc::new(LocalEnv::new())));
    let (config, config_errors) = if args.clean {
        (Config::default(), Vec::new())
    } else {
        match EnvPath::from_local(&dirs.config_file()) {
            Ok(path) => config::load(registry.local(), &path).await,
            Err(error) => (
                Config::default(),
                vec![config::ConfigError::Read {
                    file: dirs.config_file().display().to_string(),
                    message: error.to_string(),
                }],
            ),
        }
    };
    if source == LevelSource::Default
        && let Some(level) = config.log_level
    {
        logging.set_level(level);
    }
    let mut startup_errors: Vec<String> = Vec::new();
    for error in &config_errors {
        tracing::warn!(%error, "configuration error");
        startup_errors.push(error.to_string());
    }
    if let Some(warning) = level_warning {
        tracing::warn!("{warning}");
        startup_errors.push(warning);
    }
    let locations = file_locations(&args.files)?;
    let test_hooks = cfg!(feature = "test-util")
        && env
            .var_os("VIED_TEST_HOOKS")
            .is_some_and(|value| value == "1");

    let mut terminal = match ui::terminal::enter() {
        Ok(terminal) => terminal,
        Err(error) => {
            let _ = ui::terminal::leave();
            return Err(AppError::Terminal(error).into());
        }
    };
    let size = terminal
        .size()
        .unwrap_or(ratatui::layout::Size::new(80, 24));
    let editor_config = EditorConfig {
        options: config.options,
        leader: config.leader,
        test_hooks,
        width: size.width,
        height: size.height,
    };
    let status = run_editor(
        &mut terminal,
        editor_config,
        locations,
        &startup_errors,
        registry,
    )
    .await;
    if let Err(error) = ui::terminal::leave() {
        // After SIGHUP the terminal is gone (EIO, ENOTTY); shutting down continues regardless.
        tracing::debug!(%error, "could not restore the terminal");
    }
    tracing::info!(status = status.0, "vied exiting");
    drop(logging);
    Ok(ExitCode::from(status.0))
}

async fn run_editor(
    terminal: &mut ratatui::DefaultTerminal,
    config: EditorConfig,
    locations: Vec<Location>,
    startup_errors: &[String],
    registry: EnvRegistry,
) -> ExitStatus {
    let cancel = CancellationToken::new();
    let interrupt = Arc::new(AtomicBool::new(false));
    let (input_tx, input_rx) = mpsc::channel(INPUT_QUEUE);
    let (service_tx, service_rx) = mpsc::channel(SERVICE_QUEUE);
    let (signal_tx, signal_rx) = mpsc::channel(4);
    let (file_tx, file_rx) = mpsc::channel::<FileRequest>(FILE_QUEUE);

    let mut editor = Editor::new(config, Arc::new(clock::SystemClock::new()));
    editor.report_errors(startup_errors);
    let startup = editor.open(locations);

    let file_service = tokio::spawn(files::run_service(
        file_rx,
        service_tx,
        Arc::new(registry),
        cancel.child_token(),
    ));
    let input = ui::terminal::InputTask::spawn(input_tx, Arc::clone(&interrupt));
    let signals = spawn_signals(signal_tx, interrupt, cancel.child_token());

    let mut dispatcher = Dispatcher::new(file_tx);
    let channels = LoopChannels {
        input: input_rx,
        services: service_rx,
        signals: signal_rx,
    };
    let status = event_loop::run(&mut editor, terminal, &mut dispatcher, channels, startup).await;

    cancel.cancel();
    input.stop().await;
    stop_task("file service", file_service).await;
    stop_task("signals", signals).await;
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_normalized_lexically() {
        assert_eq!(normalize(Path::new("/a/./b/../c")), PathBuf::from("/a/c"));
        assert_eq!(normalize(Path::new("/../x")), PathBuf::from("/x"));
    }
}
