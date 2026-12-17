//! Ex commands (design §7.1).
//!
//! A command line is parsed into a name, a `!`, and arguments, and the name is looked up in a
//! registry of [`CommandSpec`]s with Vim's abbreviation rules (`:q`, `:qu`, `:quit`). Handlers
//! turn a parsed command into an [`ExAction`] that the editor carries out, so this module stays
//! free of editor state. Ranges and the rest of the grammar arrive in M2.1, and `++opt` and
//! `+cmd` arguments in M2.6.

/// A command line split into its parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExCommand<'a> {
    /// The command name as typed (`q`).
    pub name: &'a str,
    /// Whether `!` followed the name.
    pub bang: bool,
    /// The rest of the line, trimmed.
    pub args: &'a str,
}

/// What an ex command asks the editor to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExAction {
    /// Do nothing (an empty command line).
    Nothing,
    /// Close the window, or quit if it is the last one (`:quit`).
    Quit {
        /// `:quit!`: discard changes.
        force: bool,
    },
    /// Quit the editor (`:qall`).
    QuitAll {
        /// `:qall!`: discard changes.
        force: bool,
    },
    /// Write the buffer (`:write`).
    Write {
        /// `:write!`: write even if the file is read-only, changed, or exists.
        force: bool,
        /// The file to write, if not the buffer's own.
        file: Option<String>,
    },
    /// Write the buffer, then quit (`:wq`, and `:xit` and `:exit`, which write only a
    /// modified buffer).
    WriteQuit {
        /// Write and quit even when that would otherwise fail.
        force: bool,
        /// The file to write, if not the buffer's own.
        file: Option<String>,
        /// `:xit`: write only if the buffer is modified.
        only_if_modified: bool,
    },
    /// Edit a file, or the buffer's file again (`:edit`).
    Edit {
        /// `:edit!`: discard changes.
        force: bool,
        /// The file to edit; `None` for the buffer's own.
        file: Option<String>,
    },
    /// Recover a file from its recovery data (`:recover`).
    Recover {
        /// `:recover!`: discard changes to the buffer.
        force: bool,
        /// The file to recover; `None` for the buffer's own.
        file: Option<String>,
    },
    /// Panic on purpose, to test crash handling. Exists only with the `test-util` feature and
    /// works only when test hooks are enabled.
    DebugPanic,
}

/// An error in an ex command, with Vim's message and number.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExError {
    /// No command has this name.
    #[error("E492: Not an editor command: {line}")]
    NotACommand {
        /// The command line as typed.
        line: String,
    },
    /// The command does not take `!`.
    #[error("E477: No ! allowed")]
    NoBangAllowed,
    /// The command takes no arguments, but some were given.
    #[error("E488: Trailing characters: {args}")]
    TrailingCharacters {
        /// The unexpected text.
        args: String,
    },
    /// More than one file name was given.
    #[error("E172: Only one file name allowed")]
    OnlyOneFileName,
    /// A form of the command that a later version supports.
    #[error("vied: {form} is not supported yet")]
    NotSupported {
        /// What was typed.
        form: String,
    },
}

/// The definition of one ex command.
#[derive(Debug, Clone, Copy)]
pub struct CommandSpec {
    name: &'static str,
    min_abbrev: usize,
    accepts_bang: bool,
    handler: fn(&ExCommand<'_>) -> Result<ExAction, ExError>,
}

impl CommandSpec {
    /// Returns the full name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// Returns the shortest abbreviation, such as `q` for `quit`.
    #[must_use]
    pub fn abbreviation(&self) -> &'static str {
        self.name.get(..self.min_abbrev).unwrap_or(self.name)
    }

    fn matches(&self, typed: &str) -> bool {
        typed.len() >= self.min_abbrev && self.name.starts_with(typed)
    }
}

fn no_args(command: &ExCommand<'_>) -> Result<(), ExError> {
    if command.args.is_empty() {
        Ok(())
    } else {
        Err(ExError::TrailingCharacters {
            args: command.args.to_string(),
        })
    }
}

fn quit(command: &ExCommand<'_>) -> Result<ExAction, ExError> {
    no_args(command)?;
    Ok(ExAction::Quit {
        force: command.bang,
    })
}

fn quit_all(command: &ExCommand<'_>) -> Result<ExAction, ExError> {
    no_args(command)?;
    Ok(ExAction::QuitAll {
        force: command.bang,
    })
}

/// Parses a file-name argument: one name, in which `\ ` stands for a space (`:help
/// cmdline-special`).
fn file_arg(command: &ExCommand<'_>) -> Result<Option<String>, ExError> {
    let args = command.args;
    if args.is_empty() {
        return Ok(None);
    }
    if args.starts_with("++") || args.starts_with('+') || args.starts_with('!') {
        return Err(ExError::NotSupported {
            form: format!(":{} {args}", command.name),
        });
    }
    if args.starts_with(">>") {
        return Err(ExError::NotSupported {
            form: format!(":{} >>", command.name),
        });
    }
    let mut name = String::with_capacity(args.len());
    let mut chars = args.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(next) if next.is_whitespace() || next == '\\' => name.push(next),
                Some(next) => {
                    name.push('\\');
                    name.push(next);
                }
                None => name.push('\\'),
            },
            c if c.is_whitespace() => return Err(ExError::OnlyOneFileName),
            c => name.push(c),
        }
    }
    Ok(Some(name))
}

fn write(command: &ExCommand<'_>) -> Result<ExAction, ExError> {
    Ok(ExAction::Write {
        force: command.bang,
        file: file_arg(command)?,
    })
}

fn write_quit(command: &ExCommand<'_>) -> Result<ExAction, ExError> {
    Ok(ExAction::WriteQuit {
        force: command.bang,
        file: file_arg(command)?,
        only_if_modified: false,
    })
}

fn xit(command: &ExCommand<'_>) -> Result<ExAction, ExError> {
    Ok(ExAction::WriteQuit {
        force: command.bang,
        file: file_arg(command)?,
        only_if_modified: true,
    })
}

fn edit(command: &ExCommand<'_>) -> Result<ExAction, ExError> {
    Ok(ExAction::Edit {
        force: command.bang,
        file: file_arg(command)?,
    })
}

fn recover(command: &ExCommand<'_>) -> Result<ExAction, ExError> {
    Ok(ExAction::Recover {
        force: command.bang,
        file: file_arg(command)?,
    })
}

#[cfg(feature = "test-util")]
fn debug_panic(command: &ExCommand<'_>) -> Result<ExAction, ExError> {
    no_args(command)?;
    Ok(ExAction::DebugPanic)
}

/// The commands vied knows, in lookup order (Vim resolves ambiguous abbreviations by order).
const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "edit",
        min_abbrev: 1,
        accepts_bang: true,
        handler: edit,
    },
    CommandSpec {
        name: "exit",
        min_abbrev: 3,
        accepts_bang: true,
        handler: xit,
    },
    CommandSpec {
        name: "quit",
        min_abbrev: 1,
        accepts_bang: true,
        handler: quit,
    },
    CommandSpec {
        name: "qall",
        min_abbrev: 2,
        accepts_bang: true,
        handler: quit_all,
    },
    CommandSpec {
        name: "quitall",
        min_abbrev: 5,
        accepts_bang: true,
        handler: quit_all,
    },
    CommandSpec {
        name: "recover",
        min_abbrev: 3,
        accepts_bang: true,
        handler: recover,
    },
    CommandSpec {
        name: "write",
        min_abbrev: 1,
        accepts_bang: true,
        handler: write,
    },
    CommandSpec {
        name: "wq",
        min_abbrev: 2,
        accepts_bang: true,
        handler: write_quit,
    },
    CommandSpec {
        name: "xit",
        min_abbrev: 1,
        accepts_bang: true,
        handler: xit,
    },
    #[cfg(feature = "test-util")]
    CommandSpec {
        name: "DebugPanic",
        min_abbrev: 10,
        accepts_bang: false,
        handler: debug_panic,
    },
];

/// Returns every registered command.
#[must_use]
pub fn commands() -> &'static [CommandSpec] {
    COMMANDS
}

/// Splits a command line into name, `!`, and arguments.
///
/// Leading `:` characters and blanks are skipped, as in Vim. Returns `None` for an empty line.
///
/// # Examples
///
/// ```
/// use vied::core::ex::parse;
///
/// let command = parse(":q! ").expect("not empty");
/// assert_eq!((command.name, command.bang, command.args), ("q", true, ""));
/// assert!(parse(" : ").is_none());
/// ```
#[must_use]
pub fn parse(line: &str) -> Option<ExCommand<'_>> {
    let line = line.trim_start_matches(|c: char| c == ':' || c.is_whitespace());
    if line.is_empty() {
        return None;
    }
    let name_len = if line.starts_with(|c: char| c.is_ascii_uppercase()) {
        // User and vied commands are capitalized and may contain digits.
        line.find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(line.len())
    } else {
        line.find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(line.len())
    };
    let name = line.get(..name_len).unwrap_or("");
    let rest = line.get(name_len..).unwrap_or("");
    let (bang, rest) = match rest.strip_prefix('!') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    Some(ExCommand {
        name,
        bang,
        args: rest.trim(),
    })
}

/// Parses and resolves a command line.
///
/// # Errors
///
/// Returns [`ExError`] for an unknown command, a `!` the command does not take, or arguments it
/// does not take.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use vied::core::ex::{ExAction, ExError, run};
///
/// assert_eq!(run("qa!")?, ExAction::QuitAll { force: true });
/// assert!(matches!(run("frobnicate"), Err(ExError::NotACommand { .. })));
/// # Ok(())
/// # }
/// ```
pub fn run(line: &str) -> Result<ExAction, ExError> {
    let Some(command) = parse(line) else {
        return Ok(ExAction::Nothing);
    };
    let not_a_command = || ExError::NotACommand {
        line: line.trim_start_matches(':').trim().to_string(),
    };
    if command.name.is_empty() {
        return Err(not_a_command());
    }
    let spec = COMMANDS
        .iter()
        .find(|spec| spec.matches(command.name))
        .ok_or_else(not_a_command)?;
    if command.bang && !spec.accepts_bang {
        return Err(ExError::NoBangAllowed);
    }
    (spec.handler)(&command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quit_resolves_from_every_abbreviation() {
        for name in ["q", "qu", "qui", "quit"] {
            assert_eq!(run(name), Ok(ExAction::Quit { force: false }), "{name}");
        }
        assert_eq!(run("q!"), Ok(ExAction::Quit { force: true }));
        for name in ["qa", "qal", "qall", "quita", "quitall"] {
            assert_eq!(run(name), Ok(ExAction::QuitAll { force: false }), "{name}");
        }
    }

    #[test]
    fn write_and_edit_take_one_file_name() {
        let write = |force, file: Option<&str>| ExAction::Write {
            force,
            file: file.map(str::to_string),
        };
        for name in ["w", "wr", "wri", "writ", "write"] {
            assert_eq!(run(name), Ok(write(false, None)), "{name}");
        }
        assert_eq!(run("w!"), Ok(write(true, None)));
        assert_eq!(run("w a.txt"), Ok(write(false, Some("a.txt"))));
        assert_eq!(run("w! my\\ file"), Ok(write(true, Some("my file"))));
        assert_eq!(run("w a b"), Err(ExError::OnlyOneFileName));
        assert!(matches!(run("w !sort"), Err(ExError::NotSupported { .. })));
        assert!(matches!(run("w >> log"), Err(ExError::NotSupported { .. })));
        assert!(matches!(
            run("e ++enc=latin1 f"),
            Err(ExError::NotSupported { .. })
        ));
        assert_eq!(
            run("wq"),
            Ok(ExAction::WriteQuit {
                force: false,
                file: None,
                only_if_modified: false
            })
        );
        for name in ["x", "xi", "xit", "exi", "exit"] {
            assert_eq!(
                run(name),
                Ok(ExAction::WriteQuit {
                    force: false,
                    file: None,
                    only_if_modified: true
                }),
                "{name}"
            );
        }
        assert_eq!(
            run("rec! f.txt"),
            Ok(ExAction::Recover {
                force: true,
                file: Some("f.txt".into())
            })
        );
        assert_eq!(
            run("e! other.txt"),
            Ok(ExAction::Edit {
                force: true,
                file: Some("other.txt".into())
            })
        );
        assert_eq!(
            run("ed"),
            Ok(ExAction::Edit {
                force: false,
                file: None
            })
        );
    }

    #[test]
    fn errors_use_vim_numbers() {
        assert_eq!(
            run("quitter").map_err(|e| e.to_string()),
            Err("E492: Not an editor command: quitter".to_string())
        );
        assert_eq!(
            run("q extra").map_err(|e| e.to_string()),
            Err("E488: Trailing characters: extra".to_string())
        );
        assert_eq!(run("123"), Err(ExError::NotACommand { line: "123".into() }));
        assert_eq!(run("::  "), Ok(ExAction::Nothing));
    }

    #[test]
    fn every_abbreviation_is_a_prefix_of_its_name() {
        for spec in commands() {
            assert!(spec.name().starts_with(spec.abbreviation()));
            assert!(!spec.abbreviation().is_empty());
        }
    }
}
