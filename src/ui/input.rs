//! Decoding terminal input into editor events (design §6.2).

use crossterm::event::{Event as CtEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::core::event::TerminalEvent;
use crate::core::keymap::{Key, KeyInput, Modifiers};

/// Converts a crossterm event; returns `None` for events vied does not use (key releases,
/// and mouse events until M3.6).
///
/// # Examples
///
/// ```
/// use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
/// use vied::core::event::TerminalEvent;
/// use vied::core::keymap::KeyInput;
/// use vied::ui::decode_event;
///
/// let event = Event::Key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
/// assert_eq!(decode_event(event), Some(TerminalEvent::Key(KeyInput::ctrl('w'))));
/// ```
#[must_use]
pub fn decode_event(event: CtEvent) -> Option<TerminalEvent> {
    match event {
        CtEvent::Key(key) if key.kind != KeyEventKind::Release => {
            decode_key(key).map(TerminalEvent::Key)
        }
        CtEvent::Paste(text) => Some(TerminalEvent::Paste(text)),
        CtEvent::Resize(width, height) => Some(TerminalEvent::Resize { width, height }),
        CtEvent::FocusGained => Some(TerminalEvent::FocusGained),
        CtEvent::FocusLost => Some(TerminalEvent::FocusLost),
        _ => None,
    }
}

/// Converts a key event to a normalized key press.
#[must_use]
pub fn decode_key(key: KeyEvent) -> Option<KeyInput> {
    let mut modifiers = Modifiers {
        ctrl: key.modifiers.contains(KeyModifiers::CONTROL),
        shift: key.modifiers.contains(KeyModifiers::SHIFT),
        alt: key.modifiers.contains(KeyModifiers::ALT),
        super_key: key.modifiers.contains(KeyModifiers::SUPER),
    };
    let code = match key.code {
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Esc,
        KeyCode::Tab => Key::Tab,
        KeyCode::BackTab => {
            modifiers.shift = true;
            Key::Tab
        }
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        KeyCode::Insert => Key::Insert,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::F(n) => Key::F(n),
        // CTRL-@ and CTRL-Space arrive as NUL.
        KeyCode::Null => {
            modifiers.ctrl = true;
            Key::Char(' ')
        }
        _ => return None,
    };
    Some(KeyInput::new(code, modifiers))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Option<KeyInput> {
        decode_key(KeyEvent::new(code, modifiers))
    }

    #[test]
    fn shifted_letters_and_back_tab_normalize() {
        assert_eq!(
            key(KeyCode::Char('G'), KeyModifiers::SHIFT),
            Some(KeyInput::char('G'))
        );
        assert_eq!(
            key(KeyCode::BackTab, KeyModifiers::SHIFT)
                .map(|k| k.to_string())
                .as_deref(),
            Some("<S-Tab>")
        );
        assert_eq!(
            key(KeyCode::Char('C'), KeyModifiers::CONTROL),
            Some(KeyInput::ctrl('c'))
        );
    }

    #[test]
    fn releases_and_mouse_events_are_ignored() {
        let mut release = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
        release.kind = KeyEventKind::Release;
        assert_eq!(decode_event(CtEvent::Key(release)), None);
        assert_eq!(
            decode_event(CtEvent::Resize(80, 24)),
            Some(TerminalEvent::Resize {
                width: 80,
                height: 24
            })
        );
    }
}
