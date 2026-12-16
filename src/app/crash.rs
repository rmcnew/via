//! The panic hook and crash reports (design §4.6, §19).
//!
//! The hook is installed before the terminal is taken over, so ratatui's own hook (installed by
//! `ratatui::try_init`) runs first and restores the terminal, then this one runs. A panic inside
//! a panic hook aborts the process, so the steps go from most to least important and from least
//! to most risky: recovery snapshots (M1.12), turning off terminal modes, the crash report, then
//! the backtrace, which allocates and reads debug information. Every I/O error is ignored and
//! locks are only tried, never waited for. Allocation failure aborts the process without running
//! any hook; the edit journal (M1.12) protects edits in that case.

use std::fmt::Write as _;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::logging::RecentLines;

/// What a crash report contains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashReport {
    /// The panic message.
    pub message: String,
    /// Where the panic happened.
    pub location: Option<String>,
    /// Recent log lines, if the log buffer was not locked.
    pub recent: Option<Vec<String>>,
}

/// Writes a crash report with mode 0600 and returns its path.
///
/// # Errors
///
/// Returns the I/O error if the report cannot be written.
pub fn write_report(dir: &Path, report: &CrashReport) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let path = dir.join(format!("crash-{secs}-{}.txt", std::process::id()));
    let mut text = String::new();
    let _ = writeln!(text, "vied {} crashed", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(text, "message: {}", report.message);
    if let Some(location) = &report.location {
        let _ = writeln!(text, "location: {location}");
    }
    match &report.recent {
        Some(lines) => {
            let _ = writeln!(text, "\nrecent log lines:");
            for line in lines {
                let _ = writeln!(text, "  {line}");
            }
        }
        None => text.push_str("\nrecent log lines: unavailable (log buffer busy)\n"),
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(text.as_bytes())?;
    Ok(path)
}

/// Appends a backtrace to a crash report.
///
/// # Errors
///
/// Returns the I/O error if the report cannot be appended to.
pub fn append_backtrace(path: &Path, backtrace: &str) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
    writeln!(file, "\nbacktrace:\n{backtrace}")
}

/// Runs the hook's steps for one panic. Each step's failure is ignored so that the later steps,
/// and finally `previous` (the panic hook that was installed before vied's), still run.
pub fn on_panic(
    dir: &Path,
    report: &CrashReport,
    reset_terminal: impl FnOnce(),
    previous: impl FnOnce(),
) {
    // 1. Recovery snapshots arrive in M1.12.
    // 2. ratatui's hook restores raw mode and the alternate screen; the other modes are vied's.
    reset_terminal();
    // 3. The crash report.
    let written = write_report(dir, report);
    // 4. The backtrace, last because it allocates and reads debug information.
    if let Ok(path) = &written {
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        let _ = append_backtrace(path, &backtrace);
    }
    previous();
}

/// Installs vied's panic hook. Call it before `ui::terminal::enter`.
pub fn install(dir: PathBuf, recent: RecentLines) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "(no message)".to_string());
        let report = CrashReport {
            message,
            location: info.location().map(ToString::to_string),
            recent: recent.try_snapshot(),
        };
        on_panic(
            &dir,
            &report,
            || {
                let _ = crate::ui::terminal::disable_modes();
            },
            || previous(info),
        );
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn report() -> CrashReport {
        CrashReport {
            message: "boom".into(),
            location: Some("src/x.rs:1:1".into()),
            recent: Some(vec!["WARN vied: something".into()]),
        }
    }

    #[test]
    fn reports_are_private_and_complete() -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let path = write_report(tmp.path(), &report())?;
        append_backtrace(&path, "frame 0")?;
        let text = std::fs::read_to_string(&path)?;
        assert!(text.contains("message: boom"));
        assert!(text.contains("WARN vied: something"));
        assert!(text.contains("backtrace:\nframe 0"));
        assert_eq!(
            std::fs::metadata(&path)?.permissions().mode() & 0o777,
            0o600
        );
        Ok(())
    }

    #[test]
    fn a_failing_report_does_not_stop_the_later_steps() -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        // A file where the crash directory should be makes every write fail.
        let blocked = tmp.path().join("not-a-dir");
        std::fs::write(&blocked, b"")?;
        let mut previous_ran = false;
        on_panic(&blocked, &report(), || {}, || previous_ran = true);
        assert!(previous_ran);
        Ok(())
    }
}
