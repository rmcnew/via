//! Keys and Vim key notation (design §6.2).
//!
//! Terminal input arrives as [`KeyInput`] values. Tests, configuration, and mappings write keys
//! in Vim's notation (`<C-w>`, `<S-Tab>`, `<M-x>`, `<F5>`, `<lt>`), which [`parse_keys`] and
//! [`format_keys`] convert in both directions.

use std::fmt;

/// A key, without modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    /// A character key, including space.
    Char(char),
    /// Escape.
    Esc,
    /// Enter (`<CR>`).
    Enter,
    /// Tab.
    Tab,
    /// Backspace (`<BS>`).
    Backspace,
    /// Delete (`<Del>`).
    Delete,
    /// Insert.
    Insert,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Home.
    Home,
    /// End.
    End,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// A function key, `<F1>` to `<F35>`.
    F(u8),
}

/// Modifier keys held with a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Modifiers {
    /// Control (`C-`).
    pub ctrl: bool,
    /// Shift (`S-`); folded into the character for character keys.
    pub shift: bool,
    /// Alt or Meta (`M-`, `A-`).
    pub alt: bool,
    /// Super or Command (`D-`).
    pub super_key: bool,
}

impl Modifiers {
    /// No modifiers.
    pub const NONE: Self = Self {
        ctrl: false,
        shift: false,
        alt: false,
        super_key: false,
    };

    /// Control only.
    pub const CTRL: Self = Self {
        ctrl: true,
        ..Self::NONE
    };

    /// Returns `true` if no modifier is held.
    #[must_use]
    pub fn is_empty(self) -> bool {
        self == Self::NONE
    }
}

/// One key press: a key and its modifiers, in normalized form.
///
/// Normalization follows Vim: Shift is folded into the character of a character key (`A`,
/// not `<S-a>`), and Control with a letter is case-insensitive (`<C-a>` equals `<C-A>`).
///
/// # Examples
///
/// ```
/// use vied::core::keymap::{Key, KeyInput, Modifiers};
///
/// let key = KeyInput::new(Key::Char('a'), Modifiers { shift: true, ..Modifiers::NONE });
/// assert_eq!(key, KeyInput::char('A'));
/// assert_eq!(KeyInput::ctrl('W').to_string(), "<C-w>");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyInput {
    key: Key,
    modifiers: Modifiers,
}

impl KeyInput {
    /// Creates a normalized key press.
    #[must_use]
    pub fn new(key: Key, modifiers: Modifiers) -> Self {
        let mut key = key;
        let mut modifiers = modifiers;
        if let Key::Char(c) = key {
            if modifiers.shift && !modifiers.ctrl {
                key = Key::Char(upper(c));
                modifiers.shift = false;
            }
            if modifiers.ctrl && c.is_ascii_alphabetic() {
                key = Key::Char(c.to_ascii_lowercase());
                modifiers.shift = false;
            }
        }
        Self { key, modifiers }
    }

    /// A character key with no modifiers.
    #[must_use]
    pub fn char(c: char) -> Self {
        Self::new(Key::Char(c), Modifiers::NONE)
    }

    /// A character key with Control (`<C-x>`).
    #[must_use]
    pub fn ctrl(c: char) -> Self {
        Self::new(Key::Char(c), Modifiers::CTRL)
    }

    /// A special key with no modifiers.
    #[must_use]
    pub fn key(key: Key) -> Self {
        Self::new(key, Modifiers::NONE)
    }

    /// Returns the key.
    #[must_use]
    pub fn code(self) -> Key {
        self.key
    }

    /// Returns the modifiers.
    #[must_use]
    pub fn modifiers(self) -> Modifiers {
        self.modifiers
    }

    /// Returns the character if this is a character key with no modifiers.
    #[must_use]
    pub fn plain_char(self) -> Option<char> {
        match self.key {
            Key::Char(c) if self.modifiers.is_empty() => Some(c),
            _ => None,
        }
    }
}

fn upper(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

/// Names of special keys in Vim notation, matched case-insensitively.
const KEY_NAMES: &[(&str, Key)] = &[
    ("Esc", Key::Esc),
    ("CR", Key::Enter),
    ("Enter", Key::Enter),
    ("Return", Key::Enter),
    ("Tab", Key::Tab),
    ("BS", Key::Backspace),
    ("Del", Key::Delete),
    ("Delete", Key::Delete),
    ("Insert", Key::Insert),
    ("Up", Key::Up),
    ("Down", Key::Down),
    ("Left", Key::Left),
    ("Right", Key::Right),
    ("Home", Key::Home),
    ("End", Key::End),
    ("PageUp", Key::PageUp),
    ("PageDown", Key::PageDown),
    ("Space", Key::Char(' ')),
    ("lt", Key::Char('<')),
    ("Bslash", Key::Char('\\')),
    ("Bar", Key::Char('|')),
    ("NL", Key::Char('\n')),
    ("Nul", Key::Char('\0')),
];

impl fmt::Display for KeyInput {
    /// Formats the key in Vim notation.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name: String = match self.key {
            Key::Char(' ') => "Space".into(),
            Key::Char('<') => "lt".into(),
            Key::Char(c) if self.modifiers.is_empty() => return write!(f, "{c}"),
            Key::Char(c) => c.to_string(),
            Key::Esc => "Esc".into(),
            Key::Enter => "CR".into(),
            Key::Tab => "Tab".into(),
            Key::Backspace => "BS".into(),
            Key::Delete => "Del".into(),
            Key::Insert => "Insert".into(),
            Key::Up => "Up".into(),
            Key::Down => "Down".into(),
            Key::Left => "Left".into(),
            Key::Right => "Right".into(),
            Key::Home => "Home".into(),
            Key::End => "End".into(),
            Key::PageUp => "PageUp".into(),
            Key::PageDown => "PageDown".into(),
            Key::F(n) => format!("F{n}"),
        };
        let m = self.modifiers;
        write!(
            f,
            "<{}{}{}{}{name}>",
            if m.ctrl { "C-" } else { "" },
            if m.shift { "S-" } else { "" },
            if m.alt { "M-" } else { "" },
            if m.super_key { "D-" } else { "" },
        )
    }
}

/// An error in key notation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyNotationError {
    /// A `<...>` sequence names no key.
    #[error("unknown key name `<{name}>`")]
    UnknownKey {
        /// The text between the angle brackets.
        name: String,
    },
}

/// Settings that key notation depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotationContext {
    /// The key that `<Leader>` stands for (`\` by default, as in Vim).
    pub leader: KeyInput,
}

impl Default for NotationContext {
    fn default() -> Self {
        Self {
            leader: KeyInput::char('\\'),
        }
    }
}

/// Parses keys in Vim notation.
///
/// Text outside angle brackets is one key per character. A `<` that does not start a key in
/// notation is the `<` key itself, as in Vim. A well-formed but unknown name such as `<Foo>`
/// is an error, so that typos in configuration are reported instead of mapping literal text.
///
/// # Errors
///
/// Returns [`KeyNotationError::UnknownKey`] for a `<...>` sequence that has the shape of a key
/// name but names no key.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use vied::core::keymap::{format_keys, parse_keys, NotationContext};
///
/// let keys = parse_keys("d2w<C-w>j<lt><Leader>x", NotationContext::default())?;
/// assert_eq!(keys.len(), 8);
/// assert_eq!(format_keys(&keys), "d2w<C-w>j<lt>\\x");
/// # Ok(())
/// # }
/// ```
pub fn parse_keys(
    notation: &str,
    context: NotationContext,
) -> Result<Vec<KeyInput>, KeyNotationError> {
    let mut keys = Vec::new();
    let mut rest = notation;
    while let Some(c) = rest.chars().next() {
        if c == '<'
            && let Some((key, consumed)) = parse_bracketed(rest, context)?
        {
            keys.push(key);
            rest = rest.get(consumed..).unwrap_or("");
            continue;
        }
        keys.push(KeyInput::char(c));
        rest = rest.get(c.len_utf8()..).unwrap_or("");
    }
    Ok(keys)
}

/// Formats keys in Vim notation.
#[must_use]
pub fn format_keys(keys: &[KeyInput]) -> String {
    keys.iter().map(ToString::to_string).collect()
}

/// Parses modifier prefixes (`C-`, `S-`, `M-`, `A-`, `D-`) and returns the rest.
///
/// A prefix counts only if something follows its `-`, so that in `<C-->` the second `-` is the
/// key.
fn split_modifiers(body: &str) -> (Modifiers, &str) {
    let mut modifiers = Modifiers::NONE;
    let mut rest = body;
    loop {
        let mut chars = rest.chars();
        let (Some(m), Some('-'), Some(_)) = (chars.next(), chars.next(), chars.next()) else {
            return (modifiers, rest);
        };
        match m.to_ascii_uppercase() {
            'C' => modifiers.ctrl = true,
            'S' => modifiers.shift = true,
            'M' | 'A' => modifiers.alt = true,
            'D' => modifiers.super_key = true,
            _ => return (modifiers, rest),
        }
        rest = rest.get(m.len_utf8() + 1..).unwrap_or("");
    }
}

/// Parses a `<...>` key at the start of `text`, returning the key and the bytes consumed, or
/// `None` if `text` does not start with key notation.
fn parse_bracketed(
    text: &str,
    context: NotationContext,
) -> Result<Option<(KeyInput, usize)>, KeyNotationError> {
    let Some(body) = text.strip_prefix('<') else {
        return Ok(None);
    };
    let (modifiers, after) = split_modifiers(body);
    let prefix_len = 1 + body.len() - after.len();

    // A modified single character: `<C-a>`, `<C-]>`, `<C->>`.
    let mut chars = after.chars();
    if !modifiers.is_empty()
        && let (Some(c), Some('>')) = (chars.next(), chars.next())
    {
        let consumed = prefix_len + c.len_utf8() + 1;
        return Ok(Some((KeyInput::new(Key::Char(c), modifiers), consumed)));
    }

    // A key name: `<Esc>`, `<S-Tab>`, `<F5>`, `<lt>`, `<Leader>`.
    let Some(end) = after.find('>') else {
        return Ok(None);
    };
    let name = after.get(..end).unwrap_or("");
    if name.len() < 2 || !name.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Ok(None);
    }
    let consumed = prefix_len + end + 1;
    if name.eq_ignore_ascii_case("Leader") && modifiers.is_empty() {
        return Ok(Some((context.leader, consumed)));
    }
    if let Some((_, key)) = KEY_NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        return Ok(Some((KeyInput::new(*key, modifiers), consumed)));
    }
    if let Some(n) = name
        .strip_prefix(['F', 'f'])
        .and_then(|digits| digits.parse::<u8>().ok())
        .filter(|n| (1..=35).contains(n))
    {
        return Ok(Some((KeyInput::new(Key::F(n), modifiers), consumed)));
    }
    Err(KeyNotationError::UnknownKey {
        name: text.get(1..consumed - 1).unwrap_or(name).to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn parse(s: &str) -> Vec<KeyInput> {
        parse_keys(s, NotationContext::default()).expect("valid notation")
    }

    #[test]
    fn special_keys_and_modifiers_parse() {
        assert_eq!(parse("<Esc>"), [KeyInput::key(Key::Esc)]);
        assert_eq!(parse("<cr>"), [KeyInput::key(Key::Enter)]);
        assert_eq!(parse("<C-W>"), [KeyInput::ctrl('w')]);
        assert_eq!(
            parse("<S-Tab>"),
            [KeyInput::new(
                Key::Tab,
                Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                }
            )]
        );
        assert_eq!(
            parse("<M-x>"),
            [KeyInput::new(
                Key::Char('x'),
                Modifiers {
                    alt: true,
                    ..Modifiers::NONE
                }
            )]
        );
        assert_eq!(parse("<F12>"), [KeyInput::key(Key::F(12))]);
        assert_eq!(parse("<C-]>"), [KeyInput::ctrl(']')]);
        assert_eq!(parse("<Space><lt><Bar><Bslash>"), parse(" <|\\"));
    }

    #[test]
    fn a_lone_angle_bracket_is_a_key() {
        assert_eq!(
            parse("a<b"),
            [
                KeyInput::char('a'),
                KeyInput::char('<'),
                KeyInput::char('b')
            ]
        );
        assert_eq!(parse("<>"), [KeyInput::char('<'), KeyInput::char('>')]);
    }

    #[test]
    fn unknown_names_are_errors() {
        assert_eq!(
            parse_keys("<Foo>", NotationContext::default()),
            Err(KeyNotationError::UnknownKey { name: "Foo".into() })
        );
    }

    #[test]
    fn leader_expands_to_the_configured_key() -> Result<(), KeyNotationError> {
        let context = NotationContext {
            leader: KeyInput::char(' '),
        };
        assert_eq!(
            parse_keys("<Leader>f", context)?,
            [KeyInput::char(' '), KeyInput::char('f')]
        );
        Ok(())
    }

    fn any_key() -> impl Strategy<Value = KeyInput> {
        let key = prop_oneof![
            any::<char>().prop_map(Key::Char),
            Just(Key::Esc),
            Just(Key::Enter),
            Just(Key::Tab),
            Just(Key::Backspace),
            Just(Key::Delete),
            Just(Key::Up),
            Just(Key::PageDown),
            (1u8..=35).prop_map(Key::F),
        ];
        (
            key,
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(|(key, ctrl, shift, alt, super_key)| {
                KeyInput::new(
                    key,
                    Modifiers {
                        ctrl,
                        shift,
                        alt,
                        super_key,
                    },
                )
            })
    }

    proptest! {
        #[test]
        fn notation_round_trips(keys in prop::collection::vec(any_key(), 0..8)) {
            let text = format_keys(&keys);
            let parsed = parse_keys(&text, NotationContext::default())?;
            prop_assert_eq!(format_keys(&parsed), text);
            prop_assert_eq!(parsed, keys);
        }
    }
}
