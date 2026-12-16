//! End-to-end tests that run the real binary in a pseudo-terminal (plan A9, M0.8).
//!
//! Each test gets its own home, configuration, and state directories, so it never touches the
//! user's files. The tests need the `test-util` feature for `:DebugPanic`.

use std::error::Error;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// Rows of the pseudo-terminal.
const ROWS: u16 = 24;

/// Columns of the pseudo-terminal. Messages show absolute paths, and temporary directories can
/// be long (macOS uses `/private/var/folders/.../T/`), so the terminal is wide enough for a
/// message about any test file to be shown whole instead of cut off at the right edge.
const COLS: u16 = 200;

/// How long a test waits for the editor to show something or to exit.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The escape sequence that leaves the alternate screen; seeing it means the terminal was
/// restored.
const LEAVE_ALTERNATE_SCREEN: &str = "\u{1b}[?1049l";

/// The screen contents, rebuilt from the output stream.
///
/// ratatui writes only the cells that change and moves the cursor over the others, so the raw
/// output does not contain the screen's text in order. This replays the subset of escape
/// sequences that ratatui and crossterm emit (cursor moves, clears) onto a grid; others, such as
/// colors and modes, are skipped.
fn render_screen(output: &str, rows: usize, cols: usize) -> Vec<String> {
    let mut grid = vec![vec![' '; cols]; rows];
    let (mut row, mut col) = (0usize, 0usize);
    let mut chars = output.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    let mut params = String::new();
                    let mut last = ' ';
                    for p in chars.by_ref() {
                        if p.is_ascii_alphabetic() || p == '~' {
                            last = p;
                            break;
                        }
                        params.push(p);
                    }
                    let nums: Vec<usize> = params
                        .trim_start_matches('?')
                        .split(';')
                        .map(|n| n.parse().unwrap_or(1))
                        .collect();
                    match last {
                        'H' => {
                            row = nums
                                .first()
                                .copied()
                                .unwrap_or(1)
                                .saturating_sub(1)
                                .min(rows - 1);
                            col = nums
                                .get(1)
                                .copied()
                                .unwrap_or(1)
                                .saturating_sub(1)
                                .min(cols - 1);
                        }
                        'J' if params == "2" => grid = vec![vec![' '; cols]; rows],
                        'K' => grid[row][col..].fill(' '),
                        _ => {}
                    }
                }
                Some(']') => {
                    // OSC: skip to BEL or ESC \.
                    while let Some(p) = chars.next() {
                        if p == '\u{7}' || (p == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => col = 0,
            '\n' => row = (row + 1).min(rows - 1),
            c if c.is_control() => {}
            c => {
                if col < cols {
                    grid[row][col] = c;
                }
                col += 1;
            }
        }
    }
    grid.into_iter()
        .map(|line| line.into_iter().collect())
        .collect()
}

struct Vied {
    child: Box<dyn Child + Send + Sync>,
    writer: Box<dyn Write + Send>,
    output: Arc<Mutex<Vec<u8>>>,
    _master: Box<dyn MasterPty + Send>,
    _home: tempfile::TempDir,
}

impl Vied {
    fn start(
        home: tempfile::TempDir,
        args: &[&str],
        test_hooks: bool,
    ) -> Result<Self, Box<dyn Error>> {
        let pty = native_pty_system().openpty(PtySize {
            rows: ROWS,
            cols: COLS,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_vied"));
        cmd.args(args);
        cmd.cwd(home.path());
        cmd.env("HOME", home.path());
        cmd.env("XDG_CONFIG_HOME", home.path().join("config"));
        cmd.env("XDG_STATE_HOME", home.path().join("state"));
        cmd.env("XDG_CACHE_HOME", home.path().join("cache"));
        cmd.env("TERM", "xterm-256color");
        cmd.env_remove("VIED_LOG");
        if test_hooks {
            cmd.env("VIED_TEST_HOOKS", "1");
        }
        let child = pty.slave.spawn_command(cmd)?;
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader()?;
        let writer = pty.master.take_writer()?;
        let output = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&output);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                sink.lock()
                    .map(|mut out| out.extend_from_slice(&buf[..n]))
                    .ok();
            }
        });
        Ok(Self {
            child,
            writer,
            output,
            _master: pty.master,
            _home: home,
        })
    }

    fn output(&self) -> String {
        let bytes = self.output.lock().map(|o| o.clone()).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// The current screen, one string per row.
    fn screen(&self) -> Vec<String> {
        render_screen(&self.output(), usize::from(ROWS), usize::from(COLS))
    }

    /// Waits until some row of the screen contains `needle`.
    fn wait_for(&self, needle: &str) -> Result<(), Box<dyn Error>> {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            if self.screen().iter().any(|row| row.contains(needle)) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(format!(
            "timed out waiting for {needle:?}; screen:\n{}",
            self.screen().join("\n")
        )
        .into())
    }

    fn type_keys(&mut self, keys: &str) -> Result<(), Box<dyn Error>> {
        self.writer.write_all(keys.as_bytes())?;
        self.writer.flush()?;
        Ok(())
    }

    fn wait_exit(&mut self) -> Result<u32, Box<dyn Error>> {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status.exit_code());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        Err(format!("vied did not exit; output:\n{:?}", self.output()).into())
    }
}

fn home_with_file(name: &str, contents: &str) -> Result<tempfile::TempDir, Box<dyn Error>> {
    let home = tempfile::tempdir()?;
    std::fs::write(home.path().join(name), contents)?;
    Ok(home)
}

fn numbered(n: usize) -> String {
    (1..=n).map(|i| format!("row{i}\n")).collect()
}

#[test]
fn opens_scrolls_and_quits_cleanly() -> Result<(), Box<dyn Error>> {
    let home = home_with_file("hundred.txt", &numbered(100))?;
    let mut vied = Vied::start(home, &["hundred.txt"], false)?;
    vied.wait_for("hundred.txt\" 100L, 592B")?;
    let screen = vied.screen();
    assert_eq!(screen[0].trim_end(), "row1");
    assert_eq!(
        screen[21].trim_end(),
        "row22",
        "22 text rows above the status line"
    );
    vied.type_keys("50j")?;
    vied.wait_for("51,1")?;
    // 'scrolloff' keeps 5 lines below the cursor on row51, so the last row shows row56.
    assert_eq!(vied.screen()[21].trim_end(), "row56");
    vied.type_keys("G")?;
    vied.wait_for("row100")?;
    assert_eq!(vied.screen()[21].trim_end(), "row100");
    vied.type_keys(":q\r")?;
    assert_eq!(vied.wait_exit()?, 0);
    assert!(vied.output().contains(LEAVE_ALTERNATE_SCREEN));
    Ok(())
}

#[test]
fn a_forced_panic_restores_the_terminal_and_writes_a_crash_report() -> Result<(), Box<dyn Error>> {
    let home = home_with_file("f.txt", "hello\n")?;
    let state = home.path().join("state");
    let mut vied = Vied::start(home, &["f.txt"], true)?;
    vied.wait_for("hello")?;
    vied.type_keys(":DebugPanic\r")?;
    let code = vied.wait_exit()?;
    assert_ne!(code, 0);
    let output = vied.output();
    let panic_at = output
        .find("DebugPanic: crash requested")
        .ok_or("no panic message")?;
    let restored_at = output
        .rfind(LEAVE_ALTERNATE_SCREEN)
        .ok_or("terminal not restored")?;
    assert!(
        restored_at < panic_at,
        "the terminal is restored before the panic message"
    );
    let reports: Vec<_> = std::fs::read_dir(state.join("vied/crash"))?.collect::<Result<_, _>>()?;
    assert_eq!(reports.len(), 1);
    let report = std::fs::read_to_string(reports[0].path())?;
    assert!(report.contains("message: DebugPanic: crash requested by a test"));
    assert!(report.contains("backtrace:"));
    Ok(())
}

#[test]
fn debug_panic_needs_test_hooks() -> Result<(), Box<dyn Error>> {
    let home = home_with_file("f.txt", "hello\n")?;
    let mut vied = Vied::start(home, &["f.txt"], false)?;
    vied.wait_for("hello")?;
    vied.type_keys(":DebugPanic\r")?;
    vied.wait_for("E492: Not an editor command: DebugPanic")?;
    vied.type_keys(":q\r")?;
    assert_eq!(vied.wait_exit()?, 0);
    Ok(())
}

#[test]
fn sigterm_exits_cleanly() -> Result<(), Box<dyn Error>> {
    let home = home_with_file("f.txt", "hello\n")?;
    let mut vied = Vied::start(home, &["f.txt"], false)?;
    vied.wait_for("hello")?;
    let pid = vied.child.process_id().ok_or("no process id")?;
    let status = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()?;
    assert!(status.success());
    assert_eq!(vied.wait_exit()?, 1);
    assert!(vied.output().contains(LEAVE_ALTERNATE_SCREEN));
    Ok(())
}

#[test]
fn configuration_errors_are_shown_and_do_not_stop_startup() -> Result<(), Box<dyn Error>> {
    let home = home_with_file("f.txt", "hello\n")?;
    let config_dir = home.path().join("config/vied");
    std::fs::create_dir_all(&config_dir)?;
    std::fs::write(config_dir.join("config.toml"), "[editor]\ntabstop = 0\n")?;
    let mut vied = Vied::start(home, &["f.txt"], false)?;
    vied.wait_for("editor.tabstop")?;
    vied.wait_for("hello")?;
    vied.type_keys(":q\r")?;
    assert_eq!(vied.wait_exit()?, 0);
    Ok(())
}

#[test]
fn clean_skips_the_configuration() -> Result<(), Box<dyn Error>> {
    let home = home_with_file("f.txt", "hello\n")?;
    let config_dir = home.path().join("config/vied");
    std::fs::create_dir_all(&config_dir)?;
    std::fs::write(config_dir.join("config.toml"), "[editor]\ntabstop = 0\n")?;
    let mut vied = Vied::start(home, &["--clean", "f.txt"], false)?;
    vied.wait_for("hello")?;
    vied.type_keys(":q\r")?;
    assert_eq!(vied.wait_exit()?, 0);
    assert!(!vied.output().contains("editor.tabstop"));
    Ok(())
}

#[test]
fn missing_files_open_as_new() -> Result<(), Box<dyn Error>> {
    let home = tempfile::tempdir()?;
    let path = home.path().join("new.txt");
    let mut vied = Vied::start(home, &["new.txt"], false)?;
    vied.wait_for("[New]")?;
    vied.type_keys(":q\r")?;
    assert_eq!(vied.wait_exit()?, 0);
    assert!(!Path::new(&path).exists());
    Ok(())
}
