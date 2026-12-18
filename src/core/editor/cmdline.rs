//! The command line (`:help cmdline.txt`) and the ex commands that end the editor; the file
//! commands are in `files`.

use crate::core::edit::{Count, Mode};
use crate::core::event::{Effect, ExitStatus};
use crate::core::ex::{self, ExAction, ExError};
use crate::core::keymap::{Key, KeyInput};

use super::files::AfterWrite;
use super::{Editor, MAX_COMMAND_LINE};

impl Editor {
    /// `:` (`:help :`); a count enters a range of that many lines.
    pub(super) fn enter_command_line(&mut self, count: Option<Count>) {
        if self.visual.is_some() {
            // Visual ranges arrive with ranges (plan M2.1).
            self.leave_visual_quietly();
        }
        self.command_line.clear();
        if let Some(count) = count {
            if count.get() == 1 {
                self.command_line.push('.');
            } else {
                self.command_line
                    .push_str(&format!(".,.+{}", count.get() - 1));
            }
        }
        self.mode = Mode::CommandLine;
        self.redraw = true;
    }

    pub(super) fn command_line_key(&mut self, key: KeyInput) {
        let ctrl_c = key == KeyInput::ctrl('c');
        match key.code() {
            Key::Esc if key.modifiers().is_empty() => self.leave_command_line(),
            _ if ctrl_c => self.leave_command_line(),
            Key::Enter => {
                let line = std::mem::take(&mut self.command_line);
                self.mode = Mode::Normal;
                if !line.trim().is_empty() {
                    let sensitive = self.in_skip_listed_buffer();
                    self.registers.set_last_command(&line, sensitive);
                }
                self.run_ex(&line);
                self.return_to_insert();
                self.after_command();
            }
            Key::Backspace => {
                if self.command_line.pop().is_none() {
                    self.leave_command_line();
                }
            }
            _ if key == KeyInput::ctrl('u') => self.command_line.clear(),
            // Alt and Super combinations have no meaning here (there are no mappings yet) and
            // type nothing, rather than inserting the plain character. A character that would
            // make the command line too long is not typed either.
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
    }

    /// Pastes the first line of `text` into the command line. A paste that would make the
    /// command line longer than [`MAX_COMMAND_LINE`] is refused whole, so that a cut-off
    /// command is never run.
    pub(super) fn paste_command_line(&mut self, text: &str) {
        let first_line = text.split(['\n', '\r']).next().unwrap_or("");
        if self.command_line.len().saturating_add(first_line.len()) > MAX_COMMAND_LINE {
            return;
        }
        self.command_line.push_str(first_line);
    }

    fn leave_command_line(&mut self) {
        self.command_line.clear();
        self.mode = Mode::Normal;
        self.return_to_insert();
    }

    /// A command line entered with `<C-o>:` returns to Insert mode (`:help i_CTRL-O`).
    fn return_to_insert(&mut self) {
        if self.mode == Mode::Normal && self.insert.is_some() && self.exit.is_none() {
            self.resume_insert();
        }
    }

    fn run_ex(&mut self, line: &str) {
        match ex::run(line) {
            Ok(ExAction::Nothing) => {}
            Ok(ExAction::Quit { force } | ExAction::QuitAll { force }) => self.quit(force),
            Ok(ExAction::Write { force, file }) => {
                self.write_command(force, file.as_deref(), AfterWrite::Nothing);
            }
            Ok(ExAction::WriteQuit {
                force,
                file,
                only_if_modified,
            }) => self.write_quit_command(force, file.as_deref(), only_if_modified),
            Ok(ExAction::Edit { force, file }) => self.edit_command(force, file.as_deref()),
            Ok(ExAction::Recover { force, file }) => self.recover_command(force, file.as_deref()),
            Ok(ExAction::DebugPanic) => {
                #[cfg(feature = "test-util")]
                if self.test_hooks {
                    // A deliberate crash for the forced-panic test (plan M0.8).
                    panic!("DebugPanic: crash requested by a test");
                }
                self.ex_error(&ExError::NotACommand {
                    line: line.trim_start_matches(':').trim().to_string(),
                });
            }
            Err(error) => self.ex_error(&error),
        }
    }

    fn ex_error(&mut self, error: &ExError) {
        self.error(error.to_string());
    }

    /// `:q`, `:qa`, and `ZQ`: exits, unless a buffer has changes and `force` is not given
    /// (E37 and E162).
    pub(super) fn quit(&mut self, force: bool) {
        if !force {
            let current = self.window.buffer();
            if self.current_buffer().is_some_and(|b| b.is_modified()) {
                self.error("E37: No write since last change (add ! to override)");
                return;
            }
            if let Some(other) = self
                .buffers
                .iter()
                .find(|(id, b)| *id != current && b.is_modified())
                .map(|(_, b)| b.display_name())
            {
                self.error(format!(
                    "E162: No write since last change for buffer \"{other}\""
                ));
                return;
            }
        }
        self.exit = Some(ExitStatus::SUCCESS);
        self.effects.push(Effect::Exit(ExitStatus::SUCCESS));
    }

    /// `ZZ`: writes the buffer if it changed, then exits (`:help ZZ`).
    pub(super) fn write_quit(&mut self) {
        self.run_ex("xit");
    }
}
