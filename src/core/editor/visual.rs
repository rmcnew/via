//! Visual mode (`:help visual-mode`) and blockwise geometry (`:help blockwise-operators`).
//!
//! Block selections are defined in display columns. [`block_span`] maps a block's columns to
//! the bytes of one line: characters wholly inside, and tabs or wide characters that straddle
//! an edge, which edits split into spaces so that no edit cuts a multi-byte character.

use std::ops::Range;

use ropey::RopeSlice;

use crate::core::edit::textobj::{self, ObjectContext};
use crate::core::edit::{Count, InsertEntry, Mode, MotionKind, PutStyle, TextObject, VisualKind};
use crate::core::registers::{RegisterKind, RegisterName, RegisterValue};
use crate::core::text::{
    ByteCol, ByteIdx, DisplayCol, Edit, LineCells, LineIdx, Position, Text, byte_col_at, cell_at,
    display_col_of, line_width,
};

use super::operator::{BlockColumns, Region};
use super::{END_OF_LINE, Editor};

/// The Visual selection's anchor and kind; the cursor is its other end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct VisualState {
    pub(super) anchor: Position,
    pub(super) kind: VisualKind,
}

/// The Visual selection, for drawing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    /// The kind of selection.
    pub kind: VisualKind,
    /// The first position, never after `end`.
    pub start: Position,
    /// The last position, included.
    pub end: Position,
    /// For a block: the first and last display columns, inclusive; the last is
    /// `usize::MAX` when the block extends to the end of every line (`$`).
    pub columns: Option<(DisplayCol, DisplayCol)>,
}

impl Selection {
    /// Returns `true` if the selection covers the display cell at `col` of `line`, whose
    /// character starts at byte `byte`.
    #[must_use]
    pub fn contains(&self, line: LineIdx, byte: ByteCol, col: DisplayCol) -> bool {
        if line < self.start.line || line > self.end.line {
            return false;
        }
        match self.kind {
            VisualKind::Line => true,
            VisualKind::Block => self
                .columns
                .is_some_and(|(left, right)| col >= left && col <= right),
            VisualKind::Char => {
                let pos = Position::new(line, byte);
                pos >= self.start && pos <= self.end
            }
        }
    }
}

/// The size of a Visual selection, kept for repeating a Visual operator with `.`
/// (`:help visual-repeat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct VisualSize {
    kind: VisualKind,
    lines: usize,
    /// Characterwise on one line: the width in display columns. Characterwise over several
    /// lines: the end's display column. Blockwise: the width, or `None` for `$`.
    cols: Option<usize>,
}

/// Computes the selection from the anchor and the cursor.
pub(super) fn selection(
    text: &Text,
    state: VisualState,
    cursor: Position,
    curswant: DisplayCol,
    tabstop: usize,
) -> Selection {
    let (start, end) = if state.anchor <= cursor {
        (state.anchor, cursor)
    } else {
        (cursor, state.anchor)
    };
    let columns = (state.kind == VisualKind::Block).then(|| {
        let block = block_columns(text, state.anchor, cursor, curswant, tabstop);
        let right = if block.to_end {
            usize::MAX
        } else {
            block.right
        };
        (DisplayCol::new(block.left), DisplayCol::new(right))
    });
    Selection {
        kind: state.kind,
        start,
        end,
        columns,
    }
}

/// The display columns a block between two corners covers.
fn block_columns(
    text: &Text,
    a: Position,
    b: Position,
    curswant: DisplayCol,
    tabstop: usize,
) -> BlockColumns {
    let cell = |p: Position| -> (usize, usize) {
        text.line(p.line)
            .map_or((0, 0), |l| match cell_at(l, p.col, tabstop) {
                Some(c) => (c.col.get(), c.col.get() + c.width.max(1) - 1),
                None => {
                    let col = display_col_of(l, p.col, tabstop).get();
                    (col, col)
                }
            })
    };
    let (a_start, a_end) = cell(a);
    let (b_start, b_end) = cell(b);
    BlockColumns {
        left: a_start.min(b_start),
        right: a_end.max(b_end),
        to_end: curswant == END_OF_LINE,
    }
}

/// How a block's columns cover one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BlockSpan {
    /// The bytes of the characters wholly inside the block.
    pub(super) bytes: Range<usize>,
    /// The bytes of every character the block touches, including straddling ones.
    pub(super) outer: Range<usize>,
    /// Columns of a character straddling the left edge that lie inside the block.
    pub(super) pad_start: usize,
    /// Columns of a character straddling the right edge that lie inside the block.
    pub(super) pad_end: usize,
    /// Columns of a straddling character before the block.
    pub(super) keep_before: usize,
    /// Columns of a straddling character after the block.
    pub(super) keep_after: usize,
}

/// Maps a block's columns to one line.
pub(super) fn block_span(line: RopeSlice<'_>, block: BlockColumns, tabstop: usize) -> BlockSpan {
    let left = block.left;
    let right_end = if block.to_end {
        usize::MAX
    } else {
        block.right.saturating_add(1)
    };
    let len = line.len_bytes();
    let mut span = BlockSpan {
        bytes: len..len,
        outer: len..len,
        pad_start: 0,
        pad_end: 0,
        keep_before: 0,
        keep_after: 0,
    };
    let mut inner_start = None;
    let mut inner_end = None;
    let mut outer_start = None;
    let mut outer_end = None;
    for cell in LineCells::new(line, tabstop) {
        let start = cell.col.get();
        let end = start + cell.width;
        let byte = cell.byte.get();
        if end <= left && cell.width > 0 {
            continue;
        }
        if start >= right_end {
            break;
        }
        if cell.width == 0 && start < left {
            continue;
        }
        outer_start.get_or_insert(byte);
        outer_end = Some(byte + cell.len);
        let straddles_left = start < left;
        let straddles_right = end > right_end;
        if straddles_left || straddles_right {
            let inside_from = start.max(left);
            let inside_to = end.min(right_end);
            if straddles_left {
                span.keep_before = left - start;
                span.pad_start = inside_to - inside_from;
            } else {
                span.pad_end = inside_to - inside_from;
            }
            if straddles_right {
                span.keep_after = end - right_end;
            }
            if straddles_left && !straddles_right {
                inner_start = Some(byte + cell.len);
                inner_end = Some(byte + cell.len);
            }
            continue;
        }
        inner_start.get_or_insert(byte);
        inner_end = Some(byte + cell.len);
    }
    if let (Some(s), Some(e)) = (outer_start, outer_end) {
        span.outer = s..e;
        let is = inner_start.unwrap_or(s);
        let ie = inner_end.unwrap_or(is).max(is);
        span.bytes = is..ie;
    }
    span
}

/// Where text goes in at display column `vcol` of a line: the bytes to replace, with the
/// spaces before and after that keep a straddling tab or wide character's columns, or the
/// padding that reaches `vcol` on a short line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct InsertPoint {
    pub(super) range: Range<usize>,
    pub(super) before: String,
    pub(super) after: String,
}

pub(super) fn insert_point(line: RopeSlice<'_>, vcol: usize, tabstop: usize) -> InsertPoint {
    let len = line.len_bytes();
    for cell in LineCells::new(line, tabstop) {
        let start = cell.col.get();
        let end = start + cell.width;
        let byte = cell.byte.get();
        if start >= vcol {
            return InsertPoint {
                range: byte..byte,
                before: String::new(),
                after: String::new(),
            };
        }
        if end > vcol {
            return InsertPoint {
                range: byte..byte + cell.len,
                before: " ".repeat(vcol - start),
                after: " ".repeat(end - vcol),
            };
        }
    }
    let width = line_width(line, tabstop);
    InsertPoint {
        range: len..len,
        before: " ".repeat(vcol.saturating_sub(width)),
        after: String::new(),
    }
}

/// The display width of `s` from column zero.
pub(super) fn str_width(s: &str, tabstop: usize) -> usize {
    line_width(RopeSlice::from(s), tabstop)
}

impl Editor {
    /// `v`, `V`, and `<C-v>`: starts Visual mode, switches its kind, or leaves it.
    pub(super) fn start_visual(&mut self, kind: VisualKind, _count: Option<Count>) {
        match self.visual {
            Some(state) if state.kind == kind => self.exit_visual(),
            Some(mut state) => {
                state.kind = kind;
                self.visual = Some(state);
                self.mode = Mode::Visual(kind);
            }
            None => {
                self.visual = Some(VisualState {
                    anchor: self.window.cursor(),
                    kind,
                });
                self.mode = Mode::Visual(kind);
            }
        }
        self.redraw = true;
    }

    pub(super) fn exit_visual(&mut self) {
        self.leave_visual_quietly();
        self.redraw = true;
    }

    /// `gv` (`:help gv`): reselects the previous area; in Visual mode the current and the
    /// previous area are exchanged.
    pub(super) fn reselect(&mut self) {
        let Some(last) = self.current_buffer().and_then(|b| b.last_visual()) else {
            self.fail();
            return;
        };
        if self.visual.is_some() {
            self.leave_visual_quietly();
        }
        let anchor = self.clamped(last.anchor);
        let cursor = self.clamped(last.cursor);
        self.visual = Some(VisualState {
            anchor,
            kind: last.kind,
        });
        self.mode = Mode::Visual(last.kind);
        if last.to_end {
            self.window.set_cursor(cursor, END_OF_LINE);
        } else {
            self.set_cursor(cursor);
        }
        self.clamp_cursor();
    }

    /// `o`, and `O` in a block: moves the cursor to the other end or corner.
    pub(super) fn visual_other_end(&mut self, corner: bool) {
        let Some(mut state) = self.visual else {
            return;
        };
        let cursor = self.window.cursor();
        if corner && state.kind == VisualKind::Block {
            let tabstop = self.tabstop();
            let Some(text) = self.text() else {
                return;
            };
            let vcol = |p: Position| {
                text.line(p.line)
                    .map_or(0, |l| display_col_of(l, p.col, tabstop).get())
            };
            let (a, c) = (vcol(state.anchor), vcol(cursor));
            let col_on = |line: LineIdx, v: usize| {
                text.line(line).map_or(ByteCol::ZERO, |l| {
                    byte_col_at(l, DisplayCol::new(v), tabstop)
                })
            };
            let new_cursor = Position::new(cursor.line, col_on(cursor.line, a));
            state.anchor = Position::new(state.anchor.line, col_on(state.anchor.line, c));
            self.visual = Some(state);
            self.window.set_cursor(new_cursor, DisplayCol::new(a));
            return;
        }
        let anchor = state.anchor;
        state.anchor = cursor;
        self.visual = Some(state);
        self.set_cursor(anchor);
    }

    /// `iw`, `ap`, and the other text objects in Visual mode, which extend the selection.
    pub(super) fn visual_select_object(&mut self, object: TextObject, count: Option<Count>) {
        let Some(state) = self.visual else {
            self.fail();
            return;
        };
        let cursor = self.window.cursor();
        let keywords = self.keywords();
        let Some(text) = self.text() else {
            return;
        };
        // A selection of one character selects the object; a larger one extends.
        let anchor = (state.anchor != cursor).then_some(state.anchor);
        let context = ObjectContext {
            text,
            keywords: &keywords,
            anchor: anchor.or(Some(cursor)),
        };
        let Ok(selected) = textobj::select(&context, cursor, object, count) else {
            self.fail();
            return;
        };
        let mut new_state = state;
        new_state.anchor = selected.start;
        if let Some(kind) = selected.visual {
            new_state.kind = kind;
        } else if selected.kind == MotionKind::Linewise && state.kind == VisualKind::Char {
            new_state.kind = VisualKind::Line;
        }
        let mut end = selected.end;
        if selected.kind == MotionKind::Exclusive && end > selected.start {
            // The selection includes its end: step back over the exclusive end.
            end = self.step_back(end);
        }
        self.visual = Some(new_state);
        self.mode = Mode::Visual(new_state.kind);
        self.set_cursor(end);
        self.clamp_cursor();
    }

    /// The position one character before `pos`, across a line break.
    fn step_back(&self, pos: Position) -> Position {
        let Some(text) = self.text() else {
            return pos;
        };
        if pos.col.get() > 0 {
            let col = text
                .line(pos.line)
                .and_then(|l| crate::core::text::prev_grapheme_boundary(l, pos.col.get()))
                .unwrap_or(0);
            return Position::new(pos.line, ByteCol::new(col));
        }
        if pos.line.get() == 0 {
            return pos;
        }
        let line = LineIdx::new(pos.line.get() - 1);
        let len = text.line_len(line).unwrap_or(0);
        Position::new(line, ByteCol::new(len))
    }

    /// The operator region of the Visual selection.
    pub(super) fn selection_region(&self) -> Option<Region> {
        let state = self.visual?;
        let cursor = self.window.cursor();
        let tabstop = self.tabstop();
        let text = self.text()?;
        let (start, end) = if state.anchor <= cursor {
            (state.anchor, cursor)
        } else {
            (cursor, state.anchor)
        };
        let to_end = self.window.curswant() == END_OF_LINE;
        Some(match state.kind {
            VisualKind::Char => {
                // `$` selects the line break too.
                let mut end = end;
                if to_end && end == cursor {
                    end.col = ByteCol::new(text.line_len(end.line).unwrap_or(0));
                }
                Region {
                    start,
                    end,
                    kind: MotionKind::Inclusive,
                    block: None,
                    register_one: false,
                    end_adjusted: false,
                    cursor: start,
                }
            }
            VisualKind::Line => Region {
                start,
                end,
                kind: MotionKind::Linewise,
                block: None,
                register_one: false,
                end_adjusted: false,
                cursor: Position::new(start.line, ByteCol::ZERO),
            },
            VisualKind::Block => {
                let block =
                    block_columns(text, state.anchor, cursor, self.window.curswant(), tabstop);
                Region {
                    start: Position::new(start.line, ByteCol::ZERO),
                    end: Position::new(end.line, ByteCol::ZERO),
                    kind: MotionKind::Blockwise,
                    block: Some(block),
                    register_one: false,
                    end_adjusted: false,
                    cursor: start,
                }
            }
        })
    }

    /// The selection as an operator sees it: a characterwise selection that ends on a line
    /// break takes it, by ending before the next line (Vim's do_pending_operator()).
    pub(super) fn operator_selection_region(&self) -> Option<Region> {
        let mut region = self.selection_region()?;
        let text = self.text()?;
        if region.kind == MotionKind::Inclusive
            && region.end.col.get() >= text.line_len(region.end.line).unwrap_or(0)
            && region.end.line < text.last_line()
        {
            region.kind = MotionKind::Exclusive;
            region.end = Position::new(LineIdx::new(region.end.line.get() + 1), ByteCol::ZERO);
        }
        Some(region)
    }

    /// The size of the selection, for repeating with `.`.
    pub(super) fn visual_size(&self) -> Option<VisualSize> {
        let region = self.selection_region()?;
        let state = self.visual?;
        let tabstop = self.tabstop();
        let text = self.text()?;
        let lines = region.end.line.get() - region.start.line.get() + 1;
        let vcol = |p: Position| {
            text.line(p.line)
                .map_or(0, |l| display_col_of(l, p.col, tabstop).get())
        };
        let cols = match state.kind {
            VisualKind::Line => None,
            VisualKind::Char if lines == 1 => Some(vcol(region.end) - vcol(region.start) + 1),
            VisualKind::Char => Some(vcol(region.end)),
            VisualKind::Block => region
                .block
                .filter(|b| !b.to_end)
                .map(|b| b.right + 1 - b.left),
        };
        Some(VisualSize {
            kind: state.kind,
            lines,
            cols,
        })
    }

    /// Selects an area of `size` from the cursor, for repeating a Visual operator.
    pub(super) fn select_size(&mut self, size: VisualSize) {
        let cursor = self.window.cursor();
        let tabstop = self.tabstop();
        let Some(text) = self.text() else {
            return;
        };
        let last = text.last_line().get();
        let end_line = LineIdx::new((cursor.line.get() + size.lines - 1).min(last));
        let start_vcol = text
            .line(cursor.line)
            .map_or(0, |l| display_col_of(l, cursor.col, tabstop).get());
        let (end_vcol, to_end) = match (size.kind, size.cols) {
            (VisualKind::Line, _) => (start_vcol, false),
            (VisualKind::Char, Some(w)) if size.lines == 1 => (start_vcol + w - 1, false),
            (VisualKind::Char, Some(c)) => (c, false),
            (VisualKind::Block, Some(w)) => (start_vcol + w - 1, false),
            (_, None) => (start_vcol, true),
        };
        let end_col = text.line(end_line).map_or(ByteCol::ZERO, |l| {
            byte_col_at(l, DisplayCol::new(end_vcol), tabstop)
        });
        self.visual = Some(VisualState {
            anchor: cursor,
            kind: size.kind,
        });
        self.mode = Mode::Visual(size.kind);
        let end = Position::new(end_line, end_col);
        if to_end {
            self.window.set_cursor(end, END_OF_LINE);
        } else {
            self.window.set_cursor(end, DisplayCol::new(end_vcol));
        }
    }

    // ---------------------------------------------------------------------------------------
    // Visual commands.
    // ---------------------------------------------------------------------------------------

    /// `I` and `A` in Visual mode (`:help v_b_I`, `:help v_b_A`). Outside a block, `I`
    /// inserts at the start of the first line and `A` appends to the last, as in Vim.
    pub(super) fn visual_insert(&mut self, append: bool) {
        let Some(region) = self.selection_region() else {
            return;
        };
        let kind = self.visual_kind();
        self.leave_visual_quietly();
        if kind == Some(VisualKind::Block)
            && let Some(block) = region.block
        {
            let tabstop = self.tabstop();
            let (line, vcol) = (
                region.start.line,
                if append { block.right + 1 } else { block.left },
            );
            if append && block.to_end {
                self.begin_block_append_to_end(region.start.line, region.end.line, block.left);
                return;
            }
            // The insert starts on the first line, padded if it is short.
            let Some(slice) = self.text().and_then(|t| t.line(line)) else {
                return;
            };
            let point = insert_point(slice, vcol, tabstop);
            let pad_needed = !point.before.is_empty() || !point.after.is_empty();
            let Some(text) = self.text() else {
                return;
            };
            let Ok(base) = text.line_to_byte(line) else {
                return;
            };
            let col = if pad_needed && (append || point.range.end > point.range.start) {
                let replacement = format!("{}{}", point.before, point.after);
                let at = point.range.start + point.before.len();
                self.apply_edits(vec![Edit::new(
                    ByteIdx::new(base.get() + point.range.start)
                        ..ByteIdx::new(base.get() + point.range.end),
                    replacement,
                )]);
                at
            } else {
                point.range.start
            };
            self.mode = Mode::Insert;
            self.set_cursor(Position::new(line, ByteCol::new(col)));
            self.begin_block_insert(
                region.start.line,
                region.end.line,
                vcol,
                append,
                Some(block.left),
            );
            return;
        }
        self.mode = Mode::Insert;
        let Some(text) = self.text() else {
            return;
        };
        if append {
            let line = region.end.line;
            let len = text.line_len(line).unwrap_or(0);
            let end = match kind {
                Some(VisualKind::Line) => len,
                _ => {
                    let col = region.end.col.get().min(len);
                    text.line(line)
                        .and_then(|l| crate::core::text::next_grapheme_boundary(l, col))
                        .unwrap_or(len)
                        .min(len)
                }
            };
            self.set_cursor(Position::new(line, ByteCol::new(end)));
        } else {
            let col = match kind {
                Some(VisualKind::Line) => ByteCol::ZERO,
                _ => region.start.col,
            };
            self.set_cursor(Position::new(region.start.line, col));
        }
        self.begin_insert(InsertEntry::Before, 1, false);
    }

    /// `r` in Visual mode: replaces every selected character with `c`.
    pub(super) fn visual_replace(&mut self, c: char) {
        let Some(region) = self.selection_region() else {
            return;
        };
        self.leave_visual_quietly();
        let tabstop = self.tabstop();
        let Some(text) = self.text() else {
            return;
        };
        let mut edits = Vec::new();
        if c == '\n' {
            // Replacing with a line break deletes the text and splits the line.
            if let Some(range) = self.region_range(&region) {
                edits.push(Edit::new(range, "\n"));
            }
        } else if let Some(block) = region.block {
            for l in region.start.line.get()..=region.end.line.get() {
                let line = LineIdx::new(l);
                let Some(slice) = text.line(line) else {
                    continue;
                };
                let Ok(base) = text.line_to_byte(line) else {
                    continue;
                };
                let span = block_span(slice, block, tabstop);
                if span.outer.is_empty() {
                    continue;
                }
                // Every column of the block becomes `c`; parts of split characters outside
                // it stay as spaces.
                let inner_cols = str_width(
                    slice.to_string().get(span.bytes.clone()).unwrap_or(""),
                    tabstop,
                );
                let width = span.pad_start + inner_cols + span.pad_end;
                let width = if inner_cols == 0 && span.bytes.is_empty() {
                    span.pad_start + span.pad_end
                } else {
                    width
                };
                let replacement = format!(
                    "{}{}{}",
                    " ".repeat(span.keep_before),
                    c.to_string().repeat(width),
                    " ".repeat(span.keep_after)
                );
                edits.push(Edit::new(
                    ByteIdx::new(base.get() + span.outer.start)
                        ..ByteIdx::new(base.get() + span.outer.end),
                    replacement,
                ));
            }
        } else {
            for l in region.start.line.get()..=region.end.line.get() {
                let line = LineIdx::new(l);
                let Some(s) = text.line(line).map(|s| s.to_string()) else {
                    continue;
                };
                let Ok(base) = text.line_to_byte(line) else {
                    continue;
                };
                let from = if l == region.start.line.get() && region.kind != MotionKind::Linewise {
                    region.start.col.get()
                } else {
                    0
                };
                let to = if l == region.end.line.get() && region.kind != MotionKind::Linewise {
                    let end = region.end.col.get().min(s.len());
                    text.line(line)
                        .and_then(|sl| crate::core::text::next_grapheme_boundary(sl, end))
                        .unwrap_or(s.len())
                        .min(s.len())
                } else {
                    s.len()
                };
                if from >= to {
                    continue;
                }
                let old = s.get(from..to).unwrap_or("");
                let n = crate::core::text::Graphemes::new(RopeSlice::from(old)).count();
                edits.push(Edit::new(
                    ByteIdx::new(base.get() + from)..ByteIdx::new(base.get() + to),
                    c.to_string().repeat(n),
                ));
            }
        }
        if !edits.is_empty() && self.apply_edits(edits).is_none() {
            return;
        }
        let start = match region.block {
            Some(block) => {
                let line = region.start.line;
                let col = self
                    .text()
                    .and_then(|t| t.line(line))
                    .map_or(ByteCol::ZERO, |l| {
                        byte_col_at(l, DisplayCol::new(block.left), tabstop)
                    });
                Position::new(line, col)
            }
            None if region.kind == MotionKind::Linewise => {
                Position::new(region.start.line, ByteCol::ZERO)
            }
            None => region.start,
        };
        let start = self.clamped(start);
        self.set_cursor(start);
    }

    /// `J` and `gJ` in Visual mode: joins the selected lines, at least two.
    pub(super) fn visual_join(&mut self, spaces: bool) {
        let Some(region) = self.selection_region() else {
            return;
        };
        self.leave_visual_quietly();
        let last = self.text().map_or(0, |t| t.last_line().get());
        let first = region.start.line;
        let mut n = region.end.line.get() - first.get() + 1;
        if n < 2 {
            if first.get() >= last {
                self.fail();
                return;
            }
            n = 2;
        }
        self.join_lines(first, n, spaces);
    }

    /// `p` and `P` in Visual mode (`:help v_p`): the selection is replaced with the register;
    /// with `p` the deleted text goes to the unnamed register.
    pub(super) fn visual_put(
        &mut self,
        register: Option<RegisterName>,
        count: usize,
        keep_register: bool,
    ) {
        let name = self.put_register(register);
        let resume = super::repeat::Resume::Command(crate::core::edit::NormalCommand::Action {
            action: crate::core::edit::Action::VisualPut { keep_register },
            count: std::num::NonZeroUsize::new(count),
            register,
        });
        if self.needs_clipboard(name, resume) {
            return;
        }
        let value = self.registers.get(name);
        let Some(region) = self.operator_selection_region() else {
            return;
        };
        let Some(value) = value else {
            self.leave_visual_quietly();
            self.error(format!("E353: Nothing in register {}", name.to_char()));
            return;
        };
        // Checked before the selection is deleted.
        if !self.check_repeated_size(super::normal::put_size(&value), count) {
            self.leave_visual_quietly();
            return;
        }
        self.leave_visual_quietly();
        let lines_before = self.text().map_or(0, Text::len_lines);
        let delete_register = if keep_register {
            Some(RegisterName::BlackHole)
        } else {
            None
        };
        let last_before = self.text().map_or(0, |t| t.last_line().get());
        if !self.op_delete(&region, delete_register, false) {
            return;
        }
        let cursor = self.window.cursor();
        match (region.kind, value.kind()) {
            (MotionKind::Linewise, _) => {
                let value = match value.kind() {
                    RegisterKind::Linewise => value,
                    _ => RegisterValue::new(value.lines().to_vec(), RegisterKind::Linewise),
                };
                // Deleting the last lines leaves the cursor above them: put below.
                let below = region.end.line.get() >= last_before && region.start.line.get() > 0;
                if lines_before == region.end.line.get() - region.start.line.get() + 1 {
                    // Every line was deleted: the empty line left is replaced.
                    self.put_value(&value, count, PutStyle::default());
                    self.delete_first_empty_line();
                } else {
                    self.put_value(
                        &value,
                        count,
                        PutStyle {
                            before: !below,
                            ..PutStyle::default()
                        },
                    );
                }
            }
            (_, RegisterKind::Linewise) => {
                // Linewise text replacing characters goes on lines of its own.
                let Some(text) = self.text() else {
                    return;
                };
                let Ok(at) = text.position_to_byte(cursor) else {
                    return;
                };
                let mut block = String::from("\n");
                for _ in 0..count {
                    for line in value.lines() {
                        block.push_str(line);
                        block.push('\n');
                    }
                }
                if self.apply_edits(vec![Edit::insert(at, block)]).is_some() {
                    let line = LineIdx::new(cursor.line.get() + 1);
                    self.put_cursor_on_line(line, true);
                }
            }
            _ => {
                let len = self
                    .text()
                    .and_then(|t| t.line_len(cursor.line))
                    .unwrap_or(0);
                // At the end of the line the cursor moved back over the deleted text: put
                // after it.
                let after = cursor.col < region.start.col && cursor.line == region.start.line
                    || (len > 0 && region.start.col.get() >= len);
                self.put_value(
                    &value,
                    count,
                    PutStyle {
                        before: !after,
                        ..PutStyle::default()
                    },
                );
            }
        }
    }

    /// Removes the empty first line left when a linewise put replaced every line.
    fn delete_first_empty_line(&mut self) {
        let Some(text) = self.text() else {
            return;
        };
        if text.line_len(LineIdx::ZERO) == Some(0) && text.len_lines() > 1 {
            let cursor = self.window.cursor();
            if self
                .apply_edits(vec![Edit::delete(ByteIdx::new(0)..ByteIdx::new(1))])
                .is_some()
            {
                let line = LineIdx::new(cursor.line.get().saturating_sub(1));
                self.put_cursor_on_line(line, true);
            }
        }
    }
}
