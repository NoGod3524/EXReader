// SPDX-License-Identifier: MIT
//! Read bounded OpenType color bitmap strikes. Offsets in each strike are
//! validated together before an image is selected or passed to a codec.
use super::*;
use exreader_core::error::Status;

fn invalid() -> Error {
    Error::new(Status::Font, "Invalid bitmap font strike")
}
fn word(bytes: &[u8], i: usize) -> Result<usize> {
    read_be_u16(bytes, i).map(usize::from).ok_or_else(invalid)
}
fn long(bytes: &[u8], i: usize) -> Result<usize> {
    read_be_u32(bytes, i)
        .map(|v| v as usize)
        .ok_or_else(invalid)
}
fn range(bytes: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    bytes
        .get(at..at.checked_add(len).ok_or_else(invalid)?)
        .ok_or_else(invalid)
}
fn decode(bytes: &[u8], tag: &[u8]) -> Result<Bitmap> {
    if !matches!(tag, b"png " | b"jpg ")
        || (tag == b"png " && !bytes.starts_with(b"\x89PNG\r\n\x1a\n"))
        || (tag == b"jpg " && !bytes.starts_with(b"\xff\xd8"))
    {
        return Err(Error::format("Unsupported bitmap glyph payload"));
    }
    if tag == b"png " && (long(bytes, 16)? > 8192 || long(bytes, 20)? > 8192) {
        return Err(Error::limit("Bitmap glyph dimension limit exceeded"));
    }
    crate::graphics::decode_image(bytes)
}
fn preferred(ppem: usize, prev: usize, size: f32) -> bool {
    prev == 0
        || if (ppem as f32) >= size {
            (prev as f32) < size || ppem < prev
        } else {
            (prev as f32) < size && ppem > prev
        }
}

pub(super) fn sbix(
    font: &SkrifaFontRef<'_>,
    bytes: &[u8],
    glyph: usize,
    pixels: f32,
    control: Option<&Control<'_>>,
) -> Result<Option<GlyphImage>> {
    let count = long(bytes, 4)?;
    if count > 256 {
        return Err(Error::limit("Too many sbix strikes"));
    }
    let flags = word(bytes, 2)?;
    if word(bytes, 0)? != 1 || !matches!(flags, 1 | 3) || count == 0 {
        return Err(invalid());
    }
    let n = usize::from(font.maxp().map_err(|_| invalid())?.num_glyphs());
    let mut best = 0;
    let mut record = None;
    for i in 0..count {
        check_cancelled(control)?;
        let start = long(bytes, 8 + i * 4)?;
        let end = if i + 1 < count {
            long(bytes, 12 + i * 4)?
        } else {
            bytes.len()
        };
        if start < 8 + 4 * count || end <= start {
            return Err(invalid());
        }
        let strike = bytes.get(start..end).ok_or_else(invalid)?;
        let ppem = word(strike, 0)?;
        if ppem == 0 {
            return Err(invalid());
        }
        let mut id = glyph;
        let mut seen = Vec::new();
        for depth in 0..=16 {
            check_cancelled(control)?;
            if depth == 16 {
                return Err(Error::limit("sbix duplicate depth exceeds 16"));
            }
            if id >= n || seen.contains(&id) {
                return Err(invalid());
            }
            seen.push(id);
            let a = long(strike, 4 + id * 4)?;
            let b = long(strike, 8 + id * 4)?;
            if a < 8 + n * 4 || a > b || b > strike.len() {
                return Err(invalid());
            }
            if a == b && depth == 0 {
                break;
            }
            let payload = &strike[a..b];
            let tag = range(payload, 4, 4)?;
            if tag == b"dupe" {
                if payload.len() != 10 {
                    return Err(invalid());
                }
                id = word(payload, 8)?;
                continue;
            }
            if preferred(ppem, best, pixels) {
                best = ppem;
                record = Some(payload);
            }
            break;
        }
    }
    let Some(data) = record else {
        return Ok(None);
    };
    let bitmap = decode(&data[8..], &data[4..8])?;
    let loc = LocationRef::default();
    let upem = f64::from(font.head().map_err(|_| invalid())?.units_per_em().max(1));
    let (origin_x_min, origin_y_min) = outline_min_origin(font, GlyphId::new(glyph as u32), loc)?;
    let scale = f64::from(pixels) / best as f64;
    let dx = f64::from((word(data, 0)? as u16).cast_signed());
    let dy = f64::from((word(data, 2)? as u16).cast_signed());
    let origin_left = origin_x_min * f64::from(pixels) / upem;
    let origin_bottom = origin_y_min * f64::from(pixels) / upem;
    let left = (origin_left + dx * scale) as f32;
    let top = (-origin_bottom - (dy + f64::from(bitmap.height)) * scale) as f32;
    if left.abs() > 1e7 || top.abs() > 1e7 {
        return Err(Error::limit("Scaled font bitmap origin exceeds limits"));
    }
    Ok(Some(GlyphImage {
        left,
        top,
        bitmap,
        scale: scale as f32,
        flags: if flags & 2 != 0 {
            GLYPH_IMAGE_OUTLINE_OVERLAY
        } else {
            0
        },
    }))
}

struct MinOriginPen {
    has_points: bool,
    min_x: f64,
    min_y: f64,
}

impl MinOriginPen {
    fn visit(&mut self, x: f32, y: f32) {
        let (x, y) = (f64::from(x), f64::from(y));
        if self.has_points {
            self.min_x = self.min_x.min(x);
            self.min_y = self.min_y.min(y);
        } else {
            self.has_points = true;
            self.min_x = x;
            self.min_y = y;
        }
    }
}

impl OutlinePen for MinOriginPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.visit(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.visit(x, y);
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.visit(cx0, cy0);
        self.visit(x, y);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.visit(cx0, cy0);
        self.visit(cx1, cy1);
        self.visit(x, y);
    }
    fn close(&mut self) {}
}

fn outline_min_origin(
    font: &SkrifaFontRef<'_>,
    gid: GlyphId,
    loc: LocationRef<'_>,
) -> Result<(f64, f64)> {
    let Some(outline) = font.outline_glyphs().get(gid) else {
        return Ok((0.0, 0.0));
    };
    let mut pen = MinOriginPen {
        has_points: false,
        min_x: 0.0,
        min_y: 0.0,
    };
    outline
        .draw(DrawSettings::unhinted(Size::unscaled(), loc), &mut pen)
        .map_err(|_| invalid())?;
    if pen.has_points {
        Ok((pen.min_x, pen.min_y))
    } else {
        Ok((0.0, 0.0))
    }
}

struct Record<'a> {
    metrics: &'a [u8],
    data: &'a [u8],
    ppem: usize,
}
impl Record<'_> {
    fn image(self, pixels: f32) -> Result<Option<GlyphImage>> {
        let len = long(self.data, 0)?;
        if len == 0 && self.metrics.iter().all(|&v| v == 0) {
            return Ok(None);
        }
        let bitmap = decode(range(self.data, 4, len)?, b"png ")?;
        if u32::from(self.metrics[0]) != bitmap.height || u32::from(self.metrics[1]) != bitmap.width
        {
            return Err(invalid());
        }
        // A fractional strike scale can round twice when the bearing is
        // multiplied in f32. Match sbix and round only the final geometry.
        let scale = f64::from(pixels) / self.ppem as f64;
        Ok(Some(GlyphImage {
            bitmap,
            left: (f64::from(self.metrics[2].cast_signed()) * scale) as f32,
            top: (-f64::from(self.metrics[3].cast_signed()) * scale) as f32,
            scale: scale as f32,
            flags: 0,
        }))
    }
}
fn subtable<'a>(
    table: &'a [u8],
    data: &'a [u8],
    first: usize,
    last: usize,
    glyph: usize,
    ppem: usize,
    control: Option<&Control<'_>>,
) -> Result<Option<Record<'a>>> {
    let format = word(table, 0)?;
    let encoding = word(table, 2)?;
    let base = long(table, 4)?;
    if base < 4 || base > data.len() {
        return Err(invalid());
    }
    if !matches!(format, 1..=5) || !matches!(encoding, 17..=19) {
        return Err(Error::format("Unsupported color bitmap format"));
    }
    let constant = matches!(format, 2 | 5);
    let size = if constant { long(table, 8)? } else { 0 };
    if (constant && size == 0) || (encoding == 19 && !constant) {
        return Err(invalid());
    }
    let n = match format {
        4 => long(table, 8)?,
        5 => long(table, 20)?,
        _ => last - first + 1,
    };
    if n == 0 || n > last - first + 1 {
        return Err(invalid());
    }
    let offset = |i: usize| match format {
        1 => long(table, 8 + i * 4),
        3 => word(table, 8 + i * 2),
        4 => word(table, 14 + i * 4),
        _ => Ok(i * size),
    };
    let mut previous = None;
    let mut found = None;
    let mut begin = offset(0)?;
    for i in 0..n {
        if i % 256 == 0 {
            check_cancelled(control)?;
        }
        let id = match format {
            4 => word(table, 12 + i * 4)?,
            5 => word(table, 24 + i * 2)?,
            _ => first + i,
        };
        let end = offset(i + 1)?;
        if !(first..=last).contains(&id)
            || previous.is_some_and(|v| v >= id)
            || end < begin
            || end > data.len() - base
        {
            return Err(invalid());
        }
        if glyph == id && begin < end {
            let bytes = &data[base + begin..base + end];
            let len = match encoding {
                17 => 5,
                18 => 8,
                _ => 0,
            };
            let metrics = if len == 0 {
                range(table, 12, 8)?
            } else {
                range(bytes, 0, len)?
            };
            // Validate every candidate's record framing, even if a later
            // strike is a closer match for the requested pixel size.
            let payload = &bytes[len..];
            range(payload, 4, long(payload, 0)?)?;
            found = Some(Record {
                metrics,
                data: payload,
                ppem,
            });
        }
        begin = end;
        previous = Some(id);
    }
    Ok(found)
}

pub(super) fn cbdt(
    index: &[u8],
    data: &[u8],
    glyph: usize,
    pixels: f32,
    control: Option<&Control<'_>>,
) -> Result<Option<GlyphImage>> {
    if long(index, 0)? != 0x0003_0000 || long(data, 0)? != 0x0003_0000 {
        return Err(invalid());
    }
    let count = long(index, 4)?;
    if count > 256 {
        return Err(Error::limit("Too many CBDT strikes"));
    }
    let mut best = None;
    for i in 0..count {
        check_cancelled(control)?;
        let strike = range(index, 8 + 48 * i, 48)?;
        let offset = long(strike, 0)?;
        if offset < 8 + 48 * count {
            return Err(invalid());
        }
        let entries = range(index, offset, long(strike, 4)?)?;
        let n = long(strike, 8)?;
        let ppem = usize::from(strike[45]);
        if strike[44] != strike[45] || ppem == 0 || strike[46] != 32 || strike[47] & 1 == 0 {
            return Err(Error::format("Unsupported color bitmap strike"));
        }
        let lower = word(strike, 40)?;
        let upper = word(strike, 42)?;
        if n == 0 || 8 * n > entries.len() || n > 65536 || lower > upper {
            return Err(invalid());
        }
        let mut min = lower;
        for j in 0..n {
            check_cancelled(control)?;
            let first = word(entries, j * 8)?;
            let last = word(entries, j * 8 + 2)?;
            let sub = long(entries, j * 8 + 4)?;
            if sub < 8 * n || first < min || last > upper || last < first {
                return Err(invalid());
            }
            let table = entries.get(sub..).ok_or_else(invalid)?;
            if let Some(record) = subtable(table, data, first, last, glyph, ppem, control)?
                && best
                    .as_ref()
                    .is_none_or(|r: &Record<'_>| preferred(ppem, r.ppem, pixels))
            {
                best = Some(record);
            }
            min = last + 1;
        }
    }
    let Some(record) = best else {
        return Ok(None);
    };
    let result = record.image(pixels)?;
    if let Some(im) = &result {
        for _ in 0..im.bitmap.height {
            check_cancelled(control)?;
        }
    }
    Ok(result)
}
