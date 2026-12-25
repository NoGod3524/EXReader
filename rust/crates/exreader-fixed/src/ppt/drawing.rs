// SPDX-License-Identifier: MIT

//! `OfficeArt` record, text and table parser for legacy `.ppt` files.

use exreader_core::bitmap::Bitmap;
use exreader_core::error::{Control, Error, Result, Status, check_cancelled};
use exreader_reflow::graphics::decode_image_page;

use crate::paint::{FillSpec, Geometry, ShapePaint};
use crate::ppt::cfb::Streams;
use crate::ppt::{PptInfo, read_u16, read_u32};
use crate::text::{
    BulletSize, Diagnostics, ParagraphStyle, TextBodySpec, TextParagraphSpec, TextRunSpec,
    TextStyle,
};

const MAX_TABLE: usize = 200;

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    read_u16(data, at)
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    read_u32(data, at)
}

fn u32_chk(data: &[u8], at: usize) -> u32 {
    u32_at(data, at).unwrap_or(0)
}

fn i32_val(data: &[u8], at: usize) -> f64 {
    f64::from(u32_chk(data, at).cast_signed())
}

fn i16_val(data: &[u8], at: usize) -> f64 {
    f64::from(u16_at(data, at).unwrap_or(0).cast_signed())
}

#[derive(Clone, Copy)]
struct ArtRecord {
    payload: usize,
    end: usize,
    kind: u16,
    ver: u16,
    instance: u16,
    header: usize,
}

fn art_next(data: &[u8], at: &mut usize, end: usize) -> Option<ArtRecord> {
    if *at == end {
        return None;
    }
    if end - *at < 8 {
        *at = end;
        return None;
    }
    let packed = u16_at(data, *at)?;
    let kind = u16_at(data, *at + 2)?;
    let length = u32_at(data, *at + 4)? as usize;
    if length > end - *at - 8 {
        *at = end;
        return None;
    }
    let payload = *at + 8;
    let record = ArtRecord {
        payload,
        end: payload + length,
        kind,
        ver: packed & 15,
        instance: packed >> 4,
        header: *at,
    };
    *at = payload + length;
    Some(record)
}

fn u32_art(data: &[u8], at: &mut usize, end: usize) -> Option<u32> {
    if *at > end || end - *at < 4 {
        return None;
    }
    let value = u32_at(data, *at)?;
    *at += 4;
    Some(value)
}

fn u16_art(data: &[u8], at: &mut usize, end: usize) -> Option<u16> {
    if *at > end || end - *at < 2 {
        return None;
    }
    let value = u16_at(data, *at)?;
    *at += 2;
    Some(value)
}

#[derive(Clone, Default)]
struct TextStyleC {
    size: f64,
    line: f64,
    before: f64,
    after: f64,
    margin: f64,
    indent: f64,
    family: String,
    ea: String,
    color: u32,
    bullet: u32,
    flags: u32,
    align: u8,
    line_pct: bool,
    before_pct: bool,
    after_pct: bool,
    bullet_family: Option<String>,
    bullet_color: u32,
    bullet_size: f64,
}

#[derive(Clone)]
struct TextProps {
    style: TextStyleC,
    cf_mask: u32,
    color: u32,
    font: u16,
    ea: u16,
    bullet_flags: u16,
    bullet_font: u16,
    bullet_size: u16,
    bullet_color: u32,
}

impl Default for TextProps {
    fn default() -> Self {
        Self {
            style: TextStyleC {
                size: 18.0,
                line: 1.0,
                bullet: 0x2022,
                line_pct: true,
                ..TextStyleC::default()
            },
            cf_mask: 0,
            color: 0xfe00_0000,
            font: 0,
            ea: 0xffff,
            bullet_flags: 0,
            bullet_font: 0,
            bullet_size: 100,
            bullet_color: 0xfe00_0000,
        }
    }
}

impl TextProps {
    fn env_default() -> Self {
        Self::default()
    }
}

#[derive(Clone)]
struct ArtShape {
    kind: u16,
    flags: u32,
    fill_type: u32,
    fill_flags: u32,
    line_flags: u32,
    rotation: u32,
    fill: u32,
    back: u32,
    line: u32,
    pib: u32,
    fill_blip: u32,
    stops: [u32; 2],
    width: f64,
    anchor: [f64; 4],
    children: [f64; 4],
    has_anchor: bool,
    has_children: bool,
    has_fsp: bool,
    valid: bool,
    has_fill_blip: bool,
    has_fill: bool,
    has_back: bool,
    has_stops: bool,
    bad_stops: bool,
    textbox: Option<ArtRecord>,
    inset: [f64; 4],
    wrap: bool,
    anchor_text: u8,
    placeholder: bool,
    table: bool,
    table_rows: u16,
    table_bad: bool,
    table_heights: Option<ArtRecord>,
}

impl Default for ArtShape {
    fn default() -> Self {
        Self {
            kind: 0,
            flags: 0,
            fill_type: 0,
            fill_flags: 0,
            line_flags: 0,
            rotation: 0,
            fill: 0x00ff_ffff,
            back: 0,
            line: 0,
            pib: 0,
            fill_blip: 0,
            stops: [0; 2],
            width: 0.0,
            anchor: [0.0; 4],
            children: [0.0; 4],
            has_anchor: false,
            has_children: false,
            has_fsp: false,
            valid: true,
            has_fill_blip: false,
            has_fill: false,
            has_back: false,
            has_stops: false,
            bad_stops: false,
            textbox: None,
            inset: [3.6, 7.2, 3.6, 7.2],
            wrap: true,
            anchor_text: 0,
            placeholder: false,
            table: false,
            table_rows: 0,
            table_bad: false,
            table_heights: None,
        }
    }
}

#[derive(Clone, Copy)]
struct Transform {
    sx: f64,
    sy: f64,
    tx: f64,
    ty: f64,
}

#[derive(Clone)]
struct Blip {
    encoded: Option<Vec<u8>>,
    state: u8,
    image: Option<usize>,
}

#[derive(Clone)]
struct SlideContext {
    colors: [u32; 8],
    color_mask: u8,
    master_text: [[TextProps; 5]; 9],
}

pub(crate) struct ShapeSpec {
    pub paint: ShapePaint,
    pub text: Option<TextBodySpec>,
}

pub(crate) struct PptDrawing {
    pub width: f64,
    pub height: f64,
    pub slides: Vec<Vec<ShapeSpec>>,
    pub images: Vec<Bitmap>,
    pub diagnostics: Diagnostics,
}

struct Parser<'a> {
    document: &'a [u8],
    pictures: &'a [u8],
    diagnostics: Diagnostics,
    images: Vec<Bitmap>,
    image_bytes: usize,
    blips: Vec<Blip>,
    fonts: Vec<String>,
    environment: [[TextProps; 5]; 9],
    outline_begin: usize,
    outline_end: usize,
    in_table: bool,
    control: Option<&'a Control<'a>>,
}

impl Parser<'_> {
    fn merge_flags(previous: u32, value: u32) -> u32 {
        let used = value >> 16;
        (previous & !used) | (value & used) | (value & 0xffff_0000)
    }

    fn read_properties(&mut self, record: ArtRecord, shape: &mut ArtShape) -> bool {
        let data = self.document;
        let count = record.instance as usize;
        if count > (record.end - record.payload) / 6 {
            return false;
        }
        let mut at = record.payload;
        let mut complex = at + 6 * count;
        for _ in 0..count {
            let op = u16_at(data, at).unwrap_or(0);
            let pid = op & 0x3fff;
            let value = u32_chk(data, at + 2);
            at += 6;
            if op & 0x8000 != 0 {
                let length = value as usize;
                if complex + length > record.end {
                    if pid != 0x03a0 {
                        return false;
                    }
                    shape.table_bad = true;
                }
                let available = record.end.saturating_sub(complex);
                let length = length.min(available);
                if pid == 0x03a0 {
                    let p = data.get(complex..complex + length).unwrap_or(&[]);
                    shape.table_heights = Some(ArtRecord {
                        payload: complex,
                        end: complex + length,
                        kind: 0,
                        ver: 0,
                        instance: 0,
                        header: complex,
                    });
                    shape.table_rows = if length >= 2 {
                        u16_at(p, 0).unwrap_or(0)
                    } else {
                        0
                    };
                    if length < 6
                        || u16_at(p, 2).unwrap_or(0) < shape.table_rows
                        || u16_at(p, 4) != Some(4)
                        || length != 6 + 4 * usize::from(shape.table_rows)
                    {
                        shape.table_bad = true;
                    }
                } else if pid == 0x0197 {
                    let p = data.get(complex..complex + length).unwrap_or(&[]);
                    let stops = if length >= 6 {
                        u16_at(p, 0).unwrap_or(0)
                    } else {
                        0
                    };
                    shape.has_stops = false;
                    shape.bad_stops = true;
                    let mut low = u32::MAX;
                    let mut high = 0u32;
                    let mut j = 0usize;
                    if stops >= 2
                        && u16_at(p, 2).unwrap_or(0) >= stops
                        && u16_at(p, 4) == Some(8)
                        && usize::from(stops) <= (length - 6) / 8
                        && length == 6 + 8 * usize::from(stops)
                    {
                        while j < usize::from(stops) {
                            let color = u32_chk(p, 6 + 8 * j);
                            let pos = u32_chk(p, 10 + 8 * j);
                            if pos > 65_536 {
                                break;
                            }
                            if pos < low {
                                low = pos;
                                shape.stops[0] = color;
                            }
                            if pos >= high {
                                high = pos;
                                shape.stops[1] = color;
                            }
                            j += 1;
                        }
                        if j == usize::from(stops) && low < high {
                            shape.has_stops = true;
                            shape.bad_stops = false;
                        }
                    }
                }
                complex += length;
                continue;
            }
            match pid {
                0x0004 => shape.rotation = value,
                0x0081..=0x0084 => {
                    if value > 0x0132_f540 {
                        return false;
                    }
                    let index = match pid {
                        0x0081 => 3,
                        0x0082 => 0,
                        0x0083 => 1,
                        _ => 2,
                    };
                    shape.inset[index] = f64::from(value) / 12700.0;
                }
                0x0085 => shape.wrap = value != 2,
                0x0087 => {
                    shape.anchor_text = if value == 1 || value == 4 {
                        1
                    } else if value == 2 || value == 5 {
                        2
                    } else {
                        0
                    };
                }
                0x0104 => shape.pib = value,
                0x0186 => {
                    shape.fill_blip = value;
                    shape.has_fill_blip = true;
                }
                0x0180 => shape.fill_type = value,
                0x0181 => {
                    shape.fill = value;
                    shape.has_fill = true;
                }
                0x0183 => {
                    shape.back = value;
                    shape.has_back = true;
                }
                0x01bf => shape.fill_flags = Self::merge_flags(shape.fill_flags, value),
                0x01c0 => shape.line = value,
                0x01cb => {
                    if value > 0x0132_f540 {
                        return false;
                    }
                    shape.width = f64::from(value) / 12700.0;
                }
                0x01ff => shape.line_flags = Self::merge_flags(shape.line_flags, value),
                0x039f => shape.table = value & 1 != 0,
                _ => {}
            }
        }
        complex == record.end
    }

    #[allow(clippy::unnecessary_wraps)]
    fn read_shape(&mut self, container: ArtRecord) -> Result<ArtShape> {
        let mut shape = ArtShape {
            valid: true,
            fill: 0x00ff_ffff,
            width: 0.75,
            ..ArtShape::default()
        };
        let data = self.document;
        let mut at = container.payload;
        while at < container.end {
            if self.diagnostics.malformed > usize::MAX / 2 {
                break;
            }
            let Some(record) = art_next(data, &mut at, container.end) else {
                shape.valid = false;
                break;
            };
            let length = record.end - record.payload;
            let payload = data.get(record.payload..record.end).unwrap_or(&[]);
            match record.kind {
                0xf00a => {
                    if length != 8 {
                        self.diagnostics.malformed += 1;
                        shape.valid = false;
                        return Ok(shape);
                    }
                    shape.kind = record.instance;
                    shape.flags = u32_chk(payload, 4);
                    shape.has_fsp = true;
                }
                0xf009 => {
                    if length != 16 {
                        self.diagnostics.malformed += 1;
                        shape.valid = false;
                        return Ok(shape);
                    }
                    for i in 0..4 {
                        shape.children[i] = i32_val(payload, 4 * i);
                    }
                    shape.has_children = true;
                }
                0xf00f | 0xf010 => {
                    if length != 16 && !(record.kind == 0xf010 && length == 8) {
                        self.diagnostics.malformed += 1;
                        shape.valid = false;
                        return Ok(shape);
                    }
                    let mut v = [0.0; 4];
                    for (i, slot) in v.iter_mut().enumerate() {
                        *slot = if length == 8 {
                            i16_val(payload, 2 * i)
                        } else {
                            i32_val(payload, 4 * i)
                        };
                    }
                    if record.kind == 0xf010 {
                        shape.anchor[1] = v[0];
                        shape.anchor[0] = v[1];
                        shape.anchor[2] = v[2];
                        shape.anchor[3] = v[3];
                    } else {
                        shape.anchor = v;
                    }
                    shape.has_anchor = true;
                }
                0xf00d => shape.textbox = Some(record),
                0xf011 => {
                    let mut entry = record.payload;
                    while let Some(client) = art_next(data, &mut entry, record.end) {
                        if client.kind == 0x0bc3 {
                            shape.placeholder = true;
                        }
                    }
                }
                0xf00b | 0xf121 | 0xf122 if !self.read_properties(record, &mut shape) => {
                    if shape.table {
                        shape.table_bad = true;
                    } else {
                        self.diagnostics.malformed += 1;
                        shape.valid = false;
                        return Ok(shape);
                    }
                }
                _ => {}
            }
        }
        Ok(shape)
    }

    fn read_blips(&mut self, store: ArtRecord) {
        let data = self.document;
        let mut at = store.payload;
        while let Some(record) = art_next(data, &mut at, store.end) {
            if record.kind != 0xf007 {
                self.diagnostics.malformed += 1;
                continue;
            }
            if self.blips.len() >= 65535 {
                self.diagnostics.malformed += 1;
                continue;
            }
            let mut blip = Blip {
                encoded: None,
                state: 2,
                image: None,
            };
            let length = record.end - record.payload;
            if length < 36 {
                self.diagnostics.malformed += 1;
                self.blips.push(blip);
                continue;
            }
            let bytes = data.get(record.payload..record.end).unwrap_or(&[]);
            let mut offset = 36 + usize::from(bytes[33]);
            let mut source: &[u8] = data;
            let mut end = record.end;
            if offset > length {
                self.diagnostics.malformed += 1;
                self.blips.push(blip);
                continue;
            }
            if offset == length {
                offset = u32_chk(bytes, 28) as usize;
                source = self.pictures;
                end = source.len();
                if offset > end {
                    self.blips.push(blip);
                    continue;
                }
            }
            if end - offset < 8 || u32_chk(source, offset + 4) as usize > end - offset - 8 {
                self.diagnostics.malformed += 1;
                self.blips.push(blip);
                continue;
            }
            let packed = u16_at(source, offset).unwrap_or(0);
            let kind = u16_at(source, offset + 2).unwrap_or(0);
            let instance = packed >> 4;
            let skip = match kind {
                0xf01d | 0xf02a => {
                    if !matches!(instance, 0x46a | 0x46b | 0x6e2 | 0x6e3) {
                        self.blips.push(blip);
                        continue;
                    }
                    if instance == 0x46b || instance == 0x6e3 {
                        33
                    } else {
                        17
                    }
                }
                0xf01e | 0xf02b => {
                    if !matches!(instance, 0x6e0 | 0x6e1) {
                        self.blips.push(blip);
                        continue;
                    }
                    if instance == 0x6e1 { 33 } else { 17 }
                }
                _ => {
                    blip.state = 3;
                    self.blips.push(blip);
                    continue;
                }
            };
            let size = u32_chk(source, offset + 4) as usize;
            if size < skip || offset + 8 + size > end {
                self.blips.push(blip);
                continue;
            }
            blip.encoded = Some(source[offset + 8 + skip..offset + 8 + size].to_vec());
            blip.state = 0;
            self.blips.push(blip);
        }
    }

    fn read_resources(&mut self, start: usize, end: usize, depth: usize) {
        if depth > 16 {
            self.diagnostics.depth += 1;
            return;
        }
        let data = self.document;
        let mut at = start;
        while let Some(record) = art_next(data, &mut at, end) {
            if record.kind == 0xf001 && record.ver == 15 {
                self.read_blips(record);
            } else if record.ver == 15 && matches!(record.kind, 0x040b | 0xf000) {
                self.read_resources(record.payload, record.end, depth + 1);
            }
        }
    }

    fn read_scheme(&mut self, container: ArtRecord, ctx: &mut SlideContext) {
        let data = self.document;
        let mut at = container.payload;
        while let Some(record) = art_next(data, &mut at, container.end) {
            if record.kind == 0x07f0 && record.instance == 1 {
                if record.end - record.payload != 32 {
                    self.diagnostics.malformed += 1;
                    continue;
                }
                for i in 0..8 {
                    ctx.colors[i] = u32_chk(data, record.payload + 4 * i);
                }
                ctx.color_mask = 255;
            }
        }
    }

    fn read_text_resources(&mut self, start: usize, end: usize, depth: usize) {
        if depth > 16 {
            self.diagnostics.depth += 1;
            return;
        }
        let data = self.document;
        let mut at = start;
        while let Some(record) = art_next(data, &mut at, end) {
            if record.kind == 0x0fb7 {
                let mut name = String::new();
                if record.end - record.payload == 68 {
                    for i in 0..32 {
                        let cp = u16_at(data, record.payload + 2 * i).unwrap_or(0);
                        if cp == 0 {
                            break;
                        }
                        let scalar = if (0xd800..=0xdfff).contains(&cp) {
                            self.diagnostics.text_unicode += 1;
                            0xfffd
                        } else {
                            u32::from(cp)
                        };
                        if let Some(ch) = char::from_u32(scalar) {
                            name.push(ch);
                        }
                    }
                } else {
                    self.diagnostics.text_malformed += 1;
                }
                if self.fonts.len() == 1024 {
                    break;
                }
                if name.is_empty() {
                    "sans-serif".clone_into(&mut name);
                }
                self.fonts.push(name);
            } else if record.kind == 0x0fa3 {
                self.read_text_master(record, None);
            } else if record.ver == 15 && matches!(record.kind, 0x03f2 | 0x07d5) {
                self.read_text_resources(record.payload, record.end, depth + 1);
            }
        }
    }

    fn read_text_master(&mut self, record: ArtRecord, styles: Option<&mut [[TextProps; 5]; 9]>) {
        let data = self.document;
        let kind = record.instance as usize;
        let mut at = record.payload;
        let Some(count) = u16_art(data, &mut at, record.end) else {
            self.diagnostics.text_malformed += 1;
            return;
        };
        if kind >= 9 || count > 5 {
            self.diagnostics.text_malformed += 1;
            return;
        }
        let target_env = styles.is_none();
        let mut styles = styles;
        for i in 0..count {
            let mut level = i as usize;
            if kind >= 5 {
                let Some(value) = u16_art(data, &mut at, record.end) else {
                    self.diagnostics.text_malformed += 1;
                    return;
                };
                level = usize::from(value);
            }
            if level >= 5 {
                self.diagnostics.text_malformed += 1;
                return;
            }
            let mut props = if target_env {
                self.environment[kind][level].clone()
            } else {
                styles.as_deref().map_or_else(
                    || self.environment[kind][level].clone(),
                    |s| s[kind][level].clone(),
                )
            };
            if !self.text_pf(&mut at, record.end, &mut props)
                || !self.text_cf(&mut at, record.end, &mut props)
            {
                self.diagnostics.text_malformed += 1;
                return;
            }
            if target_env {
                self.environment[kind][level] = props;
            } else if let Some(styles) = styles.as_deref_mut() {
                styles[kind][level] = props;
            }
        }
    }

    fn text_pf(&mut self, at: &mut usize, end: usize, p: &mut TextProps) -> bool {
        let data = self.document;
        let Some(mask) = u32_art(data, at, end) else {
            return false;
        };
        if mask & 15 != 0 {
            let Some(flags) = u16_art(data, at, end) else {
                return false;
            };
            p.bullet_flags = (p.bullet_flags & !(mask as u16 & 15)) | (flags & mask as u16 & 15);
        }
        if mask & 0x80 != 0 {
            let Some(mut n) = u16_art(data, at, end) else {
                return false;
            };
            if (0xd800..=0xdfff).contains(&n) {
                n = 0xfffd;
                self.diagnostics.text_unicode += 1;
            }
            p.style.bullet = u32::from(n);
        }
        if mask & 0x10 != 0 {
            let Some(n) = u16_art(data, at, end) else {
                return false;
            };
            p.bullet_font = n;
        }
        if mask & 0x40 != 0 {
            let Some(n) = u16_art(data, at, end) else {
                return false;
            };
            p.bullet_size = n;
        }
        if mask & 0x20 != 0 {
            let Some(color) = u32_art(data, at, end) else {
                return false;
            };
            p.bullet_color = color;
        }
        if mask & 0x800 != 0 {
            let Some(n) = u16_art(data, at, end) else {
                return false;
            };
            p.style.align = match n {
                1 => 1,
                2 => 2,
                3 => 3,
                _ => 0,
            };
        }
        for i in 0..3 {
            if mask & (0x1000 << i) != 0 {
                let Some(n) = u16_art(data, at, end) else {
                    return false;
                };
                let signed = f64::from(n.cast_signed());
                let (value, pct) = if signed >= 0.0 {
                    (signed / 100.0, true)
                } else {
                    (-signed / 8.0, false)
                };
                match i {
                    0 => {
                        p.style.line = value;
                        p.style.line_pct = pct;
                    }
                    1 => {
                        p.style.before = value;
                        p.style.before_pct = pct;
                    }
                    _ => {
                        p.style.after = value;
                        p.style.after_pct = pct;
                    }
                }
            }
        }
        if mask & 0x100 != 0 {
            let Some(n) = u16_art(data, at, end) else {
                return false;
            };
            p.style.margin = f64::from(n.cast_signed()) / 8.0;
        }
        if mask & 0x400 != 0 {
            let Some(n) = u16_art(data, at, end) else {
                return false;
            };
            p.style.indent = f64::from(n.cast_signed()) / 8.0;
        }
        if mask & 0x8000 != 0 && u16_art(data, at, end).is_none() {
            return false;
        }
        if mask & 0x10_0000 != 0 {
            let Some(n) = u16_art(data, at, end) else {
                return false;
            };
            if usize::from(n) > (end - *at) / 4 {
                return false;
            }
            *at += 4 * usize::from(n);
        }
        if mask & 0x1_0000 != 0 && u16_art(data, at, end).is_none() {
            return false;
        }
        if mask & 0xe_0000 != 0 && u16_art(data, at, end).is_none() {
            return false;
        }
        if mask & 0x20_0000 != 0 && u16_art(data, at, end).is_none() {
            return false;
        }
        true
    }

    fn text_cf(&mut self, at: &mut usize, end: usize, p: &mut TextProps) -> bool {
        let data = self.document;
        let Some(mask) = u32_art(data, at, end) else {
            return false;
        };
        p.cf_mask = mask;
        if mask & 0x3eb7 != 0 {
            let Some(n) = u16_art(data, at, end) else {
                return false;
            };
            p.style.flags = (p.style.flags & !(mask & 7)) | (u32::from(n) & mask & 7);
        }
        if mask & 0x1_0000 != 0 {
            let Some(n) = u16_art(data, at, end) else {
                return false;
            };
            p.font = n;
        }
        if mask & 0x20_0000 != 0 {
            let Some(n) = u16_art(data, at, end) else {
                return false;
            };
            p.ea = n;
        }
        if mask & 0x40_0000 != 0 {
            let Some(n) = u16_art(data, at, end) else {
                return false;
            };
            if mask & 0x1_0000 == 0 {
                p.font = n;
            }
        }
        if mask & 0x80_0000 != 0 && u16_art(data, at, end).is_none() {
            return false;
        }
        if mask & 0x2_0000 != 0 {
            let Some(n) = u16_art(data, at, end) else {
                return false;
            };
            p.style.size = if n > 0 && n <= 4000 {
                f64::from(n)
            } else {
                18.0
            };
        }
        if mask & 0x4_0000 != 0 {
            let Some(color) = u32_art(data, at, end) else {
                return false;
            };
            p.color = color;
        }
        if mask & 0x8_0000 != 0 && u16_art(data, at, end).is_none() {
            return false;
        }
        true
    }

    fn cf_overlay(target: &mut TextProps, value: &TextProps) {
        let mask = value.cf_mask;
        target.style.flags = (target.style.flags & !(mask & 7)) | (value.style.flags & mask & 7);
        if mask & 0x41_0000 != 0 {
            target.font = value.font;
        }
        if mask & 0x20_0000 != 0 {
            target.ea = value.ea;
        }
        if mask & 0x2_0000 != 0 {
            target.style.size = value.style.size;
        }
        if mask & 0x4_0000 != 0 {
            target.color = value.color;
        }
    }

    fn text_color(&mut self, ctx: &SlideContext, value: u32) -> u32 {
        let index = value >> 24;
        let color = if index == 0xfe {
            value & 0x00ff_ffff
        } else if index < 8 && (ctx.color_mask & (1 << index)) != 0 {
            ctx.colors[index as usize]
        } else {
            self.diagnostics.text_color_index += 1;
            0
        };
        ((color & 255) << 24) | ((color & 0xff00) << 8) | (((color >> 16) & 255) << 8) | 255
    }

    fn text_family(&mut self, index: u16) -> String {
        if let Some(name) = self.fonts.get(usize::from(index)) {
            name.clone()
        } else {
            self.diagnostics.text_font_index += 1;
            "sans-serif".to_owned()
        }
    }

    fn resolve_text_style(
        &mut self,
        ctx: &SlideContext,
        props: &TextProps,
    ) -> (TextStyle, TextStyleC) {
        let mut style = props.style.clone();
        let family = self.text_family(props.font);
        style.family.clone_from(&family);
        let ea = if props.ea == 0xffff {
            family.clone()
        } else {
            self.text_family(props.ea)
        };
        style.ea.clone_from(&ea);
        style.color = self.text_color(ctx, props.color);
        if props.bullet_flags & 1 == 0 {
            style.bullet = 0;
        } else {
            if props.bullet_flags & 2 != 0 {
                style.bullet_family = Some(self.text_family(props.bullet_font));
            }
            if props.bullet_flags & 4 != 0 {
                style.bullet_color = self.text_color(ctx, props.bullet_color);
            }
            if props.bullet_flags & 8 != 0 {
                let raw = props.bullet_size;
                style.bullet_size = if raw <= 32767 {
                    -f64::from(raw) / 100.0
                } else {
                    -f64::from(raw.cast_signed())
                };
            }
        }
        style.indent -= style.margin;
        (
            TextStyle {
                language: 0,
                size: style.size,
                color: style.color,
                flags: style.flags,
                latin: style.family.clone(),
                ea: style.ea.clone(),
                cs: style.ea.clone(),
                tracking: 0.0,
            },
            style,
        )
    }

    fn resolve_paragraph(
        &mut self,
        ctx: &SlideContext,
        props: &TextProps,
    ) -> (TextStyle, ParagraphStyle) {
        let (text_style, style) = self.resolve_text_style(ctx, props);
        let bullet = if style.bullet != 0 {
            char::from_u32(style.bullet).map(|ch| ch.to_string())
        } else {
            None
        };
        let bullet_size = if props.bullet_flags & 8 != 0 && style.bullet_size != 0.0 {
            if style.bullet_size < 0.0 {
                Some(BulletSize::Ratio(-style.bullet_size))
            } else {
                Some(BulletSize::Points(style.bullet_size))
            }
        } else {
            None
        };
        let bullet_color = (props.bullet_flags & 4 != 0).then_some(style.bullet_color);
        let paragraph = ParagraphStyle {
            align: style.align,
            margin: style.margin,
            indent: style.indent,
            line: style.line,
            line_pct: style.line_pct,
            before: style.before,
            before_pct: style.before_pct,
            after: style.after,
            after_pct: style.after_pct,
            bullet,
            bullet_color,
            bullet_family: style.bullet_family,
            bullet_size,
        };
        (text_style, paragraph)
    }

    fn read_text_ruler(&mut self, record: ArtRecord, levels: &mut [TextProps; 5]) {
        let data = self.document;
        let mut at = record.payload;
        let mut bad = false;
        let mask = u32_art(data, &mut at, record.end);
        let Some(mask) = mask else {
            self.diagnostics.text_malformed += 1;
            return;
        };
        let mut ok = true;
        if mask & 2 != 0 && u16_art(data, &mut at, record.end).is_none() {
            ok = false;
        }
        if ok && mask & 1 != 0 && u16_art(data, &mut at, record.end).is_none() {
            ok = false;
        }
        if ok && mask & 4 != 0 {
            if let Some(n) = u16_art(data, &mut at, record.end) {
                if usize::from(n) > (record.end - at) / 4 {
                    ok = false;
                } else {
                    at += 4 * usize::from(n);
                }
            } else {
                ok = false;
            }
        }
        if ok {
            for (i, level) in levels.iter_mut().enumerate() {
                if mask & (8 << i) != 0 {
                    let Some(n) = u16_art(data, &mut at, record.end) else {
                        ok = false;
                        break;
                    };
                    level.style.margin = f64::from(n.cast_signed()) / 8.0;
                }
                if mask & (256 << i) != 0 {
                    let Some(n) = u16_art(data, &mut at, record.end) else {
                        ok = false;
                        break;
                    };
                    level.style.indent = f64::from(n.cast_signed()) / 8.0;
                }
            }
        }
        if !ok {
            bad = true;
        }
        if bad {
            self.diagnostics.text_malformed += 1;
        }
    }

    fn read_text(&mut self, ctx: &SlideContext, shape: &ArtShape) -> Result<Option<TextBodySpec>> {
        let Some(textbox) = shape.textbox else {
            return Ok(None);
        };
        let data = self.document;
        let mut begin = textbox.payload;
        let mut end = textbox.end;
        let mut at = begin;
        while let Some(atom) = art_next(data, &mut at, end) {
            if atom.kind == 0x0f9e && atom.end - atom.payload >= 4 {
                let reference = u32_chk(data, atom.payload) as usize;
                let mut cursor = self.outline_begin;
                let mut n = 0usize;
                let mut found_begin = 0usize;
                let mut found_end = 0usize;
                while let Some(a) = art_next(data, &mut cursor, self.outline_end) {
                    if a.kind == 0x0f9f {
                        if n == reference {
                            found_begin = a.header;
                            found_end = self.outline_end;
                        } else if found_begin != 0 {
                            found_end = a.header;
                            break;
                        }
                        n += 1;
                    }
                }
                if found_begin != 0 {
                    begin = found_begin;
                    end = found_end;
                } else {
                    self.diagnostics.text_index += 1;
                }
                break;
            }
        }
        let mut chars: Option<ArtRecord> = None;
        let mut bytes: Option<ArtRecord> = None;
        let mut style_atom: Option<ArtRecord> = None;
        let mut ruler: Option<ArtRecord> = None;
        let mut levels_atom: Option<ArtRecord> = None;
        let mut kind = 4usize;
        let mut at = begin;
        while let Some(atom) = art_next(data, &mut at, end) {
            match atom.kind {
                0x0f9f if atom.end - atom.payload >= 4 => {
                    kind = u32_chk(data, atom.payload) as usize;
                }
                0x0fa0 => chars = Some(atom),
                0x0fa8 => bytes = Some(atom),
                0x0fa1 => style_atom = Some(atom),
                0x0fa2 => levels_atom = Some(atom),
                0x0fa6 => ruler = Some(atom),
                _ => {}
            }
        }
        if chars.is_none() && bytes.is_none() {
            return Ok(None);
        }
        if kind > 8 {
            kind = 4;
            self.diagnostics.text_malformed += 1;
        }
        let source_kind = if shape.placeholder {
            ctx.master_text[kind].clone()
        } else {
            self.environment[kind].clone()
        };
        let mut levels = source_kind;
        if let Some(ruler) = ruler {
            self.read_text_ruler(ruler, &mut levels);
        }
        let atom = chars.or(bytes).expect("checked");
        let mut units = atom.end - atom.payload;
        let is_chars = chars.is_some();
        if is_chars {
            if !units.is_multiple_of(2) {
                self.diagnostics.text_unicode += 1;
            }
            units /= 2;
        } else {
            let payload = data.get(atom.payload..atom.end).unwrap_or(&[]);
            if payload.iter().any(|byte| *byte >= 128) {
                self.diagnostics.text_bytes_fallback += 1;
            }
        }
        if units > (64 * 1024 * 1024) / 8 {
            return Err(Error::limit("PPT textbox exceeds text budget"));
        }
        let mut map = vec![0usize; units + 2];
        let mut value = String::new();
        let mut i = 0usize;
        while i < units {
            if i.is_multiple_of(1024) {
                check_cancelled(self.control)?;
            }
            let mut cp = if is_chars {
                u32::from(u16_at(data, atom.payload + 2 * i).unwrap_or(0))
            } else {
                u32::from(data.get(atom.payload + i).copied().unwrap_or(0))
            };
            map[i] = value.len();
            if (0xd800..=0xdbff).contains(&cp) {
                let low = if i + 1 < units && is_chars {
                    u32::from(u16_at(data, atom.payload + 2 * (i + 1)).unwrap_or(0))
                } else {
                    0
                };
                if (0xdc00..=0xdfff).contains(&low) {
                    i += 1;
                    map[i] = value.len();
                    cp = 0x10000 + ((cp - 0xd800) << 10) + low - 0xdc00;
                } else {
                    cp = 0xfffd;
                    self.diagnostics.text_unicode += 1;
                }
            } else if (0xdc00..=0xdfff).contains(&cp) {
                cp = 0xfffd;
                self.diagnostics.text_unicode += 1;
            }
            if cp == 0 {
                cp = 0xfffd;
                self.diagnostics.text_unicode += 1;
            }
            if let Some(ch) = char::from_u32(cp) {
                value.push(ch);
            }
            i += 1;
        }
        map[units] = value.len();
        map[units + 1] = value.len();

        let mut pf_spans: Vec<(usize, usize, TextProps)> = Vec::new();
        let mut cf_spans: Vec<(usize, usize, TextProps)> = Vec::new();
        let mut bad = false;
        let mut total = 0usize;
        if let Some(style) = style_atom {
            let mut at = style.payload;
            while at < style.end && total < units + 1 {
                check_cancelled(self.control)?;
                let Some(count) = u32_art(data, &mut at, style.end) else {
                    bad = true;
                    break;
                };
                let Some(level) = u16_art(data, &mut at, style.end) else {
                    bad = true;
                    break;
                };
                if count == 0 {
                    bad = true;
                    break;
                }
                let level = if level > 4 {
                    self.diagnostics.text_malformed += 1;
                    4
                } else {
                    level as usize
                };
                let mut props = levels[level].clone();
                if !self.text_pf(&mut at, style.end, &mut props) {
                    bad = true;
                    break;
                }
                let start = total;
                total = if count as usize > units + 1 - start {
                    self.diagnostics.text_runs += 1;
                    units + 2
                } else {
                    start + count as usize
                };
                pf_spans.push((start, total.min(units + 1), props));
            }
            if total < units + 1 {
                self.diagnostics.text_runs += 1;
                bad = true;
            }
            total = 0;
            let mut at2 = at;
            while !bad && at2 < style.end && total < units + 1 {
                check_cancelled(self.control)?;
                let Some(count) = u32_art(data, &mut at2, style.end) else {
                    bad = true;
                    break;
                };
                if count == 0 {
                    bad = true;
                    break;
                }
                let mut props = TextProps {
                    style: TextStyleC {
                        size: 18.0,
                        line: 1.0,
                        line_pct: true,
                        ..TextStyleC::default()
                    },
                    ..TextProps::default()
                };
                if !self.text_cf(&mut at2, style.end, &mut props) {
                    bad = true;
                    break;
                }
                let start = total;
                total = if count as usize > units + 1 - start {
                    self.diagnostics.text_runs += 1;
                    units + 2
                } else {
                    start + count as usize
                };
                cf_spans.push((start, total.min(units + 1), props));
            }
            if at2 != style.end || total != units + 1 {
                self.diagnostics.text_runs += 1;
            }
            if bad {
                self.diagnostics.text_malformed += 1;
                self.diagnostics.text_runs += 1;
                pf_spans.clear();
                cf_spans.clear();
            }
        }

        let mut paragraphs = Vec::new();
        let mut start = 0usize;
        let mut pf_index = 0usize;
        let mut cf_index = 0usize;
        let mut level_cursor = levels_atom.map_or(0, |a| a.payload);
        let levels_end = levels_atom.map_or(0, |a| a.end);
        let mut level_pos = 0usize;
        let mut run_level = 0usize;
        let mut level_valid = false;
        let mut level_done = false;
        let mut paragraphs_count = 0usize;
        for pos in 0..=units {
            let is_end = pos == units
                || (if is_chars {
                    u32::from(u16_at(data, atom.payload + 2 * pos).unwrap_or(0))
                } else {
                    u32::from(data.get(atom.payload + pos).copied().unwrap_or(0))
                }) == 13;
            if !is_end {
                continue;
            }
            check_cancelled(self.control)?;
            let mut props = levels[0].clone();
            while pf_index + 1 < pf_spans.len() && start >= pf_spans[pf_index].1 {
                pf_index += 1;
            }
            if !pf_spans.is_empty() {
                props = pf_spans[pf_index].2.clone();
            } else if levels_atom.is_some() {
                while start >= level_pos && !level_done {
                    let Some(count) = u32_art(data, &mut level_cursor, levels_end) else {
                        level_done = true;
                        level_valid = false;
                        break;
                    };
                    let Some(level) = u16_art(data, &mut level_cursor, levels_end) else {
                        level_done = true;
                        level_valid = false;
                        break;
                    };
                    let count = (count as usize).min(units + 1 - level_pos);
                    level_pos += count;
                    run_level = usize::from(level);
                    level_valid = true;
                }
                if level_valid && start < level_pos {
                    props = levels[run_level.min(4)].clone();
                }
            }
            let mut paragraph = props.clone();
            while cf_index + 1 < cf_spans.len() && start >= cf_spans[cf_index].1 {
                cf_index += 1;
            }
            if !cf_spans.is_empty() {
                Self::cf_overlay(&mut paragraph, &cf_spans[cf_index].2);
            }
            if paragraphs_count >= 65_536 {
                return Err(Error::limit("PPT textbox exceeds 65536 paragraphs"));
            }
            paragraphs_count += 1;
            let (base_style, paragraph_style) = self.resolve_paragraph(ctx, &paragraph);
            let mut runs = Vec::new();
            let mut a = start;
            let end_byte = map[pos];
            let mut k = cf_index;
            while a < pos {
                while k + 1 < cf_spans.len() && a >= cf_spans[k].1 {
                    k += 1;
                }
                let mut b = pos;
                let mut run_props = props.clone();
                if !cf_spans.is_empty() {
                    Self::cf_overlay(&mut run_props, &cf_spans[k].2);
                    if cf_spans[k].1 > a && cf_spans[k].1 < b {
                        b = cf_spans[k].1;
                    }
                }
                let (run_style, _) = self.resolve_text_style(ctx, &run_props);
                let slice = value.get(map[a]..map[b].min(value.len())).unwrap_or("");
                runs.push(TextRunSpec {
                    text: slice.to_owned(),
                    style: run_style,
                    is_break: false,
                });
                a = b;
            }
            let _ = end_byte;
            paragraphs.push(TextParagraphSpec {
                base: base_style,
                style: paragraph_style,
                runs,
            });
            start = pos + 1;
        }
        let _ = (kind, end);
        Ok(Some(TextBodySpec {
            paragraphs,
            insets: shape.inset,
            anchor: shape.anchor_text,
            wrap: shape.wrap,
            scale: 1.0,
            line_reduction: 0.0,
        }))
    }

    fn image_fill(&mut self, pib: u32, ctx: &SlideContext) -> Result<(FillSpec, bool)> {
        let mut fill = FillSpec::Solid(0xcccc_ccff);
        if pib == 0 || pib as usize > self.blips.len() {
            self.diagnostics.bad_pib += 1;
            return Ok((fill, false));
        }
        let index = pib as usize - 1;
        if self.blips[index].state == 3 {
            self.diagnostics.unknown_blip += 1;
            return Ok((fill, true));
        }
        if self.blips[index].state == 0 {
            let encoded = self.blips[index].encoded.clone().unwrap_or_default();
            self.blips[index].state = 2;
            match decode_image_page(&encoded, 0) {
                Ok(bitmap) => {
                    let bytes = bitmap.pixels.len();
                    if bytes <= (128 * 1024 * 1024usize).saturating_sub(self.image_bytes) {
                        self.image_bytes += bytes;
                        let image_index = self.images.len();
                        self.images.push(bitmap);
                        self.blips[index].state = 1;
                        self.blips[index].image = Some(image_index);
                    }
                }
                Err(err) if err.status == Status::Cancelled => return Err(err),
                Err(_) => {}
            }
        }
        if self.blips[index].state == 1 {
            fill = FillSpec::Image {
                image: self.blips[index].image.unwrap_or(0),
                tile: false,
            };
        } else {
            self.diagnostics.image_decode += 1;
        }
        let _ = ctx;
        Ok((fill, false))
    }

    fn color_ref(&mut self, ctx: &SlideContext, value: u32) -> Option<u32> {
        let mut value = value;
        if (value & 0xffff_ff00) == 0x0800_0000 {
            let index = value & 255;
            if index >= 8 || (ctx.color_mask & (1 << index)) == 0 {
                self.diagnostics.scheme += 1;
                return None;
            }
            value = ctx.colors[index as usize];
        }
        if (value & 0xff00_0000) == 0xff00_0000 || (value & 0xf900_0000) != 0 {
            return None;
        }
        Some(((value & 255) << 24) | ((value & 0xff00) << 8) | (((value >> 16) & 255) << 8) | 255)
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_shape(
        &mut self,
        shape: &ArtShape,
        transform: Transform,
        ctx: &SlideContext,
        out: &mut Vec<ShapeSpec>,
        width: f64,
        height: f64,
        clip_text: bool,
    ) -> Result<()> {
        if !shape.valid || (shape.flags & 8) != 0 {
            return Ok(());
        }
        let background = (shape.flags & 0x400) != 0;
        if !shape.has_anchor && !background {
            self.diagnostics.missing_anchor += 1;
            return Ok(());
        }
        let line = shape.kind == 20 || shape.kind == 32;
        let supported_kind = matches!(shape.kind, 1 | 3 | 5 | 75 | 202);
        if !shape.has_fsp
            || (!supported_kind && !line && shape.textbox.is_none())
            || shape.rotation != 0
        {
            self.diagnostics.unsupported += 1;
            return Ok(());
        }
        let mut fill = FillSpec::None;
        let mut stroke = None;
        let hidden_fill = (shape.fill_flags & 0x10_0000) != 0 && (shape.fill_flags & 0x10) == 0;
        let hidden_line = (shape.line_flags & 0x8_0000) != 0 && (shape.line_flags & 8) == 0;
        let mut unsupported_text_shape = false;
        if !line && (shape.kind == 75 || (shape.fill_type == 3 && !hidden_fill)) {
            let pib = if shape.kind == 75 || !shape.has_fill_blip {
                shape.pib
            } else {
                shape.fill_blip
            };
            let (value, skip) = self.image_fill(pib, ctx)?;
            if skip {
                return Ok(());
            }
            fill = value;
        } else if !line && !hidden_fill {
            if shape.fill_type == 0 {
                if let Some(color) = self.color_ref(ctx, shape.fill) {
                    fill = FillSpec::Solid(color);
                }
            } else if (4..=8).contains(&shape.fill_type) {
                let first = self.color_ref(
                    ctx,
                    if shape.has_stops {
                        shape.stops[0]
                    } else {
                        shape.fill
                    },
                );
                let first_color = first.unwrap_or(0xcccc_ccff);
                if first.is_none() {
                    fill = FillSpec::Solid(first_color);
                    self.diagnostics.gradient_missing += 1;
                } else {
                    let second = if !shape.bad_stops
                        && (shape.has_stops || (shape.has_fill && shape.has_back))
                    {
                        self.color_ref(
                            ctx,
                            if shape.has_stops {
                                shape.stops[1]
                            } else {
                                shape.back
                            },
                        )
                    } else {
                        None
                    };
                    if let Some(second) = second {
                        fill = FillSpec::Gradient {
                            stops: vec![(0.0, first_color), (1.0, second)],
                            angle: 0.0,
                        };
                        self.diagnostics.gradient_horizontal += 1;
                    } else {
                        fill = FillSpec::Solid(first_color);
                        self.diagnostics.gradient_missing += 1;
                    }
                }
            } else {
                self.diagnostics.unsupported += 1;
            }
        }
        if !hidden_line {
            if let Some(color) = self.color_ref(ctx, shape.line) {
                stroke = Some((color, shape.width));
            } else {
                self.diagnostics.unsupported += 1;
            }
        }
        if shape.textbox.is_some() && !supported_kind && !line {
            unsupported_text_shape = true;
        }
        if unsupported_text_shape {
            fill = FillSpec::None;
            stroke = None;
        }
        if fill == FillSpec::None && stroke.is_none() && shape.textbox.is_none() {
            return Ok(());
        }
        let mut bounds = [0.0f64; 4];
        for (i, bound) in bounds.iter_mut().enumerate() {
            *bound = if background {
                match i {
                    0 | 1 => 0.0,
                    2 => width,
                    _ => height,
                }
            } else {
                let scale = if i & 1 != 0 {
                    transform.sy
                } else {
                    transform.sx
                };
                let offset = if i & 1 != 0 {
                    transform.ty
                } else {
                    transform.tx
                };
                shape.anchor[i] * scale + offset
            };
            if !bound.is_finite() || bound.abs() > 1e7 {
                self.diagnostics.malformed += 1;
                return Ok(());
            }
        }
        if (line
            || shape.kind == 5
            || matches!(fill, FillSpec::Image { .. })
            || matches!(fill, FillSpec::Gradient { .. }))
            && shape.flags & 0x40 != 0
        {
            bounds.swap(0, 2);
        }
        if (line
            || shape.kind == 5
            || matches!(fill, FillSpec::Image { .. })
            || matches!(fill, FillSpec::Gradient { .. }))
            && shape.flags & 0x80 != 0
        {
            bounds.swap(1, 3);
        }
        let geometry = match shape.kind {
            3 => Geometry::Ellipse,
            5 => Geometry::Triangle,
            20 | 32 => Geometry::Line,
            _ => Geometry::Rect,
        };
        let w = (bounds[2] - bounds[0]).abs();
        let h = (bounds[3] - bounds[1]).abs();
        let sx = if w == 0.0 {
            1.0
        } else {
            (bounds[2] - bounds[0]) / w
        };
        let sy = if h == 0.0 {
            1.0
        } else {
            (bounds[3] - bounds[1]) / h
        };
        let mut paint = ShapePaint {
            geometry,
            width: w,
            height: h,
            matrix: [sx, 0.0, 0.0, sy, bounds[0], bounds[1]],
            fill,
            stroke,
            clip_text,
            ..ShapePaint::default()
        };
        let text = if shape.textbox.is_some() {
            self.read_text(ctx, shape)?
        } else {
            None
        };
        if text.is_some() {
            paint.text_matrix = Some([
                1.0,
                0.0,
                0.0,
                1.0,
                bounds[0].min(bounds[2]),
                bounds[1].min(bounds[3]),
            ]);
        }
        if background {
            out.insert(0, ShapeSpec { paint, text });
        } else {
            out.push(ShapeSpec { paint, text });
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn read_table(
        &mut self,
        at_start: usize,
        end: usize,
        group: &ArtShape,
        parent: Transform,
        transform: Transform,
        ctx: &SlideContext,
        out: &mut Vec<ShapeSpec>,
        width: f64,
        height: f64,
    ) -> Result<()> {
        let data = self.document;
        let mut bad = group.table_bad;
        if group.table_rows > MAX_TABLE as u16 {
            return Err(Error::limit("PPT table exceeds 200 rows"));
        }
        if let Some(heights) = group.table_heights {
            let available = (heights.end - heights.payload).saturating_sub(6) / 4;
            for i in 0..usize::from(group.table_rows).min(available) {
                if i32_val(data, heights.payload + 6 + 4 * i) <= 0.0 {
                    bad = true;
                }
            }
        }
        if bad {
            self.diagnostics.table_malformed += 1;
        }
        let mut xs: Vec<f64> = Vec::new();
        let mut ys: Vec<f64> = Vec::new();
        let mut ok = true;
        for i in 0..4 {
            let value = group.children[i];
            let edges = if i == 0 || i == 2 { &mut xs } else { &mut ys };
            if !add_edge(edges, value) {
                ok = false;
            }
        }
        let mut cells: Vec<(ArtShape, bool)> = Vec::new();
        let mut rectangles = 0usize;
        let mut at = at_start;
        if ok {
            while let Some(record) = art_next(data, &mut at, end) {
                if record.kind != 0xf004 || record.ver != 15 {
                    self.diagnostics.table_malformed += 1;
                    continue;
                }
                let s = self.read_shape(record)?;
                if !s.valid || (s.flags & 8) != 0 {
                    continue;
                }
                if !s.has_anchor || !s.has_fsp || !matches!(s.kind, 1 | 20 | 32) {
                    self.diagnostics.table_malformed += 1;
                    continue;
                }
                let mut skip = false;
                if s.kind == 1 {
                    if s.anchor[0] < group.children[0]
                        || s.anchor[1] < group.children[1]
                        || s.anchor[2] > group.children[2]
                        || s.anchor[3] > group.children[3]
                        || s.anchor[0] >= s.anchor[2]
                        || s.anchor[1] >= s.anchor[3]
                    {
                        skip = true;
                        self.diagnostics.malformed += 1;
                    } else {
                        rectangles += 1;
                        if rectangles > 40_000
                            || !add_edge(&mut xs, s.anchor[0])
                            || !add_edge(&mut xs, s.anchor[2])
                            || !add_edge(&mut ys, s.anchor[1])
                            || !add_edge(&mut ys, s.anchor[3])
                        {
                            return Err(Error::limit(
                                "PPT table exceeds 200x200 or cell storage budget",
                            ));
                        }
                    }
                }
                cells.push((s, skip));
            }
        }
        if !ok {
            return Err(Error::limit(
                "PPT table exceeds 200x200 or cell storage budget",
            ));
        }
        if rectangles == 0 || xs.len() < 2 || ys.len() < 2 {
            self.diagnostics.table_missing += 1;
            let mut frame = group.clone();
            frame.kind = 1;
            frame.flags &= !1;
            frame.has_fsp = true;
            frame.textbox = None;
            frame.line_flags = 0x8_0008;
            frame.fill_flags = 0x10_0000;
            return self.emit_shape(&frame, parent, ctx, out, width, height, self.in_table);
        }
        if group.table_heights.is_none() {
            self.diagnostics.table_missing += 1;
        }
        if ys.len() == 2
            && group.table_rows > 1
            && !bad
            && let Some(heights) = group.table_heights
        {
            let rows = usize::from(group.table_rows);
            let total: u64 = (0..rows)
                .map(|i| u64::from(u32_chk(data, heights.payload + 6 + 4 * i)))
                .sum();
            if total > 0 {
                let mut pos = ys[0];
                let extent = ys[1] - ys[0];
                for row in 0..rows.saturating_sub(1) {
                    let value = f64::from(u32_chk(data, heights.payload + 6 + 4 * row));
                    pos += extent * value / (total as f64);
                    if !add_edge(&mut ys, pos) {
                        return Err(Error::limit(
                            "PPT table exceeds 200x200 or cell storage budget",
                        ));
                    }
                }
            }
        }
        if ys.len() - 1 != usize::from(group.table_rows) {
            self.diagnostics.table_malformed += 1;
        }
        let nx = xs.len();
        let ny = ys.len();
        let mut owners = vec![0u32; (nx - 1) * (ny - 1)];
        let mut cell_grid: Vec<(usize, usize, usize, usize)> = vec![(0, 0, 0, 0); cells.len()];
        let previous = self.in_table;
        self.in_table = true;
        let mut table_cells = 0usize;
        for (i, (shape, skip)) in cells.iter().enumerate() {
            if *skip || shape.kind != 1 {
                continue;
            }
            let col = table_index(&xs, shape.anchor[0]);
            let row = table_index(&ys, shape.anchor[1]);
            let cols = table_index(&xs, shape.anchor[2]).saturating_sub(col);
            let rows = table_index(&ys, shape.anchor[3]).saturating_sub(row);
            let mut conflict = false;
            for r in row..row + rows {
                for c in col..col + cols {
                    if r < ny - 1 && c < nx - 1 && owners[r * (nx - 1) + c] != 0 {
                        conflict = true;
                    }
                }
            }
            if conflict {
                self.diagnostics.table_merge += 1;
                continue;
            }
            for r in row..row + rows {
                for c in col..col + cols {
                    if r < ny - 1 && c < nx - 1 {
                        owners[r * (nx - 1) + c] = i as u32 + 1;
                    }
                }
            }
            cell_grid[i] = (row, col, rows, cols);
            table_cells += 1;
        }
        if owners.contains(&0) {
            self.diagnostics.table_malformed += 1;
        }
        for (i, (shape, skip)) in cells.iter().enumerate() {
            if *skip || shape.kind != 1 {
                continue;
            }
            let _ = i;
            self.emit_shape(shape, transform, ctx, out, width, height, true)?;
        }
        let _ = table_cells;
        for (shape, skip) in &cells {
            if *skip || shape.kind == 1 {
                continue;
            }
            self.table_border(shape, transform, &xs, &ys, &owners, ctx, out, width, height)?;
        }
        self.in_table = previous;
        Ok(())
    }

    #[allow(clippy::too_many_arguments, clippy::float_cmp)]
    fn table_border(
        &mut self,
        line: &ArtShape,
        transform: Transform,
        xs: &[f64],
        ys: &[f64],
        owners: &[u32],
        ctx: &SlideContext,
        out: &mut Vec<ShapeSpec>,
        width: f64,
        height: f64,
    ) -> Result<()> {
        let (axis, edges, other_grid) = if line.anchor[0] == line.anchor[2] {
            (0usize, ys, xs)
        } else if line.anchor[1] == line.anchor[3] {
            (1usize, xs, ys)
        } else {
            return self.emit_shape(line, transform, ctx, out, width, height, true);
        };
        let edge = table_index(edges, line.anchor[axis]);
        if edge == 0 || edge >= edges.len() - 1 || edges[edge] != line.anchor[axis] {
            return self.emit_shape(line, transform, ctx, out, width, height, true);
        }
        let nx = xs.len();
        let n = other_grid.len();
        let low = line.anchor[1 - axis].min(line.anchor[3 - axis]);
        let high = line.anchor[1 - axis].max(line.anchor[3 - axis]);
        for i in 0..n - 1 {
            let a = if axis == 1 {
                (edge - 1) * (nx - 1) + i
            } else {
                i * (nx - 1) + edge - 1
            };
            let b = if axis == 1 {
                edge * (nx - 1) + i
            } else {
                a + 1
            };
            if a < owners.len() && b < owners.len() && owners[a] != 0 && owners[a] == owners[b] {
                continue;
            }
            let mut part = line.clone();
            let start = low.max(other_grid[i]);
            let stop = high.min(other_grid[i + 1]);
            if start >= stop {
                continue;
            }
            part.anchor[1 - axis] = start;
            part.anchor[3 - axis] = stop;
            self.emit_shape(&part, transform, ctx, out, width, height, true)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn art_walk(
        &mut self,
        start: usize,
        end: usize,
        depth: usize,
        in_group: bool,
        mut transform: Transform,
        ctx: &SlideContext,
        out: &mut Vec<ShapeSpec>,
        width: f64,
        height: f64,
    ) -> Result<()> {
        if depth > 16 {
            self.diagnostics.depth += 1;
            return Ok(());
        }
        let data = self.document;
        let mut at = start;
        let mut group_header = true;
        let mut patriarch = false;
        let mut shape_count = 0usize;
        while let Some(record) = art_next(data, &mut at, end) {
            check_cancelled(self.control)?;
            if record.kind == 0xf004 && record.ver == 15 {
                let shape = self.read_shape(record)?;
                if group_header && in_group && shape.has_fsp && (shape.flags & 5) == 5 && !patriarch
                {
                    patriarch = true;
                } else {
                    shape_count += 1;
                    if shape_count > 5000 {
                        return Err(Error::limit("PPT slide exceeds 5000 shapes"));
                    }
                }
                if group_header && in_group {
                    let parent = transform;
                    group_header = false;
                    if !shape.valid || (shape.flags & 8) != 0 {
                        return Ok(());
                    }
                    if !shape.has_fsp || (shape.flags & 1) == 0 {
                        self.diagnostics.malformed += 1;
                        return Ok(());
                    }
                    if shape.rotation != 0 {
                        self.diagnostics.unsupported += 1;
                        return Ok(());
                    }
                    if !shape.has_anchor && (shape.flags & 4) != 0 {
                        continue;
                    }
                    if !shape.has_anchor {
                        self.diagnostics.missing_anchor += 1;
                        return Ok(());
                    }
                    if !shape.has_children {
                        if shape.table {
                            if shape.table_rows > MAX_TABLE as u16 {
                                return Err(Error::limit("PPT table exceeds 200 rows"));
                            }
                            return self.emit_shape(
                                &shape,
                                transform,
                                ctx,
                                out,
                                width,
                                height,
                                self.in_table,
                            );
                        }
                        self.diagnostics.malformed += 1;
                        return Ok(());
                    }
                    let dx = shape.children[2] - shape.children[0];
                    let dy = shape.children[3] - shape.children[1];
                    let mut sx = if dx == 0.0 {
                        1.0
                    } else {
                        (shape.anchor[2] - shape.anchor[0]) / dx
                    };
                    let mut sy = if dy == 0.0 {
                        1.0
                    } else {
                        (shape.anchor[3] - shape.anchor[1]) / dy
                    };
                    if dx == 0.0 || dy == 0.0 {
                        self.diagnostics.zero_extent_ppt += 1;
                    }
                    if shape.flags & 0x40 != 0 {
                        sx = -sx;
                    }
                    if shape.flags & 0x80 != 0 {
                        sy = -sy;
                    }
                    let mut next = transform;
                    next.tx += transform.sx
                        * ((if shape.flags & 0x40 != 0 {
                            shape.anchor[2]
                        } else {
                            shape.anchor[0]
                        }) - shape.children[0] * sx);
                    next.ty += transform.sy
                        * ((if shape.flags & 0x80 != 0 {
                            shape.anchor[3]
                        } else {
                            shape.anchor[1]
                        }) - shape.children[1] * sy);
                    next.sx *= sx;
                    next.sy *= sy;
                    if shape.table {
                        return self
                            .read_table(at, end, &shape, parent, next, ctx, out, width, height);
                    }
                    transform = next;
                    continue;
                }
                group_header = false;
                self.emit_shape(&shape, transform, ctx, out, width, height, self.in_table)?;
            } else if record.ver == 15 && matches!(record.kind, 0xf002 | 0xf003) {
                self.art_walk(
                    record.payload,
                    record.end,
                    depth + 1,
                    record.kind == 0xf003,
                    transform,
                    ctx,
                    out,
                    width,
                    height,
                )?;
            } else if record.ver == 15 && (0xf000..=0xf121).contains(&record.kind) {
                self.art_walk(
                    record.payload,
                    record.end,
                    depth + 1,
                    false,
                    transform,
                    ctx,
                    out,
                    width,
                    height,
                )?;
            }
        }
        Ok(())
    }
}

fn table_index(edges: &[f64], value: f64) -> usize {
    let mut i = 0usize;
    while i + 1 < edges.len() && edges[i] < value {
        i += 1;
    }
    i
}

fn add_edge(edges: &mut Vec<f64>, value: f64) -> bool {
    if edges.contains(&value) {
        return true;
    }
    if edges.len() == MAX_TABLE + 1 {
        return false;
    }
    let pos = edges.partition_point(|edge| *edge < value);
    edges.insert(pos, value);
    true
}

fn read_slide_scheme(parser: &mut Parser<'_>, container: ArtRecord, ctx: &mut SlideContext) {
    parser.read_scheme(container, ctx);
}

fn master_refs(parser: &mut Parser<'_>, doc: ArtRecord, persist: &[usize]) -> Vec<(u32, usize)> {
    let data = parser.document;
    let mut refs = Vec::new();
    let mut at = doc.payload;
    while let Some(child) = art_next(data, &mut at, doc.end) {
        if child.kind == 0x0ff0 && child.instance == 1 {
            let mut entry = child.payload;
            while let Some(item) = art_next(data, &mut entry, child.end) {
                if item.kind != 0x03f3 || item.end - item.payload < 20 {
                    continue;
                }
                let id = u32_chk(data, item.payload);
                if id >= (1 << 20) || persist.get(id as usize).copied().unwrap_or(0) == 0 {
                    continue;
                }
                let master_id = u32_chk(data, item.payload + 12);
                let offset = persist[id as usize];
                if let Some(existing) = refs.iter_mut().find(|(mid, _)| *mid == master_id) {
                    existing.1 = offset;
                } else {
                    refs.push((master_id, offset));
                }
            }
        }
    }
    refs.sort_by_key(|(id, _)| *id);
    refs
}

fn text_master_read(parser: &mut Parser<'_>, master: ArtRecord, styles: &mut [[TextProps; 5]; 9]) {
    let data = parser.document;
    let mut at = master.payload;
    while let Some(child) = art_next(data, &mut at, master.end) {
        if child.kind == 0x0fa3 {
            // Direct master style atoms overlay the environment copy.
            let kind = child.instance as usize;
            let mut p = child.payload;
            let Some(count) = u16_art(data, &mut p, child.end) else {
                continue;
            };
            if kind >= 9 || count > 5 {
                continue;
            }
            for i in 0..count {
                let mut level = i as usize;
                if kind >= 5 {
                    let Some(value) = u16_art(data, &mut p, child.end) else {
                        break;
                    };
                    level = usize::from(value);
                }
                if level >= 5 {
                    break;
                }
                let mut props = styles[kind][level].clone();
                if !parser.text_pf(&mut p, child.end, &mut props)
                    || !parser.text_cf(&mut p, child.end, &mut props)
                {
                    parser.diagnostics.text_malformed += 1;
                    break;
                }
                styles[kind][level] = props;
            }
        }
    }
}

pub(crate) fn parse_drawing(
    streams: &Streams,
    info: &PptInfo,
    control: Option<&Control<'_>>,
) -> Result<PptDrawing> {
    let data = streams.document.as_slice();
    if info.pages == 0 {
        let mut diagnostics = Diagnostics::default();
        if info.mismatch {
            diagnostics.malformed += 0;
        }
        return Ok(PptDrawing {
            width: info.width,
            height: info.height,
            slides: Vec::new(),
            images: Vec::new(),
            diagnostics,
        });
    }
    let mut parser = Parser {
        document: data,
        pictures: &streams.pictures,
        diagnostics: Diagnostics::default(),
        images: Vec::new(),
        image_bytes: 0,
        blips: Vec::new(),
        fonts: Vec::new(),
        environment: std::array::from_fn(|_| std::array::from_fn(|_| TextProps::env_default())),
        outline_begin: 0,
        outline_end: 0,
        in_table: false,
        control,
    };
    let mut physical = vec![0usize; info.pages * 2];
    let mut refs = vec![0u32; info.pages];
    let mut outline = vec![0usize; info.pages * 2];
    let mut persist: Option<Vec<usize>> = None;
    let mut doc = ArtRecord {
        payload: 0,
        end: 0,
        kind: 0,
        ver: 0,
        instance: 0,
        header: 0,
    };
    let mut n = 0usize;
    let mut master = 0usize;
    let mut at = 0usize;
    while let Some(record) = art_next(data, &mut at, data.len()) {
        check_cancelled(control)?;
        match record.kind {
            0x03e8 => {
                doc = record;
                n = 0;
                master = 0;
                physical.fill(0);
            }
            0x03ee => {
                if n < info.pages {
                    physical[n] = record.header;
                    physical[info.pages + n] = master;
                    n += 1;
                }
            }
            0x03f8 => master = record.header,
            0x1772 | 0x1771 => {
                if persist.is_none() {
                    persist = Some(vec![0usize; 1 << 20]);
                }
                let map = persist.as_mut().expect("set");
                let mut entry = record.payload;
                while entry < record.end {
                    if record.end - entry < 4 {
                        parser.diagnostics.malformed += 1;
                        break;
                    }
                    let packed = u32_chk(data, entry);
                    entry += 4;
                    let start = (packed & 0xfffff) as usize;
                    let count = (packed >> 20) as usize;
                    if count == 0 || count > (record.end - entry) / 4 || count > (1 << 20) - start {
                        parser.diagnostics.malformed += 1;
                        break;
                    }
                    for j in 0..count {
                        let offset = u32_chk(data, entry) as usize;
                        entry += 4;
                        if let Some(slot) = map.get_mut(start + j) {
                            *slot = offset;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    parser.read_resources(doc.payload, doc.end, 0);
    parser.read_text_resources(doc.payload, doc.end, 0);
    let default_style = parser.environment[4].clone();
    for i in 0..9 {
        if i != 4 {
            parser.environment[i].clone_from(&default_style);
        }
    }
    let persist_slice = persist.as_deref().unwrap_or(&[]);
    let masters = master_refs(&mut parser, doc, persist_slice);

    let mut slide_list_at = doc.payload;
    while let Some(list) = art_next(data, &mut slide_list_at, doc.end) {
        if list.kind == 0x0ff0 && list.instance == 0 {
            let mut entry = list.payload;
            let mut idx = 0usize;
            while let Some(item) = art_next(data, &mut entry, list.end) {
                if item.kind == 0x03f3 && item.end - item.payload >= 20 && idx < info.pages {
                    refs[idx] = u32_chk(data, item.payload);
                    outline[idx] = item.end;
                    outline[info.pages + idx] = list.end;
                    if idx > 0 {
                        outline[info.pages + idx - 1] = item.header;
                    }
                    idx += 1;
                }
            }
        }
    }

    let mut slides = Vec::with_capacity(info.pages);
    for page in 0..info.pages {
        let mut offset = physical[page];
        let mut master_offset = physical[info.pages + page];
        if let Some(map) = &persist
            && let Some(id) = refs.get(page).copied()
            && (id as usize) < map.len()
        {
            let mapped = map[id as usize];
            if mapped != 0 && mapped + 8 <= data.len() && u16_at(data, mapped + 2) == Some(0x03ee) {
                offset = mapped;
            }
        }
        let mut slide_out: Vec<ShapeSpec> = Vec::new();
        if offset == 0 || offset >= data.len() {
            slides.push(slide_out);
            continue;
        }
        let mut cursor = offset;
        let Some(slide) = art_next(data, &mut cursor, data.len()) else {
            slides.push(slide_out);
            continue;
        };
        if slide.kind != 0x03ee {
            slides.push(slide_out);
            continue;
        }
        let mut master_id = 0u32;
        let mut flags = 0u16;
        let mut child_at = slide.payload;
        while let Some(child) = art_next(data, &mut child_at, slide.end) {
            if child.kind == 0x03ef && child.end - child.payload >= 24 {
                master_id = u32_chk(data, child.payload + 12);
                flags = u16_at(data, child.payload + 20).unwrap_or(0);
            }
        }
        if master_id != 0
            && let Some((_, found)) = masters.iter().rev().find(|(id, _)| *id <= master_id)
            && *found != 0
        {
            master_offset = *found;
        }
        let mut ctx = SlideContext {
            colors: [0u32; 8],
            color_mask: 0,
            master_text: parser.environment.clone(),
        };
        if master_offset != 0 && master_offset < data.len() {
            let mut entry = master_offset;
            if let Some(m) = art_next(data, &mut entry, data.len())
                && m.kind == 0x03f8
            {
                read_slide_scheme(&mut parser, m, &mut ctx);
                text_master_read(&mut parser, m, &mut ctx.master_text);
            }
        }
        if flags & 2 == 0 {
            read_slide_scheme(&mut parser, slide, &mut ctx);
        }
        parser.outline_begin = outline[page];
        parser.outline_end = outline[info.pages + page];
        let mut cursor = slide.payload;
        while let Some(child) = art_next(data, &mut cursor, slide.end) {
            if child.kind == 0x040c {
                let transform = Transform {
                    sx: 0.125,
                    sy: 0.125,
                    tx: 0.0,
                    ty: 0.0,
                };
                parser.art_walk(
                    child.payload,
                    child.end,
                    0,
                    false,
                    transform,
                    &ctx,
                    &mut slide_out,
                    info.width,
                    info.height,
                )?;
            }
        }
        slides.push(slide_out);
    }
    Ok(PptDrawing {
        width: info.width,
        height: info.height,
        slides,
        images: parser.images,
        diagnostics: parser.diagnostics,
    })
}
