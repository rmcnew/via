//! Modes and the Normal-mode command grammar (design §6.1, §6.3).
//!
//! The parser is an explicit state machine that accumulates keys until they form a command.
//! M0 covers counts, vertical motions, `gg`/`G`, and the scrolling commands; operators,
//! registers, and the other motions extend the same state machine in M1.

use std::num::NonZeroUsize;

use crate::core::keymap::{Key, KeyInput};

/// The editor's mode (design §6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Normal mode.
    #[default]
    Normal,
    /// Command-line mode, entered with `:`.
    CommandLine,
}

/// A count typed before a command (`3j`); never zero.
pub type Count = NonZeroUsize;

/// A cursor motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    /// `j`: down by lines.
    Down,
    /// `k`: up by lines.
    Up,
    /// `gg`: to line `count`, or the first line.
    FirstLine,
    /// `G`: to line `count`, or the last line.
    LastLine,
}

/// A scrolling command (`:help scrolling`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scroll {
    /// `<C-e>`: scroll the text up by lines.
    LinesDown,
    /// `<C-y>`: scroll the text down by lines.
    LinesUp,
    /// `<C-d>`: scroll down by half a window (the `scroll` option).
    HalfPageDown,
    /// `<C-u>`: scroll up by half a window.
    HalfPageUp,
    /// `<C-f>`: scroll down by pages.
    PageDown,
    /// `<C-b>`: scroll up by pages.
    PageUp,
}

/// A fully parsed Normal-mode command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NormalCommand {
    /// Move the cursor.
    Motion {
        /// The motion.
        motion: Motion,
        /// The count, if one was typed.
        count: Option<Count>,
    },
    /// Scroll the window.
    Scroll {
        /// The kind of scrolling.
        scroll: Scroll,
        /// The count, if one was typed.
        count: Option<Count>,
    },
    /// Enter another mode.
    EnterMode {
        /// The mode to enter.
        mode: Mode,
    },
}

/// The result of feeding one key to the parser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseStep {
    /// More keys are needed.
    Pending,
    /// The keys form a command.
    Complete(NormalCommand),
    /// The keys form no command; the parser has been reset (Vim beeps).
    Invalid,
    /// `<Esc>` cancelled a partly typed command.
    Cancelled,
}

/// The Normal-mode command parser.
///
/// # Examples
///
/// ```
/// use vied::core::edit::{Motion, NormalCommand, NormalParser, ParseStep};
/// use vied::core::keymap::KeyInput;
///
/// let mut parser = NormalParser::default();
/// assert_eq!(parser.feed(KeyInput::char('1')), ParseStep::Pending);
/// assert_eq!(parser.feed(KeyInput::char('2')), ParseStep::Pending);
/// assert_eq!(parser.pending_keys(), "12");
/// let ParseStep::Complete(NormalCommand::Motion { motion, count }) =
///     parser.feed(KeyInput::char('j'))
/// else {
///     panic!("12j is a complete motion");
/// };
/// assert_eq!(motion, Motion::Down);
/// assert_eq!(count.map(|c| c.get()), Some(12));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NormalParser {
    count: Option<Count>,
    prefix_g: bool,
    typed: String,
}

impl NormalParser {
    /// Feeds one key.
    pub fn feed(&mut self, key: KeyInput) -> ParseStep {
        if key.code() == Key::Esc && key.modifiers().is_empty() {
            let had_pending = !self.typed.is_empty();
            self.reset();
            return if had_pending {
                ParseStep::Cancelled
            } else {
                ParseStep::Invalid
            };
        }
        if self.prefix_g {
            let command = match key.plain_char() {
                Some('g') => Some(NormalCommand::Motion {
                    motion: Motion::FirstLine,
                    count: self.count,
                }),
                _ => None,
            };
            return self.finish(command);
        }
        if let Some(digit) = key.plain_char().and_then(|c| c.to_digit(10))
            && (digit != 0 || self.count.is_some())
        {
            self.push_digit(digit);
            self.typed.push_str(&key.to_string());
            return ParseStep::Pending;
        }
        let count = self.count;
        let command = match (key.plain_char(), key.modifiers().ctrl, key.code()) {
            (Some('j'), _, _) => Some(NormalCommand::Motion {
                motion: Motion::Down,
                count,
            }),
            (Some('k'), _, _) => Some(NormalCommand::Motion {
                motion: Motion::Up,
                count,
            }),
            (Some('G'), _, _) => Some(NormalCommand::Motion {
                motion: Motion::LastLine,
                count,
            }),
            (Some('g'), _, _) => {
                self.prefix_g = true;
                self.typed.push('g');
                return ParseStep::Pending;
            }
            (Some(':'), _, _) if count.is_none() => Some(NormalCommand::EnterMode {
                mode: Mode::CommandLine,
            }),
            (None, true, Key::Char(c))
                if key.modifiers() == crate::core::keymap::Modifiers::CTRL =>
            {
                let scroll = match c {
                    'e' => Some(Scroll::LinesDown),
                    'y' => Some(Scroll::LinesUp),
                    'd' => Some(Scroll::HalfPageDown),
                    'u' => Some(Scroll::HalfPageUp),
                    'f' => Some(Scroll::PageDown),
                    'b' => Some(Scroll::PageUp),
                    _ => None,
                };
                scroll.map(|scroll| NormalCommand::Scroll { scroll, count })
            }
            (None, false, Key::Down) => Some(NormalCommand::Motion {
                motion: Motion::Down,
                count,
            }),
            (None, false, Key::Up) => Some(NormalCommand::Motion {
                motion: Motion::Up,
                count,
            }),
            (None, false, Key::PageDown) => Some(NormalCommand::Scroll {
                scroll: Scroll::PageDown,
                count,
            }),
            (None, false, Key::PageUp) => Some(NormalCommand::Scroll {
                scroll: Scroll::PageUp,
                count,
            }),
            _ => None,
        };
        self.finish(command)
    }

    /// Returns the keys typed so far, for the `showcmd` area.
    #[must_use]
    pub fn pending_keys(&self) -> &str {
        &self.typed
    }

    /// Discards any partly typed command.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn push_digit(&mut self, digit: u32) {
        // Vim caps counts rather than overflowing; so does vied.
        let current = self.count.map_or(0, NonZeroUsize::get);
        let next = current
            .saturating_mul(10)
            .saturating_add(usize::try_from(digit).unwrap_or(0))
            .min(999_999_999);
        self.count = NonZeroUsize::new(next);
    }

    fn finish(&mut self, command: Option<NormalCommand>) -> ParseStep {
        self.reset();
        match command {
            Some(command) => ParseStep::Complete(command),
            None => ParseStep::Invalid,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::keymap::{NotationContext, parse_keys};

    fn run(notation: &str) -> Vec<ParseStep> {
        let mut parser = NormalParser::default();
        parse_keys(notation, NotationContext::default())
            .expect("valid notation")
            .into_iter()
            .map(|key| parser.feed(key))
            .collect()
    }

    fn count(n: usize) -> Option<Count> {
        NonZeroUsize::new(n)
    }

    #[test]
    fn gg_and_g_take_counts() {
        assert_eq!(
            run("gg").last(),
            Some(&ParseStep::Complete(NormalCommand::Motion {
                motion: Motion::FirstLine,
                count: None
            }))
        );
        assert_eq!(
            run("10G").last(),
            Some(&ParseStep::Complete(NormalCommand::Motion {
                motion: Motion::LastLine,
                count: count(10)
            }))
        );
        assert_eq!(
            run("5gg").last(),
            Some(&ParseStep::Complete(NormalCommand::Motion {
                motion: Motion::FirstLine,
                count: count(5)
            }))
        );
    }

    #[test]
    fn scrolling_keys_parse() {
        assert_eq!(
            run("3<C-e>").last(),
            Some(&ParseStep::Complete(NormalCommand::Scroll {
                scroll: Scroll::LinesDown,
                count: count(3)
            }))
        );
        assert_eq!(
            run("<C-D>").last(),
            Some(&ParseStep::Complete(NormalCommand::Scroll {
                scroll: Scroll::HalfPageDown,
                count: None
            }))
        );
    }

    #[test]
    fn zero_is_not_a_count_start_and_unknown_keys_reset() {
        assert_eq!(run("0"), [ParseStep::Invalid]);
        assert_eq!(run("gx"), [ParseStep::Pending, ParseStep::Invalid]);
        assert_eq!(run("2<Esc>"), [ParseStep::Pending, ParseStep::Cancelled]);
        let mut parser = NormalParser::default();
        let _ = parser.feed(KeyInput::char('9'));
        let _ = parser.feed(KeyInput::char('q'));
        assert_eq!(parser.pending_keys(), "");
    }

    #[test]
    fn huge_counts_saturate() {
        let steps = run("99999999999999999999j");
        assert_eq!(
            steps.last(),
            Some(&ParseStep::Complete(NormalCommand::Motion {
                motion: Motion::Down,
                count: count(999_999_999)
            }))
        );
    }
}
