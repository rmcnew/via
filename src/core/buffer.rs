//! Buffers: text with its file metadata (design §5.1).

use std::fmt;

use slotmap::new_key_type;

use crate::core::location::Location;
use crate::core::options::LocalOptions;
use crate::core::text::Text;

new_key_type! {
    /// Identifies a buffer. Keys are generational, so a stale id is detected rather than
    /// silently naming a newer buffer.
    pub struct BufferId;
}

/// A per-buffer counter that increases with every change to the buffer's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Revision(u64);

impl Revision {
    /// Returns the next revision.
    #[must_use]
    pub fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// Returns the raw counter.
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }
}

/// An immutable copy of a buffer's text at a revision; cloning is O(1) (design §4.4).
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    /// The buffer it was taken from.
    pub buffer: BufferId,
    /// The revision it shows.
    pub revision: Revision,
    /// The text.
    pub text: Text,
}

/// What a buffer is used for; controls which commands apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BufferKind {
    /// A buffer backed by a file.
    File,
    /// A buffer with no file (`[No Name]`).
    Scratch,
}

/// A character encoding of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Encoding {
    /// UTF-8.
    #[default]
    Utf8,
    /// ISO-8859-1 (Latin-1), which maps each byte to one character and so reads any file.
    Latin1,
}

impl fmt::Display for Encoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Encoding::Utf8 => "utf-8",
            Encoding::Latin1 => "latin1",
        })
    }
}

/// The line ending of a file (`fileformat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LineEnding {
    /// LF.
    #[default]
    Unix,
    /// CRLF: removed when reading, restored when writing.
    Dos,
}

impl fmt::Display for LineEnding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            LineEnding::Unix => "unix",
            LineEnding::Dos => "dos",
        })
    }
}

/// What was learned about a file when it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FileMetadata {
    /// The encoding it was decoded with.
    pub encoding: Encoding,
    /// Its line ending.
    pub line_ending: LineEnding,
    /// Whether it ended with a line break (`endofline`).
    pub end_of_line: bool,
    /// Whether the user may not write it (shown as `[readonly]`).
    pub read_only: bool,
}

/// How far a buffer's file has been read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadState {
    /// The buffer has no file.
    NoFile,
    /// The file has not been read yet. As in Vim, only the file a window shows is read; the
    /// others are read when they are first shown.
    NotLoaded,
    /// The file is being read.
    Loading {
        /// Bytes read so far.
        bytes: u64,
        /// The file size, if known.
        total: Option<u64>,
    },
    /// The file was read.
    Loaded,
    /// The file does not exist yet.
    New,
    /// The file could not be read.
    Failed,
}

/// In-memory text with its file metadata.
#[derive(Debug, Clone)]
pub struct Buffer {
    id: BufferId,
    text: Text,
    revision: Revision,
    location: Option<Location>,
    kind: BufferKind,
    file: FileMetadata,
    load: LoadState,
    options: LocalOptions,
}

impl Buffer {
    /// Creates an empty buffer.
    #[must_use]
    pub fn new(id: BufferId, location: Option<Location>) -> Self {
        let (kind, load) = match location {
            Some(_) => (BufferKind::File, LoadState::NotLoaded),
            None => (BufferKind::Scratch, LoadState::NoFile),
        };
        Self {
            id,
            text: Text::new(),
            revision: Revision::default(),
            location,
            kind,
            file: FileMetadata::default(),
            load,
            options: LocalOptions::default(),
        }
    }

    /// Returns the buffer's id.
    #[must_use]
    pub fn id(&self) -> BufferId {
        self.id
    }

    /// Returns the text.
    #[must_use]
    pub fn text(&self) -> &Text {
        &self.text
    }

    /// Returns the current revision.
    #[must_use]
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Returns an O(1) snapshot of the text.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            buffer: self.id,
            revision: self.revision,
            text: self.text.clone(),
        }
    }

    /// Returns the file's location, or `None` for a scratch buffer.
    #[must_use]
    pub fn location(&self) -> Option<&Location> {
        self.location.as_ref()
    }

    /// Returns what the buffer is used for.
    #[must_use]
    pub fn kind(&self) -> BufferKind {
        self.kind
    }

    /// Returns what was learned about the file when it was read.
    #[must_use]
    pub fn file(&self) -> &FileMetadata {
        &self.file
    }

    /// Returns how far the file has been read.
    #[must_use]
    pub fn load_state(&self) -> LoadState {
        self.load
    }

    /// Returns the buffer-local option values.
    #[must_use]
    pub fn options(&self) -> &LocalOptions {
        &self.options
    }

    /// Returns the buffer-local option values for changing.
    pub(crate) fn options_mut(&mut self) -> &mut LocalOptions {
        &mut self.options
    }

    /// Returns a name for messages and the status line: the path, or `[No Name]`.
    #[must_use]
    pub fn display_name(&self) -> String {
        self.location
            .as_ref()
            .map_or_else(|| "[No Name]".to_string(), ToString::to_string)
    }

    /// Replaces the text with a file's contents after reading it.
    pub(crate) fn set_loaded(&mut self, text: Text, file: FileMetadata) {
        self.text = text;
        self.file = file;
        self.load = LoadState::Loaded;
        self.revision = self.revision.next();
    }

    /// Records the progress or outcome of reading the file.
    pub(crate) fn set_load_state(&mut self, load: LoadState) {
        self.load = load;
    }
}
