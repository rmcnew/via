//! Drawing the editor (design §8.2, AGENTS §8.4).
//!
//! Rendering is a pure function of the editor state: it reads [`Editor`] and writes ratatui
//! cells, and never mutates state, performs I/O, or waits. Buffer text is laid out with
//! `core::text::LineCells`, which turns non-printable characters into visible forms, and every
//! other text goes through [`sanitize`](super::sanitize), so nothing from a file or another
//! program reaches the terminal raw.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position as ScreenPos, Rect};
use ratatui::style::{Color, Modifier, Style};

use super::sanitize::{sanitize_tail, sanitize_to_width};
use crate::core::buffer::LoadState;
use crate::core::edit::Mode;
use crate::core::editor::{Editor, MessageKind};
use crate::core::options::OptionId;
use crate::core::text::{CellContent, DisplayCell, LineCells, display_col_of};

/// Style of visible forms of non-printable characters (Vim's `SpecialKey`).
const SPECIAL: Style = Style::new().fg(Color::Blue);
/// Style of the `~` lines after the end of the buffer (Vim's `EndOfBuffer`).
const END_OF_BUFFER: Style = Style::new().fg(Color::Blue);
/// Style of the status line (Vim's `StatusLine`).
const STATUS_LINE: Style = Style::new().add_modifier(Modifier::REVERSED);
/// Style of error messages (Vim's `ErrorMsg`).
const ERROR: Style = Style::new().fg(Color::White).bg(Color::Red);

/// Width of the `showcmd` area at the right of the command line, as in Vim.
const SHOWCMD_WIDTH: u16 = 11;

/// What drawing the window found out, for the status line and the cursor.
#[derive(Debug, Clone, Copy, Default)]
struct WindowView {
    cursor: Option<ScreenPos>,
    /// The last buffer line shown completely.
    bottom_line: Option<usize>,
}

/// Draws the editor into a frame.
pub fn draw(frame: &mut Frame<'_>, editor: &Editor) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    let has_status = editor.has_status_line() && area.height >= 3;
    let command_row = area.bottom() - 1;
    let text_rows = area.height - 1 - u16::from(has_status);
    let buf = frame.buffer_mut();
    let view = draw_window(
        buf,
        Rect::new(area.x, area.y, area.width, text_rows),
        editor,
    );
    if has_status {
        draw_status_line(
            buf,
            Rect::new(area.x, command_row - 1, area.width, 1),
            editor,
            &view,
        );
    }
    let command_cursor =
        draw_command_line(buf, Rect::new(area.x, command_row, area.width, 1), editor);
    let cursor = match editor.mode() {
        Mode::CommandLine => Some(command_cursor),
        Mode::Normal => view.cursor,
    };
    if let Some(cursor) = cursor {
        frame.set_cursor_position(cursor);
    }
}

fn put(buf: &mut Buffer, x: u16, y: u16, symbol: &str, style: Style) {
    if let Some(cell) = buf.cell_mut((x, y)) {
        cell.set_symbol(symbol).set_style(style);
    }
}

fn put_str(buf: &mut Buffer, x: u16, y: u16, text: &str, style: Style) {
    // `text` is already sanitized and fits; set_string also skips control characters.
    buf.set_string(x, y, text, style);
}

fn fill(buf: &mut Buffer, rect: Rect, style: Style) {
    for y in rect.top()..rect.bottom() {
        for x in rect.left()..rect.right() {
            put(buf, x, y, " ", style);
        }
    }
}

/// Converts a column within a rectangle to a screen coordinate, if it is inside.
fn col(rect: Rect, x: usize) -> Option<u16> {
    u16::try_from(x)
        .ok()
        .filter(|&x| x < rect.width)
        .map(|x| rect.x + x)
}

/// Draws one column of a splittable cell (a tab or a visible form).
fn draw_piece(buf: &mut Buffer, x: u16, y: u16, cell: &DisplayCell<'_>, index: usize) {
    match &cell.content {
        CellContent::Tab => put(buf, x, y, " ", Style::default()),
        CellContent::Visible(form) => {
            let piece = form.get(index..=index).unwrap_or(" ");
            put(buf, x, y, piece, SPECIAL);
        }
        CellContent::Text(_) => {}
    }
}

/// Draws a grapheme that may be wider than one column.
fn draw_grapheme(buf: &mut Buffer, x: u16, y: u16, grapheme: &str, width: usize, room: usize) {
    if width > room {
        // Only possible in a window narrower than the character.
        put(buf, x, y, ">", SPECIAL);
        return;
    }
    put(buf, x, y, grapheme, Style::default());
    for i in 1..width {
        if let Some(cell) = u16::try_from(i).ok().and_then(|i| buf.cell_mut((x + i, y))) {
            cell.reset();
        }
    }
}

fn draw_window(buf: &mut Buffer, rect: Rect, editor: &Editor) -> WindowView {
    let mut view = WindowView::default();
    if rect.height == 0 {
        return view;
    }
    fill(buf, rect, Style::default());
    let Some(buffer) = editor.current_buffer() else {
        return view;
    };
    let window = editor.window();
    let context = editor.option_context();
    let options = editor.options();
    let tabstop = usize::try_from(options.number(OptionId::TabStop, context)).unwrap_or(8);
    let wrap = options.flag(OptionId::Wrap, context);
    let text = buffer.text();
    let cursor = window.cursor();
    let width = usize::from(rect.width);
    let mut y = rect.y;
    let mut line = window.top_line();

    while y < rect.bottom() {
        let Some(slice) = text.line(line) else { break };
        let cursor_col = (line == cursor.line).then_some(cursor.col);
        if cursor_col.is_some() && slice.len_bytes() == 0 {
            view.cursor = Some(ScreenPos::new(rect.x, y));
        }
        let mut fully_drawn = true;
        if wrap {
            let mut x = 0usize;
            for cell in LineCells::new(slice, tabstop) {
                let is_cursor = cursor_col == Some(cell.byte);
                match &cell.content {
                    CellContent::Text(grapheme) => {
                        let w = cell.width.min(width);
                        if x + w > width {
                            // A wide character that does not fit moves to the next row.
                            if let Some(sx) = col(rect, x) {
                                put(buf, sx, y, ">", SPECIAL);
                            }
                            y += 1;
                            x = 0;
                            if y >= rect.bottom() {
                                fully_drawn = false;
                                break;
                            }
                        }
                        if let Some(sx) = col(rect, x) {
                            draw_grapheme(buf, sx, y, grapheme, cell.width, width - x);
                            if is_cursor {
                                view.cursor = Some(ScreenPos::new(sx, y));
                            }
                        }
                        x += w;
                    }
                    CellContent::Tab | CellContent::Visible(_) => {
                        for index in 0..cell.width {
                            if x == width {
                                y += 1;
                                x = 0;
                                if y >= rect.bottom() {
                                    fully_drawn = false;
                                    break;
                                }
                            }
                            if let Some(sx) = col(rect, x) {
                                draw_piece(buf, sx, y, &cell, index);
                                // In Normal mode the cursor sits on the last column of a tab
                                // and on the first column of a visible form, as in Vim.
                                let cursor_here = match cell.content {
                                    CellContent::Tab => index + 1 == cell.width,
                                    _ => index == 0,
                                };
                                if is_cursor && cursor_here {
                                    view.cursor = Some(ScreenPos::new(sx, y));
                                }
                            }
                            x += 1;
                        }
                        if !fully_drawn {
                            break;
                        }
                    }
                }
            }
        } else {
            let left = window.left_col().get();
            for cell in LineCells::new(slice, tabstop) {
                let start = cell.col.get();
                let end = start + cell.width;
                if end <= left {
                    continue;
                }
                if start >= left + width {
                    break;
                }
                let is_cursor = cursor_col == Some(cell.byte);
                match &cell.content {
                    CellContent::Text(grapheme) if start >= left && end <= left + width => {
                        if let Some(sx) = col(rect, start - left) {
                            draw_grapheme(buf, sx, y, grapheme, cell.width, width - (start - left));
                            if is_cursor {
                                view.cursor = Some(ScreenPos::new(sx, y));
                            }
                        }
                    }
                    CellContent::Text(_) => {
                        // A wide character cut by an edge of the window: show its visible part
                        // as markers, as Vim does with 'listchars' precedes and extends.
                        let marker = if start < left { "<" } else { ">" };
                        let (first, last) = (start.max(left), end.min(left + width));
                        for c in first..last {
                            if let Some(sx) = col(rect, c - left) {
                                put(buf, sx, y, marker, SPECIAL);
                            }
                        }
                        // The editor scrolls so that the cursor's cell is whole; should it be
                        // cut anyway (a window narrower than the character), the cursor stays
                        // on its first visible column rather than disappearing.
                        if is_cursor && let Some(sx) = col(rect, first - left) {
                            view.cursor = Some(ScreenPos::new(sx, y));
                        }
                    }
                    CellContent::Tab | CellContent::Visible(_) => {
                        let (first, last) = (start.max(left), end.min(left + width));
                        for c in first..last {
                            if let Some(sx) = col(rect, c - left) {
                                draw_piece(buf, sx, y, &cell, c - start);
                            }
                        }
                        if is_cursor && first < last {
                            // In Normal mode the cursor sits on the last column of a tab and on
                            // the first column of a visible form, as in Vim; if that column is
                            // cut off, on the nearest one shown.
                            let want = match cell.content {
                                CellContent::Tab => end - 1,
                                _ => start,
                            };
                            if let Some(sx) = col(rect, want.clamp(first, last - 1) - left) {
                                view.cursor = Some(ScreenPos::new(sx, y));
                            }
                        }
                    }
                }
            }
        }
        if !fully_drawn {
            break;
        }
        view.bottom_line = Some(line.get());
        y += 1;
        line = line.saturating_add(1);
    }
    while y < rect.bottom() {
        put(buf, rect.x, y, "~", END_OF_BUFFER);
        y += 1;
    }
    view
}

fn draw_status_line(buf: &mut Buffer, rect: Rect, editor: &Editor, view: &WindowView) {
    fill(buf, rect, STATUS_LINE);
    let Some(buffer) = editor.current_buffer() else {
        return;
    };
    let window = editor.window();
    let text = buffer.text();
    let cursor = window.cursor();
    let mut name = format!(" {}", buffer.display_name());
    if buffer.file().read_only {
        name.push_str(" [RO]");
    }
    if buffer.load_state() == LoadState::New {
        name.push_str(" [New]");
    }

    let line_len = text.line_len(cursor.line).unwrap_or(0);
    let tabstop = usize::try_from(
        editor
            .options()
            .number(OptionId::TabStop, editor.option_context()),
    )
    .unwrap_or(8);
    let column = if line_len == 0 {
        "0-1".to_string()
    } else {
        let byte = cursor.col.get() + 1;
        let virtual_col = text.line(cursor.line).map_or(byte, |slice| {
            let start = display_col_of(slice, cursor.col, tabstop).get();
            let tab = slice.get_byte(cursor.col.get()) == Some(b'\t');
            let width = if tab {
                crate::core::text::tab_width(display_col_of(slice, cursor.col, tabstop), tabstop)
            } else {
                1
            };
            start + width
        });
        if virtual_col == byte {
            byte.to_string()
        } else {
            format!("{byte}-{virtual_col}")
        }
    };
    let ruler = format!("{},{column}", cursor.line.get() + 1);

    let last = text.last_line().get();
    let top = window.top_line().get();
    let bottom = view.bottom_line.unwrap_or(top);
    let position = match (top == 0, bottom >= last) {
        (true, true) => "All".to_string(),
        (true, false) => "Top".to_string(),
        (false, true) => "Bot".to_string(),
        (false, false) => {
            let below = last - bottom;
            format!("{}%", top * 100 / (top + below))
        }
    };
    let width = usize::from(rect.width);
    // Vim's default ruler pads the position to 14 columns; narrow windows get a compact form.
    let padded = format!("{ruler:<14} {position} ");
    let right = if padded.len() * 2 <= width {
        padded
    } else {
        format!("{ruler} {position} ")
    };
    let right_width = right.len().min(width);
    let left = sanitize_to_width(&name, width.saturating_sub(right_width + 1));
    put_str(buf, rect.x, rect.y, &left, STATUS_LINE);
    if let Some(x) = col(rect, width - right_width) {
        put_str(buf, x, rect.y, &right, STATUS_LINE);
    }
}

/// Draws the command line and returns where its cursor goes in Command-line mode.
fn draw_command_line(buf: &mut Buffer, rect: Rect, editor: &Editor) -> ScreenPos {
    fill(buf, rect, Style::default());
    let width = usize::from(rect.width);
    if editor.mode() == Mode::CommandLine {
        let shown = sanitize_tail(editor.command_line(), width.saturating_sub(2));
        put_str(buf, rect.x, rect.y, ":", Style::default());
        put_str(buf, rect.x + 1, rect.y, &shown, Style::default());
        let used = 1 + unicode_width::UnicodeWidthStr::width(shown.as_str());
        return ScreenPos::new(
            rect.x + u16::try_from(used).unwrap_or(0).min(rect.width - 1),
            rect.y,
        );
    }
    let showcmd_x = rect.width.saturating_sub(SHOWCMD_WIDTH);
    let pending = editor.pending_keys();
    if let Some(message) = editor.message() {
        let style = match message.kind() {
            MessageKind::Error => ERROR,
            MessageKind::Info => Style::default(),
        };
        // The showcmd area is kept free only while a command is being typed.
        let room = if pending.is_empty() {
            width
        } else {
            usize::from(showcmd_x).saturating_sub(1)
        };
        let shown = sanitize_to_width(message.text(), room);
        put_str(buf, rect.x, rect.y, &shown, style);
    }
    if !pending.is_empty() && showcmd_x > 0 {
        let shown = sanitize_to_width(pending, usize::from(SHOWCMD_WIDTH - 1));
        put_str(buf, rect.x + showcmd_x, rect.y, &shown, Style::default());
    }
    ScreenPos::new(rect.x, rect.y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::buffer::FileMetadata;
    use crate::core::clock::ManualClock;
    use crate::core::editor::EditorConfig;
    use crate::core::event::{Effect, Event, LoadedFile, ServiceMessage, TerminalEvent};
    use crate::core::keymap::{NotationContext, parse_keys};
    use crate::core::location::{EnvPath, Location};
    use crate::core::options::OptionValue;
    use crate::core::text::{Text, is_unprintable};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::sync::Arc;

    fn editor(
        text: &str,
        name: &str,
        width: u16,
        height: u16,
        options: &[(OptionId, OptionValue)],
    ) -> Editor {
        let mut config = EditorConfig {
            width,
            height,
            ..EditorConfig::default()
        };
        for (id, value) in options {
            let _ = config.options.set_global(*id, value.clone());
        }
        let mut editor = Editor::new(config, Arc::new(ManualClock::default()));
        let path = EnvPath::new(name).expect("absolute path");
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
        editor
    }

    fn keys(editor: &mut Editor, notation: &str) {
        for key in parse_keys(notation, NotationContext::default()).expect("valid notation") {
            let _ = editor.handle(Event::Terminal(TerminalEvent::Key(key)));
        }
    }

    /// Renders the editor and returns the screen as text, with the cursor marked by `█` in a
    /// line below the screen.
    fn screen(editor: &Editor) -> String {
        let (width, height) = editor.screen_size();
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test backend");
        let buffer = terminal
            .draw(|frame| draw(frame, editor))
            .expect("draw")
            .buffer
            .clone();
        let backend = terminal.backend();
        let cursor = backend.cursor_visible().then(|| {
            format!(
                "cursor: {},{}",
                backend.cursor_position().x,
                backend.cursor_position().y
            )
        });
        let mut lines: Vec<String> = (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer.cell((x, y)).map_or(" ", |c| c.symbol()).to_string())
                    .collect::<String>()
            })
            .collect();
        lines.push(cursor.unwrap_or_else(|| "cursor: hidden".into()));
        lines.join("\n")
    }

    fn cells(editor: &Editor) -> Vec<String> {
        let (width, height) = editor.screen_size();
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test backend");
        let frame = terminal.draw(|frame| draw(frame, editor)).expect("draw");
        frame
            .buffer
            .content()
            .iter()
            .map(|c| c.symbol().to_string())
            .collect()
    }

    #[test]
    fn escape_sequences_in_file_content_are_shown_visibly() {
        let text = "safe\n\u{1b}[2J\u{1b}]0;pwned\u{7}\nC1:\u{9b}31m bidi:\u{202e}gnp.exe";
        let editor = editor(text, "/tmp/x.txt", 40, 6, &[]);
        insta::assert_snapshot!(screen(&editor));
    }

    #[test]
    fn tabs_wide_characters_and_wrapping() {
        let text = "a\tb\tc\n界界界界界界\nwrapping line that is longer than the window";
        let editor = editor(text, "/w.txt", 12, 9, &[]);
        insta::assert_snapshot!(screen(&editor));
    }

    #[test]
    fn tabs_at_every_column() {
        let text = (0..8)
            .map(|i| format!("{}\tx", "-".repeat(i)))
            .collect::<Vec<_>>()
            .join("\n");
        let editor = editor(
            &text,
            "/t.txt",
            20,
            11,
            &[(OptionId::TabStop, OptionValue::Number(4))],
        );
        insta::assert_snapshot!(screen(&editor));
    }

    #[test]
    fn nowrap_cuts_a_wide_character_at_the_right_edge() {
        // Nine columns of x, then a wide character that would need columns 9 and 10.
        let text = format!("{}界end\nshort", "x".repeat(9));
        let editor = editor(
            &text,
            "/n.txt",
            10,
            5,
            &[(OptionId::Wrap, OptionValue::Bool(false))],
        );
        insta::assert_snapshot!(screen(&editor));
    }

    /// Renders the editor and returns the cursor position and the symbol under it, or `None`
    /// if the cursor is hidden.
    fn cursor_cell(editor: &Editor) -> Option<(u16, u16, String)> {
        let (width, height) = editor.screen_size();
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test backend");
        let buffer = terminal
            .draw(|frame| draw(frame, editor))
            .expect("draw")
            .buffer
            .clone();
        let backend = terminal.backend();
        if !backend.cursor_visible() {
            return None;
        }
        let at = backend.cursor_position();
        let symbol = buffer.cell((at.x, at.y)).map(|c| c.symbol().to_string())?;
        Some((at.x, at.y, symbol))
    }

    fn nowrap() -> [(OptionId, OptionValue); 1] {
        [(OptionId::Wrap, OptionValue::Bool(false))]
    }

    #[test]
    fn nowrap_shows_the_cursor_on_a_wide_character_at_the_right_edge() {
        // Finding M0-1.5. The cursor starts on the first non-blank, 界, which would take
        // display columns 9 and 10 of a 10-column window.
        let editor = editor("         界x", "/n.txt", 10, 5, &nowrap());
        let (_, y, symbol) = cursor_cell(&editor).expect("the cursor is shown");
        assert_eq!((y, symbol.as_str()), (0, "界"));
    }

    #[test]
    fn nowrap_shows_the_cursor_on_a_tab_at_the_right_edge() {
        // The cursor starts on the tab (the line is blank), which takes display columns 8 to
        // 15; it sits on the tab's last column.
        let editor = editor("        \t", "/n.txt", 10, 5, &nowrap());
        let (x, y, _) = cursor_cell(&editor).expect("the cursor is shown");
        let left = editor.window().left_col().get();
        assert_eq!((usize::from(x) + left, y), (15, 0));
    }

    #[test]
    fn a_cut_cell_under_the_cursor_still_shows_the_cursor() {
        // A window narrower than the character cannot show it whole.
        let wide = editor("界", "/n.txt", 1, 5, &nowrap());
        assert_eq!(cursor_cell(&wide), Some((0, 0, ">".to_string())));
        // A tab wider than the window: the cursor goes to the nearest column shown.
        let options = [
            (OptionId::Wrap, OptionValue::Bool(false)),
            (OptionId::TabStop, OptionValue::Number(16)),
        ];
        let tab = editor("\t", "/n.txt", 4, 5, &options);
        assert!(cursor_cell(&tab).is_some());
    }

    #[test]
    fn pending_keys_show_in_the_showcmd_area() {
        let mut editor = editor("x", "/p.txt", 30, 4, &[]);
        keys(&mut editor, "12g");
        insta::assert_snapshot!(screen(&editor));
    }

    #[test]
    fn empty_buffer_and_very_long_lines() {
        let editor_empty = editor("", "/empty.txt", 20, 5, &[]);
        insta::assert_snapshot!("empty_buffer", screen(&editor_empty));
        let long = "y".repeat(10_000);
        let editor_long = editor(&long, "/long.txt", 20, 5, &[]);
        insta::assert_snapshot!("very_long_line", screen(&editor_long));
    }

    #[test]
    fn command_line_mode_shows_the_typed_command() {
        let mut editor = editor("x", "/c.txt", 20, 4, &[]);
        keys(&mut editor, ":qa");
        insta::assert_snapshot!(screen(&editor));
    }

    #[test]
    fn no_widget_lets_hostile_text_through() {
        // Every C0 and C1 control, DEL, escape sequences, and bidirectional controls, in the
        // buffer, in the file name, in a message, and on the command line.
        let hostile: String = (0u32..0x20)
            .chain(0x7f..0xa0)
            .chain([0x061c, 0x200e, 0x200f, 0x202a, 0x202e, 0x2066, 0x2069])
            .filter_map(char::from_u32)
            .filter(|c| *c != '\n')
            .collect();
        let mut name = "/".to_string();
        name.push_str(&hostile.replace(['\0', '/'], "_"));
        let mut editor = editor(&format!("{hostile}\n{hostile}"), &name, 30, 8, &[]);
        let check = |editor: &Editor| {
            for symbol in cells(editor) {
                assert!(
                    !symbol.chars().any(|c| c.is_control() || is_unprintable(c)),
                    "unsafe cell {symbol:?}"
                );
            }
        };
        check(&editor);
        keys(&mut editor, ":");
        let _ = editor.handle(Event::Terminal(TerminalEvent::Paste(hostile.clone())));
        check(&editor);
        keys(&mut editor, "<CR>");
        check(&editor); // the E492 message repeats the hostile command
    }
}
