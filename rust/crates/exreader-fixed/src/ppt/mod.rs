// SPDX-License-Identifier: MIT

//! Legacy `PowerPoint` 97-2003 binary reader (CFB + `OfficeArt` + text layout).

mod cfb;
mod drawing;

use std::path::Path;
use std::sync::Arc;

use exreader_core::bitmap::Bitmap;
use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use exreader_core::fixed::{
    FixedDocument, FixedPage, FixedText, PageAnnotation, RenderOptions, TileRect,
};
use exreader_core::source::read_file_limited;
use exreader_core::text::MetadataEntry;
use exreader_core::viewport::{PageGeometry, Viewport};
use exreader_reflow::FontSet;
use exreader_reflow::graphics::{Canvas, CanvasConfig};

use crate::paint::{ShapePaint, draw_paint_shape};
use crate::text::{
    Diagnostics, FontContext, ScriptMode, TextLayout, collect_font_uses, layout_body,
};

const MAX_STREAM: usize = 256 * 1024 * 1024;
const MAX_SLIDES: usize = 10_000;

pub(crate) struct PptInfo {
    pub pages: usize,
    pub slide_containers: usize,
    pub width: f64,
    pub height: f64,
    pub mismatch: bool,
}

struct RecordScan<'a> {
    data: &'a [u8],
    control: Option<&'a Control<'a>>,
    slides: usize,
    persist: usize,
    documents: usize,
    records: usize,
    width: f64,
    height: f64,
    list: bool,
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at + 2)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn u32_checked(data: &[u8], at: usize) -> u32 {
    u32_at(data, at).unwrap_or(0)
}

impl RecordScan<'_> {
    fn walk(
        &mut self,
        mut at: usize,
        end: usize,
        depth: usize,
        parent: u16,
        slide_list: bool,
    ) -> Result<()> {
        if depth > 64 {
            return Err(Error::limit(format!(
                "PPT record recursion depth exceeds 64 at offset {at}"
            )));
        }
        while at < end {
            if end - at < 8 {
                return Err(Error::format(format!(
                    "PPT truncated record header at offset {at}"
                )));
            }
            let header = u16_at(self.data, at).unwrap_or(0);
            let version = header & 15;
            let instance = header >> 4;
            let kind = u16_at(self.data, at + 2).unwrap_or(0);
            let length = u32_checked(self.data, at + 4) as usize;
            if length > end - at - 8 {
                return Err(Error::format(format!(
                    "PPT record length exceeds stream/container at offset {at}"
                )));
            }
            let next = at + 8 + length;
            self.records += 1;
            if self.records % 1024 == 1 {
                check_cancelled(self.control)?;
            }
            let container =
                version == 15 || (version == 0 && matches!(kind, 0x03e8 | 0x03ee | 0x0ff0));
            if kind == 0x03e8 && depth == 0 {
                if !container {
                    return Err(Error::format(format!(
                        "PPT invalid DocumentContainer at offset {at}"
                    )));
                }
                self.documents += 1;
                self.persist = 0;
                self.list = false;
                self.width = 720.0;
                self.height = 540.0;
            }
            if kind == 0x03ee && container {
                self.slides += 1;
            }
            if kind == 0x0ff0 && container && parent == 0x03e8 && instance == 0 {
                self.list = true;
            }
            if kind == 0x03f3 && slide_list && parent == 0x0ff0 {
                if container || length < 20 {
                    return Err(Error::format(format!(
                        "PPT short SlidePersistAtom at offset {at}"
                    )));
                }
                self.persist += 1;
            }
            if kind == 0x03e9 && parent == 0x03e8 && !container && length >= 8 {
                let width = u32_checked(self.data, at + 8);
                let height = u32_checked(self.data, at + 12);
                if (576..=32_256).contains(&width) && (576..=32_256).contains(&height) {
                    self.width = f64::from(width) / 8.0;
                    self.height = f64::from(height) / 8.0;
                }
            }
            if kind == 0x03ef && !container && length < 24 {
                return Err(Error::format(format!("PPT short SlideAtom at offset {at}")));
            }
            if container && kind != 0x040b && kind != 0x040c {
                let child_list = kind == 0x0ff0 && parent == 0x03e8 && instance == 0;
                self.walk(at + 8, next, depth + 1, kind, child_list)?;
            }
            at = next;
        }
        Ok(())
    }
}

fn read_info(data: &[u8], control: Option<&Control<'_>>) -> Result<PptInfo> {
    if data.len() > MAX_STREAM {
        return Err(Error::limit("PPT stream exceeds 256 MiB"));
    }
    if data.is_empty() {
        return Err(Error::format("PPT missing DocumentContainer at offset 0"));
    }
    let mut scan = RecordScan {
        data,
        control,
        slides: 0,
        persist: 0,
        documents: 0,
        records: 0,
        width: 720.0,
        height: 540.0,
        list: false,
    };
    scan.walk(0, data.len(), 0, 0, false)?;
    if scan.documents == 0 {
        return Err(Error::format("PPT missing DocumentContainer at offset 0"));
    }
    let pages = if scan.list { scan.persist } else { scan.slides };
    if pages > MAX_SLIDES {
        return Err(Error::limit("PPT exceeds 10000 slides"));
    }
    Ok(PptInfo {
        pages,
        slide_containers: scan.slides,
        width: scan.width,
        height: scan.height,
        mismatch: scan.list && scan.persist != scan.slides,
    })
}

fn windows1252(cp: u8) -> u32 {
    const MAP: [u16; 32] = [
        0x20ac, 0x81, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039,
        0x152, 0x8d, 0x17d, 0x8f, 0x90, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014,
        0x2dc, 0x2122, 0x161, 0x203a, 0x153, 0x9d, 0x17e, 0x178,
    ];
    if (128..160).contains(&cp) {
        u32::from(MAP[usize::from(cp - 128)])
    } else {
        u32::from(cp)
    }
}

fn summary_title(data: &[u8]) -> Option<String> {
    if data.len() < 48 || u16_at(data, 0) != Some(0xfffe) || u32_checked(data, 24) == 0 {
        return None;
    }
    let section = u32_checked(data, 44) as usize;
    if section > data.len() || data.len() - section < 8 {
        return None;
    }
    let extent = u32_checked(data, section) as usize;
    let count = u32_checked(data, section + 4) as usize;
    if extent < 8 || extent > data.len() - section || count > (extent - 8) / 8 {
        return None;
    }
    let mut codepage = 1252u16;
    let mut title: Option<usize> = None;
    for i in 0..count {
        let entry = section + 8 + 8 * i;
        let offset = u32_checked(data, entry + 4) as usize;
        let id = u32_checked(data, entry);
        if offset < 8 + 8 * count || offset > extent || extent - offset < 4 {
            return None;
        }
        if id == 2 {
            title = Some(offset);
        }
        if id == 1 && extent - offset >= 6 && u32_checked(data, section + offset) == 2 {
            codepage = u16_at(data, section + offset + 4).unwrap_or(1252);
        }
    }
    let title = title?;
    if extent - title < 8 {
        return None;
    }
    let base = section + title;
    let value_type = u32_checked(data, base);
    let mut length = u32_checked(data, base + 4) as usize;
    let rest = &data[base + 8..section + extent];
    let mut text = String::new();
    if value_type == 31 || (value_type == 30 && codepage == 1200) {
        if value_type == 30 {
            length /= 2;
        }
        if length > rest.len() / 2 || length > 65_536 {
            return None;
        }
        let units: Vec<u16> = (0..length)
            .map(|i| u16_at(rest, 2 * i).unwrap_or(0))
            .collect();
        let mut i = 0usize;
        while i < units.len() {
            let cp = u32::from(units[i]);
            if cp == 0 {
                break;
            }
            if (0xd800..=0xdbff).contains(&cp) {
                let low = units.get(i + 1).copied().map(u32::from)?;
                if !(0xdc00..=0xdfff).contains(&low) {
                    return None;
                }
                let scalar = 0x10000 + ((cp - 0xd800) << 10) + (low - 0xdc00);
                text.push(char::from_u32(scalar)?);
                i += 1;
            } else if (0xdc00..=0xdfff).contains(&cp) {
                return None;
            } else {
                text.push(char::from_u32(cp)?);
            }
            i += 1;
        }
    } else if value_type == 30 && (codepage == 1252 || codepage == 65001) {
        if length > rest.len() || length > 65_536 {
            return None;
        }
        let bytes = &rest[..length];
        let trimmed = bytes.split(|byte| *byte == 0).next().unwrap_or(&[]);
        if codepage == 65001 {
            let decoded = std::str::from_utf8(trimmed).ok()?;
            text.push_str(decoded);
        } else {
            for &byte in trimmed {
                text.push(char::from_u32(windows1252(byte))?);
            }
        }
    }
    if text.len() > 65_536 {
        return None;
    }
    Some(text)
}

/// Opened legacy binary `PowerPoint` document implementing [`FixedDocument`].
pub struct PptDocument {
    title: String,
    width: f64,
    height: f64,
    pages: Vec<Vec<PptPreparedShape>>,
    images: Vec<Bitmap>,
    font_set: Option<Arc<FontSet>>,
    warnings: Option<String>,
}

pub(crate) struct PptPreparedShape {
    pub paint: ShapePaint,
    pub text: Option<TextLayout>,
}

fn format_ppt_warnings(d: &Diagnostics, info: &PptInfo) -> Option<String> {
    fn push(message: &mut String, text: &str) {
        if message.len() + text.len() <= 255 {
            message.push_str(text);
        }
    }
    let mut message = String::from("PPT warning: ");
    macro_rules! field {
        ($value:expr, $label:expr) => {
            if $value != 0 {
                push(&mut message, &format!(concat!($label, "={} "), $value));
            }
        };
    }
    field!(d.table_malformed, "table-malformed");
    field!(d.table_missing, "table-missing");
    field!(d.table_merge, "table-merge");
    field!(d.text_index, "text-index");
    field!(d.text_runs, "text-runs");
    field!(d.text_font_index, "font-index");
    field!(d.text_color_index, "color-index");
    field!(d.text_unicode, "surrogate/replacement");
    field!(d.text_bytes_fallback, "Latin-1");
    field!(d.text_malformed, "text-malformed");
    field!(d.malformed, "malformed");
    field!(d.missing_anchor, "missing-anchor");
    field!(d.depth, "depth");
    field!(d.zero_extent_ppt, "zero-chExt");
    field!(d.unsupported, "unsupported");
    field!(d.bad_pib, "pib");
    field!(d.unknown_blip, "blip-unsupported");
    field!(d.image_decode, "image-decode");
    field!(d.gradient_horizontal, "gradient-horizontal");
    field!(d.gradient_missing, "gradient-missing");
    field!(d.scheme, "scheme");
    if info.mismatch {
        push(
            &mut message,
            &format!(
                "SlidePersistAtom count {} differs from Slide container count {}; using SlidePersistAtom",
                info.pages, info.slide_containers
            ),
        );
    }
    for family in &d.font_fallbacks {
        let field = format!("font fallback={family}; ");
        if message.len() + field.len() > 255 {
            break;
        }
        message.push_str(&field);
    }
    for warning in &d.glyph_warnings {
        let field = format!("glyph {warning}; ");
        if message.len() + field.len() > 255 {
            break;
        }
        message.push_str(&field);
    }
    if message.len() > "PPT warning: ".len() {
        Some(message)
    } else {
        None
    }
}

impl PptDocument {
    /// Open a legacy `.ppt` file.
    pub fn open_path(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_path_with_control(path, None)
    }

    /// Open a legacy `.ppt` file with optional cooperative cancellation.
    pub fn open_path_with_control(
        path: impl AsRef<Path>,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        let data = read_file_limited(path.as_ref(), Limits::MAX_INPUT)?;
        Self::open_bytes(&data, control)
    }

    /// Open a legacy `.ppt` image from memory.
    pub fn open_memory(data: &[u8]) -> Result<Self> {
        Self::open_memory_with_control(data, None)
    }

    /// Open a legacy `.ppt` image from memory with optional cancellation.
    pub fn open_memory_with_control(data: &[u8], control: Option<&Control<'_>>) -> Result<Self> {
        check_cancelled(control)?;
        if data.len() > MAX_STREAM {
            return Err(Error::limit("PPT stream exceeds 256 MiB"));
        }
        Self::open_bytes(data, control)
    }

    fn open_bytes(data: &[u8], control: Option<&Control<'_>>) -> Result<Self> {
        check_cancelled(control)?;
        let streams = cfb::read_streams(data, control)?;
        let info = read_info(&streams.document, control)?;
        let mut drawing = drawing::parse_drawing(&streams, &info, control)?;
        let mut uses = Vec::new();
        for slide in &drawing.slides {
            for shape in slide {
                if let Some(text) = &shape.text {
                    collect_font_uses(text, ScriptMode::Two, &mut uses);
                }
            }
        }
        let mut fonts =
            FontContext::build(&uses, &mut drawing.diagnostics, false, ScriptMode::Two)?;
        let font_set = fonts.font_set();
        let mut pages = Vec::with_capacity(drawing.slides.len());
        for slide in drawing.slides {
            let mut prepared = Vec::with_capacity(slide.len());
            for shape in slide {
                let text = match &shape.text {
                    Some(body) => Some(layout_body(
                        body,
                        shape.paint.width.abs(),
                        shape.paint.height.abs(),
                        false,
                        &mut fonts,
                        ScriptMode::Two,
                    )?),
                    None => None,
                };
                prepared.push(PptPreparedShape {
                    paint: shape.paint,
                    text,
                });
            }
            pages.push(prepared);
        }
        let warnings = format_ppt_warnings(&drawing.diagnostics, &info);
        let title = summary_title(&streams.summary).unwrap_or_default();
        poll_control(control, Stage::Read, info.pages as u64, info.pages as u64)?;
        Ok(Self {
            title,
            width: drawing.width,
            height: drawing.height,
            pages,
            images: drawing.images,
            font_set,
            warnings,
        })
    }

    /// Diagnostic warning string produced while opening the document.
    #[must_use]
    pub fn warnings(&self) -> Option<&str> {
        self.warnings.as_deref()
    }

    fn render_inner(
        &self,
        page: usize,
        scale: f64,
        tile: Option<TileRect>,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        check_cancelled(control)?;
        poll_control(control, Stage::Render, 0, 1)?;
        self.pages
            .get(page)
            .ok_or_else(|| Error::argument("Invalid PPT slide index"))?;
        let geometry = PageGeometry {
            bounds: [0.0, 0.0, self.width, self.height],
            unit_scale: 1.0,
            rotation: 0,
            y_down: true,
        };
        let base_view = Viewport::new(&geometry, scale)?;
        let view = match tile {
            Some(rect) => base_view.crop_tile(rect.x, rect.y, rect.width, rect.height)?,
            None => base_view,
        };
        let (pixel_w, pixel_h) = match tile {
            Some(rect) => {
                if rect.width == 0
                    || rect.height == 0
                    || rect.width > Limits::MAX_BITMAP_DIM
                    || rect.height > Limits::MAX_BITMAP_DIM
                {
                    return Err(Error::limit(format!(
                        "Fixed page bitmap dimensions exceed {}",
                        Limits::MAX_BITMAP_DIM
                    )));
                }
                (rect.width, rect.height)
            }
            None => view.pixel_size()?,
        };
        let mut canvas = Canvas::create(&CanvasConfig {
            width: pixel_w,
            height: pixel_h,
            channels: options.channels,
            background: options.background,
            mask_budget: options.layer_budget,
        })?;
        self.draw(page, view.matrix, &mut canvas, control)?;
        canvas.take()
    }

    /// Paint a prepared slide to a synchronous path and image sink.
    pub fn draw(
        &self,
        page: usize,
        matrix: [f64; 6],
        canvas: &mut dyn crate::PresentationSink,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        check_cancelled(control)?;
        let slide = self
            .pages
            .get(page)
            .ok_or_else(|| Error::argument("Invalid PPT slide index"))?;

        for (index, shape) in slide.iter().enumerate() {
            poll_control(control, Stage::Render, index as u64, slide.len() as u64)?;
            draw_paint_shape(
                canvas,
                &shape.paint,
                &self.images,
                self.font_set.as_deref(),
                shape.text.as_ref(),
                matrix,
            )?;
        }
        poll_control(control, Stage::Render, 1, 1)
    }
}

impl FixedDocument for PptDocument {
    fn title(&self) -> &str {
        &self.title
    }

    fn page_count(&self) -> usize {
        self.pages.len()
    }

    fn page_at(&self, page: usize) -> Result<FixedPage> {
        if page >= self.pages.len() {
            return Err(Error::argument("Invalid PPT slide index"));
        }
        Ok(FixedPage {
            id: format!("page-{}", page + 1),
            label: String::new(),
            geometry: PageGeometry {
                bounds: [0.0, 0.0, self.width, self.height],
                unit_scale: 1.0,
                rotation: 0,
                y_down: true,
            },
        })
    }

    fn render(
        &self,
        page: usize,
        scale: f64,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        self.render_inner(page, scale, None, options, control)
    }

    fn render_tile(
        &self,
        page: usize,
        scale: f64,
        tile: TileRect,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        self.render_inner(page, scale, Some(tile), options, control)
    }

    fn load_text(&self, page: usize, _control: Option<&Control<'_>>) -> Result<FixedText> {
        if page >= self.pages.len() {
            return Err(Error::argument("Invalid PPT slide index"));
        }
        Ok(FixedText::empty())
    }

    fn load_metadata(&self, _control: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
        Ok(Vec::new())
    }

    fn load_annotations(
        &self,
        page: usize,
        _control: Option<&Control<'_>>,
    ) -> Result<Vec<PageAnnotation>> {
        if page >= self.pages.len() {
            return Err(Error::argument("Invalid PPT slide index"));
        }
        Ok(Vec::new())
    }
}

pub(crate) fn read_u16(data: &[u8], at: usize) -> Option<u16> {
    u16_at(data, at)
}

pub(crate) fn read_u32(data: &[u8], at: usize) -> Option<u32> {
    u32_at(data, at)
}
