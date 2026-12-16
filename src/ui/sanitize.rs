//! The one path by which text from outside the program reaches the screen (AGENTS §8.4, §11).
//!
//! File names, messages, command-line text, and later Git, LSP, and agent output can contain
//! escape sequences. Every widget passes such text through [`sanitize`], which shows control
//! and other non-printable characters in a visible form (`^[`, `<9b>`). Buffer text goes through
//! `core::text::LineCells`, which applies the same rules.

use std::borrow::Cow;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::core::text::make_visible;

/// Returns `text` with every non-printable character in visible form.
///
/// # Examples
///
/// ```
/// use vied::ui::sanitize;
///
/// assert_eq!(sanitize("evil\u{1b}]0;pwned\u{7}name"), "evil^[]0;pwned^Gname");
/// ```
#[must_use]
pub fn sanitize(text: &str) -> Cow<'_, str> {
    make_visible(text)
}

/// Sanitizes `text` and cuts it to at most `width` display columns, never splitting a
/// grapheme cluster.
#[must_use]
pub fn sanitize_to_width(text: &str, width: usize) -> String {
    let visible = sanitize(text);
    let mut out = String::new();
    let mut used = 0;
    for grapheme in visible.graphemes(true) {
        let w = grapheme.width();
        if used + w > width {
            break;
        }
        out.push_str(grapheme);
        used += w;
    }
    out
}

/// Sanitizes `text` and keeps its last `width` display columns, for text whose end matters
/// most (the command line being typed).
#[must_use]
pub fn sanitize_tail(text: &str, width: usize) -> String {
    let visible = sanitize(text);
    let mut kept: Vec<&str> = Vec::new();
    let mut used = 0;
    for grapheme in visible.graphemes(true).rev() {
        let w = grapheme.width();
        if used + w > width {
            break;
        }
        kept.push(grapheme);
        used += w;
    }
    kept.into_iter().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_are_respected_without_splitting_clusters() {
        assert_eq!(sanitize_to_width("ab界cd", 3), "ab");
        assert_eq!(sanitize_to_width("a\u{1b}b", 3), "a^[");
        assert_eq!(sanitize_tail("abcdef", 3), "def");
        assert_eq!(sanitize_tail("x界", 2), "界");
    }
}
