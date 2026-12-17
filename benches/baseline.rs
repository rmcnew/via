//! Performance baseline (plan M1.13, design §22).
//!
//! Run with `cargo bench --bench baseline`. The allocation counts that divan's `AllocProfiler`
//! reports are the memory figures (NFR-4). Keystroke-to-frame latency, startup time, and
//! resident memory of the real binary are measured through the pseudo-terminal harness:
//! `cargo test --all-features --test pty -- --ignored --nocapture`.

use std::fmt::Display;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use divan::{AllocProfiler, Bencher, black_box};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use vied::core::buffer::FileMetadata;
use vied::core::clock::ManualClock;
use vied::core::editor::{Editor, EditorConfig};
use vied::core::event::{Effect, Event, JournalRecord, LoadedFile, ServiceMessage};
use vied::core::location::{EnvPath, Location};
use vied::core::text::{ByteIdx, Edit, Position, Text, Transaction};
use vied::core::undo::UndoTree;
use vied::persist::format::{self, SnapshotInfo};

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

fn main() {
    divan::main();
}

/// Stops a benchmark whose fixture could not be built; never reached in a working setup.
fn fixture<T, E: Display>(result: Result<T, E>, what: &str) -> T {
    match result {
        Ok(value) => value,
        Err(error) => panic!("could not build the fixture ({what}): {error}"),
    }
}

/// `n` lines of about 55 bytes, without a final line break (as buffer text is stored).
fn lines(n: usize) -> String {
    (0..n)
        .map(|i| format!("{i:>7}: the quick brown fox jumps over the lazy dog"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Inserts a character in the middle of the text, as typing does.
fn middle_insert(text: &Text) -> Transaction {
    let line = text.last_line().get() / 2;
    let at = text
        .line_to_byte(vied::core::text::LineIdx::new(line))
        .unwrap_or(ByteIdx::ZERO);
    Transaction::single(Edit::insert(at, "x"))
}

/// An editor showing `text` in a `width` x `height` terminal.
fn editor_with(text: &str, width: u16, height: u16) -> Editor {
    let config = EditorConfig {
        width,
        height,
        ..EditorConfig::default()
    };
    let mut editor = Editor::new(config, Arc::new(ManualClock::default()));
    let path = fixture(EnvPath::new("/bench/file.txt"), "path");
    let effects = editor.open(vec![Location::local(path)]);
    let buffer = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::LoadFile { buffer, .. } => Some(*buffer),
            _ => None,
        })
        .unwrap_or_default();
    let _ = editor.handle(Event::Service(ServiceMessage::FileLoaded {
        buffer,
        result: Ok(LoadedFile {
            text: Text::from(text),
            metadata: FileMetadata {
                end_of_line: true,
                ..FileMetadata::default()
            },
            bytes: u64::try_from(text.len()).unwrap_or(u64::MAX),
        }),
    }));
    editor
}

/// Rope editing and undo (design §5.2, §5.4).
mod rope {
    use super::*;

    #[divan::bench(args = [10_000, 1_000_000])]
    fn insert_a_character(bencher: Bencher, n: usize) {
        let text = Text::from(lines(n).as_str());
        let transaction = middle_insert(&text);
        bencher
            .with_inputs(|| text.clone())
            .bench_local_values(|mut text| {
                let _ = black_box(text.apply(&transaction));
                text
            });
    }

    #[divan::bench(args = [10_000, 1_000_000])]
    fn record_and_undo_a_change(bencher: Bencher, n: usize) {
        let text = Text::from(lines(n).as_str());
        let transaction = middle_insert(&text);
        bencher
            .with_inputs(|| (text.clone(), UndoTree::new(Duration::ZERO)))
            .bench_local_values(|(mut text, mut tree)| {
                if let Ok(change) = text.apply(&transaction) {
                    tree.record(&change, Position::default(), Duration::from_secs(1));
                    let _ = tree.commit(1000);
                    for step in tree.undo(1).steps {
                        for undo in &step.transactions {
                            let _ = text.apply(undo);
                        }
                    }
                }
                (text, tree)
            });
    }
}

/// Drawing a full screen of text (design §8).
mod render {
    use super::*;

    #[divan::bench(args = [(80, 24), (200, 60)])]
    fn full_screen_of_text(bencher: Bencher, (width, height): (u16, u16)) {
        let editor = editor_with(&lines(10_000), width, height);
        let mut terminal = fixture(Terminal::new(TestBackend::new(width, height)), "terminal");
        bencher.bench_local(|| {
            // A full redraw: the previous frame is forgotten, so every cell is compared anew.
            let _ = terminal.clear();
            let _ = terminal.draw(|frame| vied::ui::draw(frame, &editor));
        });
    }

    #[divan::bench]
    fn one_keystroke_through_the_core(bencher: Bencher) {
        // `j` then `k` on a 1,000,000-line buffer: the core's share of NFR-1.
        let mut editor = editor_with(&lines(1_000_000), 200, 60);
        let keys = fixture(
            vied::core::keymap::parse_keys("jk", vied::core::keymap::NotationContext::default()),
            "keys",
        );
        bencher.bench_local(|| {
            for key in &keys {
                let _ = black_box(
                    editor.handle(Event::Terminal(vied::core::event::TerminalEvent::Key(*key))),
                );
            }
        });
    }
}

/// Reading files (NFR-2, NFR-3).
mod load {
    use super::*;
    use tokio_util::sync::CancellationToken;
    use vied::env::{EnvHandle, LocalEnv};

    fn load_file(bencher: Bencher, bytes: &[u8]) {
        let dir = fixture(tempfile::tempdir(), "directory");
        let file = dir.path().join("file.txt");
        fixture(std::fs::write(&file, bytes), "file");
        let path = fixture(EnvPath::from_local(&file), "path");
        let runtime = fixture(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build(),
            "runtime",
        );
        let env = EnvHandle::new(Arc::new(LocalEnv::new()));
        let options = vied::files::LoadOptions::default();
        let cancel = CancellationToken::new();
        bencher.bench_local(|| {
            runtime.block_on(async {
                black_box(vied::files::load_with(&env, &path, &options, &|_, _| {}, &cancel).await)
            })
        });
    }

    #[divan::bench(sample_count = 30)]
    fn ten_thousand_lines(bencher: Bencher) {
        let text = lines(10_000) + "\n";
        load_file(bencher, text.as_bytes());
    }

    #[divan::bench(sample_count = 5, sample_size = 1)]
    fn hundred_mib(bencher: Bencher) {
        let line = "the quick brown fox jumps over the lazy dog, again and again\n";
        let count = (100 * 1024 * 1024) / line.len();
        load_file(bencher, line.repeat(count).as_bytes());
    }
}

/// Memory: what an empty editor and a buffer allocate (NFR-4).
mod memory {
    use super::*;

    #[divan::bench]
    fn empty_editor() -> Editor {
        Editor::new(EditorConfig::default(), Arc::new(ManualClock::default()))
    }

    #[divan::bench(args = [10_000, 1_000_000])]
    fn editor_with_a_buffer(bencher: Bencher, n: usize) {
        let text = lines(n);
        bencher.bench_local(|| editor_with(&text, 80, 24));
    }
}

/// The crash-recovery journal (design §5.7, Q14).
mod journal {
    use super::*;

    fn info() -> SnapshotInfo {
        SnapshotInfo {
            location: Location::local(fixture(EnvPath::new("/bench/file.txt"), "path")),
            fingerprint: None,
            pid: 1,
            host: "bench".to_string(),
        }
    }

    fn keystroke(seq: u64) -> JournalRecord {
        JournalRecord {
            seq,
            transaction: Transaction::single(Edit::insert(ByteIdx::new(1234), "x")),
        }
    }

    #[divan::bench]
    fn encode_a_keystroke(bencher: Bencher) {
        let record = keystroke(42);
        bencher.bench_local(|| {
            let mut out = Vec::with_capacity(128);
            let _ = format::encode_record(&mut out, &record);
            out
        });
    }

    /// A compaction's cost, without the disk: the snapshot of a whole buffer.
    #[divan::bench(args = [10_000, 1_000_000])]
    fn snapshot(bencher: Bencher, n: usize) {
        let text = Text::from(lines(n).as_str());
        let info = info();
        bencher.bench_local(|| format::write_snapshot(&mut std::io::sink(), &info, 1, &text));
    }

    /// Recovering after a crash: 10,000 keystrokes (the compaction limit) onto 10,000 lines.
    #[divan::bench(sample_count = 20)]
    fn replay_ten_thousand_records(bencher: Bencher) {
        let text = Text::from(lines(10_000).as_str());
        let mut journal = Vec::new();
        for seq in 1..=10_000 {
            let _ = format::encode_record(&mut journal, &keystroke(seq));
        }
        bencher.bench_local(|| format::replay(text.clone(), 0, &journal));
    }

    /// One keystroke's record appended and flushed to disk: what `journal_sync_ms` = 0 costs.
    #[divan::bench(sample_count = 50)]
    fn append_and_fsync(bencher: Bencher) {
        let dir = fixture(tempfile::tempdir(), "directory");
        let mut file = fixture(std::fs::File::create(dir.path().join("journal")), "journal");
        let mut record = Vec::new();
        let _ = format::encode_record(&mut record, &keystroke(1));
        bencher.bench_local(|| {
            let _ = file.write_all(&record);
            let _ = file.sync_data();
        });
    }

    /// One keystroke's record appended without flushing, as between syncs.
    #[divan::bench]
    fn append(bencher: Bencher) {
        let dir = fixture(tempfile::tempdir(), "directory");
        let mut file = fixture(std::fs::File::create(dir.path().join("journal")), "journal");
        let mut record = Vec::new();
        let _ = format::encode_record(&mut record, &keystroke(1));
        bencher.bench_local(|| file.write_all(&record));
    }
}
