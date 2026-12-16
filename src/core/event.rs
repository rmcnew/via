//! What reaches the core, and what the core asks for (design §4.3).
//!
//! The core is a function from events to effects: the event loop feeds it [`Event`]s and
//! dispatches the [`Effect`]s it returns. It never waits for a service.

use std::fmt;
use std::time::Duration;

use crate::core::buffer::{BufferId, FileMetadata};
use crate::core::keymap::KeyInput;
use crate::core::location::Location;
use crate::core::text::Text;

/// Input from the terminal, already decoded by the UI layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    /// A key press.
    Key(KeyInput),
    /// Bracketed paste: text pasted as one event.
    Paste(String),
    /// The terminal changed size.
    Resize {
        /// Columns.
        width: u16,
        /// Rows.
        height: u16,
    },
    /// The terminal gained focus.
    FocusGained,
    /// The terminal lost focus.
    FocusLost,
}

/// Identifies a timer that the core asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TimerId(pub u64);

/// Why the editor is shutting down from outside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownReason {
    /// SIGTERM.
    Terminate,
    /// SIGHUP: the terminal went away.
    Hangup,
}

/// Why a file could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadFailureKind {
    /// The file does not exist.
    NotFound,
    /// The user may not read it.
    PermissionDenied,
    /// The path is a directory.
    IsDirectory,
    /// The file changed while it was being read, twice in a row.
    KeptChanging,
    /// The file is larger than the configured limit (`[files] max_file_size_mib`).
    TooLarge,
    /// The file service's queue was full, so the file was not read.
    Busy,
    /// Anything else.
    Other,
}

/// A file that could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadFailure {
    /// The kind of failure.
    pub kind: LoadFailureKind,
    /// A description of the cause, for messages.
    pub detail: String,
}

/// A file that was read.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedFile {
    /// Its decoded text.
    pub text: Text,
    /// What was learned while decoding it.
    pub metadata: FileMetadata,
    /// Its size in bytes.
    pub bytes: u64,
}

/// A long-running part of the editor that the core sends work to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceName {
    /// The file service.
    Files,
}

impl fmt::Display for ServiceName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ServiceName::Files => "file service",
        })
    }
}

/// A reply or notification from a service.
#[derive(Debug, Clone, PartialEq)]
pub enum ServiceMessage {
    /// A file is being read.
    LoadProgress {
        /// The buffer the file is read into.
        buffer: BufferId,
        /// Bytes read so far.
        bytes: u64,
        /// The file size, if known.
        total: Option<u64>,
    },
    /// Reading a file finished.
    FileLoaded {
        /// The buffer the file was read into.
        buffer: BufferId,
        /// The text, or why it could not be read.
        result: Result<LoadedFile, LoadFailure>,
    },
    /// A service could not accept a request because its queue was full.
    Busy {
        /// The service.
        service: ServiceName,
    },
}

/// Everything that can wake the core.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Input from the terminal.
    Terminal(TerminalEvent),
    /// A message from a service.
    Service(ServiceMessage),
    /// A timer fired.
    Timer(TimerId),
    /// A termination signal arrived.
    Shutdown(ShutdownReason),
}

/// A process exit status requested by the core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExitStatus(pub u8);

impl ExitStatus {
    /// Success.
    pub const SUCCESS: Self = Self(0);
    /// Failure, as Vim exits after a fatal signal.
    pub const FAILURE: Self = Self(1);
}

/// A request from the core for the outside world to act.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Read a file into a buffer.
    LoadFile {
        /// The buffer to fill.
        buffer: BufferId,
        /// The file.
        location: Location,
    },
    /// Wake the core with [`Event::Timer`] after a delay.
    SetTimer {
        /// The timer's id.
        id: TimerId,
        /// The delay.
        after: Duration,
    },
    /// Stop a timer.
    CancelTimer {
        /// The timer's id.
        id: TimerId,
    },
    /// Shut down and exit.
    Exit(ExitStatus),
}
