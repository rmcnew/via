//! Configuration (design §17).
//!
//! The user configuration is a TOML file, read in two stages so that one mistake does not
//! discard the rest of the file (design §17.3):
//!
//! 1. The whole file is parsed. A syntax error makes vied use the defaults for the whole file.
//! 2. Each section is checked on its own, and each `[editor]` entry on its own through the
//!    option registry, so only the faulty part is skipped.
//!
//! Errors carry the file, line, column, and key path, and are shown after startup; they never
//! stop vied from starting. Each subsystem adds its own section in the phase that introduces
//! it; this module covers `[editor]`, `leader`, and `[log]`.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::Deserialize;
use toml::Spanned;

use crate::core::keymap::{KeyInput, NotationContext, parse_keys};
use crate::core::options::{OptionId, OptionStore, RawOptionValue};
use crate::env::{EnvErrorKind, EnvHandle, EnvPath};

/// The largest configuration file vied reads.
const MAX_CONFIG_BYTES: usize = 1024 * 1024;

/// How much vied logs (`[log] level`, `--log-level`, `VIED_LOG`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum LogLevel {
    /// Errors only.
    Error,
    /// Errors and warnings (the default).
    #[default]
    Warn,
    /// Informational messages too.
    Info,
    /// Debugging detail.
    Debug,
    /// Everything, including file contents in some traces.
    Trace,
}

impl FromStr for LogLevel {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "error" => Ok(LogLevel::Error),
            "warn" | "warning" => Ok(LogLevel::Warn),
            "info" => Ok(LogLevel::Info),
            "debug" => Ok(LogLevel::Debug),
            "trace" => Ok(LogLevel::Trace),
            _ => Err(format!(
                "unknown log level `{s}` (expected error, warn, info, debug, or trace)"
            )),
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            LogLevel::Error => "error",
            LogLevel::Warn => "warn",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
            LogLevel::Trace => "trace",
        })
    }
}

/// The result of reading the configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Global option values: defaults, then `[editor]`.
    pub options: OptionStore,
    /// The key `<Leader>` stands for.
    pub leader: KeyInput,
    /// `[log] level`, if set.
    pub log_level: Option<LogLevel>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            options: OptionStore::default(),
            leader: NotationContext::default().leader,
            log_level: None,
        }
    }
}

/// An error in the configuration file.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read.
    #[error("{file}: could not read the configuration: {message}")]
    Read {
        /// The file.
        file: String,
        /// The cause.
        message: String,
    },
    /// The file is not valid TOML; all of it is ignored.
    #[error("{file}:{line}:{column}: TOML syntax error, so the whole file is ignored: {message}")]
    Syntax {
        /// The file.
        file: String,
        /// One-based line.
        line: usize,
        /// One-based column.
        column: usize,
        /// The parser's message.
        message: String,
    },
    /// A key or value is invalid; that entry or section is ignored.
    #[error("{file}:{line}:{column}: {key}: {message}")]
    Invalid {
        /// The file.
        file: String,
        /// One-based line.
        line: usize,
        /// One-based column.
        column: usize,
        /// The key path, such as `editor.tabstop`.
        key: String,
        /// What is wrong.
        message: String,
    },
}

/// Reads and checks the configuration file at `path`.
///
/// A missing file is not an error: vied starts with its defaults.
pub async fn load(env: &EnvHandle, path: &EnvPath) -> (Config, Vec<ConfigError>) {
    let file = path.to_string();
    match env.read_to_end(path, MAX_CONFIG_BYTES).await {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => parse(&text, &file),
            Err(_) => (
                Config::default(),
                vec![ConfigError::Read {
                    file,
                    message: "the file is not UTF-8".into(),
                }],
            ),
        },
        Err(e) if e.kind() == EnvErrorKind::NotFound => (Config::default(), Vec::new()),
        Err(e) => (
            Config::default(),
            vec![ConfigError::Read {
                file,
                message: e.to_string(),
            }],
        ),
    }
}

/// Converts a byte offset to a one-based line and column (in characters).
fn line_col(text: &str, offset: usize) -> (usize, usize) {
    let before = text.get(..offset).unwrap_or(text);
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    (line, column)
}

#[derive(Debug, Deserialize)]
struct EditorOnly {
    #[serde(default)]
    editor: BTreeMap<String, Spanned<toml::Value>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogSection {
    level: Option<Spanned<String>>,
}

#[derive(Debug, Deserialize)]
struct LogOnly {
    #[serde(default)]
    log: Option<LogSection>,
}

/// The sections and keys this version understands.
const KNOWN_KEYS: &[&str] = &["editor", "leader", "log"];

/// Parses and checks configuration text; `file` names the file in error messages.
///
/// # Examples
///
/// ```
/// use vied::config::parse;
/// use vied::core::options::{OptionContext, OptionId};
///
/// let (config, errors) = parse("[editor]\ntabstop = 4\nnumbr = true\n", "config.toml");
/// assert_eq!(config.options.number(OptionId::TabStop, OptionContext::default()), 4);
/// assert_eq!(errors.len(), 1);
/// assert_eq!(
///     errors[0].to_string(),
///     "config.toml:3:9: editor.numbr: E518: Unknown option: numbr"
/// );
/// ```
#[must_use]
pub fn parse(text: &str, file: &str) -> (Config, Vec<ConfigError>) {
    let mut config = Config::default();
    let mut errors = Vec::new();
    let invalid = |span: std::ops::Range<usize>, key: String, message: String| {
        let (line, column) = line_col(text, span.start);
        ConfigError::Invalid {
            file: file.to_string(),
            line,
            column,
            key,
            message,
        }
    };

    // Stage 1: the whole file must be valid TOML.
    let top: BTreeMap<String, Spanned<toml::Value>> = match toml::from_str(text) {
        Ok(top) => top,
        Err(e) => {
            let (line, column) = e.span().map_or((1, 1), |s| line_col(text, s.start));
            errors.push(ConfigError::Syntax {
                file: file.to_string(),
                line,
                column,
                message: e.message().to_string(),
            });
            return (config, errors);
        }
    };

    // Stage 2: each section on its own.
    for (key, value) in &top {
        if !KNOWN_KEYS.contains(&key.as_str()) {
            errors.push(invalid(
                value.span(),
                key.clone(),
                "unknown section or key".into(),
            ));
        }
    }

    if let Some(leader) = top.get("leader") {
        match leader.get_ref() {
            toml::Value::String(notation) => {
                match parse_keys(notation, NotationContext::default()).as_deref() {
                    Ok([key]) => config.leader = *key,
                    Ok(_) => errors.push(invalid(
                        leader.span(),
                        "leader".into(),
                        "must be exactly one key".into(),
                    )),
                    Err(e) => errors.push(invalid(leader.span(), "leader".into(), e.to_string())),
                }
            }
            _ => errors.push(invalid(
                leader.span(),
                "leader".into(),
                "must be a string".into(),
            )),
        }
    }

    if top.contains_key("editor") {
        match toml::from_str::<EditorOnly>(text) {
            Ok(section) => {
                for (name, value) in &section.editor {
                    let key = format!("editor.{name}");
                    let span = value.span();
                    let Some(id) = OptionId::from_name(name) else {
                        errors.push(invalid(span, key, format!("E518: Unknown option: {name}")));
                        continue;
                    };
                    let raw = match value.get_ref() {
                        toml::Value::Boolean(b) => RawOptionValue::Bool(*b),
                        toml::Value::Integer(n) => RawOptionValue::Integer(*n),
                        toml::Value::String(s) => RawOptionValue::String(s.clone()),
                        toml::Value::Array(items) => {
                            let strings: Option<Vec<String>> = items
                                .iter()
                                .map(|item| item.as_str().map(str::to_string))
                                .collect();
                            match strings {
                                Some(list) => RawOptionValue::List(list),
                                None => {
                                    errors.push(invalid(
                                        span,
                                        key,
                                        "lists must contain strings".into(),
                                    ));
                                    continue;
                                }
                            }
                        }
                        other => {
                            errors.push(invalid(span, key, format!("unsupported value `{other}`")));
                            continue;
                        }
                    };
                    match id.def().validate(raw) {
                        Ok(value) => {
                            let _ = config.options.set_global(id, value);
                        }
                        Err(e) => errors.push(invalid(span, key, e.to_string())),
                    }
                }
            }
            Err(e) => {
                let span = e.span().unwrap_or(0..0);
                errors.push(invalid(span, "editor".into(), e.message().to_string()));
            }
        }
    }

    if top.contains_key("log") {
        match toml::from_str::<LogOnly>(text) {
            Ok(LogOnly { log: Some(section) }) => {
                if let Some(level) = section.level {
                    match level.get_ref().parse::<LogLevel>() {
                        Ok(parsed) => config.log_level = Some(parsed),
                        Err(message) => {
                            errors.push(invalid(level.span(), "log.level".into(), message))
                        }
                    }
                }
            }
            Ok(LogOnly { log: None }) => {}
            Err(e) => {
                let span = e.span().unwrap_or(0..0);
                errors.push(invalid(span, "log".into(), e.message().to_string()));
            }
        }
    }

    (config, errors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::options::{OptionContext, OptionValue};
    use crate::testing::MemoryEnv;
    use std::sync::Arc;

    fn messages(errors: &[ConfigError]) -> Vec<String> {
        errors.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn one_bad_editor_entry_is_skipped_and_the_others_apply() {
        let text = "[editor]\nnumber = true\ntabstop = 0\nshiftwidth = 4\nmouse = \"z\"\n";
        let (config, errors) = parse(text, "c.toml");
        let ctx = OptionContext::default();
        assert!(config.options.flag(OptionId::Number, ctx));
        assert_eq!(config.options.number(OptionId::ShiftWidth, ctx), 4);
        assert_eq!(config.options.number(OptionId::TabStop, ctx), 8);
        assert_eq!(
            messages(&errors),
            [
                "c.toml:5:9: editor.mouse: E474: Invalid argument: mouse=z (unknown flag `z`)",
                "c.toml:3:11: editor.tabstop: E474: Invalid argument: tabstop=0 (must be between 1 and 9999)",
            ]
        );
    }

    #[test]
    fn list_options_accept_strings_and_arrays() {
        let (config, errors) = parse(
            "[editor]\nclipboard = \"unnamedplus\"\nbackspace = [\"eol\"]\n",
            "c",
        );
        assert!(errors.is_empty(), "{errors:?}");
        let ctx = OptionContext::default();
        assert_eq!(
            config.options.get(OptionId::Clipboard, ctx),
            OptionValue::StringList(vec!["unnamedplus".into()])
        );
        assert_eq!(
            config.options.get(OptionId::Backspace, ctx),
            OptionValue::StringList(vec!["eol".into()])
        );
    }

    #[test]
    fn syntax_errors_ignore_the_whole_file() {
        let (config, errors) = parse("[editor]\nnumber = true\ntabstop = \n", "c.toml");
        assert_eq!(config, Config::default());
        assert!(
            matches!(errors.as_slice(), [ConfigError::Syntax { line: 3, .. }]),
            "{errors:?}"
        );
    }

    #[test]
    fn unknown_sections_and_keys_are_reported() {
        let text = "[keymap.normal]\nY = \"y$\"\n\n[log]\nlevel = \"debug\"\nformat = \"json\"\n";
        let (config, errors) = parse(text, "c.toml");
        let messages = messages(&errors);
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert!(messages[0].starts_with("c.toml:1:"), "{messages:?}");
        assert!(messages[0].contains("keymap: unknown section"));
        assert!(
            messages[1].contains("log: unknown field `format`"),
            "{messages:?}"
        );
        // The [log] section had an error, so none of it applies.
        assert_eq!(config.log_level, None);
    }

    #[test]
    fn leader_and_log_level_are_read() {
        let (config, errors) = parse("leader = \"<Space>\"\n[log]\nlevel = \"info\"\n", "c");
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(config.leader, KeyInput::char(' '));
        assert_eq!(config.log_level, Some(LogLevel::Info));
        let (_, errors) = parse("leader = \"ab\"\n[log]\nlevel = \"loud\"\n", "c");
        assert_eq!(
            messages(&errors),
            [
                "c:1:10: leader: must be exactly one key",
                "c:3:9: log.level: unknown log level `loud` (expected error, warn, info, debug, or trace)",
            ]
        );
    }

    #[tokio::test]
    async fn a_missing_file_means_defaults_without_errors() {
        let env = EnvHandle::new(Arc::new(MemoryEnv::new()));
        let path = EnvPath::new("/home/u/.config/vied/config.toml").expect("absolute path");
        let (config, errors) = load(&env, &path).await;
        assert_eq!(config, Config::default());
        assert!(errors.is_empty());
    }

    #[tokio::test]
    async fn files_are_read_through_the_environment() {
        let mem = MemoryEnv::new();
        let path = EnvPath::new("/c.toml").expect("absolute path");
        mem.add_file(&path, b"[editor]\nwrap = false\n".to_vec());
        let env = EnvHandle::new(Arc::new(mem));
        let (config, errors) = load(&env, &path).await;
        assert!(errors.is_empty());
        assert!(
            !config
                .options
                .flag(OptionId::Wrap, OptionContext::default())
        );
    }
}
