// SPDX-License-Identifier: MIT
//! Structural checks for OpenType variation data. The shaper tolerates a
//! missing delta or conditional substitution, but the SDK reports malformed
//! references as a font error. Validation runs once per immutable face.
use super::{SkrifaFontRef, Tag, read_be_u16, read_be_u32};

#[derive(Clone, Copy)]
struct Bytes<'a>(&'a [u8]);
impl Bytes<'_> {
    fn word(self, p: usize) -> Option<usize> {
        Some(read_be_u16(self.0, p)? as usize)
    }
    fn long(self, p: usize) -> Option<usize> {
        Some(read_be_u32(self.0, p)? as usize)
    }
    fn tail(self, p: usize) -> Option<Self> {
        self.0.get(p..).map(Self)
    }
    fn at(self, p: usize) -> Option<Self> {
        self.tail(self.word(p)?)
    }
    fn far(self, p: usize) -> Option<Self> {
        self.tail(self.long(p)?)
    }
}
fn store(gdef: Bytes<'_>, axes: usize, budget: &mut usize) -> Option<Vec<usize>> {
    if gdef.long(0)? < 0x10003 || gdef.long(14)? == 0 {
        return Some(vec![]);
    }
    let s = gdef.far(14)?;
    if s.word(0)? != 1 {
        return None;
    }
    let r = s.far(2)?;
    let regions = r.word(2)?;
    if r.word(0)? != axes {
        return None;
    }
    r.tail(4 + axes * regions * 6)?;
    let mut rows = Vec::new();
    for i in 0..s.word(6)? {
        let d = s.far(8 + 4 * i)?;
        let n = d.word(0)?;
        let format = d.word(2)?;
        let wide = format & 0x7fff;
        let count = d.word(4)?;
        if wide > count {
            return None;
        }
        *budget = budget.checked_sub(count + 1)?;
        for j in 0..count {
            if d.word(6 + 2 * j)? >= regions {
                return None;
            }
        }
        let stride = (count + wide) * if format >= 0x8000 { 2 } else { 1 };
        d.tail((6 + 2 * count).checked_add(n.checked_mul(stride)?)?)?;
        rows.push(n);
    }
    Some(rows)
}
fn conditionals(t: Bytes<'_>, axes: usize, budget: &mut usize) -> Option<()> {
    if t.long(0)? != 0x10001 || t.long(10)? == 0 {
        return Some(());
    }
    let features = t.at(6)?.word(0)?;
    let lookups = t.at(8)?.word(0)?;
    let variations = t.far(10)?;
    if variations.long(0)? != 0x10000 {
        return None;
    }
    let count = variations.long(4)?;
    *budget = budget.checked_sub(count)?;
    for i in 0..count {
        let offset = 8 + 8 * i;
        if variations.long(offset)? != 0 {
            let set = variations.far(offset)?;
            let record_count = set.word(0)?;
            *budget = budget.checked_sub(record_count)?;
            for j in 0..record_count {
                let c = set.far(2 + 4 * j)?;
                if c.word(0)? == 1
                    && (c.word(2)? >= axes
                        || read_be_u16(c.0, 4)?.cast_signed() > read_be_u16(c.0, 6)?.cast_signed())
                {
                    return None;
                }
            }
        }
        if variations.long(offset + 4)? != 0 {
            let sub = variations.far(offset + 4)?;
            let record_count = sub.word(4)?;
            *budget = budget.checked_sub(record_count)?;
            for j in 0..record_count {
                if sub.word(6 + 6 * j)? >= features {
                    return None;
                }
                let f = sub.far(8 + 6 * j)?;
                let m = f.word(2)?;
                *budget = budget.checked_sub(m)?;
                for k in 0..m {
                    if f.word(4 + 2 * k)? >= lookups {
                        return None;
                    }
                }
            }
        }
    }
    Some(())
}
fn single_positions(t: Bytes<'_>, rows: &[usize], budget: &mut usize) -> Option<()> {
    let list = t.at(8)?;
    for i in 0..list.word(0)? {
        let lookup = list.at(2 + 2 * i)?;
        if !matches!(lookup.word(0)?, 1 | 9) {
            continue;
        }
        let entries = lookup.word(4)?;
        *budget = budget.checked_sub(entries)?;
        for j in 0..entries {
            let mut sub = lookup.at(6 + 2 * j)?;
            if lookup.word(0)? == 9 {
                if sub.word(2)? != 1 {
                    continue;
                }
                sub = sub.far(4)?;
            }
            let mask = sub.word(4)?;
            if mask & 0xf0 == 0 {
                continue;
            }
            let (mut pos, n) = match sub.word(0)? {
                1 => (6, 1),
                2 => (8, sub.word(6)?),
                _ => return None,
            };
            *budget = budget.checked_sub(n)?;
            for _ in 0..n {
                pos += 2 * (mask & 15).count_ones() as usize;
                for _ in 0..(mask & 0xf0).count_ones() {
                    if sub.word(pos)? != 0 {
                        let dev = sub.at(pos)?;
                        if dev.word(4)? == 0x8000 {
                            let outer = dev.word(0)?;
                            let inner = dev.word(2)?;
                            if (outer, inner) != (65535, 65535) && inner >= *rows.get(outer)? {
                                return None;
                            }
                        }
                    }
                    pos += 2;
                }
            }
        }
    }
    Some(())
}
pub(super) fn validate(font: &SkrifaFontRef<'_>, axes: usize) -> Option<()> {
    let mut budget = 1_048_576;
    let data = |tag: &[u8; 4]| font.table_data(Tag::new(tag)).map(|v| Bytes(v.as_bytes()));
    let rows = if let Some(g) = data(b"GDEF") {
        store(g, axes, &mut budget)?
    } else {
        vec![]
    };
    if let Some(g) = data(b"GSUB") {
        conditionals(g, axes, &mut budget)?;
    }
    if let Some(g) = data(b"GPOS") {
        conditionals(g, axes, &mut budget)?;
        single_positions(g, &rows, &mut budget)?;
    }
    Some(())
}
