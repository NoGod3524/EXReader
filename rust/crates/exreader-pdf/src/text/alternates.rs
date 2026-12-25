// SPDX-License-Identifier: MIT
//! Reverse non-chained OpenType substitutions. A partial coverage table
//! cannot prove uniqueness, so each lookup is validated before use.
use super::{Dict, Name, Object, Stream, UntypedIter};
use exreader_core::error::{Error, Result};
use skrifa::{
    FontRef, MetadataProvider,
    raw::{TableProvider, types::Tag},
    string::StringId,
};
use std::collections::{HashMap, HashSet};

pub(crate) fn face<'a>(data: &'a [u8], name: &str) -> Option<FontRef<'a>> {
    if !data.starts_with(b"ttcf") {
        return FontRef::new(data).ok();
    }
    let count = u32::from_be_bytes(data.get(8..12)?.try_into().ok()?);
    if count > 256 {
        return None;
    }
    let name = name
        .split_once('+')
        .filter(|(p, _)| p.len() == 6 && p.bytes().all(|v| v.is_ascii_uppercase()))
        .map_or(name, |(_, n)| n);
    (0..count)
        .filter_map(|i| FontRef::from_index(data, i).ok())
        .find(|f| {
            f.localized_strings(StringId::POSTSCRIPT_NAME)
                .english_or_first()
                .is_some_and(|s| s.to_string() == name)
        })
}

type Map = HashMap<u32, String>;
pub(crate) fn repair(parent: &Dict<'_>, child: &Dict<'_>, face: &FontRef<'_>) -> Result<Map> {
    repair_lazy(parent, child, || Some(face))
}

// Most CID fonts have no isolated surrogate. Resolve the program only
// when a mapping needs it, or when reporting a malformed CMap depends
// on the presence of a usable program.
pub(super) fn repair_lazy<'a>(
    parent: &Dict<'_>,
    child: &Dict<'_>,
    face: impl FnOnce() -> Option<&'a FontRef<'a>>,
) -> Result<Map> {
    if !parent
        .get::<Name<'_>>(b"Encoding")
        .is_some_and(|n| matches!(n.as_ref(), b"Identity-H" | b"Identity-V"))
        || child
            .get::<Object<'_>>(b"CIDToGIDMap")
            .is_some_and(|o| !matches!(o,Object::Name(n) if n.as_ref()==b"Identity"))
    {
        return Ok(Map::new());
    }
    let Some(cmap) = parent.get::<Stream<'_>>(b"ToUnicode") else {
        return Ok(Map::new());
    };
    let Ok(data) = cmap.decoded_data() else {
        return if face().is_some() {
            Err(Error::format("Corrupt PDF ToUnicode"))
        } else {
            Ok(Map::new())
        };
    };
    repair_entries(&data, face)
}

fn repair_entries<'a>(data: &[u8], face: impl FnOnce() -> Option<&'a FontRef<'a>>) -> Result<Map> {
    let mut result = Map::new();
    let mut entries = UntypedIter::new(data);
    let face = std::cell::LazyCell::new(face);
    let mut inferred = None;
    let malformed = || Error::format("Invalid surrogate in PDF ToUnicode mapping");
    while let Some(op) = entries.next() {
        if &**op.operator != b"endbfchar" {
            continue;
        }
        let mut args = op.operands();
        while let (Some(Object::String(k)), Some(Object::String(v))) = (args.next(), args.next()) {
            let ([a, b], [c, d]) = (k.as_bytes(), v.as_bytes()) else {
                continue;
            };
            let unit = u16::from_be_bytes([*c, *d]);
            if !(0xd800..=0xdfff).contains(&unit) {
                continue;
            }
            let gid = u32::from(u16::from_be_bytes([*a, *b]));
            let Some(font) = *face else { return Ok(result) };
            let map = inferred.get_or_insert_with(|| mappings(font, false));
            let value = map
                .as_ref()
                .and_then(|m| m.get(&gid))
                .ok_or_else(malformed)?;
            let mut buf = [0u16; 2];
            let sequence = value
                .chars()
                .next()
                .ok_or_else(malformed)?
                .encode_utf16(&mut buf);
            if sequence.len() != 2 || !sequence.contains(&unit) {
                return Err(malformed());
            }
            result.insert(gid, value.clone());
        }
    }
    Ok(result)
}
#[derive(Clone, Copy)]
struct Table<'a>(&'a [u8]);
impl Table<'_> {
    fn word(self, at: usize) -> Option<usize> {
        Some(usize::from(u16::from_be_bytes(
            self.0.get(at..at + 2)?.try_into().ok()?,
        )))
    }
    fn sub(self, at: usize) -> Option<Self> {
        Some(Self(self.0.get(self.word(at)?..)?))
    }
    fn coverage(self, count: usize, limit: usize) -> Option<Vec<u32>> {
        let format = self.word(0)?;
        let mut ids = Vec::new();
        for i in 0..self.word(2)? {
            let (start, end) = match format {
                1 => {
                    let id = self.word(4 + i * 2)?;
                    (id, id)
                }
                2 if self.word(8 + i * 6)? == ids.len() => {
                    (self.word(4 + i * 6)?, self.word(6 + i * 6)?)
                }
                _ => return None,
            };
            if start > end
                || end >= limit
                || start <= ids.last().copied().unwrap_or(0) as usize
                || ids.len() + end - start + 1 > count
            {
                return None;
            }
            ids.extend(start as u32..=end as u32);
        }
        (ids.len() == count).then_some(ids)
    }
    fn lookup(self, tag: &[u8]) -> Option<(usize, Self)> {
        if self.word(0)? != 1 {
            return None;
        }
        let features = self.sub(6)?;
        let lookups = self.sub(8)?;
        let mut record = None;
        for i in 0..features.word(0)? {
            let at = 2 + i * 6;
            if features.0.get(at..at + 4)? == tag && record.replace(features.sub(at + 4)?).is_some()
            {
                return None;
            }
        }
        let item = record?;
        let i = item.word(4)?;
        if item.word(2)? != 1 || i >= lookups.word(0)? {
            return None;
        }
        let lookup = lookups.sub(2 + i * 2)?;
        if lookup.word(4)? != 1 {
            return None;
        }
        let sub = lookup.sub(6)?;
        let kind = lookup.word(0)?;
        if kind != 7 {
            return Some((kind, sub));
        }
        if sub.word(0)? != 1 {
            return None;
        }
        let offset = u32::from_be_bytes(sub.0.get(4..8)?.try_into().ok()?) as usize;
        Some((sub.word(2)?, Self(sub.0.get(offset..)?)))
    }
    fn expand(self, base: &Map, kind: usize, limit: usize) -> Option<Map> {
        let mut extra = Map::new();
        if self.word(0)? != 1 {
            return None;
        }
        let count = self.word(4)?;
        if !(1..=8192).contains(&count) {
            return None;
        }
        let ids = self.sub(2)?.coverage(count, limit)?;
        let mut seen = HashSet::new();
        for (i, id) in ids.into_iter().enumerate() {
            let set = self.sub(6 + 2 * i)?;
            let n = set.word(0)?;
            if !(1..=16).contains(&n) {
                return None;
            }
            for k in 0..n {
                let at = 2 + 2 * k;
                let (glyph, repeat) = if kind == 3 {
                    (set.word(at)?, false)
                } else {
                    let lig = set.sub(at)?;
                    if lig.word(2)? != 2 || lig.word(4)? != id as usize {
                        continue;
                    }
                    (lig.word(0)?, true)
                };
                if glyph == 0
                    || glyph >= limit
                    || base.contains_key(&(glyph as u32))
                    || !seen.insert(glyph)
                {
                    return None;
                }
                if let Some(value) = base.get(&id) {
                    if repeat && !value.chars().all(|v| v.is_ascii_alphabetic()) {
                        continue;
                    }
                    extra.insert(
                        glyph as u32,
                        if repeat {
                            value.repeat(2)
                        } else {
                            value.clone()
                        },
                    );
                }
            }
        }
        Some(extra)
    }
    fn math(self, base: &Map, limit: usize) -> Option<Map> {
        if self.word(0)? != 1 {
            return None;
        }
        let variants = self.sub(8)?;
        let mut extra = Map::new();
        for axis in 0..2 {
            let size = variants.word(6 + 2 * axis)?;
            if size == 0 {
                continue;
            }
            if size > 8192 {
                return None;
            }
            let ids = variants.sub(2 + 2 * axis)?.coverage(size, limit)?;
            let offset = if axis == 0 { 0 } else { variants.word(6)? };
            for (i, id) in ids.into_iter().enumerate() {
                let table = variants.sub(10 + 2 * (offset + i))?;
                let count = table.word(2)?;
                if count > 256 {
                    return None;
                }
                for j in 0..count {
                    let gid = table.word(4 + j * 4)?;
                    table.word(6 + j * 4)?;
                    if gid == 0 || gid >= limit {
                        return None;
                    }
                    if let Some(text) = base.get(&id)
                        && gid != id as usize
                        && (base.contains_key(&(gid as u32))
                            || extra.insert(gid as u32, text.clone()).is_some())
                    {
                        return None;
                    }
                }
            }
        }
        Some(extra)
    }
}
pub(super) fn mappings(face: &FontRef<'_>, host: bool) -> Option<Map> {
    let mut values = Map::new();
    let mut ambiguous = HashSet::new();
    for (index, (cp, gid)) in face.charmap().mappings().enumerate() {
        if index >= 65536 {
            return None;
        }
        let id = gid.to_u32();
        if id == 0
            || cp < 32
            || (0xd800..0xf900).contains(&cp)
            || cp >= 0x000f_0000
            || (!host && cp < 65536)
        {
            continue;
        }
        if values.insert(id, char::from_u32(cp)?.to_string()).is_some() {
            ambiguous.insert(id);
        }
    }
    for id in ambiguous {
        values.remove(&id);
    }
    let limit = usize::from(face.maxp().ok()?.num_glyphs());
    let table = |tag| {
        face.table_data(Tag::new(tag))
            .map(|data| Table(data.as_bytes()))
            .filter(|t| t.0.len() <= 1024 * 1024)
    };
    if let Some(gsub) = table(b"GSUB") {
        for (tag, expected) in [(b"ssty", 3), (b"liga", 4)] {
            if !host && expected == 4 {
                continue;
            }
            if let Some((kind, sub)) = gsub.lookup(tag)
                && kind == expected
                && let Some(extra) = sub.expand(&values, kind, limit)
            {
                values.extend(extra);
            }
        }
    }
    if host
        && let Some(math) = table(b"MATH")
        && let Some(extra) = math.math(&values, limit)
    {
        values.extend(extra);
    }
    Some(values)
}

#[cfg(test)]
mod tests {
    use super::repair_entries;
    use std::cell::Cell;
    #[test]
    fn only_an_isolated_surrogate_needs_the_program() {
        for (input, expected) in [
            ("1 beginbfchar <0001> <3042> endbfchar", false),
            ("1 beginbfchar <0001> <D835DC00> endbfchar", false),
            ("1 beginbfchar <0001> <d835> endbfchar", true),
            ("1 beginbfchar <0001> <DC00> endbfchar", true),
            ("1 beginbfchar <01> <D835> endbfchar", false),
        ] {
            let requested = Cell::new(false);
            let result = repair_entries(input.as_bytes(), || {
                requested.set(true);
                None
            })
            .unwrap();
            assert_eq!(requested.get(), expected);
            assert!(result.is_empty());
        }
    }
}
