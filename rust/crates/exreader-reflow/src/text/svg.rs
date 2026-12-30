// SPDX-License-Identifier: MIT
//! A face's SVG directory is validated on its first coverage query. The
//! document bytes remain in the original font and are parsed only at paint.

use super::{FontFace, SkrifaFontRef, Tag, read_be_u16, read_be_u32};
use exreader_core::error::{Control, Error, Result, Status, check_cancelled};
use skrifa::raw::TableProvider as _;

const MAX_TABLE: usize = 8 * 1024 * 1024;
const MAX_RECORDS: usize = 4096;
pub(crate) const MAX_DOCUMENT: usize = 4 * 1024 * 1024;

fn bad() -> Error {
    Error::new(Status::Font, "Invalid SVG table directory")
}

/// Only offsets into the immutable table are needed for binary searches.
pub(super) struct Directory {
    list: usize,
    count: usize,
}

impl Directory {
    fn read(data: &[u8], glyphs: u16, control: Option<&Control<'_>>) -> Result<Self> {
        if data.len() > MAX_TABLE {
            return Err(Error::limit("SVG table exceeds 8 MiB"));
        }
        if data.len() < 12 || read_be_u16(data, 0) != Some(0) || read_be_u32(data, 6) != Some(0) {
            return Err(bad());
        }
        let list = read_be_u32(data, 2).ok_or_else(bad)? as usize;
        let count = usize::from(read_be_u16(data, list).ok_or_else(bad)?);
        if count == 0 {
            return Err(bad());
        }
        if count > MAX_RECORDS {
            return Err(Error::limit("SVG document list exceeds 4096 records"));
        }
        let directory = Self { list, count };
        let mut previous = None;
        for (i, record) in directory.records(data)?.iter().enumerate() {
            if i % 64 == 0 {
                check_cancelled(control)?;
            }
            let lo = u16::from_be_bytes([record[0], record[1]]);
            let hi = u16::from_be_bytes([record[2], record[3]]);
            if hi < lo || hi >= glyphs || previous.is_some_and(|prev| prev >= lo) {
                return Err(bad());
            }
            previous = Some(hi);
            if directory.document(data, record)?.len() > MAX_DOCUMENT {
                return Err(bad());
            }
        }
        Ok(directory)
    }

    fn records<'a>(&self, data: &'a [u8]) -> Result<&'a [[u8; 12]]> {
        let list = data.get(self.list..).ok_or_else(bad)?;
        let records = list.get(2..2 + self.count * 12).ok_or_else(bad)?;
        Ok(records.as_chunks::<12>().0)
    }

    fn document<'a>(&self, data: &'a [u8], record: &[u8; 12]) -> Result<&'a [u8]> {
        let offset = read_be_u32(record, 4).ok_or_else(bad)? as usize;
        let len = read_be_u32(record, 8).ok_or_else(bad)? as usize;
        let start = self.list.checked_add(offset).ok_or_else(bad)?;
        let end = start.checked_add(len).ok_or_else(bad)?;
        data.get(start..end).ok_or_else(bad)
    }

    fn lookup<'a>(&self, data: &'a [u8], glyph: u32) -> Result<Option<&'a [u8]>> {
        let records = self.records(data)?;
        let i = records.partition_point(|r| u32::from(u16::from_be_bytes([r[2], r[3]])) < glyph);
        let Some(record) = records.get(i) else {
            return Ok(None);
        };
        if glyph < u32::from(u16::from_be_bytes([record[0], record[1]])) {
            return Ok(None);
        }
        self.document(data, record).map(Some)
    }
}

impl FontFace {
    pub(super) fn svg_document<'a>(
        &self,
        font: &SkrifaFontRef<'a>,
        glyph: u32,
        control: Option<&Control<'_>>,
    ) -> Result<Option<&'a [u8]>> {
        let Some(raw) = font.table_data(Tag::new(b"SVG ")) else {
            return Ok(None);
        };
        let data = raw.as_bytes();
        if data.is_empty() {
            return Ok(None);
        }
        let directory = if let Some(directory) = self.svg.get() {
            directory
        } else {
            // A cancellation callback can re-enter the font. Do all parsing
            // outside the lock, and publish only a fully checked directory.
            let glyphs = font.maxp().map_err(|_| bad())?.num_glyphs();
            let checked = Directory::read(data, glyphs, control)?;
            self.svg.get_or_init(|| checked)
        };
        directory.lookup(data, glyph)
    }
}
