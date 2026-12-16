//! Lays out one line of text as display cells, and maps between byte and display columns.
//!
//! Every screen position of buffer text comes from [`LineCells`]: rendering draws its cells,
//! and cursor movement uses [`display_col_of`] and [`byte_col_at`] to keep `curswant` (the
//! desired display column, as in Vim) while moving between lines.

use ropey::RopeSlice;

use super::coords::{ByteCol, DisplayCol};
use super::display::{CellContent, DisplayCell, layout_grapheme};
use super::grapheme::Graphemes;

/// Iterates over the display cells of one line (without its line break).
///
/// # Examples
///
/// ```
/// use ropey::Rope;
/// use vied::core::text::{CellContent, LineCells};
///
/// let rope = Rope::from_str("a\tb\u{1b}");
/// let cells: Vec<(usize, usize)> = LineCells::new(rope.slice(..), 4)
///     .map(|cell| (cell.col.get(), cell.width))
///     .collect();
/// assert_eq!(cells, [(0, 1), (1, 3), (4, 1), (5, 2)]);
/// ```
#[derive(Debug, Clone)]
pub struct LineCells<'a> {
    graphemes: Graphemes<'a>,
    col: DisplayCol,
    tabstop: usize,
}

impl<'a> LineCells<'a> {
    /// Lays out `line` with the given `tabstop`.
    #[must_use]
    pub fn new(line: RopeSlice<'a>, tabstop: usize) -> Self {
        Self {
            graphemes: Graphemes::new(line),
            col: DisplayCol::ZERO,
            tabstop,
        }
    }
}

impl<'a> Iterator for LineCells<'a> {
    type Item = DisplayCell<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let (offset, grapheme) = self.graphemes.next()?;
        let len = grapheme.len();
        let col = self.col;
        let (width, content) = match grapheme {
            std::borrow::Cow::Borrowed(g) => layout_grapheme(g, col, self.tabstop),
            std::borrow::Cow::Owned(g) => {
                let (width, content) = layout_grapheme(&g, col, self.tabstop);
                (width, content.into_owned_content())
            }
        };
        self.col = col.saturating_add(width);
        Some(DisplayCell {
            byte: ByteCol::new(offset),
            len,
            col,
            width,
            content,
        })
    }
}

/// Returns the display width of a whole line.
#[must_use]
pub fn line_width(line: RopeSlice<'_>, tabstop: usize) -> usize {
    LineCells::new(line, tabstop)
        .last()
        .map_or(0, |cell| cell.col.get() + cell.width)
}

/// Returns the number of screen rows `line` takes when wrapped at `width` columns.
///
/// The rules match what the UI draws, as in Vim: a wide character that does not fit at the end
/// of a row moves to the next row, while tabs and visible forms of non-printable characters
/// are split across rows. An empty line takes one row.
#[must_use]
pub fn wrapped_rows(line: RopeSlice<'_>, tabstop: usize, width: usize) -> usize {
    let width = width.max(1);
    let mut row = 0;
    let mut x = 0;
    for cell in LineCells::new(line, tabstop) {
        match cell.content {
            CellContent::Text(_) => {
                let w = cell.width.min(width);
                if x + w > width {
                    row += 1;
                    x = 0;
                }
                x += w;
            }
            CellContent::Tab | CellContent::Visible(_) => {
                let mut remaining = cell.width;
                while remaining > 0 {
                    if x == width {
                        row += 1;
                        x = 0;
                    }
                    let take = remaining.min(width - x);
                    x += take;
                    remaining -= take;
                }
            }
        }
    }
    row + 1
}

/// Returns the display column where the grapheme containing byte `col` starts.
///
/// A column at or past the end of the line maps to the line's width.
#[must_use]
pub fn display_col_of(line: RopeSlice<'_>, col: ByteCol, tabstop: usize) -> DisplayCol {
    let mut end = DisplayCol::ZERO;
    for cell in LineCells::new(line, tabstop) {
        if cell.byte.get() + cell.len > col.get() {
            return cell.col;
        }
        end = cell.col.saturating_add(cell.width);
    }
    end
}

/// Returns the byte column of the grapheme that covers display column `want`.
///
/// If `want` lies beyond the end of the line, returns the last grapheme (Normal mode never puts
/// the cursor past the end of a non-empty line); an empty line gives column zero.
#[must_use]
pub fn byte_col_at(line: RopeSlice<'_>, want: DisplayCol, tabstop: usize) -> ByteCol {
    let mut last = ByteCol::ZERO;
    for cell in LineCells::new(line, tabstop) {
        if cell.col.get() + cell.width > want.get() {
            return cell.byte;
        }
        last = cell.byte;
    }
    last
}

/// Returns the byte column of the first character that is not a space or a tab, or the last
/// grapheme if the line is all blanks (Vim's `^`).
#[must_use]
pub fn first_non_blank(line: RopeSlice<'_>) -> ByteCol {
    let mut last = ByteCol::ZERO;
    for (offset, grapheme) in Graphemes::new(line) {
        if grapheme != " " && grapheme != "\t" {
            return ByteCol::new(offset);
        }
        last = ByteCol::new(offset);
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;
    use ropey::Rope;

    #[test]
    fn tabs_and_wide_characters_take_their_columns() {
        let rope = Rope::from_str("\t界x");
        let cells: Vec<_> = LineCells::new(rope.slice(..), 8).collect();
        assert_eq!(cells.len(), 3);
        assert_eq!((cells[0].col.get(), cells[0].width), (0, 8));
        assert_eq!(cells[0].content, CellContent::Tab);
        assert_eq!((cells[1].col.get(), cells[1].width), (8, 2));
        assert_eq!(cells[2].col.get(), 10);
        assert_eq!(line_width(rope.slice(..), 8), 11);
    }

    #[test]
    fn byte_and_display_columns_map_both_ways() {
        let rope = Rope::from_str("a\tbc");
        let line = rope.slice(..);
        assert_eq!(display_col_of(line, ByteCol::new(1), 4), DisplayCol::new(1));
        assert_eq!(display_col_of(line, ByteCol::new(2), 4), DisplayCol::new(4));
        // Every display column inside the tab maps back to the tab.
        for want in 1..4 {
            assert_eq!(byte_col_at(line, DisplayCol::new(want), 4), ByteCol::new(1));
        }
        assert_eq!(byte_col_at(line, DisplayCol::new(50), 4), ByteCol::new(3));
        assert_eq!(
            byte_col_at(Rope::new().slice(..), DisplayCol::new(5), 4),
            ByteCol::ZERO
        );
    }

    #[test]
    fn wrapping_moves_wide_characters_and_splits_tabs() {
        let rope = Rope::from_str("abc界");
        assert_eq!(wrapped_rows(rope.slice(..), 8, 4), 2); // 界 moves to the second row
        let rope = Rope::from_str("ab\t");
        assert_eq!(wrapped_rows(rope.slice(..), 8, 4), 2); // the tab splits: 2 + 6 columns
        assert_eq!(wrapped_rows(Rope::new().slice(..), 8, 4), 1);
        let rope = Rope::from_str("abcd");
        assert_eq!(wrapped_rows(rope.slice(..), 8, 4), 1);
    }

    #[test]
    fn first_non_blank_skips_spaces_and_tabs() {
        assert_eq!(
            first_non_blank(Rope::from_str(" \t x").slice(..)),
            ByteCol::new(3)
        );
        assert_eq!(
            first_non_blank(Rope::from_str("   ").slice(..)),
            ByteCol::new(2)
        );
        assert_eq!(first_non_blank(Rope::new().slice(..)), ByteCol::ZERO);
    }
}
