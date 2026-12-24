// SPDX-License-Identifier: MIT

//! Positioned PDF text extraction built on `hayro-interpret`'s [`Device`] interface.

use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use exreader_core::fixed::{FixedText, McidRange, REGION_INVISIBLE, REGION_VERTICAL, TextRegion};
use hayro_interpret::font::{Glyph, GlyphRun};
use hayro_interpret::hayro_cmap::{BfString, WritingMode};
use hayro_interpret::hayro_syntax::object::Dict;
use hayro_interpret::hayro_syntax::page::Page;
use hayro_interpret::kurbo::{Affine, Point};
use hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, RenderContent, SoftMask, interpret_page,
};
use hayro_syntax::object::Object;

/// Extract semantic positioned text and marked-content byte ranges from `page`.
///
/// Interprets page content in native PDF page coordinates (`Affine::IDENTITY`)
/// so every returned [`TextRegion::quad`] lies in source page space.
pub fn extract_page_text(
    page: &Page<'_>,
    base_settings: &InterpreterSettings,
    control: Option<&Control<'_>>,
) -> Result<FixedText> {
    check_cancelled(control)?;
    let mut settings = base_settings.clone();
    // Semantic text extraction covers the page content stream, matching src/pdf_document.c.
    settings.render_content = RenderContent::PAGE;
    let cache = InterpreterCache::new();
    let crop = page.intersected_crop_box();
    let bbox = hayro_interpret::kurbo::Rect::new(crop.x0, crop.y0, crop.x1, crop.y1);
    let mut ctx = Context::new(Affine::IDENTITY, bbox, &cache, page.xref(), settings);
    let mut device = TextExtractDevice {
        text: String::new(),
        regions: Vec::new(),
        mcids: Vec::new(),
        mcid_stack: Vec::new(),
        last_fill_sig: None,
        error: None,
    };
    interpret_page(page, &mut ctx, &mut device);
    if let Some(err) = device.error {
        return Err(err);
    }
    check_cancelled(control)?;
    // Close any unclosed marked-content scopes cleanly at end of stream.
    while let Some(entry) = device.mcid_stack.pop() {
        if let Some((mcid, stream, start)) = entry
            && start < device.text.len()
        {
            device.mcids.push(McidRange {
                start,
                end: device.text.len(),
                mcid,
                stream,
            });
        }
    }
    FixedText::new(device.text, device.regions, device.mcids, control)
}

#[derive(Clone, Copy, PartialEq)]
struct RunSignature {
    len: usize,
    first: [f64; 6],
    last: [f64; 6],
}

struct TextExtractDevice {
    text: String,
    regions: Vec<TextRegion>,
    mcids: Vec<McidRange>,
    mcid_stack: Vec<Option<(u32, u32, usize)>>,
    last_fill_sig: Option<RunSignature>,
    error: Option<Error>,
}

impl TextExtractDevice {
    fn record_glyph_run(
        &mut self,
        glyph_run: &GlyphRun<'_, '_>,
        props: &DrawProps<'_>,
        draw_mode: &DrawMode,
    ) {
        if self.error.is_some() {
            return;
        }
        let glyphs = glyph_run.glyphs();
        if glyphs.is_empty() {
            return;
        }
        let sig = RunSignature {
            len: glyphs.len(),
            first: (props.transform * glyphs[0].transform()).as_coeffs(),
            last: (props.transform * glyphs[glyphs.len() - 1].transform()).as_coeffs(),
        };
        // hayro-interpret emits FillStroke text as two consecutive calls (Fill then Stroke).
        match draw_mode {
            DrawMode::Fill(_) => {
                self.last_fill_sig = Some(sig);
            }
            DrawMode::Stroke(_) => {
                if self.last_fill_sig == Some(sig) {
                    self.last_fill_sig = None;
                    return;
                }
                self.last_fill_sig = None;
            }
            _ => {
                self.last_fill_sig = None;
            }
        }

        let mut flags = 0u32;
        if matches!(glyph_run.writing_mode(), WritingMode::Vertical) {
            flags |= REGION_VERTICAL;
        }
        if matches!(draw_mode, DrawMode::Invisible) {
            flags |= REGION_INVISIBLE;
        }

        for glyph in glyphs {
            let unicode = match glyph.as_unicode() {
                Some(BfString::Char(ch)) => {
                    let mut buf = [0u8; 4];
                    ch.encode_utf8(&mut buf).to_owned()
                }
                Some(BfString::String(s)) => s,
                None => continue,
            };
            if unicode.is_empty() {
                continue;
            }
            if unicode.len() > Limits::MAX_TEXT.saturating_sub(self.text.len()) {
                self.error = Some(Error::limit("Extracted PDF text exceeds 64 MiB"));
                return;
            }
            if self.regions.len() >= Limits::MAX_ITEMS {
                self.error = Some(Error::limit("Extracted PDF text regions exceed limit"));
                return;
            }

            let advance = match &**glyph {
                Glyph::Outline(g) => f64::from(g.advance_width().unwrap_or(500.0)),
                Glyph::Type3(g) => f64::from(g.advance_width().unwrap_or(500.0)),
            };
            let advance = if advance.is_finite() { advance } else { 500.0 };
            let t = props.transform * glyph.transform();
            let (p0, p1, p2, p3) = if (flags & REGION_VERTICAL) != 0 {
                // Vertical glyphs advance along negative Y from their origin.
                let top = 800.0;
                let step = advance.abs().max(200.0);
                (
                    t * Point::new(0.0, top - step),
                    t * Point::new(1000.0, top - step),
                    t * Point::new(1000.0, top),
                    t * Point::new(0.0, top),
                )
            } else {
                (
                    t * Point::new(0.0, -200.0),
                    t * Point::new(advance, -200.0),
                    t * Point::new(advance, 800.0),
                    t * Point::new(0.0, 800.0),
                )
            };
            let quad = [p0.x, p0.y, p1.x, p1.y, p2.x, p2.y, p3.x, p3.y];
            if quad
                .iter()
                .any(|c| !c.is_finite() || c.abs() > Limits::MAX_COORD)
            {
                continue;
            }

            let start = self.text.len();
            self.text.push_str(&unicode);
            let end = self.text.len();
            self.regions.push(TextRegion {
                start,
                end,
                quad,
                flags,
            });
        }
    }
}

impl<'a> Device<'a> for TextExtractDevice {
    fn draw_path(&mut self, _: &hayro_interpret::kurbo::BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn draw_glyph_run(
        &mut self,
        glyph_run: &GlyphRun<'_, 'a>,
        props: DrawProps<'a>,
        draw_mode: &DrawMode,
    ) {
        self.record_glyph_run(glyph_run, &props, draw_mode);
    }
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}

    fn begin_marked_content(&mut self, _tag: &[u8], properties: Option<&Dict<'_>>) {
        if self.mcid_stack.len() >= Limits::MAX_NAVIGATION_DEPTH {
            return;
        }
        let mcid = properties.and_then(|d| {
            let num = d.get::<Object<'_>>(b"MCID")?.into_number()?;
            let v = num.as_f64();
            if v.is_finite() && v.fract() == 0.0 && v >= 0.0 && v <= f64::from(u32::MAX) {
                Some(v as u32)
            } else {
                None
            }
        });
        let entry = mcid.map(|id| (id, 0u32, self.text.len()));
        self.mcid_stack.push(entry);
    }

    fn end_marked_content(&mut self) {
        if let Some(Some((mcid, stream, start))) = self.mcid_stack.pop()
            && start < self.text.len()
        {
            self.mcids.push(McidRange {
                start,
                end: self.text.len(),
                mcid,
                stream,
            });
        }
    }
}
