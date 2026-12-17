//! Command-line arguments (design §4.6 step 1).
//!
//! Options arrive with their features: `+{N}` in M2.1, `+/{pattern}` in M2.4, `-o`, `-O`, and
//! `-p` in M2.9, and `-d` in M6.2.

use std::path::PathBuf;

use clap::Parser;

use crate::config::LogLevel;

/// vied: a terminal text editor with Vim key bindings.
#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(name = "vied", version, about)]
pub struct Args {
    /// Files to edit.
    pub files: Vec<PathBuf>,

    /// Start without reading the configuration file.
    #[arg(long)]
    pub clean: bool,
    /// Read-only mode: set 'readonly' for every file, so writing needs `!` (as `vim -R`).
    #[arg(short = 'R')]
    pub read_only: bool,
    /// Binary mode: read and write every file byte for byte (as `vim -b`).
    #[arg(short = 'b')]
    pub binary: bool,
    /// Recovery: with files, recover the first one from its crash-recovery data; without,
    /// list the recovery data and exit (as `vim -r`).
    #[arg(short = 'r')]
    pub recover: bool,

    /// Log level: error, warn, info, debug, or trace (overrides VIED_LOG and the
    /// configuration).
    #[arg(long, value_name = "LEVEL", value_parser = parse_level)]
    pub log_level: Option<LogLevel>,
}

fn parse_level(value: &str) -> Result<LogLevel, String> {
    value.parse()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_and_flags_parse() -> Result<(), clap::Error> {
        let args = Args::try_parse_from(["vied", "--clean", "--log-level", "debug", "a.txt", "b"])?;
        assert!(args.clean);
        assert!(!args.read_only && !args.binary);
        assert_eq!(args.log_level, Some(LogLevel::Debug));
        assert_eq!(args.files, [PathBuf::from("a.txt"), PathBuf::from("b")]);
        assert!(Args::try_parse_from(["vied", "--log-level", "loud"]).is_err());
        let args = Args::try_parse_from(["vied", "-R", "-b", "x"])?;
        assert!(args.read_only && args.binary && !args.recover);
        assert_eq!(args.files, [PathBuf::from("x")]);
        assert!(Args::try_parse_from(["vied", "-r"])?.recover);
        Ok(())
    }
}
