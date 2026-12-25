// SPDX-License-Identifier: MIT

//! Text access and token keys of the shared index format.
//!
//! The keys, word rules and hashes are persisted, so they must match the C
//! engine exactly. Changing any of them requires a new file magic.

use std::fs::File;

use exreader_core::error::{Control, Error, Result, check_cancelled};

use super::read_at;
use crate::pager::content::{fold_latin1_char, is_combining_diacritic};

/// Bytes tokenized between two cancellation polls.
pub(super) const POLL_BYTES: usize = 4096;
/// Start value of every FNV-1a hash in the format.
pub(super) const HASH_SEED: u64 = 0xcbf2_9ce4_8422_2325;
/// Separates word hashes from scalar keys.
const WORD_BIT: u64 = 1 << 63;

pub(super) fn hash_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Strip a Latin-1 diacritic while preserving case.
pub(super) fn strip_accent(ch: char) -> char {
    match ch {
        '\u{00C0}'..='\u{00C5}' => 'A',
        '\u{00C7}' => 'C',
        '\u{00C8}'..='\u{00CB}' => 'E',
        '\u{00CC}'..='\u{00CF}' => 'I',
        '\u{00D1}' => 'N',
        '\u{00D2}'..='\u{00D6}' => 'O',
        '\u{00D9}'..='\u{00DC}' => 'U',
        '\u{00DD}' => 'Y',
        '\u{00E0}'..='\u{00E5}' => 'a',
        '\u{00E7}' => 'c',
        '\u{00E8}'..='\u{00EB}' => 'e',
        '\u{00EC}'..='\u{00EF}' => 'i',
        '\u{00F1}' => 'n',
        '\u{00F2}'..='\u{00F6}' => 'o',
        '\u{00F9}'..='\u{00FC}' => 'u',
        '\u{00FD}' | '\u{00FF}' => 'y',
        other => other,
    }
}

/// Posting key of one scalar: accents and Latin-1 case are folded away.
pub(super) fn scalar_key(ch: char) -> u64 {
    u64::from(u32::from(fold_latin1_char(strip_accent(ch))))
}

/// Whether `ch` belongs to a word token. Spaces, punctuation and CJK separate words.
pub(super) fn is_word(ch: char) -> bool {
    if ch.is_ascii() {
        return ch == '_'
            || !(matches!(ch, '\0' | '\t' | '\n' | '\r' | ' ') || ch.is_ascii_punctuation());
    }
    !matches!(
        u32::from(ch),
        0xa0..=0xbf
            | 0xd7
            | 0xf7
            | 0x2000..=0x206f
            | 0x3000..=0x303f
            | 0x3400..=0x4dbf
            | 0x4e00..=0x9fff
            | 0xf900..=0xfaff
            | 0xfe10..=0xfe1f
            | 0xfe30..=0xfe4f
            | 0xff00..=0xffef
            | 0x20000..=0x2ee5f
            | 0x2f800..=0x2fa1f
            | 0x30000..=0x3347f
    )
}

/// Accent- and case-insensitive hash of a word token.
pub(super) struct WordHash(u64);

impl WordHash {
    pub(super) fn new() -> Self {
        Self(HASH_SEED)
    }

    pub(super) fn push(&mut self, ch: char) {
        if !is_combining_diacritic(ch) {
            self.0 = hash_bytes(self.0, &scalar_key(ch).to_le_bytes());
        }
    }

    pub(super) fn finish(self) -> u64 {
        self.0 | WORD_BIT
    }
}

/// Random access to the scalars of one part.
pub(super) trait PartText {
    /// Scalar starting at byte `at`, or `None` at the end of the text.
    fn char_at(&mut self, at: usize) -> Result<Option<char>>;
}

impl PartText for &str {
    fn char_at(&mut self, at: usize) -> Result<Option<char>> {
        Ok(self.get(at..).and_then(|rest| rest.chars().next()))
    }
}

/// Part text read from a file through a small caller-provided buffer.
pub(super) struct TextWindow<'a> {
    file: &'a File,
    buf: &'a mut [u8],
    base: u64,
    len: usize,
    start: usize,
    used: usize,
}

impl<'a> TextWindow<'a> {
    /// View `len` text bytes at file position `base`. `buf` must hold 8 bytes or more.
    pub(super) fn new(file: &'a File, base: u64, len: usize, buf: &'a mut [u8]) -> Self {
        Self {
            file,
            buf,
            base,
            len,
            start: 0,
            used: 0,
        }
    }

    fn fill(&mut self, start: usize) -> Result<()> {
        let used = self.buf.len().min(self.len - start);
        self.used = 0;
        read_at(
            self.file,
            self.base + start as u64,
            &mut self.buf[..used],
            "Cannot read index text",
        )?;
        self.start = start;
        self.used = used;
        Ok(())
    }

    /// Whether a scalar starts at byte `at`.
    pub(super) fn is_boundary(&mut self, at: usize) -> Result<bool> {
        if at >= self.len {
            return Ok(false);
        }
        if at < self.start || at >= self.start + self.used {
            // Keep the preceding scalar for a following `char_before`.
            self.fill(at.saturating_sub(4))?;
        }
        Ok(self.buf[at - self.start] & 0xc0 != 0x80)
    }

    /// Scalar ending at byte `at`, or `None` at the start of the text.
    pub(super) fn char_before(&mut self, at: usize) -> Result<Option<char>> {
        if at == 0 {
            return Ok(None);
        }
        let from = at.saturating_sub(4);
        if from < self.start || at > self.start + self.used {
            self.fill(from)?;
        }
        let bytes = &self.buf[from - self.start..at - self.start];
        let lead = bytes
            .iter()
            .rposition(|b| b & 0xc0 != 0x80)
            .ok_or_else(invalid_text)?;
        decode(&bytes[lead..]).map(Some)
    }
}

impl PartText for TextWindow<'_> {
    fn char_at(&mut self, at: usize) -> Result<Option<char>> {
        if at >= self.len {
            return Ok(None);
        }
        let end = (at + 4).min(self.len);
        if at < self.start || end > self.start + self.used {
            self.fill(at)?;
        }
        decode(&self.buf[at - self.start..end - self.start]).map(Some)
    }
}

fn invalid_text() -> Error {
    Error::encoding("Index text is not UTF-8")
}

fn decode(bytes: &[u8]) -> Result<char> {
    let width = match bytes.first() {
        Some(&b) if b < 0x80 => return Ok(char::from(b)),
        Some(0xc2..=0xdf) => 2,
        Some(0xe0..=0xef) => 3,
        _ => 4,
    };
    bytes
        .get(..width)
        .and_then(|b| std::str::from_utf8(b).ok())
        .and_then(|s| s.chars().next())
        .ok_or_else(invalid_text)
}

/// One scalar with its posting keys.
pub(super) struct Token {
    pub(super) at: usize,
    pub(super) ch: char,
    pub(super) key: u64,
    /// Hash of the word starting at this scalar.
    pub(super) word: Option<u64>,
}

/// Sequential tokenizer used to build an index and to check a loaded one.
#[derive(Default)]
pub(super) struct Tokens {
    pub(super) at: usize,
    word_end: usize,
    next_poll: usize,
}

impl Tokens {
    fn poll(&mut self, at: usize, control: Option<&Control<'_>>) -> Result<()> {
        if at >= self.next_poll {
            check_cancelled(control)?;
            self.next_poll = at + POLL_BYTES;
        }
        Ok(())
    }

    pub(super) fn next(
        &mut self,
        text: &mut impl PartText,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Token>> {
        let at = self.at;
        self.poll(at, control)?;
        let Some(ch) = text.char_at(at)? else {
            return Ok(None);
        };
        self.at = at + ch.len_utf8();
        let mut word = None;
        if at >= self.word_end && is_word(ch) {
            let mut hash = WordHash::new();
            hash.push(ch);
            let mut end = self.at;
            while let Some(c) = text.char_at(end)?.filter(|&c| is_word(c)) {
                self.poll(end, control)?;
                hash.push(c);
                end += c.len_utf8();
            }
            self.word_end = end;
            word = Some(hash.finish());
        }
        Ok(Some(Token {
            at,
            ch,
            key: scalar_key(ch),
            word,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_classes_follow_the_format() {
        for ch in [
            'a', '9', '_', 'é', '\u{301}', 'ß', 'か', 'ー', '€', 'ก', '\u{7f}',
        ] {
            assert!(is_word(ch), "{ch:?}");
        }
        for ch in [
            '\0', ' ', '\n', '-', '.', '\u{a0}', '×', '÷', 'µ', '…', '\u{3000}', '。', '的', '１',
            '𠮷',
        ] {
            assert!(!is_word(ch), "{ch:?}");
        }
        // Only space, tab, line feed and carriage return are ASCII spaces.
        assert!(is_word('\u{b}') && is_word('\u{c}'));
    }

    #[test]
    fn windows_and_strings_yield_the_same_tokens() {
        let text = format!("Café cafe\u{301} 的寶玉 𠮷😀 {} end", "long".repeat(40));
        let file = tempfile::tempfile().unwrap();
        super::super::write_at(&file, 5, text.as_bytes(), "").unwrap();
        for size in [8, 9, 16, 1024] {
            let mut buf = vec![0; size];
            let mut window = TextWindow::new(&file, 5, text.len(), &mut buf);
            let (mut a, mut b) = (Tokens::default(), Tokens::default());
            loop {
                let x = a.next(&mut text.as_str(), None).unwrap();
                let y = b.next(&mut window, None).unwrap();
                let (Some(x), Some(y)) = (&x, &y) else {
                    assert!(x.is_none() && y.is_none());
                    break;
                };
                assert_eq!((x.at, x.ch, x.key, x.word), (y.at, y.ch, y.key, y.word));
                let before = text[..x.at].chars().next_back();
                assert_eq!(window.char_before(x.at).unwrap(), before);
            }
        }
    }
}
