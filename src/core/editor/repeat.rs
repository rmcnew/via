//! Dot repeat, macros, and typeahead (`:help .`, `:help q`, `:help @`, design §4.8, §6.6).
//!
//! Keys from macros and repeats are queued as typeahead and run in slices of at most
//! [`TYPEAHEAD_SLICE`](super::TYPEAHEAD_SLICE) by the editor's clock; between slices the
//! editor returns to the event loop, which draws the screen and reads input. The input task's
//! interrupt flag is checked between queued keys, and a failing command discards them.

use std::collections::VecDeque;
use std::time::Duration;

use crate::core::edit::{Action, Count, Mode, NormalCommand, Target};
use crate::core::event::{ClipboardSelection, Effect};
use crate::core::keymap::{Key, KeyInput, NotationContext, format_keys, parse_keys};
use crate::core::registers::{RegisterKind, RegisterName};

use super::insert::RegisterInsert;
use super::visual::VisualSize;
use super::{Editor, TYPEAHEAD_SLICE, TYPEAHEAD_TIMER};

/// The deepest nesting of macros that run macros (Vim's E169 for recursive commands).
pub const MAX_MACRO_DEPTH: u8 = 100;

/// The most keys queued at once; a larger macro fails rather than exhausting memory.
pub const MAX_TYPEAHEAD: usize = 10_000_000;

/// Marks the start and end of a key in key notation inside register text: keys that have no
/// character of their own (`<Up>`, `<F1>`, `<M-x>`). Both are Unicode noncharacters, which
/// never appear in interchanged text.
const KEY_START: char = '\u{FDD0}';
const KEY_END: char = '\u{FDD1}';

/// Something typed while queued keys were waiting.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Typed {
    Key(KeyInput),
    Paste(String),
}

/// What the typeahead gives next.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Next {
    Typed(Typed),
    Stuffed(KeyInput, u8),
}

/// Queued keys: from macros and repeats (with their nesting depth), then typed ones.
#[derive(Debug, Clone, Default)]
pub(super) struct Typeahead {
    stuffed: VecDeque<(KeyInput, u8)>,
    typed: VecDeque<Typed>,
    /// The nesting depth of the key being run.
    depth: u8,
}

impl Typeahead {
    pub(super) fn push_typed(&mut self, key: KeyInput) {
        self.typed.push_back(Typed::Key(key));
    }

    pub(super) fn hold_paste(&mut self, text: String) {
        self.typed.push_back(Typed::Paste(text));
    }

    pub(super) fn has_stuffed(&self) -> bool {
        !self.stuffed.is_empty()
    }

    pub(super) fn clear_stuffed(&mut self) {
        self.stuffed.clear();
    }

    /// Drops every queued key and paste, as an interrupt does in Vim (flush_buffers()).
    pub(super) fn clear(&mut self) {
        self.stuffed.clear();
        self.typed.clear();
    }

    fn is_empty(&self) -> bool {
        self.stuffed.is_empty() && self.typed.is_empty()
    }

    fn next(&mut self) -> Option<Next> {
        if let Some((key, depth)) = self.stuffed.pop_front() {
            return Some(Next::Stuffed(key, depth));
        }
        self.typed.pop_front().map(Next::Typed)
    }

    /// Queues `keys` to run before the other queued keys.
    fn stuff_front(&mut self, keys: &[KeyInput], depth: u8) {
        for key in keys.iter().rev() {
            self.stuffed.push_front((*key, depth));
        }
    }
}

/// A macro being recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Recording {
    register: RegisterName,
    keys: Vec<KeyInput>,
    /// A key was typed in a buffer on the persistence skip list (G26).
    sensitive: bool,
}

impl Recording {
    pub(super) fn register(&self) -> RegisterName {
        self.register
    }
}

/// The last change, for `.`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RedoRecord {
    pub(super) command: NormalCommand,
    /// The keys typed in the Insert session the command started, without the `<Esc>`.
    pub(super) inserted: Vec<KeyInput>,
    /// For a Visual-mode command, the size of the selection.
    pub(super) visual: Option<VisualSize>,
}

impl RedoRecord {
    pub(super) fn new(command: NormalCommand) -> Self {
        Self {
            command,
            inserted: Vec::new(),
            visual: None,
        }
    }
}

/// A command waiting for the clipboard, run once the text has arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Resume {
    Command(NormalCommand),
    InsertRegister(RegisterName, RegisterInsert),
    /// `.`, with its count, once every clipboard selection it reads has been read.
    Repeat(Option<Count>),
}

impl Editor {
    /// Runs queued keys until none are left, a command waits for the clipboard, or the time
    /// slice is used up; then asks the loop to resume later.
    pub(super) fn run_typeahead(&mut self) {
        let start = self.clock.now();
        loop {
            if self.holds_input() || self.exit.is_some() {
                return;
            }
            if self.typeahead.has_stuffed() && self.take_interrupt() {
                self.typeahead.clear_stuffed();
                self.parser.reset();
                self.error("Interrupted");
                continue;
            }
            let Some(next) = self.typeahead.next() else {
                return;
            };
            self.failed = false;
            match next {
                Next::Typed(Typed::Key(key)) => {
                    if !self.typeahead.has_stuffed() {
                        // A `<C-c>` typed now set the flag; it interrupts nothing later.
                        let _ = self.take_interrupt();
                    }
                    self.error_unseen = false;
                    self.typeahead.depth = 0;
                    // Vim's may_sync_undo(): a typed key outside Insert and Command-line
                    // mode ends the undo step, so that a macro or a `.` makes one step and an
                    // Insert session ends at the next typed key.
                    if !self.mode.is_insert() && self.mode != Mode::CommandLine {
                        self.commit_undo();
                    }
                    self.record_macro_key(key);
                    self.process_key(key);
                }
                Next::Typed(Typed::Paste(text)) => self.handle_paste(&text),
                Next::Stuffed(key, depth) => {
                    self.typeahead.depth = depth;
                    self.process_key(key);
                    if self.failed && self.typeahead.has_stuffed() {
                        // A failing command ends the macro (`:help @`).
                        self.typeahead.clear_stuffed();
                        self.parser.reset();
                    }
                }
            }
            self.after_key();
            if !self.typeahead.is_empty()
                && self.clock.now().saturating_sub(start) >= TYPEAHEAD_SLICE
            {
                self.effects.push(Effect::SetTimer {
                    id: TYPEAHEAD_TIMER,
                    after: Duration::ZERO,
                });
                return;
            }
        }
    }

    /// Work done after each key.
    pub(super) fn after_key(&mut self) {
        self.redraw = true;
    }

    pub(super) fn run_resume(&mut self, resume: Resume) {
        match resume {
            Resume::Command(command) => self.run_command(command),
            Resume::InsertRegister(name, how) => self.insert_register(name, how),
            Resume::Repeat(count) => self.repeat_last(count),
        }
    }

    // ---------------------------------------------------------------------------------------
    // Dot repeat.
    // ---------------------------------------------------------------------------------------

    /// The record for `.` of a command about to run.
    pub(super) fn redo_record(&self, command: NormalCommand) -> RedoRecord {
        let visual = match command {
            NormalCommand::Operator {
                target: Target::Selection,
                ..
            }
            | NormalCommand::Action {
                action:
                    Action::VisualInsert
                    | Action::VisualAppend
                    | Action::VisualReplace(_)
                    | Action::VisualJoin { .. }
                    | Action::VisualPut { .. },
                ..
            } => self.visual_size(),
            _ => None,
        };
        RedoRecord {
            command,
            inserted: Vec::new(),
            visual,
        }
    }

    /// The clipboard selections that repeating `record` reads: the register a put uses, and
    /// registers inserted with `<C-r>` (`<C-r><C-r>`, `<C-r><C-o>`, `<C-r><C-p>`).
    fn clipboard_reads(&self, record: &RedoRecord) -> Vec<ClipboardSelection> {
        let mut reads = Vec::new();
        if let NormalCommand::Action {
            action: Action::Put(_) | Action::VisualPut { .. },
            register,
            ..
        } = record.command
            && let Some(selection) = super::clipboard_selection(self.put_register(register))
        {
            reads.push(selection);
        }
        let is_ctrl = |key: &KeyInput, c: char| key.modifiers().ctrl && key.code() == Key::Char(c);
        let mut keys = record.inserted.iter();
        while let Some(key) = keys.next() {
            if !is_ctrl(key, 'r') {
                continue;
            }
            let mut name = keys.next();
            while name.is_some_and(|k| is_ctrl(k, 'r') || is_ctrl(k, 'o') || is_ctrl(k, 'p')) {
                name = keys.next();
            }
            if let Some(selection) = name
                .and_then(|k| k.plain_char())
                .and_then(RegisterName::from_char)
                .and_then(super::clipboard_selection)
                && !reads.contains(&selection)
            {
                reads.push(selection);
            }
        }
        reads
    }

    /// `.` (`:help .`): repeats the last change; a count replaces the original one.
    pub(super) fn repeat_last(&mut self, count: Option<Count>) {
        let Some(mut record) = self.redo.clone() else {
            self.fail();
            return;
        };
        if self.repeating {
            // `.` inside a repeated change would repeat forever.
            self.fail();
            return;
        }
        // The keys of a change are run at once, so the clipboard text they read must be
        // there before they start (gap G5).
        for selection in self.clipboard_reads(&record) {
            if self.wait_for_clipboard(selection, Resume::Repeat(count)) {
                return;
            }
        }
        let mut command = record.command;
        if let Some(count) = count {
            command = with_count(command, count);
            record.command = command;
        }
        // `"1p...` puts "1, "2, "3 (`:help redo-register`).
        if let Some(next) = next_numbered(command) {
            command = next;
            record.command = next;
        }
        self.redo = Some(record.clone());
        self.repeating = true;
        if let Some(size) = record.visual {
            self.select_size(size);
        }
        self.run_command(command);
        if self.mode.is_insert() {
            for key in &record.inserted {
                self.insert_key(*key);
            }
            if self.mode.is_insert() {
                self.leave_insert(true);
            }
        }
        self.repeating = false;
    }

    // ---------------------------------------------------------------------------------------
    // Macros.
    // ---------------------------------------------------------------------------------------

    /// `q{register}`: starts recording typed keys.
    pub(super) fn start_recording(&mut self, register: RegisterName) {
        if !register.is_recordable() {
            self.fail();
            return;
        }
        self.recording = Some(Recording {
            register,
            keys: Vec::new(),
            sensitive: false,
        });
        self.redraw = true;
    }

    /// `q` while recording: stores the keys typed, without the `q` itself.
    pub(super) fn stop_recording(&mut self) {
        let Some(mut recording) = self.recording.take() else {
            return;
        };
        recording.keys.pop();
        let text = encode_keys(&recording.keys);
        self.registers
            .set_recording(recording.register, &text, recording.sensitive);
        self.redraw = true;
    }

    fn record_macro_key(&mut self, key: KeyInput) {
        let sensitive = self.in_skip_listed_buffer();
        if let Some(recording) = self.recording.as_mut() {
            recording.keys.push(key);
            recording.sensitive |= sensitive;
        }
    }

    /// `@{register}` and `@@` (`:help @`): runs a register's text as typed keys.
    pub(super) fn execute_register(&mut self, register: Option<RegisterName>, count: usize) {
        let Some(name) = register.or(self.last_executed) else {
            self.error("E748: No previously used register");
            return;
        };
        let keys = if name == RegisterName::LastCommand {
            // `@:` repeats the last command line.
            let Some(value) = self.registers.get(name) else {
                self.error("E30: No previous command line");
                return;
            };
            let mut keys = vec![KeyInput::char(':')];
            keys.extend(value.text().chars().map(KeyInput::char));
            keys.push(KeyInput::key(Key::Enter));
            keys
        } else {
            let Some(value) = self.registers.get(name) else {
                self.fail();
                return;
            };
            let mut text = String::new();
            let n = value.lines().len();
            for (i, line) in value.lines().iter().enumerate() {
                text.push_str(line);
                if value.kind() == RegisterKind::Linewise || i + 1 < n {
                    text.push('\n');
                }
            }
            decode_keys(&text)
        };
        self.last_executed = Some(name);
        if keys.is_empty() {
            return;
        }
        // A macro that ends by running a macro reuses its depth, so that a recursive macro
        // that runs until a command fails is not cut short.
        let depth = self.typeahead.depth;
        let tail = self
            .typeahead
            .stuffed
            .front()
            .is_none_or(|&(_, d)| d < depth || depth == 0);
        let depth = if tail && depth > 0 {
            depth
        } else {
            depth.saturating_add(1)
        };
        if depth > MAX_MACRO_DEPTH {
            self.typeahead.clear_stuffed();
            self.error("E169: Command too recursive");
            return;
        }
        let total = keys.len().saturating_mul(count);
        if total.saturating_add(self.typeahead.stuffed.len()) > MAX_TYPEAHEAD {
            self.typeahead.clear_stuffed();
            self.error("E223: Recursive mapping");
            return;
        }
        for _ in 0..count {
            self.typeahead.stuff_front(&keys, depth);
        }
    }
}

fn with_count(command: NormalCommand, count: Count) -> NormalCommand {
    let count = Some(count);
    match command {
        NormalCommand::Operator {
            operator,
            register,
            target,
            force,
            ..
        } => NormalCommand::Operator {
            operator,
            register,
            count,
            target,
            force,
        },
        NormalCommand::Action {
            action, register, ..
        } => NormalCommand::Action {
            action,
            count,
            register,
        },
        NormalCommand::Motion { motion, .. } => NormalCommand::Motion { motion, count },
        NormalCommand::Scroll { scroll, .. } => NormalCommand::Scroll { scroll, count },
        NormalCommand::SelectObject { object, .. } => NormalCommand::SelectObject { object, count },
    }
}

/// The same command with the next numbered register, for `"1p` repeated with `.`.
fn next_numbered(command: NormalCommand) -> Option<NormalCommand> {
    match command {
        NormalCommand::Action {
            action: action @ Action::Put(_),
            count,
            register: Some(RegisterName::Numbered(n)),
        } if (1..9).contains(&n) => Some(NormalCommand::Action {
            action,
            count,
            register: Some(RegisterName::Numbered(n + 1)),
        }),
        _ => None,
    }
}

/// Encodes keys as register text, as Vim stores a recorded macro: characters as
/// themselves, control keys as control characters, and other keys in key notation between
/// noncharacter markers.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use vied::core::editor::{decode_keys, encode_keys};
/// use vied::core::keymap::{parse_keys, NotationContext};
///
/// let keys = parse_keys("ihi<Esc><Up><C-a>", NotationContext::default())?;
/// let text = encode_keys(&keys);
/// assert!(text.starts_with("ihi\u{1b}"));
/// assert_eq!(decode_keys(&text), keys);
/// # Ok(())
/// # }
/// ```
#[must_use]
pub fn encode_keys(keys: &[KeyInput]) -> String {
    let mut text = String::new();
    for &key in keys {
        let m = key.modifiers();
        let plain = !m.alt && !m.super_key;
        match key.code() {
            Key::Char(c) if plain && !m.ctrl && c != KEY_START && c != KEY_END => text.push(c),
            Key::Char(c) if plain && m.ctrl => match control_char(c) {
                Some(code) => text.push(code),
                None => push_notation(&mut text, key),
            },
            Key::Enter if m.is_empty() => text.push('\r'),
            Key::Tab if m.is_empty() => text.push('\t'),
            Key::Esc if m.is_empty() => text.push('\x1b'),
            _ => push_notation(&mut text, key),
        }
    }
    text
}

fn push_notation(text: &mut String, key: KeyInput) {
    text.push(KEY_START);
    text.push_str(&format_keys(&[key]));
    text.push(KEY_END);
}

/// The control character for `<C-c>`, if it has one.
fn control_char(c: char) -> Option<char> {
    let upper = c.to_ascii_uppercase();
    match upper {
        '@'..='_' => Some(char::from(u8::try_from(upper).ok()? - b'@')),
        '?' => Some('\x7f'),
        _ => None,
    }
}

/// Decodes register text into keys (the inverse of [`encode_keys`]).
#[must_use]
pub fn decode_keys(text: &str) -> Vec<KeyInput> {
    let mut keys = Vec::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            KEY_START => {
                let notation: String = chars.by_ref().take_while(|&c| c != KEY_END).collect();
                if let Ok(parsed) = parse_keys(&notation, NotationContext::default()) {
                    keys.extend(parsed);
                }
            }
            '\r' => keys.push(KeyInput::key(Key::Enter)),
            '\t' => keys.push(KeyInput::key(Key::Tab)),
            '\x1b' => keys.push(KeyInput::key(Key::Esc)),
            '\x7f' => keys.push(KeyInput::ctrl('?')),
            '\0'..='\x1f' => {
                let letter = char::from(u8::try_from(u32::from(c)).unwrap_or(0) + b'@');
                keys.push(KeyInput::ctrl(letter.to_ascii_lowercase()));
            }
            c => keys.push(KeyInput::char(c)),
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip_through_register_text() {
        let keys = parse_keys(
            "qa<C-a><C-v><Tab><CR><Esc><BS><Del><Up><F5><M-x><C-Left>\u{FDD0}x",
            NotationContext::default(),
        )
        .expect("valid notation");
        assert_eq!(decode_keys(&encode_keys(&keys)), keys);
    }

    #[test]
    fn control_keys_are_stored_as_control_characters() {
        let keys = parse_keys("dd<C-a><Esc><CR>", NotationContext::default()).expect("valid");
        assert_eq!(encode_keys(&keys), "dd\x01\x1b\r");
        // A line break in register text is <C-j>, as in Vim.
        assert_eq!(
            decode_keys("j\n"),
            vec![KeyInput::char('j'), KeyInput::ctrl('j')]
        );
    }
}
