// SPDX-License-Identifier: MIT

//! ISO 32000 PDF text string decoding matching `exr_pdf_metadata_string`.

use exreader_core::error::{Error, Limits, Result};

const ACCENTS: [char; 8] = [
    '\u{02d8}', '\u{02c7}', '\u{02c6}', '\u{02d9}', '\u{02dd}', '\u{02db}', '\u{02da}', '\u{02dc}',
];

const SYMBOLS: [char; 31] = [
    '\u{2022}', '\u{2020}', '\u{2021}', '\u{2026}', '\u{2014}', '\u{2013}', '\u{0192}', '\u{2044}',
    '\u{2039}', '\u{203a}', '\u{2212}', '\u{2030}', '\u{201e}', '\u{201c}', '\u{201d}', '\u{2018}',
    '\u{2019}', '\u{201a}', '\u{2122}', '\u{fb01}', '\u{fb02}', '\u{0141}', '\u{0152}', '\u{0160}',
    '\u{0178}', '\u{017d}', '\u{0131}', '\u{0142}', '\u{0153}', '\u{0161}', '\u{017e}',
];

/// Decode a PDF text string (UTF-16BE with BOM, PDF 2.0 UTF-8 with BOM, or PDFDocEncoding).
pub fn decode_pdf_text_string(data: &[u8]) -> Result<String> {
    if data.len() > Limits::MAX_METADATA_VALUE_BYTES {
        return Err(Error::limit("PDF metadata value exceeds 64 KiB"));
    }

    let mut out = String::new();
    if data.len() >= 2 && data[0] == 0xfe && data[1] == 0xff {
        let mut i = 2;
        while i < data.len() {
            if data.len() - i < 2 {
                return Err(Error::format("Invalid PDF metadata text encoding"));
            }
            let unit = u16::from_be_bytes([data[i], data[i + 1]]);
            i += 2;
            let code = if (0xd800..=0xdbff).contains(&unit) {
                if data.len() - i < 2 {
                    return Err(Error::format("Invalid PDF metadata text encoding"));
                }
                let lo = u16::from_be_bytes([data[i], data[i + 1]]);
                i += 2;
                if !(0xdc00..=0xdfff).contains(&lo) {
                    return Err(Error::format("Invalid PDF metadata text encoding"));
                }
                0x10000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(lo) - 0xdc00)
            } else if (0xdc00..=0xdfff).contains(&unit) {
                return Err(Error::format("Invalid PDF metadata text encoding"));
            } else {
                u32::from(unit)
            };
            if code == 0 {
                return Err(Error::format("Invalid PDF metadata text encoding"));
            }
            let ch = char::from_u32(code)
                .ok_or_else(|| Error::format("Invalid PDF metadata text encoding"))?;
            push_checked(&mut out, ch)?;
        }
    } else if data.len() >= 3 && data[0] == 0xef && data[1] == 0xbb && data[2] == 0xbf {
        let s = std::str::from_utf8(&data[3..])
            .map_err(|_| Error::format("Invalid PDF metadata text encoding"))?;
        for ch in s.chars() {
            if ch == '\0' {
                return Err(Error::format("Invalid PDF metadata text encoding"));
            }
            push_checked(&mut out, ch)?;
        }
    } else {
        for &byte in data {
            if matches!(byte, 0x00 | 0x7f | 0x9f | 0xad) {
                return Err(Error::format("Invalid PDF metadata text encoding"));
            }
            let ch = if (0x18..=0x1f).contains(&byte) {
                ACCENTS[(byte - 0x18) as usize]
            } else if (0x80..=0x9e).contains(&byte) {
                SYMBOLS[(byte - 0x80) as usize]
            } else if byte == 0xa0 {
                '\u{20ac}'
            } else {
                char::from(byte)
            };
            push_checked(&mut out, ch)?;
        }
    }

    Ok(out)
}

fn push_checked(out: &mut String, ch: char) -> Result<()> {
    if out.len() + ch.len_utf8() > Limits::MAX_METADATA_VALUE_BYTES {
        return Err(Error::limit("Decoded PDF metadata exceeds 64 KiB"));
    }
    out.push(ch);
    Ok(())
}
