//! TXT decoding: BOM handling, fault-tolerant UTF-8 cleaning, and the
//! GBK transcoding interface.
//!
//! # Where GBK conversion lives (and why not here)
//!
//! A GBK/GB18030 decoder needs a mapping table of ~21k characters.
//! Baking that into this zero-dependency `no_std` core would bloat the
//! firmware image for a code path that runs once per book import, so
//! the actual conversion is the **caller's** job:
//!
//! - the host sim / sync service can use a full decoder crate
//!   (e.g. `encoding_rs`) and hand this crate UTF-8;
//! - the firmware import path can do the same if flash allows, or the
//!   book can be transcoded before it ever reaches the TF card.
//!
//! What this module provides is the seam: the [`GbkDecoder`] trait the
//! caller implements with whatever decoder it has, plus
//! [`decode_txt`], which owns the routing logic (BOM → UTF-8 → GBK
//! fallback) so sim and firmware behave identically. Callers with no
//! GBK decoder at all pass [`NoGbkDecoder`]: explicit GBK then errors,
//! and auto-detection degrades to cleaned UTF-8 instead of failing.
//!
//! # UTF-8 cleaning
//!
//! [`clean_utf8`] never fails: a UTF-8 BOM is stripped, valid text
//! passes through, and each invalid byte sequence is skipped (default)
//! or replaced with U+FFFD, with counts reported. This is for damaged
//! or mislabelled files — one bad byte must not lose a whole book.
//!
//! No external code was borrowed; the UTF-8 validation loop is built
//! on `core::str::from_utf8` error positions.

use alloc::string::String;

/// UTF-8 byte order mark.
pub const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// A byte order mark found at the start of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bom {
    Utf8,
    Utf16Le,
    Utf16Be,
}

/// Detect a BOM. UTF-32 BOMs are not distinguished (their LE form
/// starts with the UTF-16 LE BOM); TXT novels in UTF-32 are not a
/// realistic input, and [`decode_txt`] rejects UTF-16 either way.
pub fn detect_bom(bytes: &[u8]) -> Option<Bom> {
    if bytes.starts_with(&UTF8_BOM) {
        Some(Bom::Utf8)
    } else if bytes.starts_with(&[0xFF, 0xFE]) {
        Some(Bom::Utf16Le)
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        Some(Bom::Utf16Be)
    } else {
        None
    }
}

/// Strip a UTF-8 BOM if present; other bytes pass through untouched.
pub fn strip_utf8_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(&UTF8_BOM).unwrap_or(bytes)
}

/// Strip a leading U+FEFF from already-decoded text (some decoders
/// keep the BOM as a character). [`crate::book`] also trims it from
/// title lines, but body text should not carry it either.
pub fn strip_bom_char(text: &str) -> &str {
    text.strip_prefix('\u{FEFF}').unwrap_or(text)
}

/// What [`clean_utf8_with_policy`] does with an invalid byte sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InvalidUtf8Policy {
    /// Drop the invalid bytes. Default: invisible damage, and the
    /// surrounding text joins back up.
    #[default]
    Skip,
    /// Insert one U+FFFD per invalid sequence (like
    /// `String::from_utf8_lossy`), making damage visible.
    Replace,
}

/// Result of UTF-8 cleaning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanedUtf8 {
    pub text: String,
    /// A UTF-8 BOM was present and stripped.
    pub bom_stripped: bool,
    /// Total bytes dropped/replaced as invalid.
    pub invalid_bytes: usize,
    /// Number of invalid sequences (a truncated multi-byte character
    /// at EOF counts as one sequence).
    pub invalid_sequences: usize,
}

impl CleanedUtf8 {
    /// True when the input was already clean UTF-8 (BOM aside).
    pub fn was_valid(&self) -> bool {
        self.invalid_sequences == 0
    }
}

/// Clean `bytes` as UTF-8, skipping invalid sequences. Never fails.
pub fn clean_utf8(bytes: &[u8]) -> CleanedUtf8 {
    clean_utf8_with_policy(bytes, InvalidUtf8Policy::Skip)
}

/// Clean `bytes` as UTF-8 under an explicit invalid-sequence policy.
///
/// Invalid sequences are delimited by `core`'s UTF-8 validator: each
/// error reports how many bytes form the invalid sequence (1–3), or
/// that the input ends mid-character, in which case the truncated
/// tail is one sequence. Valid text around the damage is preserved
/// exactly.
pub fn clean_utf8_with_policy(bytes: &[u8], policy: InvalidUtf8Policy) -> CleanedUtf8 {
    let bom_stripped = bytes.starts_with(&UTF8_BOM);
    let mut rest = strip_utf8_bom(bytes);
    let mut text = String::with_capacity(rest.len());
    let mut invalid_bytes = 0usize;
    let mut invalid_sequences = 0usize;
    loop {
        match core::str::from_utf8(rest) {
            Ok(valid) => {
                text.push_str(valid);
                break;
            }
            Err(err) => {
                let valid_up_to = err.valid_up_to();
                // `valid_up_to` is a char boundary by construction.
                text.push_str(core::str::from_utf8(&rest[..valid_up_to]).unwrap_or(""));
                let skip = match err.error_len() {
                    Some(len) => len,
                    // Incomplete sequence at EOF: the rest is one
                    // truncated character.
                    None => rest.len() - valid_up_to,
                };
                invalid_bytes += skip;
                invalid_sequences += 1;
                if policy == InvalidUtf8Policy::Replace {
                    text.push('\u{FFFD}');
                }
                rest = &rest[valid_up_to + skip..];
                if rest.is_empty() {
                    break;
                }
            }
        }
    }
    CleanedUtf8 {
        text,
        bom_stripped,
        invalid_bytes,
        invalid_sequences,
    }
}

/// The encoding a TXT file was (or should be) decoded as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Gbk,
}

/// How [`decode_txt`] should decide the encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EncodingHint {
    /// BOM wins; otherwise valid UTF-8 is UTF-8, and anything else is
    /// handed to the GBK decoder (falling back to cleaned UTF-8 if no
    /// decoder is available). Note GBK bytes that happen to also be
    /// valid UTF-8 (pure-ASCII files, mostly) decode as UTF-8 — the
    /// text is identical either way for ASCII.
    #[default]
    Auto,
    /// Force UTF-8 cleaning; the GBK decoder is never consulted.
    Utf8,
    /// Force GBK via the decoder, even if the bytes look like UTF-8.
    Gbk,
}

/// Why decoding failed outright. (Damaged UTF-8 never fails — it is
/// cleaned; see [`clean_utf8`].)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscodeError {
    /// GBK was required but the caller's decoder cannot do it
    /// (e.g. [`NoGbkDecoder`]), or the file carries a UTF-16 BOM,
    /// which this crate does not transcode.
    Unsupported,
    /// The caller's GBK decoder rejected the input. `valid_up_to` is
    /// the byte offset it reported, if it reports one.
    InvalidInput { valid_up_to: Option<usize> },
}

/// Caller-supplied GBK → UTF-8 conversion. Implement this in the
/// sim/firmware/sync layer with a real decoder (e.g. `encoding_rs`'s
/// GBK encoding); see the module docs for why the table is not here.
///
/// Implementations should be lossy-tolerant if their decoder allows
/// (replace unmappable bytes rather than failing the whole book) and
/// reserve `Err` for "cannot decode this at all".
pub trait GbkDecoder {
    fn decode_gbk(&self, bytes: &[u8]) -> Result<String, TranscodeError>;
}

/// A [`GbkDecoder`] that cannot decode: for builds without a GBK table.
/// Explicit GBK requests error with [`TranscodeError::Unsupported`];
/// auto-detection falls back to cleaned UTF-8.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoGbkDecoder;

impl GbkDecoder for NoGbkDecoder {
    fn decode_gbk(&self, _bytes: &[u8]) -> Result<String, TranscodeError> {
        Err(TranscodeError::Unsupported)
    }
}

/// Any closure `Fn(&[u8]) -> Result<String, TranscodeError>` is a
/// decoder, so callers can adapt their decoder crate inline.
impl<F> GbkDecoder for F
where
    F: Fn(&[u8]) -> Result<String, TranscodeError>,
{
    fn decode_gbk(&self, bytes: &[u8]) -> Result<String, TranscodeError> {
        self(bytes)
    }
}

/// Result of [`decode_txt`]: ready for [`crate::book::parse_book`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedTxt {
    pub text: String,
    /// Encoding actually used.
    pub encoding: TextEncoding,
    pub bom_stripped: bool,
    /// Invalid UTF-8 bytes skipped (UTF-8 path only; 0 for GBK, whose
    /// decoder reports its own lossiness, if any, out of band).
    pub invalid_bytes: usize,
}

/// Decode a TXT file's bytes to text, routing between UTF-8 cleaning
/// and the caller's GBK decoder per `hint`.
///
/// - UTF-16 BOM → [`TranscodeError::Unsupported`] (transcode in the
///   caller; silently mis-decoding would produce garbage chapters).
/// - [`EncodingHint::Gbk`] → decoder, errors propagate.
/// - [`EncodingHint::Utf8`] → [`clean_utf8`], never fails.
/// - [`EncodingHint::Auto`] → UTF-8 BOM or valid UTF-8 decodes as
///   UTF-8; invalid UTF-8 goes to the GBK decoder; if the decoder is
///   [`TranscodeError::Unsupported`], falls back to cleaned UTF-8
///   (a damaged book beats no book), while a decoder that tried and
///   rejected the input propagates its error.
pub fn decode_txt<D: GbkDecoder + ?Sized>(
    bytes: &[u8],
    decoder: &D,
    hint: EncodingHint,
) -> Result<DecodedTxt, TranscodeError> {
    match detect_bom(bytes) {
        Some(Bom::Utf16Le | Bom::Utf16Be) => return Err(TranscodeError::Unsupported),
        Some(Bom::Utf8) | None => {}
    }
    match hint {
        EncodingHint::Gbk => {
            let text = decoder.decode_gbk(strip_utf8_bom(bytes))?;
            Ok(DecodedTxt {
                text: String::from(strip_bom_char(&text)),
                encoding: TextEncoding::Gbk,
                bom_stripped: bytes.starts_with(&UTF8_BOM),
                invalid_bytes: 0,
            })
        }
        EncodingHint::Utf8 => Ok(from_cleaned(clean_utf8(bytes))),
        EncodingHint::Auto => {
            let cleaned = clean_utf8(bytes);
            if cleaned.was_valid() {
                return Ok(from_cleaned(cleaned));
            }
            match decoder.decode_gbk(strip_utf8_bom(bytes)) {
                Ok(text) => Ok(DecodedTxt {
                    text: String::from(strip_bom_char(&text)),
                    encoding: TextEncoding::Gbk,
                    bom_stripped: cleaned.bom_stripped,
                    invalid_bytes: 0,
                }),
                // No GBK table in this build: degraded UTF-8 is
                // better than refusing the book.
                Err(TranscodeError::Unsupported) => Ok(from_cleaned(cleaned)),
                Err(err) => Err(err),
            }
        }
    }
}

fn from_cleaned(cleaned: CleanedUtf8) -> DecodedTxt {
    DecodedTxt {
        text: cleaned.text,
        encoding: TextEncoding::Utf8,
        bom_stripped: cleaned.bom_stripped,
        invalid_bytes: cleaned.invalid_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use core::cell::Cell;

    #[test]
    fn bom_detection_and_stripping() {
        assert_eq!(detect_bom(&[0xEF, 0xBB, 0xBF, b'a']), Some(Bom::Utf8));
        assert_eq!(detect_bom(&[0xFF, 0xFE, b'a', 0]), Some(Bom::Utf16Le));
        assert_eq!(detect_bom(&[0xFE, 0xFF, 0, b'a']), Some(Bom::Utf16Be));
        assert_eq!(detect_bom(b"abc"), None);
        assert_eq!(detect_bom(&[]), None);
        assert_eq!(detect_bom(&[0xEF, 0xBB]), None); // truncated BOM is data
        assert_eq!(strip_utf8_bom(&[0xEF, 0xBB, 0xBF, b'a']), b"a");
        assert_eq!(strip_utf8_bom(b"abc"), b"abc");
        assert_eq!(strip_bom_char("\u{FEFF}第一章"), "第一章");
        assert_eq!(strip_bom_char("第一章"), "第一章");
    }

    #[test]
    fn clean_valid_utf8_passes_through() {
        let cleaned = clean_utf8("第一章 开始\n正文 abc １２３".as_bytes());
        assert_eq!(cleaned.text, "第一章 开始\n正文 abc １２３");
        assert!(cleaned.was_valid());
        assert!(!cleaned.bom_stripped);
        assert_eq!(cleaned.invalid_bytes, 0);
    }

    #[test]
    fn clean_strips_bom() {
        let mut bytes = UTF8_BOM.to_vec();
        bytes.extend_from_slice("第一章".as_bytes());
        let cleaned = clean_utf8(&bytes);
        assert_eq!(cleaned.text, "第一章");
        assert!(cleaned.bom_stripped);
        assert!(cleaned.was_valid());
    }

    #[test]
    fn clean_skips_invalid_bytes_and_counts() {
        // 0xFF/0xFE never appear in UTF-8; each is its own sequence.
        let cleaned = clean_utf8(b"ab\xFF\xFEcd");
        assert_eq!(cleaned.text, "abcd");
        assert_eq!(cleaned.invalid_bytes, 2);
        assert_eq!(cleaned.invalid_sequences, 2);
        assert!(!cleaned.was_valid());

        // A lone continuation byte between CJK chars.
        let mut bytes = "中".as_bytes().to_vec();
        bytes.push(0x80);
        bytes.extend_from_slice("文".as_bytes());
        let cleaned = clean_utf8(&bytes);
        assert_eq!(cleaned.text, "中文");
        assert_eq!(cleaned.invalid_bytes, 1);
        assert_eq!(cleaned.invalid_sequences, 1);
    }

    #[test]
    fn clean_truncated_tail_is_one_sequence() {
        // "中" is E4 B8 AD; drop the last byte -> incomplete at EOF.
        let bytes = &"中文".as_bytes()[..5]; // 中 + first 2 bytes of 文
        let cleaned = clean_utf8(bytes);
        assert_eq!(cleaned.text, "中");
        assert_eq!(cleaned.invalid_bytes, 2);
        assert_eq!(cleaned.invalid_sequences, 1);
    }

    #[test]
    fn clean_replace_policy_inserts_fffd() {
        let cleaned = clean_utf8_with_policy(b"a\xFFb", InvalidUtf8Policy::Replace);
        assert_eq!(cleaned.text, "a\u{FFFD}b");
        assert_eq!(cleaned.invalid_sequences, 1);
        // Overlong encoding of '/' (C0 AF) is invalid, both bytes go.
        let cleaned = clean_utf8(&[b'a', 0xC0, 0xAF, b'b']);
        assert_eq!(cleaned.text, "ab");
        assert_eq!(cleaned.invalid_bytes, 2);
    }

    #[test]
    fn clean_empty_and_all_invalid() {
        let cleaned = clean_utf8(&[]);
        assert_eq!(cleaned.text, "");
        assert!(cleaned.was_valid());
        let cleaned = clean_utf8(&[0xFF, 0xFF, 0xFF]);
        assert_eq!(cleaned.text, "");
        assert_eq!(cleaned.invalid_bytes, 3);
        assert_eq!(cleaned.invalid_sequences, 3);
    }

    /// Fake GBK decoder for flow tests: knows 中=D6D0, 文=CEC4 (real
    /// GBK codepoints), passes ASCII through, counts invocations.
    struct FakeGbk {
        calls: Cell<usize>,
    }

    impl GbkDecoder for FakeGbk {
        fn decode_gbk(&self, bytes: &[u8]) -> Result<String, TranscodeError> {
            self.calls.set(self.calls.get() + 1);
            let mut out = String::new();
            let mut i = 0;
            while i < bytes.len() {
                match &bytes[i..] {
                    [0xD6, 0xD0, ..] => {
                        out.push('中');
                        i += 2;
                    }
                    [0xCE, 0xC4, ..] => {
                        out.push('文');
                        i += 2;
                    }
                    [b, ..] if b.is_ascii() => {
                        out.push(char::from(*b));
                        i += 1;
                    }
                    _ => {
                        return Err(TranscodeError::InvalidInput {
                            valid_up_to: Some(i),
                        })
                    }
                }
            }
            Ok(out)
        }
    }

    fn fake() -> FakeGbk {
        FakeGbk {
            calls: Cell::new(0),
        }
    }

    #[test]
    fn auto_valid_utf8_never_calls_gbk() {
        let decoder = fake();
        let decoded = decode_txt("第一章\n正文".as_bytes(), &decoder, EncodingHint::Auto).unwrap();
        assert_eq!(decoded.text, "第一章\n正文");
        assert_eq!(decoded.encoding, TextEncoding::Utf8);
        assert_eq!(decoder.calls.get(), 0);
    }

    #[test]
    fn auto_invalid_utf8_routes_to_gbk() {
        let decoder = fake();
        // GBK bytes for 中文 are not valid UTF-8.
        let decoded = decode_txt(&[0xD6, 0xD0, 0xCE, 0xC4], &decoder, EncodingHint::Auto).unwrap();
        assert_eq!(decoded.text, "中文");
        assert_eq!(decoded.encoding, TextEncoding::Gbk);
        assert_eq!(decoded.invalid_bytes, 0);
        assert_eq!(decoder.calls.get(), 1);
    }

    #[test]
    fn explicit_gbk_forces_decoder() {
        let decoder = fake();
        // Pure ASCII is valid UTF-8, but the hint forces GBK.
        let decoded = decode_txt(b"abc", &decoder, EncodingHint::Gbk).unwrap();
        assert_eq!(decoded.encoding, TextEncoding::Gbk);
        assert_eq!(decoder.calls.get(), 1);
        // Explicit UTF-8 never calls the decoder, damage is cleaned.
        let decoded = decode_txt(&[0xD6, 0xD0], &decoder, EncodingHint::Utf8).unwrap();
        assert_eq!(decoded.encoding, TextEncoding::Utf8);
        assert!(decoded.invalid_bytes > 0);
        assert_eq!(decoder.calls.get(), 1);
    }

    #[test]
    fn no_gbk_decoder_degrades_in_auto_errors_when_forced() {
        let gbk_bytes = [0xD6, 0xD0, 0xCE, 0xC4];
        let decoded = decode_txt(&gbk_bytes, &NoGbkDecoder, EncodingHint::Auto).unwrap();
        assert_eq!(decoded.encoding, TextEncoding::Utf8);
        assert!(decoded.invalid_bytes > 0);
        assert_eq!(
            decode_txt(&gbk_bytes, &NoGbkDecoder, EncodingHint::Gbk),
            Err(TranscodeError::Unsupported)
        );
    }

    #[test]
    fn decoder_rejection_propagates_in_auto() {
        let decoder = fake();
        // 0xFF 0xFF: invalid UTF-8 and unknown to the fake GBK table.
        // (Not a BOM: UTF-16 LE would need FF FE.)
        assert_eq!(
            decode_txt(&[0xFF, 0xFF], &decoder, EncodingHint::Auto),
            Err(TranscodeError::InvalidInput {
                valid_up_to: Some(0)
            })
        );
    }

    #[test]
    fn utf16_bom_rejected_not_misdecoded() {
        let decoder = fake();
        for bom in [[0xFF, 0xFE], [0xFE, 0xFF]] {
            let mut bytes = bom.to_vec();
            bytes.extend_from_slice(&[b'a', 0]);
            assert_eq!(
                decode_txt(&bytes, &decoder, EncodingHint::Auto),
                Err(TranscodeError::Unsupported)
            );
        }
        assert_eq!(decoder.calls.get(), 0);
    }

    #[test]
    fn closure_is_a_decoder_and_bom_char_stripped() {
        let decoder = |_bytes: &[u8]| Ok("\u{FEFF}中文".to_string());
        let decoded = decode_txt(b"whatever", &decoder, EncodingHint::Gbk).unwrap();
        assert_eq!(decoded.text, "中文");
    }
}
