//! Windows: views onto buffers (design §8.1).
//!
//! M0 has one window; the split tree and tab pages arrive in M2.9.

use crate::core::buffer::BufferId;
use crate::core::marks::JumpList;
use crate::core::options::LocalOptions;
use crate::core::text::{DisplayCol, LineIdx, Position};

/// A view onto a buffer, with its own cursor and scroll position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    buffer: BufferId,
    cursor: Position,
    curswant: DisplayCol,
    top_line: LineIdx,
    left_col: DisplayCol,
    width: usize,
    height: usize,
    options: LocalOptions,
    jumps: JumpList,
}

impl Window {
    /// Creates a window showing `buffer` in an area of `width` by `height` cells.
    #[must_use]
    pub fn new(buffer: BufferId, width: usize, height: usize) -> Self {
        Self {
            buffer,
            cursor: Position::default(),
            curswant: DisplayCol::ZERO,
            top_line: LineIdx::ZERO,
            left_col: DisplayCol::ZERO,
            width: width.max(1),
            height: height.max(1),
            options: LocalOptions::default(),
            jumps: JumpList::default(),
        }
    }

    /// Returns the buffer shown.
    #[must_use]
    pub fn buffer(&self) -> BufferId {
        self.buffer
    }

    /// Returns the cursor position.
    #[must_use]
    pub fn cursor(&self) -> Position {
        self.cursor
    }

    /// Returns the display column the cursor tries to keep when moving vertically.
    #[must_use]
    pub fn curswant(&self) -> DisplayCol {
        self.curswant
    }

    /// Returns the first buffer line shown.
    #[must_use]
    pub fn top_line(&self) -> LineIdx {
        self.top_line
    }

    /// Returns the first display column shown when lines do not wrap.
    #[must_use]
    pub fn left_col(&self) -> DisplayCol {
        self.left_col
    }

    /// Returns the width of the text area in cells; at least one.
    #[must_use]
    pub fn width(&self) -> usize {
        self.width
    }

    /// Returns the height of the text area in rows; at least one.
    #[must_use]
    pub fn height(&self) -> usize {
        self.height
    }

    /// Returns the window-local option values.
    #[must_use]
    pub fn options(&self) -> &LocalOptions {
        &self.options
    }

    /// Returns the window-local option values for changing.
    pub(crate) fn options_mut(&mut self) -> &mut LocalOptions {
        &mut self.options
    }

    /// Shows another buffer, resetting the cursor and scroll position.
    /// Returns the jump list.
    #[must_use]
    pub fn jumps(&self) -> &JumpList {
        &self.jumps
    }

    /// Returns the jump list for changing.
    pub(crate) fn jumps_mut(&mut self) -> &mut JumpList {
        &mut self.jumps
    }

    pub(crate) fn set_buffer(&mut self, buffer: BufferId) {
        self.buffer = buffer;
        self.cursor = Position::default();
        self.curswant = DisplayCol::ZERO;
        self.top_line = LineIdx::ZERO;
        self.left_col = DisplayCol::ZERO;
    }

    /// Moves the cursor and records the display column to keep (`curswant`).
    pub(crate) fn set_cursor(&mut self, cursor: Position, curswant: DisplayCol) {
        self.cursor = cursor;
        self.curswant = curswant;
    }

    /// Moves the cursor without changing `curswant` (vertical motions).
    pub(crate) fn set_cursor_keep_curswant(&mut self, cursor: Position) {
        self.cursor = cursor;
    }

    /// Sets the first buffer line shown.
    pub(crate) fn set_top_line(&mut self, top: LineIdx) {
        self.top_line = top;
    }

    /// Sets the first display column shown.
    pub(crate) fn set_left_col(&mut self, left: DisplayCol) {
        self.left_col = left;
    }

    /// Changes the size of the text area.
    pub(crate) fn resize(&mut self, width: usize, height: usize) {
        self.width = width.max(1);
        self.height = height.max(1);
    }
}
