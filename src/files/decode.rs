//! Incremental decoding of file contents (design §5.6, D32, A11).
//!
//! The decoder receives a file in chunks and builds the buffer text as it goes:
//!
//! - **Encoding.** Valid UTF-8 is read as UTF-8, with sequences split across chunk boundaries
//!   carried over. At the first invalid sequence the file is ISO-8859-1, which maps each byte to
//!   one character and so reads any file. The text decoded so far is converted in memory: valid
//!   UTF-8 maps back to exactly the bytes that were read, so nothing is read twice.
//! - **Line endings** (`fileformats=unix,dos`). While every line so far ends in CRLF, the CRs
//!   are removed. At the first bare LF the file is `unix`, and a CR is restored before every
//!   line break decoded so far, again in memory. A file without line breaks is `unix`.
//! - **Final line break.** The buffer stores lines joined by `\n`; a final line break is
//!   removed and recorded as `endofline`, as in Vim.

use ropey::{Rope, RopeBuilder};

use crate::core::buffer::{Encoding, FileMetadata, LineEnding};
use crate::core::text::Text;

/// What is known about the file's line endings so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Eol {
    /// No line break seen yet.
    Undecided,
    /// Every line break so far was CRLF; CRs are being removed.
    Dos,
    /// A bare LF was seen: CRs are ordinary text.
    Unix,
}

/// A decoded file.
#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    /// The buffer text.
    pub text: Text,
    /// Encoding, line ending, and final line break. `read_only` is left `false`; the loader
    /// sets it from the file's permissions.
    pub metadata: FileMetadata,
}

/// Decodes a file incrementally.
///
/// # Examples
///
/// ```
/// use vied::core::buffer::{Encoding, LineEnding};
/// use vied::files::Decoder;
///
/// let mut decoder = Decoder::new();
/// decoder.push(b"one\r\ntw");
/// decoder.push(b"o\r\n");
/// let decoded = decoder.finish();
/// assert_eq!(decoded.text.contents(), "one\ntwo");
/// assert_eq!(decoded.metadata.line_ending, LineEnding::Dos);
/// assert_eq!(decoded.metadata.encoding, Encoding::Utf8);
/// assert!(decoded.metadata.end_of_line);
/// ```
#[derive(Debug)]
pub struct Decoder {
    builder: RopeBuilder,
    encoding: Encoding,
    eol: Eol,
    /// The start of a UTF-8 sequence that continues in the next chunk (at most 3 bytes).
    pending_utf8: Vec<u8>,
    /// A CR at the end of a chunk, not yet known to start a CRLF.
    pending_cr: bool,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

impl Decoder {
    /// Creates a decoder for a new file.
    #[must_use]
    pub fn new() -> Self {
        Self {
            builder: RopeBuilder::new(),
            encoding: Encoding::Utf8,
            eol: Eol::Undecided,
            pending_utf8: Vec::new(),
            pending_cr: false,
        }
    }

    /// Decodes the next chunk of the file.
    pub fn push(&mut self, chunk: &[u8]) {
        match self.encoding {
            Encoding::Latin1 => self.push_text(&latin1(chunk)),
            Encoding::Utf8 => {
                let joined;
                let data: &[u8] = if self.pending_utf8.is_empty() {
                    chunk
                } else {
                    let mut buf = std::mem::take(&mut self.pending_utf8);
                    buf.extend_from_slice(chunk);
                    joined = buf;
                    &joined
                };
                match std::str::from_utf8(data) {
                    Ok(text) => self.push_text(text),
                    Err(err) => {
                        let (valid, rest) = data.split_at(err.valid_up_to());
                        self.push_text(std::str::from_utf8(valid).unwrap_or_default());
                        if err.error_len().is_none() {
                            // An incomplete sequence at the end: it may continue next chunk.
                            self.pending_utf8 = rest.to_vec();
                        } else {
                            self.switch_to_latin1();
                            self.push_text(&latin1(rest));
                        }
                    }
                }
            }
        }
    }

    /// Finishes decoding.
    #[must_use]
    pub fn finish(mut self) -> Decoded {
        if !self.pending_utf8.is_empty() {
            // The file ended inside a UTF-8 sequence, so it is not UTF-8.
            let rest = std::mem::take(&mut self.pending_utf8);
            self.switch_to_latin1();
            self.push_text(&latin1(&rest));
        }
        if self.pending_cr {
            self.pending_cr = false;
            self.builder.append("\r");
        }
        let mut rope = self.builder.finish();
        let len = rope.len_chars();
        let end_of_line = len > 0 && rope.get_char(len - 1) == Some('\n');
        if end_of_line {
            // `try_remove` cannot fail for an in-bounds range; ignoring its result keeps the
            // decoder free of panics.
            let _ = rope.try_remove(len - 1..len);
        }
        Decoded {
            text: Text::from(rope),
            metadata: FileMetadata {
                encoding: self.encoding,
                line_ending: if self.eol == Eol::Dos {
                    LineEnding::Dos
                } else {
                    LineEnding::Unix
                },
                end_of_line,
                read_only: false,
            },
        }
    }

    /// Feeds decoded text through line-ending detection into the rope.
    fn push_text(&mut self, text: &str) {
        let mut rest = text;
        if self.pending_cr {
            self.pending_cr = false;
            if let Some(after) = rest.strip_prefix('\n') {
                self.line_break(true);
                rest = after;
            } else {
                self.builder.append("\r");
            }
        }
        while let Some(i) = rest.find('\n') {
            let line = rest.get(..i).unwrap_or("");
            let (body, cr) = match line.strip_suffix('\r') {
                Some(body) => (body, true),
                None => (line, false),
            };
            self.builder.append(body);
            self.line_break(cr);
            rest = rest.get(i + 1..).unwrap_or("");
        }
        match rest.strip_suffix('\r') {
            Some(body) if self.eol != Eol::Unix => {
                self.builder.append(body);
                self.pending_cr = true;
            }
            _ => self.builder.append(rest),
        }
    }

    /// Records a line break, preceded by a CR or not.
    fn line_break(&mut self, cr: bool) {
        match (self.eol, cr) {
            (Eol::Undecided, true) => {
                self.eol = Eol::Dos;
                self.builder.append("\n");
            }
            (Eol::Undecided, false) => {
                self.eol = Eol::Unix;
                self.builder.append("\n");
            }
            (Eol::Dos, true) | (Eol::Unix, false) => self.builder.append("\n"),
            (Eol::Dos, false) => {
                self.restore_crs();
                self.eol = Eol::Unix;
                self.builder.append("\n");
            }
            (Eol::Unix, true) => self.builder.append("\r\n"),
        }
    }

    /// Rebuilds the text so far with each line break as CRLF again: the file turned out to be
    /// `unix`, so the CRs removed while it looked like `dos` are ordinary text.
    fn restore_crs(&mut self) {
        let rope = self.take_rope();
        for chunk in rope.chunks() {
            let mut parts = chunk.split('\n');
            if let Some(first) = parts.next() {
                self.builder.append(first);
            }
            for part in parts {
                self.builder.append("\r\n");
                self.builder.append(part);
            }
        }
    }

    /// Re-decodes the text so far as ISO-8859-1. The UTF-8 bytes of the decoded text are the
    /// bytes that were read (minus any CRs removed before LFs, which ISO-8859-1 would remove
    /// the same way).
    fn switch_to_latin1(&mut self) {
        self.encoding = Encoding::Latin1;
        let rope = self.take_rope();
        for chunk in rope.chunks() {
            self.builder.append(&latin1(chunk.as_bytes()));
        }
    }

    fn take_rope(&mut self) -> Rope {
        std::mem::replace(&mut self.builder, RopeBuilder::new()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The rules of design §5.6 applied to a whole file at once.
    fn reference(bytes: &[u8]) -> (String, FileMetadata) {
        let (text, encoding) = match std::str::from_utf8(bytes) {
            Ok(s) => (s.to_string(), Encoding::Utf8),
            Err(_) => (latin1(bytes), Encoding::Latin1),
        };
        let lf = text.matches('\n').count();
        let dos = lf > 0 && text.matches("\r\n").count() == lf;
        let mut text = if dos {
            text.replace("\r\n", "\n")
        } else {
            text
        };
        let end_of_line = text.ends_with('\n');
        if end_of_line {
            text.pop();
        }
        let line_ending = if dos {
            LineEnding::Dos
        } else {
            LineEnding::Unix
        };
        (
            text,
            FileMetadata {
                encoding,
                line_ending,
                end_of_line,
                read_only: false,
            },
        )
    }

    fn decode_in_chunks(bytes: &[u8], cuts: &[usize]) -> (String, FileMetadata) {
        let mut decoder = Decoder::new();
        let mut start = 0;
        let mut points: Vec<usize> = cuts.iter().map(|c| c % (bytes.len() + 1)).collect();
        points.sort_unstable();
        for point in points.into_iter().chain(std::iter::once(bytes.len())) {
            decoder.push(bytes.get(start..point).unwrap_or_default());
            start = point.max(start);
        }
        let decoded = decoder.finish();
        (decoded.text.contents(), decoded.metadata)
    }

    #[test]
    fn fixtures_decode_as_vim_reads_them() {
        let cases: &[(&[u8], &str, LineEnding, bool)] = &[
            (b"", "", LineEnding::Unix, false),
            (b"\n", "", LineEnding::Unix, true),
            (b"a\nb\n", "a\nb", LineEnding::Unix, true),
            (b"a\r\nb\r\n", "a\nb", LineEnding::Dos, true),
            (b"a\r\nb", "a\nb", LineEnding::Dos, false),
            (b"a\r\nb\nc\r\n", "a\r\nb\nc\r", LineEnding::Unix, true),
            (b"stray\rcr\n", "stray\rcr", LineEnding::Unix, true),
            (b"no newline", "no newline", LineEnding::Unix, false),
            (b"a\r\nlast\r", "a\nlast\r", LineEnding::Dos, false),
        ];
        for (input, text, eol, end) in cases {
            let decoded = {
                let mut d = Decoder::new();
                d.push(input);
                d.finish()
            };
            assert_eq!(decoded.text.contents(), *text, "{input:?}");
            assert_eq!(decoded.metadata.line_ending, *eol, "{input:?}");
            assert_eq!(decoded.metadata.end_of_line, *end, "{input:?}");
        }
    }

    #[test]
    fn invalid_utf8_late_in_the_file_switches_to_latin1() {
        let mut bytes = "héllo\r\n".repeat(1000).into_bytes();
        bytes.extend_from_slice(b"\xff\r\n");
        let (text, meta) = decode_in_chunks(&bytes, &[7, 100, 5000]);
        assert_eq!(meta.encoding, Encoding::Latin1);
        assert_eq!(meta.line_ending, LineEnding::Dos);
        assert!(text.starts_with("hÃ©llo\n"));
        assert!(text.ends_with('\u{ff}'));
    }

    #[test]
    fn a_utf8_sequence_split_across_chunks_stays_utf8() {
        let bytes = "a€b".as_bytes(); // € is three bytes
        for cut in 1..bytes.len() {
            let (text, meta) = decode_in_chunks(bytes, &[cut]);
            assert_eq!(
                (text.as_str(), meta.encoding),
                ("a€b", Encoding::Utf8),
                "cut {cut}"
            );
        }
    }

    #[test]
    fn a_file_ending_inside_a_sequence_is_latin1() {
        let (text, meta) = decode_in_chunks(b"ok\xe2\x82", &[]);
        assert_eq!(meta.encoding, Encoding::Latin1);
        assert_eq!(text, "ok\u{e2}\u{82}");
    }

    proptest! {
        #[test]
        fn chunked_decoding_matches_the_whole_file_rules(
            bytes in prop::collection::vec(
                prop_oneof![Just(b'\r'), Just(b'\n'), Just(b'a'), Just(0xc3), Just(0xa9), any::<u8>()],
                0..300,
            ),
            cuts in prop::collection::vec(any::<usize>(), 0..6),
        ) {
            let (expected_text, expected_meta) = reference(&bytes);
            let (text, meta) = decode_in_chunks(&bytes, &cuts);
            prop_assert_eq!(text, expected_text);
            prop_assert_eq!(meta, expected_meta);
        }
    }
}
