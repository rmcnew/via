//! The editor: all editor state, and the core's single entry point (design §4.3).
//!
//! [`Editor::handle`] takes one [`Event`], updates the state, and returns the [`Effect`]s for
//! the event loop to carry out. Nothing else mutates editor state.

use std::sync::Arc;
use std::time::Duration;

use contracts::ensures;
use slotmap::SlotMap;

use crate::core::buffer::{Buffer, BufferId, LineEnding, LoadState};
use crate::core::clock::Clock;
use crate::core::edit::{Count, Mode, Motion, NormalCommand, NormalParser, ParseStep, Scroll};
use crate::core::event::{
    Effect, Event, ExitStatus, LoadFailure, LoadFailureKind, LoadedFile, ServiceMessage,
    ShutdownReason, TerminalEvent,
};
use crate::core::ex::{self, ExAction, ExError};
use crate::core::keymap::{Key, KeyInput};
use crate::core::layout::Window;
use crate::core::location::Location;
use crate::core::options::{OptionContext, OptionId, OptionStore, OptionValue};
use crate::core::text::{
    CellContent, DisplayCol, LineIdx, Position, Text, byte_col_at, cell_at, display_col_of,
    first_non_blank, is_grapheme_boundary, wrapped_rows,
};

/// The longest command line, in bytes. Longer input is ignored, so that a stuck key or a
/// huge paste cannot grow it without limit.
pub const MAX_COMMAND_LINE: usize = 64 * 1024;

/// What kind of message is shown in the command-line area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKind {
    /// Information.
    Info,
    /// An error (Vim's `ErrorMsg`).
    Error,
}

/// A message for the command-line area.
///
/// The text may come from outside the program (file names, error causes); the UI shows it
/// only through its sanitizer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    text: String,
    kind: MessageKind,
    at: Duration,
}

impl Message {
    /// Returns the text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns the kind.
    #[must_use]
    pub fn kind(&self) -> MessageKind {
        self.kind
    }

    /// Returns when the message was shown, by the editor's clock.
    #[must_use]
    pub fn at(&self) -> Duration {
        self.at
    }
}

/// Settings fixed when the editor starts.
#[derive(Debug, Clone)]
pub struct EditorConfig {
    /// Global option values, after configuration.
    pub options: OptionStore,
    /// The key `<Leader>` stands for.
    pub leader: KeyInput,
    /// Whether test-only hooks such as `:DebugPanic` may run.
    pub test_hooks: bool,
    /// Terminal width in cells.
    pub width: u16,
    /// Terminal height in rows.
    pub height: u16,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            options: OptionStore::default(),
            leader: KeyInput::char('\\'),
            test_hooks: false,
            width: 80,
            height: 24,
        }
    }
}

/// All editor state.
#[derive(Debug)]
pub struct Editor {
    buffers: SlotMap<BufferId, Buffer>,
    window: Window,
    mode: Mode,
    parser: NormalParser,
    command_line: String,
    message: Option<Message>,
    options: OptionStore,
    leader: KeyInput,
    test_hooks: bool,
    clock: Arc<dyn Clock>,
    screen_width: u16,
    screen_height: u16,
    redraw: bool,
    exit: Option<ExitStatus>,
    /// An error is shown and no key has been pressed since; information does not replace it,
    /// so that errors (such as configuration errors at startup) are seen, as in Vim.
    error_unseen: bool,
}

impl Editor {
    /// Creates an editor showing an empty scratch buffer.
    #[must_use]
    #[ensures(ret.cursor_is_valid(), "the cursor lies on a character of its buffer")]
    pub fn new(config: EditorConfig, clock: Arc<dyn Clock>) -> Self {
        let mut buffers = SlotMap::with_key();
        let scratch = buffers.insert_with_key(|id| Buffer::new(id, None));
        let mut editor = Self {
            buffers,
            window: Window::new(scratch, 1, 1),
            mode: Mode::Normal,
            parser: NormalParser::default(),
            command_line: String::new(),
            message: None,
            options: config.options,
            leader: config.leader,
            test_hooks: config.test_hooks,
            clock,
            screen_width: config.width,
            screen_height: config.height,
            redraw: true,
            exit: None,
            error_unseen: false,
        };
        editor.layout();
        editor
    }

    /// Opens files: one buffer each, the window showing the first. Returns the effect that
    /// reads the first file. As in Vim (`:help argument-list`), the other files are read when
    /// their buffers are first shown, so opening many files never floods the file service.
    ///
    /// # Panics
    ///
    /// In debug and test builds, panics if opening leaves the cursor off a character of its
    /// buffer, or asks to read more than one file (contract violations).
    #[ensures(self.cursor_is_valid(), "the cursor lies on a character of its buffer")]
    #[ensures(ret.len() <= 1, "only the file the window shows is read")]
    pub fn open(&mut self, locations: Vec<Location>) -> Vec<Effect> {
        let mut first = None;
        for location in locations {
            let id = self
                .buffers
                .insert_with_key(|id| Buffer::new(id, Some(location)));
            first.get_or_insert(id);
        }
        let Some(first) = first else {
            return Vec::new();
        };
        let previous = self.window.buffer();
        self.window.set_buffer(first);
        if self
            .buffers
            .get(previous)
            .is_some_and(|b| b.location().is_none())
        {
            self.buffers.remove(previous);
        }
        self.redraw = true;
        self.start_load(first).into_iter().collect()
    }

    /// Marks a buffer's file as being read and returns the effect that reads it, if the buffer
    /// has a file that has not been read.
    fn start_load(&mut self, buffer: BufferId) -> Option<Effect> {
        let buf = self.buffers.get_mut(buffer)?;
        if buf.load_state() != LoadState::NotLoaded {
            return None;
        }
        let location = buf.location()?.clone();
        buf.set_load_state(LoadState::Loading {
            bytes: 0,
            total: None,
        });
        Some(Effect::LoadFile { buffer, location })
    }

    /// Shows messages, such as configuration errors found at startup.
    ///
    /// The first message is shown with a count of the others; all go to the log.
    pub fn report_errors(&mut self, errors: &[String]) {
        match errors {
            [] => {}
            [only] => self.set_message(MessageKind::Error, only.clone()),
            [first, rest @ ..] => self.set_message(
                MessageKind::Error,
                format!("{first} (and {} more; see the log)", rest.len()),
            ),
        }
    }

    /// Handles one event and returns the effects to carry out.
    ///
    /// # Panics
    ///
    /// In debug and test builds, panics if handling leaves the cursor off a character of its
    /// buffer (contract violation).
    #[ensures(self.cursor_is_valid(), "the cursor lies on a character of its buffer")]
    pub fn handle(&mut self, event: Event) -> Vec<Effect> {
        if self.exit.is_some() {
            return Vec::new();
        }
        match event {
            Event::Terminal(TerminalEvent::Key(key)) => self.handle_key(key),
            Event::Terminal(TerminalEvent::Paste(text)) => {
                self.handle_paste(&text);
                Vec::new()
            }
            Event::Terminal(TerminalEvent::Resize { width, height }) => {
                self.screen_width = width;
                self.screen_height = height;
                self.layout();
                Vec::new()
            }
            Event::Terminal(TerminalEvent::FocusGained | TerminalEvent::FocusLost)
            | Event::Timer(_) => Vec::new(),
            Event::Service(message) => {
                self.handle_service(message);
                Vec::new()
            }
            Event::Shutdown(reason) => {
                let status = match reason {
                    ShutdownReason::Terminate | ShutdownReason::Hangup => ExitStatus::FAILURE,
                };
                self.exit = Some(status);
                vec![Effect::Exit(status)]
            }
        }
    }

    /// Returns `true` if the cursor lies at the start of a grapheme cluster of its buffer, as
    /// Normal mode requires (never inside a cluster, and never past the end of a non-empty
    /// line).
    #[must_use]
    pub fn cursor_is_valid(&self) -> bool {
        let Some(buffer) = self.buffers.get(self.window.buffer()) else {
            return false;
        };
        let text = buffer.text();
        let pos = self.window.cursor();
        if !text.is_valid_position(pos) {
            return false;
        }
        let Some(line) = text.line(pos.line) else {
            return false;
        };
        let len = line.len_bytes();
        len == 0 || (pos.col.get() < len && is_grapheme_boundary(line, pos.col.get()))
    }

    /// Returns and clears the flag that says the screen needs redrawing.
    pub fn take_redraw(&mut self) -> bool {
        std::mem::take(&mut self.redraw)
    }

    /// Returns the exit status, once the editor has decided to exit.
    #[must_use]
    pub fn exit_status(&self) -> Option<ExitStatus> {
        self.exit
    }

    /// Returns the window.
    #[must_use]
    pub fn window(&self) -> &Window {
        &self.window
    }

    /// Returns a buffer.
    #[must_use]
    pub fn buffer(&self, id: BufferId) -> Option<&Buffer> {
        self.buffers.get(id)
    }

    /// Returns the buffer shown in the window.
    #[must_use]
    pub fn current_buffer(&self) -> Option<&Buffer> {
        self.buffers.get(self.window.buffer())
    }

    /// Iterates over all buffers.
    pub fn buffers(&self) -> impl Iterator<Item = &Buffer> {
        self.buffers.values()
    }

    /// Returns the mode.
    #[must_use]
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Returns the text typed on the command line.
    #[must_use]
    pub fn command_line(&self) -> &str {
        &self.command_line
    }

    /// Returns the message to show, if any.
    #[must_use]
    pub fn message(&self) -> Option<&Message> {
        self.message.as_ref()
    }

    /// Returns the keys of a partly typed command, for `showcmd`.
    #[must_use]
    pub fn pending_keys(&self) -> &str {
        self.parser.pending_keys()
    }

    /// Returns the global option values.
    #[must_use]
    pub fn options(&self) -> &OptionStore {
        &self.options
    }

    /// Returns the local option values that apply in the window.
    #[must_use]
    pub fn option_context(&self) -> OptionContext<'_> {
        OptionContext {
            window: Some(self.window.options()),
            buffer: self.current_buffer().map(Buffer::options),
        }
    }

    /// Returns `true` if test-only hooks such as `:DebugPanic` may run.
    #[must_use]
    pub fn test_hooks_enabled(&self) -> bool {
        self.test_hooks
    }

    /// Returns the key `<Leader>` stands for.
    #[must_use]
    pub fn leader(&self) -> KeyInput {
        self.leader
    }

    /// Returns the terminal size as (columns, rows).
    #[must_use]
    pub fn screen_size(&self) -> (u16, u16) {
        (self.screen_width, self.screen_height)
    }

    /// Returns `true` if the window has a status line (`laststatus`).
    #[must_use]
    pub fn has_status_line(&self) -> bool {
        self.options
            .number(OptionId::LastStatus, OptionContext::default())
            == 2
    }

    fn set_message(&mut self, kind: MessageKind, text: String) {
        if kind == MessageKind::Info && self.error_unseen {
            return;
        }
        self.error_unseen = kind == MessageKind::Error;
        self.message = Some(Message {
            text,
            kind,
            at: self.clock.now(),
        });
        self.redraw = true;
    }

    fn error(&mut self, error: &ExError) {
        self.set_message(MessageKind::Error, error.to_string());
    }

    fn layout(&mut self) {
        let status_rows = usize::from(self.has_status_line());
        let height = usize::from(self.screen_height).saturating_sub(1 + status_rows);
        self.window.resize(usize::from(self.screen_width), height);
        self.scroll_to_cursor();
        self.redraw = true;
    }

    fn handle_key(&mut self, key: KeyInput) -> Vec<Effect> {
        self.redraw = true;
        self.error_unseen = false;
        match self.mode {
            Mode::Normal => match self.parser.feed(key) {
                ParseStep::Complete(command) => self.run_normal(command),
                ParseStep::Pending | ParseStep::Invalid | ParseStep::Cancelled => Vec::new(),
            },
            Mode::CommandLine => self.command_line_key(key),
        }
    }

    /// Pastes the first line of `text` into the command line. A paste that would make the
    /// command line longer than [`MAX_COMMAND_LINE`] is refused whole, so that a cut-off
    /// command is never run.
    fn handle_paste(&mut self, text: &str) {
        if self.mode == Mode::CommandLine {
            let first_line = text.split(['\n', '\r']).next().unwrap_or("");
            if self.command_line.len().saturating_add(first_line.len()) > MAX_COMMAND_LINE {
                return;
            }
            self.command_line.push_str(first_line);
            self.redraw = true;
        }
    }

    fn command_line_key(&mut self, key: KeyInput) -> Vec<Effect> {
        let ctrl_c = key == KeyInput::ctrl('c');
        match key.code() {
            Key::Esc if key.modifiers().is_empty() => self.leave_command_line(),
            _ if ctrl_c => self.leave_command_line(),
            Key::Enter => {
                let line = std::mem::take(&mut self.command_line);
                self.mode = Mode::Normal;
                return self.run_ex(&line);
            }
            Key::Backspace => {
                if self.command_line.pop().is_none() {
                    self.leave_command_line();
                }
            }
            _ if key == KeyInput::ctrl('u') => self.command_line.clear(),
            // Alt and Super combinations have no meaning here (M0 has no mappings) and type
            // nothing, rather than inserting the plain character. A character that would make
            // the command line too long is not typed either.
            Key::Char(c)
                if !key.modifiers().ctrl
                    && !key.modifiers().alt
                    && !key.modifiers().super_key
                    && self.command_line.len().saturating_add(c.len_utf8()) <= MAX_COMMAND_LINE =>
            {
                self.command_line.push(c);
            }
            _ => {}
        }
        Vec::new()
    }

    fn leave_command_line(&mut self) {
        self.command_line.clear();
        self.mode = Mode::Normal;
    }

    fn run_ex(&mut self, line: &str) -> Vec<Effect> {
        match ex::run(line) {
            Ok(ExAction::Nothing) => Vec::new(),
            Ok(ExAction::Quit { force: _ } | ExAction::QuitAll { force: _ }) => {
                // There is one window and nothing can be modified yet (M1 adds E37 and E162).
                self.exit = Some(ExitStatus::SUCCESS);
                vec![Effect::Exit(ExitStatus::SUCCESS)]
            }
            Ok(ExAction::DebugPanic) => {
                #[cfg(feature = "test-util")]
                if self.test_hooks {
                    // A deliberate crash for the forced-panic test (plan M0.8).
                    panic!("DebugPanic: crash requested by a test");
                }
                self.error(&ExError::NotACommand {
                    line: line.trim_start_matches(':').trim().to_string(),
                });
                Vec::new()
            }
            Err(error) => {
                self.error(&error);
                Vec::new()
            }
        }
    }

    fn run_normal(&mut self, command: NormalCommand) -> Vec<Effect> {
        match command {
            NormalCommand::Motion { motion, count } => self.motion(motion, count),
            NormalCommand::Scroll { scroll, count } => self.scroll(scroll, count),
            NormalCommand::EnterMode { mode } => {
                self.mode = mode;
                self.command_line.clear();
            }
        }
        Vec::new()
    }

    fn handle_service(&mut self, message: ServiceMessage) {
        match message {
            ServiceMessage::LoadProgress {
                buffer,
                bytes,
                total,
            } => {
                let Some(buf) = self.buffers.get_mut(buffer) else {
                    return;
                };
                buf.set_load_state(LoadState::Loading { bytes, total });
                if buffer == self.window.buffer() {
                    let progress = match total {
                        Some(total) if total > 0 => {
                            format!("{}%", bytes.saturating_mul(100) / total)
                        }
                        _ => format!("{bytes} bytes"),
                    };
                    let text = format!("\"{}\" loading... {progress}", buf.display_name());
                    self.set_message(MessageKind::Info, text);
                }
            }
            ServiceMessage::FileLoaded { buffer, result } => match result {
                Ok(file) => self.file_loaded(buffer, file),
                Err(failure) => self.load_failed(buffer, &failure),
            },
            ServiceMessage::Busy { service } => {
                self.set_message(
                    MessageKind::Error,
                    format!("vied: the {service} is busy; try again"),
                );
            }
        }
    }

    fn file_loaded(&mut self, buffer: BufferId, file: LoadedFile) {
        let Some(buf) = self.buffers.get_mut(buffer) else {
            return;
        };
        let metadata = file.metadata;
        // Vim counts the lines read: an empty file has none.
        let lines = if file.bytes == 0 {
            0
        } else {
            file.text.len_lines()
        };
        buf.set_loaded(file.text, metadata);
        let fileformat = metadata.line_ending.to_string();
        let local = buf.options_mut();
        let _ = local.set(OptionId::FileFormat, OptionValue::String(fileformat));
        let _ = local.set(OptionId::EndOfLine, OptionValue::Bool(metadata.end_of_line));
        let _ = local.set(OptionId::ReadOnly, OptionValue::Bool(metadata.read_only));
        let _ = local.set(
            OptionId::FileEncoding,
            OptionValue::String(metadata.encoding.to_string()),
        );

        let mut flags = Vec::new();
        if metadata.read_only {
            flags.push("[readonly]".to_string());
        }
        if metadata.encoding != crate::core::buffer::Encoding::Utf8 {
            flags.push(format!("[{}]", metadata.encoding));
        }
        if metadata.line_ending == LineEnding::Dos {
            flags.push("[dos]".to_string());
        }
        if !metadata.end_of_line && file.bytes > 0 {
            flags.push("[noeol]".to_string());
        }
        let mut text = format!("\"{}\"", buf.display_name());
        for flag in flags {
            text.push(' ');
            text.push_str(&flag);
        }
        text.push_str(&format!(" {lines}L, {}B", file.bytes));

        if buffer == self.window.buffer() {
            self.window.set_buffer(buffer);
            self.move_to_line(LineIdx::ZERO, true);
            self.set_message(MessageKind::Info, text);
        }
        self.redraw = true;
    }

    fn load_failed(&mut self, buffer: BufferId, failure: &LoadFailure) {
        let Some(buf) = self.buffers.get_mut(buffer) else {
            return;
        };
        let name = buf.display_name();
        let (state, kind, text) = match failure.kind {
            LoadFailureKind::NotFound => (
                LoadState::New,
                MessageKind::Info,
                format!("\"{name}\" [New]"),
            ),
            LoadFailureKind::PermissionDenied => (
                LoadState::Failed,
                MessageKind::Error,
                format!("\"{name}\" [Permission Denied]"),
            ),
            LoadFailureKind::IsDirectory => (
                LoadState::Failed,
                MessageKind::Error,
                format!("\"{name}\" is a directory"),
            ),
            LoadFailureKind::KeptChanging => (
                LoadState::Failed,
                MessageKind::Error,
                format!("vied: could not read \"{name}\": it kept changing while being read"),
            ),
            LoadFailureKind::TooLarge => (
                LoadState::Failed,
                MessageKind::Error,
                format!("vied: could not read \"{name}\": {}", failure.detail),
            ),
            // Nothing was read, so the buffer can be read again later.
            LoadFailureKind::Busy => (
                LoadState::NotLoaded,
                MessageKind::Error,
                format!("vied: \"{name}\" was not read: {}", failure.detail),
            ),
            LoadFailureKind::Other => (
                LoadState::Failed,
                MessageKind::Error,
                format!("vied: could not read \"{name}\": {}", failure.detail),
            ),
        };
        buf.set_load_state(state);
        if buffer == self.window.buffer() {
            self.set_message(kind, text);
        }
    }

    // ---------------------------------------------------------------------------------------
    // Cursor movement and scrolling (`:help motion.txt`, `:help scrolling`).
    // ---------------------------------------------------------------------------------------

    fn geometry(&self) -> Option<Geometry<'_>> {
        let buffer = self.current_buffer()?;
        let context = self.option_context();
        let tabstop = usize::try_from(self.options.number(OptionId::TabStop, context)).unwrap_or(8);
        let wrap = self.options.flag(OptionId::Wrap, context);
        let scrolloff =
            usize::try_from(self.options.number(OptionId::ScrollOff, context)).unwrap_or(0);
        let sidescrolloff =
            usize::try_from(self.options.number(OptionId::SideScrollOff, context)).unwrap_or(0);
        let height = self.window.height();
        let width = self.window.width();
        Some(Geometry {
            text: buffer.text(),
            tabstop,
            wrap,
            width,
            height,
            scrolloff: scrolloff.min(height.saturating_sub(1) / 2),
            sidescrolloff: sidescrolloff.min(width.saturating_sub(1) / 2),
        })
    }

    fn startofline(&self) -> bool {
        self.options
            .flag(OptionId::StartOfLine, OptionContext::default())
    }

    fn motion(&mut self, motion: Motion, count: Option<Count>) {
        let Some(last) = self.current_buffer().map(|b| b.text().last_line().get()) else {
            return;
        };
        let line = self.window.cursor().line.get();
        let n = count.map_or(1, Count::get);
        let target = match motion {
            Motion::Down if line >= last => return,
            Motion::Down => line.saturating_add(n).min(last),
            Motion::Up if line == 0 => return,
            Motion::Up => line.saturating_sub(n),
            Motion::FirstLine => count.map_or(0, |c| c.get() - 1).min(last),
            Motion::LastLine => count.map_or(last, |c| c.get() - 1).min(last),
        };
        let to_first_non_blank =
            matches!(motion, Motion::FirstLine | Motion::LastLine) && self.startofline();
        self.move_to_line(LineIdx::new(target), to_first_non_blank);
    }

    /// Moves the cursor to `line` and scrolls to keep it visible.
    fn move_to_line(&mut self, line: LineIdx, to_first_non_blank: bool) {
        self.put_cursor_on_line(line, to_first_non_blank);
        self.scroll_to_cursor();
    }

    /// Puts the cursor on `line`, either on its first non-blank (which also sets `curswant`)
    /// or at the column that covers `curswant`.
    fn put_cursor_on_line(&mut self, line: LineIdx, to_first_non_blank: bool) {
        let Some(geometry) = self.geometry() else {
            return;
        };
        let Some(slice) = geometry.text.line(line) else {
            return;
        };
        if to_first_non_blank {
            let col = first_non_blank(slice);
            let want = display_col_of(slice, col, geometry.tabstop);
            self.window.set_cursor(Position::new(line, col), want);
        } else {
            let col = byte_col_at(slice, self.window.curswant(), geometry.tabstop);
            self.window
                .set_cursor_keep_curswant(Position::new(line, col));
        }
    }

    fn scroll(&mut self, scroll: Scroll, count: Option<Count>) {
        if matches!(scroll, Scroll::HalfPageDown | Scroll::HalfPageUp)
            && let Some(count) = count
        {
            // A count given to CTRL-D or CTRL-U sets 'scroll' (`:help CTRL-D`).
            let value = OptionValue::Number(i64::try_from(count.get()).unwrap_or(i64::MAX));
            let _ = self.window.options_mut().set(OptionId::Scroll, value);
        }
        let half_page = self.half_page();
        let sol = self.startofline();
        let Some(geometry) = self.geometry() else {
            return;
        };
        let last = geometry.last();
        let top = self.window.top_line().get();
        let line = self.window.cursor().line.get();
        let n = count.map_or(1, Count::get);
        // Each command computes the new top line and where the cursor would go; the cursor is
        // then kept within the window and its 'scrolloff' margins, as Vim's cursor_correct()
        // does, so scrolling moves the cursor rather than the window moving back.
        let (new_top, target, to_first_non_blank) = match scroll {
            Scroll::LinesDown => (top.saturating_add(n).min(last), line, false),
            Scroll::LinesUp => (top.saturating_sub(n), line, false),
            Scroll::HalfPageDown => {
                if line >= last {
                    return;
                }
                let max_top = geometry.max_full_top().max(top);
                let new_top = top.saturating_add(half_page).min(max_top);
                (new_top, line.saturating_add(half_page).min(last), sol)
            }
            Scroll::HalfPageUp => {
                if line == 0 {
                    return;
                }
                (
                    top.saturating_sub(half_page),
                    line.saturating_sub(half_page),
                    sol,
                )
            }
            Scroll::PageDown => {
                if top >= last {
                    return;
                }
                let mut new_top = top;
                for _ in 0..n {
                    if new_top >= last {
                        break;
                    }
                    // Two lines of context: the second-to-last line shown becomes the top.
                    let bottom = geometry.bottom_line(new_top);
                    new_top = bottom.saturating_sub(1).max(new_top + 1).min(last);
                }
                (new_top, line, sol)
            }
            Scroll::PageUp => {
                if top == 0 {
                    return;
                }
                let mut new_top = top;
                for _ in 0..n {
                    if new_top == 0 {
                        break;
                    }
                    // The line below the old top becomes the bottom line.
                    new_top = geometry
                        .top_for_bottom((new_top + 1).min(last))
                        .min(new_top - 1);
                }
                (new_top, line, sol)
            }
        };
        let target = geometry.clamp_cursor(new_top, target);
        self.window.set_top_line(LineIdx::new(new_top));
        self.put_cursor_on_line(LineIdx::new(target), to_first_non_blank);
        self.scroll_to_cursor();
    }

    fn half_page(&self) -> usize {
        let scroll = self.options.number(OptionId::Scroll, self.option_context());
        match usize::try_from(scroll) {
            Ok(0) | Err(_) => (self.window.height() / 2).max(1),
            Ok(n) => n,
        }
    }

    /// Adjusts the scroll position so that the cursor is visible, with `scrolloff` lines of
    /// context above and below and `sidescrolloff` columns beside it.
    fn scroll_to_cursor(&mut self) {
        let Some(geometry) = self.geometry() else {
            return;
        };
        let cursor = self.window.cursor();
        let line = cursor.line.get();
        let so = geometry.scrolloff;
        let last = geometry.last();
        let mut top = self.window.top_line().get().min(last);
        if line < top + so {
            top = line.saturating_sub(so);
        }
        // Every line takes at least one row, so a top line more than a window's height above
        // the cursor can never work; starting there bounds the work below to one window.
        top = top.max((line + 1).saturating_sub(geometry.height));
        // The cursor line and `scrolloff` lines below it must fit, counting wrapped rows.
        let need = (line + so).min(last);
        let mut rows: usize = (top..=need).map(|l| geometry.line_rows(l)).sum();
        while top < line && rows > geometry.height {
            rows -= geometry.line_rows(top);
            top += 1;
        }
        let left = geometry.left_col_for(cursor, self.window.left_col());
        self.window.set_top_line(LineIdx::new(top));
        self.window.set_left_col(left);
    }
}

/// The measurements that scrolling needs, for the window's buffer and options.
#[derive(Debug, Clone, Copy)]
struct Geometry<'a> {
    text: &'a Text,
    tabstop: usize,
    wrap: bool,
    width: usize,
    height: usize,
    scrolloff: usize,
    sidescrolloff: usize,
}

impl Geometry<'_> {
    fn last(&self) -> usize {
        self.text.last_line().get()
    }

    /// Screen rows that `line` occupies, counting at most one more than the window height:
    /// every caller only compares row counts with the height, and the cap keeps a very long
    /// line from being laid out in full on every keystroke.
    fn line_rows(&self, line: usize) -> usize {
        if !self.wrap {
            return 1;
        }
        let max_rows = self.height.saturating_add(1);
        self.text.line(LineIdx::new(line)).map_or(1, |slice| {
            wrapped_rows(slice, self.tabstop, self.width, max_rows)
        })
    }

    /// The last line that fits entirely when `top` is the first line shown (at least `top`).
    fn bottom_line(&self, top: usize) -> usize {
        let mut rows = 0;
        let mut line = top;
        loop {
            rows += self.line_rows(line);
            if rows > self.height && line > top {
                return line - 1;
            }
            if line >= self.last() {
                return line;
            }
            line += 1;
        }
    }

    /// The top line for which `bottom` is the last line shown.
    fn top_for_bottom(&self, bottom: usize) -> usize {
        let mut rows = 0;
        let mut line = bottom;
        loop {
            rows += self.line_rows(line);
            if rows > self.height {
                return (line + 1).min(bottom);
            }
            if line == 0 {
                return 0;
            }
            line -= 1;
        }
    }

    /// The greatest top line that still fills the window: the last line at the bottom.
    fn max_full_top(&self) -> usize {
        self.top_for_bottom(self.last())
    }

    /// Keeps a cursor line within the window that starts at `top`, with 'scrolloff' margins
    /// where the buffer has lines to fill them.
    fn clamp_cursor(&self, top: usize, line: usize) -> usize {
        let above = if top == 0 {
            0
        } else {
            (top + self.scrolloff).min(self.last())
        };
        let below = self.cursor_limit_below(top).max(above);
        line.max(above).min(below)
    }

    /// The lowest line the cursor may be on when `top` is the first line shown.
    fn cursor_limit_below(&self, top: usize) -> usize {
        let bottom = self.bottom_line(top);
        if bottom >= self.last() {
            bottom
        } else {
            bottom.saturating_sub(self.scrolloff).max(top)
        }
    }

    /// The first display column to show so that the cursor is visible when lines do not
    /// wrap. With `sidescroll=0`, as by default, a cursor that leaves the view is put in the
    /// middle of the window, as in Vim.
    ///
    /// The whole cell under the cursor must be visible, so that a wide character or a tab is
    /// never cut by the right edge with the cursor on it. In Normal mode the cursor sits on the
    /// last column of a tab, so a tab wider than the window keeps that column visible.
    fn left_col_for(&self, cursor: Position, left: DisplayCol) -> DisplayCol {
        if self.wrap {
            return DisplayCol::ZERO;
        }
        let Some(slice) = self.text.line(cursor.line) else {
            return DisplayCol::ZERO;
        };
        let width = self.width.max(1);
        let (start, cell_width, is_tab) = match cell_at(slice, cursor.col, self.tabstop) {
            Some(cell) => (cell.col.get(), cell.width, cell.content == CellContent::Tab),
            None => (
                display_col_of(slice, cursor.col, self.tabstop).get(),
                1,
                false,
            ),
        };
        let end = start.saturating_add(cell_width);
        let cursor_col = if is_tab { end.saturating_sub(1) } else { start };
        let siso = self.sidescrolloff;
        let left = left.get();
        if start >= left.saturating_add(siso) && end.saturating_add(siso) <= left + width {
            return DisplayCol::new(left);
        }
        let centered = cursor_col.saturating_sub(width / 2);
        let left = if cell_width <= width {
            // Shift just enough that the whole cell fits.
            centered.max(end.saturating_sub(width)).min(start)
        } else {
            centered
                .min(cursor_col)
                .max((cursor_col + 1).saturating_sub(width))
        };
        DisplayCol::new(left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::buffer::{Encoding, FileMetadata};
    use crate::core::clock::ManualClock;
    use crate::core::keymap::{NotationContext, parse_keys};
    use crate::core::location::EnvPath;
    use crate::core::text::ByteCol;

    fn editor_with(text: &str, width: u16, height: u16) -> (Editor, BufferId) {
        let config = EditorConfig {
            width,
            height,
            ..EditorConfig::default()
        };
        let mut editor = Editor::new(config, Arc::new(ManualClock::default()));
        let path = EnvPath::new("/test/file.txt").expect("absolute path");
        let effects = editor.open(vec![Location::local(path)]);
        let Some(Effect::LoadFile { buffer, .. }) = effects.first().cloned() else {
            panic!("opening a file asks to load it");
        };
        let file = LoadedFile {
            text: Text::from(text),
            metadata: FileMetadata {
                end_of_line: true,
                ..FileMetadata::default()
            },
            bytes: u64::try_from(text.len()).unwrap_or(0),
        };
        let _ = editor.handle(Event::Service(ServiceMessage::FileLoaded {
            buffer,
            result: Ok(file),
        }));
        (editor, buffer)
    }

    fn keys(editor: &mut Editor, notation: &str) -> Vec<Effect> {
        parse_keys(notation, NotationContext::default())
            .expect("valid notation")
            .into_iter()
            .flat_map(|key| editor.handle(Event::Terminal(TerminalEvent::Key(key))))
            .collect()
    }

    fn numbered_lines(n: usize) -> String {
        (1..=n)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn cursor(editor: &Editor) -> (usize, usize) {
        let pos = editor.window().cursor();
        (pos.line.get(), pos.col.get())
    }

    #[test]
    fn j_and_k_keep_the_desired_column() {
        let (mut editor, _) = editor_with("abcdef\nab\nabcdef", 80, 24);
        editor.window.set_cursor(
            Position::new(LineIdx::ZERO, ByteCol::new(4)),
            DisplayCol::new(4),
        );
        let _ = keys(&mut editor, "j");
        assert_eq!(cursor(&editor), (1, 1));
        let _ = keys(&mut editor, "j");
        assert_eq!(cursor(&editor), (2, 4));
        let _ = keys(&mut editor, "2k");
        assert_eq!(cursor(&editor), (0, 4));
    }

    #[test]
    fn j_stops_at_the_last_line_and_fails_there() {
        let (mut editor, _) = editor_with("a\nb\nc", 80, 24);
        let _ = keys(&mut editor, "99j");
        assert_eq!(cursor(&editor), (2, 0));
        let _ = keys(&mut editor, "j");
        assert_eq!(cursor(&editor), (2, 0));
    }

    #[test]
    fn gg_and_g_go_to_lines_and_first_non_blanks() {
        let (mut editor, _) = editor_with("a\n  b\n\tc", 80, 24);
        let _ = keys(&mut editor, "G");
        assert_eq!(cursor(&editor), (2, 1));
        let _ = keys(&mut editor, "2gg");
        assert_eq!(cursor(&editor), (1, 2));
        let _ = keys(&mut editor, "gg");
        assert_eq!(cursor(&editor), (0, 0));
        let _ = keys(&mut editor, "9G");
        assert_eq!(cursor(&editor), (2, 1));
    }

    #[test]
    fn scrolloff_keeps_context_below_the_cursor() {
        // 24 rows: 22 text rows, a status line, and the command line.
        let (mut editor, _) = editor_with(&numbered_lines(100), 80, 24);
        assert_eq!(editor.window().height(), 22);
        let _ = keys(&mut editor, "20j");
        assert_eq!(editor.window().top_line().get(), 4); // lines 4..=25 shown, 5 below line 20
        let _ = keys(&mut editor, "G");
        assert_eq!(editor.window().top_line().get(), 78);
        let _ = keys(&mut editor, "gg");
        assert_eq!(editor.window().top_line().get(), 0);
    }

    #[test]
    fn ctrl_e_and_ctrl_y_scroll_and_drag_the_cursor() {
        let (mut editor, _) = editor_with(&numbered_lines(100), 80, 24);
        let _ = keys(&mut editor, "10<C-e>");
        assert_eq!(editor.window().top_line().get(), 10);
        assert_eq!(cursor(&editor).0, 15);
        let _ = keys(&mut editor, "<C-y>");
        assert_eq!(editor.window().top_line().get(), 9);
        let _ = keys(&mut editor, "9<C-y>");
        assert_eq!(editor.window().top_line().get(), 0);
        assert_eq!(cursor(&editor).0, 15);
        let _ = keys(&mut editor, "50<C-y>");
        assert_eq!(editor.window().top_line().get(), 0);
    }

    #[test]
    fn ctrl_d_and_ctrl_u_move_by_half_a_window() {
        let (mut editor, _) = editor_with(&numbered_lines(100), 80, 24);
        // Half of 22 rows is 11; the cursor then keeps 'scrolloff' (5) lines below the top.
        let _ = keys(&mut editor, "<C-d>");
        assert_eq!(
            (editor.window().top_line().get(), cursor(&editor).0),
            (11, 16)
        );
        let _ = keys(&mut editor, "<C-u>");
        assert_eq!(
            (editor.window().top_line().get(), cursor(&editor).0),
            (0, 5)
        );
        let _ = keys(&mut editor, "4<C-d>");
        assert_eq!(
            (editor.window().top_line().get(), cursor(&editor).0),
            (4, 9)
        );
        let _ = keys(&mut editor, "<C-d>"); // the count stuck in 'scroll'
        assert_eq!(
            (editor.window().top_line().get(), cursor(&editor).0),
            (8, 13)
        );
    }

    #[test]
    fn ctrl_f_and_ctrl_b_page_with_two_lines_of_overlap() {
        let (mut editor, _) = editor_with(&numbered_lines(100), 80, 24);
        let _ = keys(&mut editor, "<C-f>");
        assert_eq!(editor.window().top_line().get(), 20);
        assert_eq!(cursor(&editor).0, 25);
        let _ = keys(&mut editor, "<C-b>");
        assert_eq!(editor.window().top_line().get(), 0);
        let _ = keys(&mut editor, "<C-b>"); // at the top: fails, nothing moves
        assert_eq!(editor.window().top_line().get(), 0);
    }

    #[test]
    fn wrapped_lines_count_their_rows() {
        let long = "x".repeat(250);
        let text = format!("{long}\n{}", numbered_lines(30));
        // 10 columns: the first line takes 25 rows of a 10-row window.
        let (mut editor, _) = editor_with(&text, 10, 12);
        let _ = keys(&mut editor, "j");
        assert_eq!(editor.window().top_line().get(), 1);
    }

    #[test]
    fn quit_commands_exit() {
        for command in [":q<CR>", ":quit!<CR>", ":qa<CR>", ":qall!<CR>"] {
            let (mut editor, _) = editor_with("x", 80, 24);
            let effects = keys(&mut editor, command);
            assert_eq!(effects, [Effect::Exit(ExitStatus::SUCCESS)], "{command}");
        }
    }

    #[test]
    fn unknown_commands_report_e492() {
        let (mut editor, _) = editor_with("x", 80, 24);
        let _ = keys(&mut editor, ":frob<CR>");
        let message = editor.message().expect("an error is shown");
        assert_eq!(message.kind(), MessageKind::Error);
        assert_eq!(message.text(), "E492: Not an editor command: frob");
        assert_eq!(editor.mode(), Mode::Normal);
    }

    #[test]
    fn debug_panic_is_not_a_command_without_test_hooks() {
        let (mut editor, _) = editor_with("x", 80, 24);
        let _ = keys(&mut editor, ":DebugPanic<CR>");
        assert!(
            editor
                .message()
                .is_some_and(|m| m.kind() == MessageKind::Error)
        );
    }

    #[test]
    fn command_line_editing_and_cancelling() {
        let (mut editor, _) = editor_with("x", 80, 24);
        let _ = keys(&mut editor, ":qx<BS>");
        assert_eq!(editor.command_line(), "q");
        let _ = keys(&mut editor, "<BS><BS>");
        assert_eq!(editor.mode(), Mode::Normal);
        let _ = keys(&mut editor, ":abc<Esc>");
        assert_eq!((editor.mode(), editor.command_line()), (Mode::Normal, ""));
    }

    #[test]
    fn alt_keys_type_nothing_on_the_command_line() {
        // Finding M0-1.6: <M-x> inserted a plain `x`.
        let (mut editor, _) = editor_with("x", 80, 24);
        let _ = keys(&mut editor, ":q<M-x><A-y><D-z>a");
        assert_eq!(editor.command_line(), "qa");
    }

    #[test]
    fn the_command_line_length_is_bounded() {
        let (mut editor, _) = editor_with("x", 80, 24);
        let _ = keys(&mut editor, ":");
        let paste = |editor: &mut Editor, text: &str| {
            let _ = editor.handle(Event::Terminal(TerminalEvent::Paste(text.to_string())));
        };
        paste(&mut editor, &"a".repeat(MAX_COMMAND_LINE - 1));
        assert_eq!(editor.command_line().len(), MAX_COMMAND_LINE - 1);
        // A paste that does not fit is refused whole, not cut.
        paste(&mut editor, "bc");
        assert_eq!(editor.command_line().len(), MAX_COMMAND_LINE - 1);
        // A character that does not fit is not typed.
        let _ = keys(&mut editor, "界");
        assert_eq!(editor.command_line().len(), MAX_COMMAND_LINE - 1);
        let _ = keys(&mut editor, "b");
        assert_eq!(editor.command_line().len(), MAX_COMMAND_LINE);
        let _ = keys(&mut editor, "c");
        assert_eq!(editor.command_line().len(), MAX_COMMAND_LINE);
        assert!(editor.command_line().ends_with("ab"));
    }

    #[test]
    fn load_messages_follow_vim() {
        let (editor, _) = editor_with("a\nb", 80, 24);
        assert_eq!(
            editor.message().map(Message::text),
            Some("\"/test/file.txt\" 2L, 3B")
        );

        let mut editor = Editor::new(EditorConfig::default(), Arc::new(ManualClock::default()));
        let path = EnvPath::new("/x/new.txt").expect("absolute path");
        let effects = editor.open(vec![Location::local(path)]);
        let Some(Effect::LoadFile { buffer, .. }) = effects.first().cloned() else {
            panic!("load effect");
        };
        let _ = editor.handle(Event::Service(ServiceMessage::FileLoaded {
            buffer,
            result: Err(LoadFailure {
                kind: LoadFailureKind::NotFound,
                detail: String::new(),
            }),
        }));
        assert_eq!(
            editor.message().map(Message::text),
            Some("\"/x/new.txt\" [New]")
        );
        assert_eq!(
            editor.current_buffer().map(Buffer::load_state),
            Some(LoadState::New)
        );
    }

    #[test]
    fn dos_and_latin1_files_are_flagged() {
        let mut editor = Editor::new(EditorConfig::default(), Arc::new(ManualClock::default()));
        let path = EnvPath::new("/x/f").expect("absolute path");
        let effects = editor.open(vec![Location::local(path)]);
        let Some(Effect::LoadFile { buffer, .. }) = effects.first().cloned() else {
            panic!("load effect");
        };
        let metadata = FileMetadata {
            encoding: Encoding::Latin1,
            line_ending: LineEnding::Dos,
            end_of_line: false,
            read_only: true,
        };
        let _ = editor.handle(Event::Service(ServiceMessage::FileLoaded {
            buffer,
            result: Ok(LoadedFile {
                text: Text::from("a"),
                metadata,
                bytes: 1,
            }),
        }));
        assert_eq!(
            editor.message().map(Message::text),
            Some("\"/x/f\" [readonly] [latin1] [dos] [noeol] 1L, 1B")
        );
        let ff = editor
            .options()
            .get(OptionId::FileFormat, editor.option_context());
        assert_eq!(ff, OptionValue::String("dos".into()));
    }

    #[test]
    fn errors_stay_until_a_key_is_pressed() {
        let mut editor = Editor::new(EditorConfig::default(), Arc::new(ManualClock::default()));
        editor.report_errors(&["first".to_string(), "second".to_string()]);
        let path = EnvPath::new("/x/f").expect("absolute path");
        let effects = editor.open(vec![Location::local(path)]);
        let Some(Effect::LoadFile { buffer, .. }) = effects.first().cloned() else {
            panic!("load effect");
        };
        let file = LoadedFile {
            text: Text::from("a"),
            metadata: FileMetadata::default(),
            bytes: 1,
        };
        let _ = editor.handle(Event::Service(ServiceMessage::FileLoaded {
            buffer,
            result: Ok(file),
        }));
        assert_eq!(
            editor.message().map(Message::text),
            Some("first (and 1 more; see the log)")
        );
        let _ = keys(&mut editor, "j");
        let _ = keys(&mut editor, ":frob<CR>");
        assert!(
            editor
                .message()
                .is_some_and(|m| m.text().starts_with("E492"))
        );
    }

    #[test]
    fn shutdown_exits_with_failure() {
        let (mut editor, _) = editor_with("x", 80, 24);
        let effects = editor.handle(Event::Shutdown(ShutdownReason::Hangup));
        assert_eq!(effects, [Effect::Exit(ExitStatus::FAILURE)]);
        assert!(
            editor
                .handle(Event::Terminal(TerminalEvent::FocusGained))
                .is_empty()
        );
    }

    #[test]
    fn only_the_shown_file_is_read_at_startup() {
        // Finding M0-1.2: more files than the file queue holds used to leave buffers waiting
        // in Loading forever. As in Vim, only the file the window shows is read.
        let mut editor = Editor::new(EditorConfig::default(), Arc::new(ManualClock::default()));
        let locations: Vec<Location> = (0..200)
            .map(|i| Location::local(EnvPath::new(format!("/f{i}")).expect("absolute path")))
            .collect();
        let effects = editor.open(locations);
        let shown = editor.window().buffer();
        assert!(
            matches!(effects.as_slice(), [Effect::LoadFile { buffer, .. }] if *buffer == shown),
            "{effects:?}"
        );
        assert_eq!(editor.buffers.len(), 200);
        for (id, buffer) in &editor.buffers {
            let expected = if id == shown {
                LoadState::Loading {
                    bytes: 0,
                    total: None,
                }
            } else {
                LoadState::NotLoaded
            };
            assert_eq!(buffer.load_state(), expected);
        }
        assert!(editor.open(Vec::new()).is_empty());
    }

    #[test]
    fn a_busy_file_service_leaves_the_buffer_unread_with_an_error() {
        let mut editor = Editor::new(EditorConfig::default(), Arc::new(ManualClock::default()));
        let path = EnvPath::new("/x/f").expect("absolute path");
        let effects = editor.open(vec![Location::local(path)]);
        let Some(Effect::LoadFile { buffer, .. }) = effects.first().cloned() else {
            panic!("load effect");
        };
        let _ = editor.handle(Event::Service(ServiceMessage::FileLoaded {
            buffer,
            result: Err(LoadFailure {
                kind: LoadFailureKind::Busy,
                detail: "the file service is busy".into(),
            }),
        }));
        assert_eq!(
            editor.current_buffer().map(Buffer::load_state),
            Some(LoadState::NotLoaded)
        );
        let message = editor.message().expect("an error is shown");
        assert_eq!(message.kind(), MessageKind::Error);
        assert_eq!(
            message.text(),
            "vied: \"/x/f\" was not read: the file service is busy"
        );
        // The buffer can be read again: starting a load asks for it once more.
        assert!(editor.start_load(buffer).is_some());
    }

    #[test]
    fn files_over_the_size_limit_fail_with_a_message() {
        let mut editor = Editor::new(EditorConfig::default(), Arc::new(ManualClock::default()));
        let path = EnvPath::new("/x/big").expect("absolute path");
        let effects = editor.open(vec![Location::local(path)]);
        let Some(Effect::LoadFile { buffer, .. }) = effects.first().cloned() else {
            panic!("load effect");
        };
        let _ = editor.handle(Event::Service(ServiceMessage::FileLoaded {
            buffer,
            result: Err(LoadFailure {
                kind: LoadFailureKind::TooLarge,
                detail: "it is larger than the limit".into(),
            }),
        }));
        assert_eq!(
            editor.current_buffer().map(Buffer::load_state),
            Some(LoadState::Failed)
        );
        assert_eq!(
            editor.message().map(Message::text),
            Some("vied: could not read \"/x/big\": it is larger than the limit")
        );
    }

    fn nowrap(editor: &mut Editor) {
        let _ = editor
            .options
            .set_global(OptionId::Wrap, OptionValue::Bool(false));
    }

    #[test]
    fn nowrap_scrolls_a_wide_character_under_the_cursor_into_view() {
        // Finding M0-1.5: the cursor on a wide character cut by the right edge disappeared.
        let (mut editor, _) = editor_with("a\n         界x", 10, 5);
        nowrap(&mut editor);
        let _ = keys(&mut editor, "G");
        assert_eq!(cursor(&editor), (1, 9));
        let left = editor.window().left_col().get();
        // 界 takes display columns 9 and 10; both are inside the window.
        assert!(left <= 9 && 11 <= left + 10, "left column {left}");
    }

    #[test]
    fn nowrap_scrolls_a_tab_under_the_cursor_into_view() {
        // The cursor sits on the last column of a tab; a tab cut by the right edge hid it.
        let (mut editor, _) = editor_with("a\n        \t", 10, 5);
        nowrap(&mut editor);
        let _ = keys(&mut editor, "G");
        assert_eq!(cursor(&editor), (1, 8));
        let left = editor.window().left_col().get();
        // The tab takes display columns 8 to 15.
        assert!(left <= 8 && 16 <= left + 10, "left column {left}");
    }

    #[test]
    fn nowrap_keeps_the_cursor_column_of_a_tab_wider_than_the_window() {
        let (mut editor, _) = editor_with("a\nxxxxxxxx\t\nz", 4, 5);
        nowrap(&mut editor);
        let _ = editor
            .options
            .set_global(OptionId::TabStop, OptionValue::Number(16));
        editor.window.set_cursor(
            Position::new(LineIdx::ZERO, ByteCol::ZERO),
            DisplayCol::new(9),
        );
        let _ = keys(&mut editor, "j");
        assert_eq!(cursor(&editor), (1, 8));
        let left = editor.window().left_col().get();
        // The tab takes display columns 8 to 15; the cursor is on column 15.
        assert!(left <= 15 && 15 < left + 4, "left column {left}");
    }

    #[test]
    fn the_cursor_is_never_inside_a_grapheme_cluster() {
        let (mut editor, _) = editor_with("e\u{301}x\nab", 80, 24);
        assert!(editor.cursor_is_valid());
        editor.window.set_cursor(
            Position::new(LineIdx::ZERO, ByteCol::new(1)),
            DisplayCol::ZERO,
        );
        assert!(
            !editor.cursor_is_valid(),
            "byte 1 is inside the cluster e + U+0301"
        );
        editor.window.set_cursor(
            Position::new(LineIdx::ZERO, ByteCol::new(3)),
            DisplayCol::new(1),
        );
        assert!(editor.cursor_is_valid());
    }

    #[test]
    fn tiny_terminals_keep_a_one_row_window() {
        let (mut editor, _) = editor_with(&numbered_lines(10), 80, 24);
        let _ = editor.handle(Event::Terminal(TerminalEvent::Resize {
            width: 1,
            height: 1,
        }));
        assert_eq!((editor.window().width(), editor.window().height()), (1, 1));
        let _ = keys(&mut editor, "G<C-b><C-f><C-u><C-d>");
        assert!(editor.cursor_is_valid());
    }
}
