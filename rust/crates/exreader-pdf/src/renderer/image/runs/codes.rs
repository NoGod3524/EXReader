// SPDX-License-Identifier: MIT
//! RFC 1951 readers for the compressed-run reducer. The zlib trailer
//! supplies more than the two bytes of lookahead used by the code reader.
use super::{Result, invalid};

pub(super) struct Bits<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> Bits<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self { data, bit: 0 }
    }

    fn peek(&self) -> Result<usize> {
        let at = self.bit / 8;
        let bytes = self.data.get(at..at + 3).ok_or_else(invalid)?;
        Ok(
            (usize::from(bytes[0]) | (usize::from(bytes[1]) << 8) | (usize::from(bytes[2]) << 16))
                >> (self.bit % 8),
        )
    }

    pub(super) fn take(&mut self, width: usize) -> Result<usize> {
        debug_assert!(width <= 15);
        let bits = self.peek()? & ((1 << width) - 1);
        self.bit += width;
        Ok(bits)
    }

    pub(super) fn bytes(&mut self, count: usize) -> Result<&'a [u8]> {
        let start = self.bit.div_ceil(8);
        let end = start + count;
        self.bit = end * 8;
        self.data.get(start..end).ok_or_else(invalid)
    }

    pub(super) fn tail(&self) -> &'a [u8] {
        &self.data[self.bit.div_ceil(8)..]
    }

    pub(super) fn trees(&mut self, kind: usize) -> Result<(Tree, Tree)> {
        const ORDER: [usize; 19] = [
            16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
        ];
        if kind == 1 {
            let mut lit = [8; 288];
            lit[144..256].fill(9);
            lit[256..280].fill(7);
            return Ok((Tree::new(&lit, true)?, Tree::new(&[5; 32], true)?));
        }
        let literals = self.take(5)? + 257;
        let distances = self.take(5)? + 1;
        if literals > 286 || distances > 30 {
            return Err(invalid());
        }
        let mut alphabet = [0; 19];
        for &slot in &ORDER[..self.take(4)? + 4] {
            alphabet[slot] = self.take(3)? as u8;
        }
        let codes = Tree::new(&alphabet, false)?;
        let total = literals + distances;
        let mut lengths = Vec::with_capacity(total);
        while lengths.len() < total {
            let (len, count) = match codes.symbol(self)? {
                16 => (*lengths.last().ok_or_else(invalid)?, 3 + self.take(2)?),
                17 => (0, 3 + self.take(3)?),
                18 => (0, 11 + self.take(7)?),
                n => (n as u8, 1),
            };
            if count > total - lengths.len() {
                return Err(invalid());
            }
            lengths.resize(lengths.len() + count, len);
        }
        if lengths[256] == 0 {
            return Err(invalid());
        }
        Ok((
            Tree::new(&lengths[..literals], true)?,
            Tree::new(&lengths[literals..], true)?,
        ))
    }
}

pub(super) struct Tree {
    short: [u16; 512],
    counts: [usize; 16],
    sorted: Vec<u16>,
}

impl Tree {
    fn new(lengths: &[u8], single: bool) -> Result<Self> {
        let mut counts = [0usize; 16];
        for &len in lengths {
            if len != 0 {
                counts[usize::from(len)] += 1;
            }
        }
        let mut available = 1usize;
        let mut start = [0usize; 16];
        let mut first = [0u16; 16];
        let mut used = 0;
        for len in 1..=15 {
            first[len] = ((1usize << len) - 2 * available) as u16;
            available = (2 * available)
                .checked_sub(counts[len])
                .ok_or_else(invalid)?;
            start[len] = used;
            used += counts[len];
        }
        // A single one-bit symbol or an unused distance alphabet is legal.
        if available != 0 && !(single && used <= 1 && used == counts[1]) {
            return Err(invalid());
        }
        let mut sorted = vec![0u16; used];
        let mut short = [0u16; 512];
        for (symbol, &len) in lengths.iter().enumerate().filter(|(_, len)| **len != 0) {
            let n = usize::from(len);
            sorted[start[n]] = symbol as u16;
            start[n] += 1;
            if n <= 9 {
                let reversed = first[n].reverse_bits() >> (16 - n);
                first[n] += 1;
                for slot in (usize::from(reversed)..512).step_by(1 << n) {
                    short[slot] = (u16::from(len) << 9) | symbol as u16;
                }
            }
        }
        Ok(Self {
            short,
            counts,
            sorted,
        })
    }

    pub(super) fn symbol(&self, reader: &mut Bits<'_>) -> Result<usize> {
        let bits = reader.peek()?;
        let short = usize::from(self.short[bits & 511]);
        if short != 0 {
            reader.bit += short >> 9;
            return Ok(short & 511);
        }
        let mut rank = 0;
        let mut start = 0;
        for len in 1..=15 {
            rank = 2 * rank + ((bits >> (len - 1)) & 1);
            if rank < self.counts[len] {
                reader.bit += len;
                return Ok(usize::from(self.sorted[start + rank]));
            }
            start += self.counts[len];
            rank -= self.counts[len];
        }
        Err(invalid())
    }
}
