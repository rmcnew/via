//! Encoding buffer text for saving (design §5.6, G27).
//!
//! The text is encoded chunk by chunk from the rope, so a large file is never copied into
//! one contiguous string. Before anything is written, [`check`] makes sure that every
//! character can be represented in the file's encoding: a write never changes the target
//! and then fails half-way (Vim's E513).

use bytes::Bytes;
use encoding_rs::EncoderResult;

use super::decode::{UTF8_BOM, normalize};
use crate::core::buffer::{Encoding, LineEnding, SaveFormat};
use crate::core::text::Text;

/// A character that the file's encoding cannot represent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{ch:?} in line {line} cannot be represented in {encoding}")]
pub struct Unencodable {
    /// The line, counted from 1.
    pub line: usize,
    /// The character.
    pub ch: char,
    /// The encoding.
    pub encoding: Encoding,
}

/// Checks that every character of `text` can be represented in the format's encoding.
///
/// # Errors
///
/// Returns the first character that cannot be, with its line.
pub fn check(text: &Text, format: &SaveFormat) -> Result<(), Unencodable> {
    let mut line = 1usize;
    let fail = |line: usize, ch: char| Unencodable {
        line,
        ch,
        encoding: format.encoding,
    };
    match normalize(format.encoding) {
        // Every character of a Rust string is a Unicode scalar value, which UTF-8 and UTF-16
        // represent.
        Encoding::Utf8 | Encoding::Utf16Le | Encoding::Utf16Be => Ok(()),
        Encoding::Latin1 => {
            for chunk in text.chunks() {
                for ch in chunk.chars() {
                    if ch == '\n' {
                        line += 1;
                    } else if u32::from(ch) > 0xff {
                        return Err(fail(line, ch));
                    }
                }
            }
            Ok(())
        }
        Encoding::Named(_) => {
            let Some(codec) = super::decode::codec_for(format.encoding) else {
                return Err(fail(line, '\u{fffd}'));
            };
            let mut encoder = codec.output_encoding().new_encoder();
            let mut scratch = vec![0u8; 4096];
            for chunk in text.chunks() {
                let mut rest = chunk;
                while !rest.is_empty() {
                    let (result, read, _) =
                        encoder.encode_from_utf8_without_replacement(rest, &mut scratch, false);
                    let (done, after) = rest.split_at(read.min(rest.len()));
                    match result {
                        EncoderResult::Unmappable(ch) => {
                            let before = done.len().saturating_sub(ch.len_utf8());
                            let newlines = done.get(..before).unwrap_or("").matches('\n').count();
                            return Err(fail(line + newlines, ch));
                        }
                        EncoderResult::InputEmpty | EncoderResult::OutputFull => {
                            line += done.matches('\n').count();
                        }
                    }
                    rest = after;
                }
            }
            Ok(())
        }
    }
}

/// Encodes text piece by piece in a [`SaveFormat`].
#[derive(Debug)]
pub struct Encoder {
    format: SaveFormat,
    codec: Option<encoding_rs::Encoder>,
    started: bool,
}

impl Encoder {
    /// Creates an encoder.
    #[must_use]
    pub fn new(format: SaveFormat) -> Self {
        let format = SaveFormat {
            encoding: normalize(format.encoding),
            ..format
        };
        let codec = match format.encoding {
            Encoding::Named(_) => super::decode::codec_for(format.encoding)
                .map(|codec| codec.output_encoding().new_encoder()),
            _ => None,
        };
        Self {
            format,
            codec,
            started: false,
        }
    }

    /// Appends the encoding of `text` to `out`, with line breaks in the format's line ending.
    /// Characters the encoding cannot represent become `?` ([`check`] reports them first).
    pub fn encode(&mut self, text: &str, out: &mut Vec<u8>) {
        if !self.started {
            self.started = true;
            if self.format.bom {
                match self.format.encoding {
                    Encoding::Utf8 => out.extend_from_slice(UTF8_BOM),
                    Encoding::Utf16Le => out.extend_from_slice(b"\xff\xfe"),
                    Encoding::Utf16Be => out.extend_from_slice(b"\xfe\xff"),
                    Encoding::Latin1 | Encoding::Named(_) => {}
                }
            }
        }
        let dos = self.format.line_ending == LineEnding::Dos;
        let mut rest = text;
        while !rest.is_empty() {
            let (piece, newline, after) = match rest.find('\n') {
                Some(i) => (
                    rest.get(..i).unwrap_or(""),
                    true,
                    rest.get(i + 1..).unwrap_or(""),
                ),
                None => (rest, false, ""),
            };
            self.encode_piece(piece, out);
            if newline {
                self.encode_piece(if dos { "\r\n" } else { "\n" }, out);
            }
            rest = after;
        }
    }

    fn encode_piece(&mut self, piece: &str, out: &mut Vec<u8>) {
        match self.format.encoding {
            Encoding::Utf8 => out.extend_from_slice(piece.as_bytes()),
            Encoding::Latin1 => {
                out.extend(
                    piece
                        .chars()
                        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?')),
                );
            }
            Encoding::Utf16Le => {
                for unit in piece.encode_utf16() {
                    out.extend_from_slice(&unit.to_le_bytes());
                }
            }
            Encoding::Utf16Be => {
                for unit in piece.encode_utf16() {
                    out.extend_from_slice(&unit.to_be_bytes());
                }
            }
            Encoding::Named(_) => {
                let Some(codec) = self.codec.as_mut() else {
                    return;
                };
                let mut rest = piece;
                let mut scratch = vec![0u8; piece.len().saturating_mul(4).max(16)];
                while !rest.is_empty() {
                    let (result, read, written) =
                        codec.encode_from_utf8_without_replacement(rest, &mut scratch, false);
                    out.extend_from_slice(scratch.get(..written).unwrap_or_default());
                    rest = rest.get(read..).unwrap_or("");
                    if let EncoderResult::Unmappable(_) = result {
                        out.push(b'?');
                    }
                }
            }
        }
    }

    /// Appends the end of the file: the final line break, if the format has one.
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        if self.format.final_newline {
            self.encode("\n", out);
        } else {
            self.encode("", out);
        }
        if let Some(codec) = self.codec.as_mut() {
            let mut scratch = [0u8; 16];
            let (_, _, written) =
                codec.encode_from_utf8_without_replacement("", &mut scratch, true);
            out.extend_from_slice(scratch.get(..written).unwrap_or_default());
        }
    }
}

/// The size of the pieces handed to the writer.
const PIECE: usize = 64 * 1024;

/// Encodes `text` and hands it to `sink` in pieces of about 64 KiB, stopping early if `sink`
/// returns `false`. Returns the number of bytes produced and their BLAKE3 hash.
pub fn encode_in_pieces(
    text: &Text,
    format: SaveFormat,
    mut sink: impl FnMut(Bytes) -> bool,
) -> (u64, [u8; 32]) {
    let mut encoder = Encoder::new(format);
    let mut hasher = blake3::Hasher::new();
    let mut total = 0u64;
    let mut out = Vec::with_capacity(PIECE);
    let mut hand_over = |out: &mut Vec<u8>, hasher: &mut blake3::Hasher| {
        hasher.update(out);
        total = total.saturating_add(u64::try_from(out.len()).unwrap_or(u64::MAX));
        sink(Bytes::from(std::mem::replace(
            out,
            Vec::with_capacity(PIECE),
        )))
    };
    for chunk in text.chunks() {
        encoder.encode(chunk, &mut out);
        if out.len() >= PIECE && !hand_over(&mut out, &mut hasher) {
            return (total, *hasher.finalize().as_bytes());
        }
    }
    encoder.finish(&mut out);
    if !out.is_empty() {
        let _ = hand_over(&mut out, &mut hasher);
    }
    (total, *hasher.finalize().as_bytes())
}

/// Encodes all of `text` at once, for tests and small files.
#[must_use]
pub fn encode_all(text: &Text, format: SaveFormat) -> Vec<u8> {
    let mut all = Vec::new();
    let _ = encode_in_pieces(text, format, |piece| {
        all.extend_from_slice(&piece);
        true
    });
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::buffer::FileMetadata;
    use crate::files::decode::tests::{arbitrary_file, decode_in_chunks};
    use proptest::prelude::*;

    /// The format that writes a file back as it was read, as `:w` does with the defaults.
    fn format_of(meta: &FileMetadata, empty: bool) -> SaveFormat {
        SaveFormat {
            encoding: meta.encoding,
            bom: meta.bom,
            line_ending: meta.line_ending,
            final_newline: if empty {
                meta.end_of_line
            } else {
                meta.end_of_line || !meta.binary
            },
        }
    }

    fn round_trip(bytes: &[u8]) -> Vec<u8> {
        let (text, meta) = decode_in_chunks(bytes, &[]);
        let text = Text::from(text.as_str());
        let mut format = format_of(&meta, text.is_empty());
        // Writing unchanged text keeps a missing final line break ('fixendofline' only
        // applies after a change in these tests).
        format.final_newline = meta.end_of_line;
        assert!(check(&text, &format).is_ok());
        encode_all(&text, format)
    }

    #[test]
    fn fixtures_round_trip_byte_for_byte() {
        let cases: &[&[u8]] = &[
            b"",
            b"\n",
            b"a\nb\n",
            b"a\r\nb\r\n",
            b"a\r\nb",
            b"mixed\r\nlines\n",
            b"\xef\xbb\xbfbom\r\n",
            b"\xff\xfea\0\r\0\n\0",
            b"\xfe\xff\0a\0\n",
            b"bin\0ary\r\n",
            b"latin1 \xe9\n",
            b"\xef\xbb\xbf\xff",
        ];
        for bytes in cases {
            assert_eq!(round_trip(bytes), *bytes, "{bytes:?}");
        }
    }

    #[test]
    fn fixendofline_adds_a_final_line_break_except_in_binary_files() {
        let text = Text::from("a");
        let mut format = SaveFormat {
            final_newline: true,
            ..SaveFormat::default()
        };
        assert_eq!(encode_all(&text, format), b"a\n");
        format.line_ending = LineEnding::Dos;
        assert_eq!(encode_all(&text, format), b"a\r\n");
        format.final_newline = false;
        assert_eq!(encode_all(&text, format), b"a");
    }

    #[test]
    fn utf16_is_written_with_its_byte_order_mark() {
        let text = Text::from("é\n€");
        let format = SaveFormat {
            encoding: Encoding::Utf16Le,
            bom: true,
            line_ending: LineEnding::Dos,
            final_newline: true,
        };
        assert_eq!(
            encode_all(&text, format),
            b"\xff\xfe\xe9\0\r\0\n\0\xac\x20\r\0\n\0"
        );
    }

    #[test]
    fn unencodable_characters_are_found_with_their_line() {
        let text = Text::from("plain\nlatin é\nnot € latin\n");
        let latin1 = SaveFormat {
            encoding: Encoding::Latin1,
            ..SaveFormat::default()
        };
        assert_eq!(
            check(&text, &latin1),
            Err(Unencodable {
                line: 3,
                ch: '€',
                encoding: Encoding::Latin1
            })
        );
        let sjis = SaveFormat {
            encoding: Encoding::Named("Shift_JIS"),
            ..SaveFormat::default()
        };
        let text = Text::from("あ\nい\nü");
        assert_eq!(
            check(&text, &sjis).map_err(|e| (e.line, e.ch)),
            Err((3, 'ü'))
        );
        let mut piece = Vec::new();
        let mut encoder = Encoder::new(sjis);
        encoder.encode("あ\n", &mut piece);
        assert_eq!(piece, b"\x82\xa0\n");
    }

    #[test]
    fn large_texts_are_handed_over_in_pieces() {
        let line = "x".repeat(1000);
        let text = Text::from(vec![line.as_str(); 200].join("\n").as_str());
        let mut pieces = 0;
        let mut all = Vec::new();
        let (total, hash) = encode_in_pieces(&text, SaveFormat::default(), |piece| {
            pieces += 1;
            all.extend_from_slice(&piece);
            true
        });
        assert!(pieces > 1);
        assert_eq!(total, u64::try_from(all.len()).unwrap_or(0));
        assert_eq!(hash, *blake3::hash(&all).as_bytes());
    }

    proptest! {
        #[test]
        fn any_file_round_trips_byte_for_byte(bytes in arbitrary_file()) {
            prop_assert_eq!(round_trip(&bytes), bytes);
        }

        #[test]
        fn any_latin1_file_round_trips(bytes in prop::collection::vec(any::<u8>(), 0..400)) {
            // ISO-8859-1 reads any byte sequence; binary files must round-trip too.
            prop_assert_eq!(round_trip(&bytes), bytes);
        }
    }
}
