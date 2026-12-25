// SPDX-License-Identifier: MIT

//! Strict ITU-T T.4 / T.6 bilevel decoder for `/CCITTFaxDecode`.
//!
//! Rows are kept as lists of changing elements, so a row costs time in
//! proportion to its transitions. Damaged or truncated data is an error: a
//! partially decoded strip is never returned.

use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use hayro_syntax::object::{Dict, Object};

/// Validated `/DecodeParms` of a fax stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct CcittParams {
    pub k: i32,
    pub columns: u32,
    pub rows: u32,
    pub end_of_line: bool,
    pub byte_align: bool,
    pub end_of_block: bool,
    pub black_is_one: bool,
}

impl Default for CcittParams {
    fn default() -> Self {
        Self {
            k: 0,
            columns: 1728,
            rows: 0,
            end_of_line: false,
            byte_align: false,
            end_of_block: true,
            black_is_one: false,
        }
    }
}

impl CcittParams {
    pub(crate) fn from_dict(dict: Option<&Dict<'_>>) -> Result<Self> {
        let mut out = Self::default();
        let Some(dict) = dict else { return Ok(out) };
        let integer = |key: &[u8], default: i64| match dict.get::<Object<'_>>(key) {
            None | Some(Object::Null(_)) => Ok(default),
            Some(Object::Number(n)) => {
                let v = n.as_f64();
                if v.fract() != 0.0 || v.abs() > f64::from(i32::MAX) {
                    return Err(Error::format("Invalid CCITT decode parameter"));
                }
                Ok(v as i64)
            }
            Some(_) => Err(Error::format("Invalid CCITT decode parameter")),
        };
        let boolean = |key: &[u8], default: bool| match dict.get::<Object<'_>>(key) {
            None | Some(Object::Null(_)) => Ok(default),
            Some(Object::Boolean(v)) => Ok(v),
            Some(_) => Err(Error::format("Invalid CCITT decode parameter")),
        };
        out.k = integer(b"K", 0)? as i32;
        let dimension = |v: i64, min: i64| {
            if v < min {
                Err(Error::format("Invalid CCITT dimension"))
            } else if v > 65_535 {
                Err(Error::limit("CCITT dimension exceeds 65535"))
            } else {
                Ok(v as u32)
            }
        };
        out.columns = dimension(integer(b"Columns", 1728)?, 1)?;
        out.rows = dimension(integer(b"Rows", 0)?, 0)?;
        out.end_of_line = boolean(b"EndOfLine", false)?;
        out.byte_align = boolean(b"EncodedByteAlign", false)?;
        out.end_of_block = boolean(b"EndOfBlock", true)?;
        out.black_is_one = boolean(b"BlackIs1", false)?;
        Ok(out)
    }
}

// Terminating codes 0..=63 followed by make-up codes 64, 128, ..., 1728.
const WHITE: [&str; 91] = [
    "00110101",
    "000111",
    "0111",
    "1000",
    "1011",
    "1100",
    "1110",
    "1111",
    "10011",
    "10100",
    "00111",
    "01000",
    "001000",
    "000011",
    "110100",
    "110101",
    "101010",
    "101011",
    "0100111",
    "0001100",
    "0001000",
    "0010111",
    "0000011",
    "0000100",
    "0101000",
    "0101011",
    "0010011",
    "0100100",
    "0011000",
    "00000010",
    "00000011",
    "00011010",
    "00011011",
    "00010010",
    "00010011",
    "00010100",
    "00010101",
    "00010110",
    "00010111",
    "00101000",
    "00101001",
    "00101010",
    "00101011",
    "00101100",
    "00101101",
    "00000100",
    "00000101",
    "00001010",
    "00001011",
    "01010010",
    "01010011",
    "01010100",
    "01010101",
    "00100100",
    "00100101",
    "01011000",
    "01011001",
    "01011010",
    "01011011",
    "01001010",
    "01001011",
    "00110010",
    "00110011",
    "00110100",
    "11011",
    "10010",
    "010111",
    "0110111",
    "00110110",
    "00110111",
    "01100100",
    "01100101",
    "01101000",
    "01100111",
    "011001100",
    "011001101",
    "011010010",
    "011010011",
    "011010100",
    "011010101",
    "011010110",
    "011010111",
    "011011000",
    "011011001",
    "011011010",
    "011011011",
    "010011000",
    "010011001",
    "010011010",
    "011000",
    "010011011",
];
const BLACK: [&str; 91] = [
    "0000110111",
    "010",
    "11",
    "10",
    "011",
    "0011",
    "0010",
    "00011",
    "000101",
    "000100",
    "0000100",
    "0000101",
    "0000111",
    "00000100",
    "00000111",
    "000011000",
    "0000010111",
    "0000011000",
    "0000001000",
    "00001100111",
    "00001101000",
    "00001101100",
    "00000110111",
    "00000101000",
    "00000010111",
    "00000011000",
    "000011001010",
    "000011001011",
    "000011001100",
    "000011001101",
    "000001101000",
    "000001101001",
    "000001101010",
    "000001101011",
    "000011010010",
    "000011010011",
    "000011010100",
    "000011010101",
    "000011010110",
    "000011010111",
    "000001101100",
    "000001101101",
    "000011011010",
    "000011011011",
    "000001010100",
    "000001010101",
    "000001010110",
    "000001010111",
    "000001100100",
    "000001100101",
    "000001010010",
    "000001010011",
    "000000100100",
    "000000110111",
    "000000111000",
    "000000100111",
    "000000101000",
    "000001011000",
    "000001011001",
    "000000101011",
    "000000101100",
    "000001011010",
    "000001100110",
    "000001100111",
    "0000001111",
    "000011001000",
    "000011001001",
    "000001011011",
    "000000110011",
    "000000110100",
    "000000110101",
    "0000001101100",
    "0000001101101",
    "0000001001010",
    "0000001001011",
    "0000001001100",
    "0000001001101",
    "0000001110010",
    "0000001110011",
    "0000001110100",
    "0000001110101",
    "0000001110110",
    "0000001110111",
    "0000001010010",
    "0000001010011",
    "0000001010100",
    "0000001010101",
    "0000001011010",
    "0000001011011",
    "0000001100100",
    "0000001100101",
];
// Make-up codes 1792, 1856, ..., 2560 shared by both colours.
const EXTENDED: [&str; 13] = [
    "00000001000",
    "00000001100",
    "00000001101",
    "000000010010",
    "000000010011",
    "000000010100",
    "000000010101",
    "000000010110",
    "000000010111",
    "000000011100",
    "000000011101",
    "000000011110",
    "000000011111",
];
const CODE_BITS: u32 = 13;

/// Run lookup indexed by the next 13 bits: `(run, code length)`.
struct Table(Vec<(u16, u8)>);

impl Table {
    fn new(codes: &[&str; 91]) -> Self {
        let mut table = vec![(0, 0); 1 << CODE_BITS];
        let runs = codes.iter().enumerate().map(|(i, code)| {
            let run = if i < 64 { i } else { (i - 63) * 64 };
            (run, *code)
        });
        let extended = EXTENDED
            .iter()
            .enumerate()
            .map(|(i, code)| (1792 + i * 64, *code));
        for (run, code) in runs.chain(extended) {
            let len = code.len() as u32;
            let value = code
                .bytes()
                .fold(0usize, |acc, bit| acc << 1 | usize::from(bit == b'1'));
            let base = value << (CODE_BITS - len);
            for slot in &mut table[base..base + (1 << (CODE_BITS - len))] {
                *slot = (run as u16, len as u8);
            }
        }
        Self(table)
    }
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn remaining(&self) -> usize {
        self.data.len() * 8 - self.at
    }
    /// The next `n` bits, zero filled beyond the end of the data.
    fn peek(&self, n: u32) -> u32 {
        let first = self.at / 8;
        let word = (0..4).fold(0u32, |acc, i| {
            acc << 8 | u32::from(self.data.get(first + i).copied().unwrap_or(0))
        });
        word << (self.at % 8) >> (32 - n)
    }
    fn skip(&mut self, n: u32) -> Result<()> {
        if n as usize > self.remaining() {
            return Err(Error::format("Truncated CCITT data"));
        }
        self.at += n as usize;
        Ok(())
    }
    fn align(&mut self) {
        self.at = self.at.next_multiple_of(8);
    }
    fn at_eol(&self) -> bool {
        self.remaining() >= 12 && self.peek(12) == 1
    }
    /// Skip zero fill before an end-of-line code, if one follows.
    fn eol(&mut self) -> bool {
        let start = self.at;
        while self.remaining() >= 12 {
            if self.at_eol() {
                self.at += 12;
                return true;
            }
            if self.peek(1) != 0 {
                break;
            }
            self.at += 1;
        }
        self.at = start;
        false
    }
    fn run(&mut self, table: &Table) -> Result<u32> {
        let mut total = 0;
        loop {
            let (run, len) = table.0[self.peek(CODE_BITS) as usize];
            if len == 0 {
                return Err(Error::format("Invalid CCITT run code"));
            }
            self.skip(u32::from(len))?;
            total += u32::from(run);
            if total > 65_535 {
                return Err(Error::format("CCITT run exceeds the row"));
            }
            if run < 64 {
                return Ok(total);
            }
        }
    }
}

struct Tables {
    white: Table,
    black: Table,
}

impl Tables {
    fn get(&self, black: bool) -> &Table {
        if black { &self.black } else { &self.white }
    }
}

fn row_1d(bits: &mut Bits<'_>, tables: &Tables, columns: u32, row: &mut Vec<u32>) -> Result<()> {
    let (mut at, mut black) = (0, false);
    while at < columns {
        at += bits.run(tables.get(black))?;
        if at > columns {
            return Err(Error::format("CCITT run exceeds the row"));
        }
        row.push(at);
        black = !black;
    }
    Ok(())
}

/// Two-dimensional row. `row` and `reference` hold changing element positions;
/// even entries begin black pixels and odd entries begin white pixels.
fn row_2d(
    bits: &mut Bits<'_>,
    tables: &Tables,
    columns: u32,
    reference: &[u32],
    row: &mut Vec<u32>,
) -> Result<()> {
    let (mut a0, mut black, mut started) = (0u32, false, false);
    let mut b = 0usize;
    while a0 < columns {
        // b1: first changing element right of a0 with the opposite colour.
        while b > 0 && reference[b - 1] > a0 {
            b -= 1;
        }
        while b < reference.len()
            && (reference[b] < a0 || started && reference[b] == a0 || (b % 2 == 1) != black)
        {
            b += 1;
        }
        let change = |i: usize| reference.get(i).copied().unwrap_or(columns);
        let b1 = change(b);
        let code = bits.peek(7);
        let (offset, len) = match code {
            64.. => (0, 1),
            48..=63 => (1, 3),
            32..=47 => (-1, 3),
            16..=31 => {
                bits.skip(3)?;
                let first = bits.run(tables.get(black))?;
                let second = bits.run(tables.get(!black))?;
                let end = a0 + first + second;
                if end > columns {
                    return Err(Error::format("CCITT run exceeds the row"));
                }
                row.extend([a0 + first, end]);
                a0 = end;
                started = true;
                continue;
            }
            8..=15 => {
                bits.skip(4)?;
                a0 = change(b + 1);
                started = true;
                continue;
            }
            6 | 7 => (2, 6),
            4 | 5 => (-2, 6),
            3 => (3, 7),
            2 => (-3, 7),
            _ => return Err(Error::format("Invalid CCITT mode code")),
        };
        bits.skip(len)?;
        let a1 = i64::from(b1) + offset;
        if a1 < i64::from(a0) || a1 > i64::from(columns) {
            return Err(Error::format("CCITT vertical mode leaves the row"));
        }
        a0 = a1 as u32;
        row.push(a0);
        black = !black;
        started = true;
    }
    Ok(())
}

fn paint(out: &mut [u8], row: &[u32], columns: u32) {
    for pair in row.chunks(2) {
        let end = pair.get(1).copied().unwrap_or(columns) as usize;
        let mut x = pair[0] as usize;
        while x < end {
            if x.is_multiple_of(8) && end - x >= 8 {
                out[x / 8] = 0xff;
                x += 8;
            } else {
                out[x / 8] |= 0x80 >> (x % 8);
                x += 1;
            }
        }
    }
}

/// Decode a strip to packed one-bit rows using PDF sample polarity.
///
/// Inline images have no `/Length`, so an `/EndOfBlock true` strip must also
/// carry its terminating code there.
pub(crate) fn decode(
    data: &[u8],
    params: &CcittParams,
    height: u32,
    inline: bool,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    let columns = params.columns;
    let rows = if params.rows == 0 {
        height
    } else {
        params.rows
    };
    let stride = (columns as usize).div_ceil(8);
    let total = stride.saturating_mul(rows as usize);
    if total > Limits::MAX_BITMAP_BYTES {
        return Err(Error::limit("CCITT image exceeds pixel budget"));
    }
    let tables = Tables {
        white: Table::new(&WHITE),
        black: Table::new(&BLACK),
    };
    let mut out = vec![0u8; total];
    let mut bits = Bits { data, at: 0 };
    let mut reference: Vec<u32> = Vec::new();
    let mut row = Vec::new();
    for y in 0..rows as usize {
        if y.is_multiple_of(64) {
            check_cancelled(control)?;
        }
        row.clear();
        if params.k < 0 {
            if params.byte_align {
                bits.align();
            }
            if params.end_of_block && bits.at_eol() {
                return Err(Error::format("CCITT data ends before its declared rows"));
            }
            row_2d(&mut bits, &tables, columns, &reference, &mut row)?;
        } else {
            let found = bits.eol();
            if params.end_of_line && !found {
                return Err(Error::format("Missing CCITT end-of-line code"));
            }
            if !found && params.byte_align {
                bits.align();
            }
            let two_dimensional = if params.k > 0 {
                let tag = bits.peek(1);
                bits.skip(1)?;
                tag == 0
            } else {
                false
            };
            if two_dimensional {
                row_2d(&mut bits, &tables, columns, &reference, &mut row)?;
            } else {
                row_1d(&mut bits, &tables, columns, &mut row)?;
            }
        }
        // Adjacent equal positions are empty runs. Removing pairs preserves
        // the colour parity of the remaining changing elements.
        reference.clear();
        for &x in &row {
            if reference.last() == Some(&x) {
                reference.pop();
            } else {
                reference.push(x);
            }
        }
        while reference.last() == Some(&columns) {
            reference.pop();
        }
        paint(&mut out[y * stride..(y + 1) * stride], &reference, columns);
    }
    if inline && params.end_of_block {
        let count = if params.k < 0 { 2 } else { 6 };
        for _ in 0..count {
            if !bits.eol() {
                return Err(Error::format("Inline CCITT data lacks its terminator"));
            }
            if params.k > 0 {
                bits.skip(1)?;
            }
        }
    }
    if !params.black_is_one {
        for byte in &mut out {
            *byte = !*byte;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(codes: &[&str]) -> Vec<u8> {
        let bits = codes.concat();
        bits.as_bytes()
            .chunks(8)
            .map(|c| {
                c.iter()
                    .enumerate()
                    .fold(0, |acc, (i, b)| acc | u8::from(*b == b'1') << (7 - i))
            })
            .collect()
    }

    #[test]
    fn every_run_code_is_a_prefix_code() {
        for table in [&WHITE, &BLACK] {
            let all: Vec<_> = table.iter().chain(&EXTENDED).collect();
            for (i, a) in all.iter().enumerate() {
                for (j, b) in all.iter().enumerate() {
                    assert!(i == j || !b.starts_with(**a), "{a} prefixes {b}");
                }
                assert!(!a.starts_with("00000000"));
            }
        }
    }

    #[test]
    fn horizontal_vertical_and_pass_rows() {
        let params = CcittParams {
            k: -1,
            columns: 10,
            end_of_block: false,
            black_is_one: true,
            ..Default::default()
        };
        // White 2, black 3; VR(1), VL(1); then a pass over the black run.
        let data = pack(&["001", "0111", "10", "1", "011", "010", "1", "0001", "1"]);
        let out = decode(&data, &params, 3, false, None).unwrap();
        assert_eq!(out, [0b0011_1000, 0, 0b0001_0000, 0, 0, 0]);
        let short = decode(&data[..data.len() - 1], &params, 3, false, None);
        assert_eq!(
            short.unwrap_err().status,
            exreader_core::error::Status::Format
        );
    }

    #[test]
    fn oversized_strip_is_refused_before_allocation() {
        let params = CcittParams {
            k: -1,
            columns: 65_535,
            rows: 65_535,
            ..Default::default()
        };
        assert_eq!(
            decode(&[0xff; 16], &params, 8, false, None)
                .unwrap_err()
                .status,
            exreader_core::error::Status::Limit
        );
    }
}
