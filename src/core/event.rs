//! What reaches the core, and what the core asks for (design §4.3).
//!
//! The core is a function from events to effects: the event loop feeds it [`Event`]s and
//! dispatches the [`Effect`]s it returns. It never waits for a service.

use std::fmt;
use std::time::Duration;

use crate::core::buffer::{BufferId, FileMetadata, Fingerprint, Revision, SaveFormat};
use crate::core::keymap::KeyInput;
use crate::core::location::Location;
use crate::core::text::{Text, Transaction};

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

/// What a write may replace (`:help :w`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overwrite {
    /// Whatever the file holds (`:w!`).
    Always,
    /// The file as last read or written, or no file if there was none; a file changed by
    /// someone else fails the write (`:w`).
    IfUnchanged(Option<Fingerprint>),
    /// Nothing: the file must not exist (`:w {file}` naming another file).
    Never,
}

/// A request to write a buffer's text to a file.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteRequest {
    /// The buffer.
    pub buffer: BufferId,
    /// The file.
    pub location: Location,
    /// The text, an O(1) copy.
    pub text: Text,
    /// The revision of the text.
    pub revision: Revision,
    /// How the text becomes bytes.
    pub format: SaveFormat,
    /// What the write may replace.
    pub overwrite: Overwrite,
    /// The file is on the persistence skip list, so a backup made for an in-place write goes
    /// to the runtime directory (G26).
    pub skip_listed: bool,
}

/// A file that was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WrittenFile {
    /// The file as written.
    pub fingerprint: Fingerprint,
    /// The number of bytes written.
    pub bytes: u64,
    /// Whether the file did not exist before.
    pub created: bool,
    /// Whether the user may not write the file any more.
    pub read_only: bool,
}

/// Why a file could not be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteFailure {
    /// The file changed since it was read or written.
    Changed,
    /// The file was created by someone else after editing started.
    Created,
    /// The file exists, and the write named another file (E13).
    Exists,
    /// A character cannot be represented in the file's encoding (E513).
    Unencodable {
        /// Its line, counted from 1.
        line: usize,
    },
    /// The user may not write the file or create it (E212).
    PermissionDenied {
        /// The cause.
        detail: String,
    },
    /// The file system is full (E514).
    StorageFull {
        /// The cause.
        detail: String,
    },
    /// The file service could not take the request.
    Busy,
    /// Anything else.
    Other {
        /// The cause.
        detail: String,
    },
}

/// A change to a buffer's file made by someone else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalChange {
    /// The contents changed.
    Changed(Fingerprint),
    /// The file is gone.
    Deleted,
    /// The modification time changed but the contents did not; the fingerprint is updated.
    Touched(Fingerprint),
}

/// A long-running part of the editor that the core sends work to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceName {
    /// The file service.
    Files,
    /// The clipboard service.
    Clipboard,
}

impl fmt::Display for ServiceName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ServiceName::Files => "file service",
            ServiceName::Clipboard => "clipboard service",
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
    /// A file was written, or could not be, in reply to [`Effect::WriteFile`].
    FileWritten {
        /// The buffer written.
        buffer: BufferId,
        /// The revision of the text that was written.
        revision: Revision,
        /// Where it was written.
        location: Location,
        /// What happened.
        result: Result<WrittenFile, WriteFailure>,
    },
    /// A check found that a buffer's file changed on disk (`:help timestamp`).
    FileChanged {
        /// The buffer.
        buffer: BufferId,
        /// What changed.
        change: ExternalChange,
    },
    /// Something happened to a watched file; the editor checks it.
    FileTouched {
        /// The buffer.
        buffer: BufferId,
    },
    /// The system clipboard's text, in reply to [`Effect::ReadClipboard`]; `None` if it
    /// could not be read.
    ClipboardText {
        /// The selection that was read.
        selection: ClipboardSelection,
        /// The number of the read, from [`Effect::ReadClipboard`].
        request: u64,
        /// The text.
        text: Option<ClipboardText>,
    },
    /// The system clipboard could not be set; the text is returned so that it can be sent
    /// through the terminal instead.
    ClipboardWriteFailed {
        /// The selection.
        selection: ClipboardSelection,
        /// The text.
        text: ClipboardText,
    },
    /// The answer to [`Effect::FindRecovery`].
    RecoveryFound {
        /// The buffer.
        buffer: BufferId,
        /// The user asked for recovery (`:recover`, `vied -r`).
        explicit: bool,
        /// What was found; `None` if there is no recovery data.
        found: Option<Box<FoundRecovery>>,
    },
    /// Whether a file is on the persistence skip list (D38, G26), checked against the path as
    /// given and its canonical form. Sent before the result of reading or writing it.
    FileClassified {
        /// The buffer.
        buffer: BufferId,
        /// The file read or written.
        location: Location,
        /// The file is on the skip list.
        skip_listed: bool,
    },
    /// Whether a buffer's edits are protected by recovery data (design §5.7). A problem is
    /// reported when a journal write fails, and `None` once writes succeed again.
    RecoveryStatus {
        /// The buffer.
        buffer: BufferId,
        /// Why the edits are not protected.
        problem: Option<String>,
    },
}

/// One transaction in a buffer's edit journal (design §5.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalRecord {
    /// Its sequence number: 1 for the first transaction applied to the buffer, then one more
    /// for each.
    pub seq: u64,
    /// The edits.
    pub transaction: Transaction,
}

/// The transactions applied to a buffer while handling one event, for its crash-recovery
/// journal.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalBatch {
    /// The buffer.
    pub buffer: BufferId,
    /// Its file.
    pub location: Location,
    /// The file as it was read, so that recovery can tell whether it changed since.
    pub fingerprint: Option<Fingerprint>,
    /// The transactions, in order.
    pub records: Vec<JournalRecord>,
    /// The text after them: an O(1) clone, for snapshots.
    pub text: Text,
    /// The sequence number of the last record.
    pub seq: u64,
    /// Earlier records were lost (a full queue): the journal starts again from `text`.
    pub resync: bool,
    /// The file is on the persistence skip list, so its recovery data stays in the runtime
    /// directory (D38).
    pub skip_listed: bool,
}

/// Recovery data found for a file (design §5.7).
#[derive(Debug, Clone, PartialEq)]
pub struct FoundRecovery {
    /// The process that made it.
    pub pid: u32,
    /// The host it ran on.
    pub host: String,
    /// Another vied instance holds the data's lock: it is editing the file now.
    pub in_use: bool,
    /// The text recovered from the snapshot and the journal; `None` while in use or when the
    /// snapshot is damaged.
    pub text: Option<Text>,
    /// The file as it was read when the data was made.
    pub fingerprint: Option<Fingerprint>,
    /// What the replay lost after a damaged record; `None` when it was complete.
    pub lost: Option<LostEdits>,
    /// Why the data cannot be used, such as a damaged snapshot.
    pub problem: Option<String>,
}

/// The journal records a replay could not apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LostEdits {
    /// Records from the first damaged one to the end.
    pub records: u64,
    /// Their size in bytes.
    pub bytes: u64,
}

/// A system clipboard selection (`:help quoteplus`, `:help quotestar`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClipboardSelection {
    /// The clipboard (`"+`).
    Clipboard,
    /// The primary selection (`"*`); systems without one use the clipboard.
    Primary,
}

/// Text sent to or received from the system clipboard. Its debug output hides the text,
/// which may be a password or a key.
///
/// # Examples
///
/// ```
/// use vied::core::event::ClipboardText;
///
/// let text = ClipboardText::new("secret");
/// assert_eq!(text.as_str(), "secret");
/// assert!(!format!("{text:?}").contains("secret"));
/// ```
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ClipboardText(String);

impl ClipboardText {
    /// Wraps `text`.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// Returns the text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns the text, consuming the wrapper.
    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

impl fmt::Debug for ClipboardText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClipboardText({} bytes)", self.0.len())
    }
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
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Read a file into a buffer.
    LoadFile {
        /// The buffer to fill.
        buffer: BufferId,
        /// The file.
        location: Location,
        /// Read it byte for byte (`binary`, design D33).
        binary: bool,
    },
    /// Write a buffer to a file; answered by [`ServiceMessage::FileWritten`].
    WriteFile(Box<WriteRequest>),
    /// Compare a buffer's file with its fingerprint; a change is answered by
    /// [`ServiceMessage::FileChanged`], and no change by nothing.
    CheckFile {
        /// The buffer.
        buffer: BufferId,
        /// Its file.
        location: Location,
        /// The file as last read or written.
        expected: Fingerprint,
    },
    /// Watch a buffer's file for changes made by others; activity is reported with
    /// [`ServiceMessage::FileTouched`].
    WatchFile {
        /// The buffer.
        buffer: BufferId,
        /// Its file.
        location: Location,
    },
    /// Stop watching a buffer's file.
    UnwatchFile {
        /// The buffer.
        buffer: BufferId,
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
    /// Put text on the system clipboard.
    SetClipboard {
        /// The selection to set.
        selection: ClipboardSelection,
        /// The text.
        text: ClipboardText,
        /// Send it through the terminal (OSC 52) rather than the clipboard service.
        terminal: bool,
    },
    /// Read the system clipboard; the reply is [`ServiceMessage::ClipboardText`].
    ReadClipboard {
        /// The selection to read.
        selection: ClipboardSelection,
        /// The number of this read, returned with its answer, so that a late answer to an
        /// earlier read is not taken for this one.
        request: u64,
    },
    /// Append transactions to a buffer's crash-recovery journal (design §5.7).
    Journal(Box<JournalBatch>),
    /// Look for recovery data for a buffer's file; the answer is
    /// [`ServiceMessage::RecoveryFound`].
    FindRecovery {
        /// The buffer.
        buffer: BufferId,
        /// Its file.
        location: Location,
        /// The user asked for recovery.
        explicit: bool,
        /// The file is on the persistence skip list.
        skip_listed: bool,
    },
    /// Remove a buffer's recovery data: it was saved, its changes were discarded, or the user
    /// deleted it.
    RemoveRecovery {
        /// The buffer.
        buffer: BufferId,
        /// Also remove data left by another session that was found for the buffer and not yet
        /// replaced (the user chose to delete it).
        found: bool,
    },
    /// Shut down and exit.
    Exit(ExitStatus),
}
