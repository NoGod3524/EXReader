// SPDX-License-Identifier: MIT

//! Reflow page rasterization via `swash`, supporting anti-aliased outlines,
//! COLR/CBDT/sbix color glyphs, synthetic bold/italic, vertical/sideways/tate-chu-yoko
//! transforms, decorations, bilinear images, translucent border layers, themes,
//! and publication warmup mirroring `include/exr/render.h` and `src/raster.c`.
//!
//! If no font is attached to either the layout or the render call, blank,
//! whitespace-only, and box/image-only pages still render normally, while
//! visible text glyphs return [`Status::Font`] instead of producing a blank image.

mod auto_serif;
pub(crate) mod colr;
mod coverage;
mod gray;
mod svg;
pub(crate) mod tt_hint;

/// One unit at the precision used by the SDK's character-size cache.
const MIN_GLYPH_SIZE: f32 = 1. / 64.;

#[derive(Default)]
struct RasterContext {
    swash: ScaleContext,
    gray: gray::Gray,
}

use std::sync::Arc;

use exreader_core::bitmap::{Bitmap, PixelFormat};
use exreader_core::error::{Control, Error, Result, Stage, Status, check_cancelled, poll_control};
use swash::scale::image::{Content, Image as SwashImage};
use swash::scale::{ScaleContext, Source};
use swash::zeno::Placement;

use crate::graphics::{Canvas, CanvasConfig};
use crate::layout::{
    BOX_BORDER, BOX_DASHED, BOX_DOTTED, BOX_DOUBLE, BOX_IMAGE_PLACEHOLDER, BoxKind, Layout,
    LayoutBox, LayoutConfig, Line, PaintKind,
};
use crate::pager::{Pager, Publication};
use crate::text::{
    FontColorKind, FontSet, GLYPH_BOLD, GLYPH_HIDDEN, GLYPH_IMAGE_OUTLINE_OVERLAY, GLYPH_ITALIC,
    GLYPH_SIDEWAYS, GLYPH_STRIKE, GLYPH_UNDERLINE, GLYPH_VERTICAL, Glyph, GlyphImage,
};

/// Color theme applied when rendering reflow pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// Human-readable theme name.
    pub name: &'static str,
    /// Page background color (`0xRRGGBBAA`).
    pub background: u32,
    /// Default body ink color (`0xRRGGBBAA`).
    pub foreground: u32,
    /// Default link color (`0xRRGGBBAA`).
    pub link: u32,
    /// Highlight selection fill (`0xRRGGBBAA`).
    pub selection: u32,
    /// Placeholder / muted border color (`0xRRGGBBAA`).
    pub muted: u32,
}

impl Theme {
    /// Standard black-on-white daylight theme.
    pub const fn light() -> Self {
        Self {
            name: "light",
            background: 0xffff_ffff,
            foreground: 0x1111_11ff,
            link: 0x1a56_dbff,
            selection: 0x3b82_f655,
            muted: 0x9999_99ff,
        }
    }

    /// Warm low-glare sepia paper theme.
    pub const fn sepia() -> Self {
        Self {
            name: "sepia",
            background: 0xf4ec_d8ff,
            foreground: 0x3b2f_23ff,
            link: 0x7c4d_12ff,
            selection: 0xc292_4355,
            muted: 0x9a89_73ff,
        }
    }

    /// Low-luminance night reading theme.
    pub const fn dark() -> Self {
        Self {
            name: "dark",
            background: 0x181a_1fff,
            foreground: 0xe6e8_ecff,
            link: 0x7ab4_ffff,
            selection: 0x4f8c_f566,
            muted: 0x6c72_80ff,
        }
    }

    /// Resolve a theme preset by name (`light`, `sepia`, `dark`).
    pub fn by_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "light" | "day" => Some(Self::light()),
            "sepia" | "warm" => Some(Self::sepia()),
            "dark" | "night" => Some(Self::dark()),
            _ => None,
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::light()
    }
}

/// Render a page to a white-backed grayscale bitmap (`exr_render_page`).
pub fn render_page(layout: &Layout, font: Option<&FontSet>, page: usize) -> Result<Bitmap> {
    render_page_background(layout, font, page, 1, 0xffff_ffff, None)
}

/// Render a page to an opaque-white RGBA bitmap (`exr_render_page_color`).
pub fn render_page_color(layout: &Layout, font: Option<&FontSet>, page: usize) -> Result<Bitmap> {
    render_page_background(layout, font, page, 4, 0xffff_ffff, None)
}

/// Render a page with controllable channels (`1` or `4`) and cancellation (`exr_render_page_ex`).
pub fn render_page_ex(
    layout: &Layout,
    font: Option<&FontSet>,
    page: usize,
    channels: u32,
    control: Option<&Control<'_>>,
) -> Result<Bitmap> {
    render_page_background(layout, font, page, channels, 0xffff_ffff, control)
}

/// Render a page over an arbitrary straight `0xRRGGBBAA` background (`exr_render_page_background`).
pub fn render_page_background(
    layout: &Layout,
    font: Option<&FontSet>,
    page: usize,
    channels: u32,
    background_rgba: u32,
    control: Option<&Control<'_>>,
) -> Result<Bitmap> {
    render_page_internal(
        layout,
        font,
        page,
        channels,
        background_rgba,
        None,
        &[],
        control,
    )
}

/// Render a page using a reader [`Theme`], remapping default black ink to `theme.foreground`.
pub fn render_page_with_theme(
    layout: &Layout,
    font: Option<&FontSet>,
    page: usize,
    channels: u32,
    theme: &Theme,
    control: Option<&Control<'_>>,
) -> Result<Bitmap> {
    render_page_internal(
        layout,
        font,
        page,
        channels,
        theme.background,
        Some(theme),
        &[],
        control,
    )
}

/// Render a page with optional selection highlight rectangles `[x, y, w, h]`.
#[allow(clippy::too_many_arguments)]
pub fn render_page_with_selection(
    layout: &Layout,
    font: Option<&FontSet>,
    page: usize,
    channels: u32,
    theme: &Theme,
    selection_rects: &[[f32; 4]],
    control: Option<&Control<'_>>,
) -> Result<Bitmap> {
    render_page_internal(
        layout,
        font,
        page,
        channels,
        theme.background,
        Some(theme),
        selection_rects,
        control,
    )
}

#[derive(Hash, PartialEq, Eq)]
pub(crate) struct GlyphCacheKey {
    color: u32,
    outline_only: bool,
    font_index: usize,
    glyph_id: u32,
    size_bits: u32,
    sideways: bool,
    fake_italic: bool,
    embolden: bool,
}

pub(crate) enum Raster {
    Mask(Option<SwashImage>),
    Strike(GlyphImage),
    Surface(GlyphImage),
    Layers(Vec<crate::text::FontColorLayer>),
}
impl Raster {
    pub(crate) fn bytes(&self) -> usize {
        match self {
            Self::Mask(m) => m.as_ref().map_or(0, |v| v.data.len()),
            Self::Strike(img) | Self::Surface(img) => img.bitmap.pixels.len(),
            Self::Layers(v) => v.len() * size_of::<crate::text::FontColorLayer>(),
        }
    }
}
#[allow(clippy::too_many_arguments)]
fn render_page_internal(
    layout: &Layout,
    caller_font: Option<&FontSet>,
    page: usize,
    channels: u32,
    background_rgba: u32,
    theme: Option<&Theme>,
    selection_rects: &[[f32; 4]],
    control: Option<&Control<'_>>,
) -> Result<Bitmap> {
    if channels != 1 && channels != 4 {
        return Err(Error::argument("Render channels must be 1 or 4"));
    }
    let page_rec = layout
        .pages()
        .get(page)
        .ok_or_else(|| Error::argument("Render page index out of range"))?;
    let paint_list = layout.paints(page);
    let total = paint_list
        .map_or_else(
            || page_rec.box_count.saturating_add(page_rec.line_count),
            <[_]>::len,
        )
        .max(1) as u64;
    poll_control(control, Stage::Render, 0, total)?;

    let w = layout.width().ceil().max(1.0) as u32;
    let h = layout.height().ceil().max(1.0) as u32;
    let mut canvas = Canvas::create_reflow(
        &CanvasConfig {
            width: w,
            height: h,
            channels,
            background: background_rgba,
            mask_budget: 64 * 1024 * 1024,
        },
        control,
    )?;

    let retained = layout.font().map(Arc::as_ref);
    let eff_font = match retained {
        Some(font) if font.has_embedded_styles() => Some(font),
        _ => caller_font.or(retained),
    };
    let mut scale_ctx = RasterContext::default();
    let mut glyph_work = 0usize;

    // Paint selection highlights beneath ink.
    if let Some(th) = theme {
        for r in selection_rects {
            canvas.fill_rect(r[0], r[1], r[2], r[3], th.selection)?;
        }
    }

    if let Some(paints) = paint_list {
        // Positioned layout preserves explicit caller paint order and groups border layers.
        let mut i = 0usize;
        while i < paints.len() {
            if i.trailing_zeros() >= 6 && (i) > 0 {
                poll_control(control, Stage::Render, (i) as u64, total)?;
            }
            match paints[i].kind {
                PaintKind::Box => {
                    let b = &layout.boxes()[paints[i].index];
                    if (b.flags & BOX_BORDER) != 0 {
                        let mut end = i + 1;
                        while end < paints.len()
                            && paints[end].kind == PaintKind::Box
                            && (layout.boxes()[paints[end].index].flags & BOX_BORDER) != 0
                            && layout.boxes()[paints[end].index].node == b.node
                        {
                            end += 1;
                        }
                        let run: Vec<&LayoutBox> = paints[i..end]
                            .iter()
                            .map(|p| &layout.boxes()[p.index])
                            .collect();
                        draw_border_layer(&mut canvas, &run, control)?;
                        i = end;
                    } else {
                        draw_box(&mut canvas, layout, b, theme, control)?;
                        i += 1;
                    }
                }
                PaintKind::Glyph => {
                    let g = &layout.glyphs()[paints[i].index];
                    draw_glyph(
                        &mut canvas,
                        eff_font,
                        &mut scale_ctx,
                        &mut glyph_work,
                        control,
                        g,
                        None,
                        None,
                        theme,
                    )?;
                    i += 1;
                }
            }
        }
    } else {
        // Reflow layout: paint backgrounds/images first, then grouped border layers, then text & decorations.
        let boxes = &layout.boxes()[page_rec.box_start..page_rec.box_start + page_rec.box_count];
        let mut i = 0usize;
        while i < boxes.len() {
            if i.trailing_zeros() >= 5 && (i) > 0 {
                poll_control(control, Stage::Render, (i) as u64, total)?;
            }
            let b = &boxes[i];
            if (b.flags & BOX_BORDER) != 0 {
                let mut end = i + 1;
                while end < boxes.len()
                    && (boxes[end].flags & BOX_BORDER) != 0
                    && boxes[end].node == b.node
                {
                    end += 1;
                }
                let run: Vec<&LayoutBox> = boxes[i..end].iter().collect();
                draw_border_layer(&mut canvas, &run, control)?;
                i = end;
            } else {
                draw_box(&mut canvas, layout, b, theme, control)?;
                i += 1;
            }
        }

        let lines = &layout.lines()[page_rec.line_start..page_rec.line_start + page_rec.line_count];
        let all_glyphs = layout.glyphs();
        // Keep callback order and cancellation latency on controlled renders.
        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        if let (Some(font), None) = (eff_font, control)
            && font.cache_stats().glyph_requests == 0
        {
            let glyphs = lines.iter().flat_map(|line| {
                &all_glyphs[line.glyph_start..line.glyph_start + line.glyph_count]
            });
            let pixels = canvas
                .remaining_mask_pixels()
                .min(exreader_core::error::Limits::DEFAULT_WORK_BUDGET);
            scale_ctx.gray.prepare(font, glyphs, pixels);
        }
        for (li, line) in lines.iter().enumerate() {
            if li.trailing_zeros() >= 4 && (page_rec.box_count + li) > 0 {
                poll_control(
                    control,
                    Stage::Render,
                    (page_rec.box_count + li) as u64,
                    total,
                )?;
            }
            let slice = &all_glyphs[line.glyph_start..line.glyph_start + line.glyph_count];
            for (gi, g) in slice.iter().enumerate() {
                let next = slice.get(gi + 1);
                draw_glyph(
                    &mut canvas,
                    eff_font,
                    &mut scale_ctx,
                    &mut glyph_work,
                    control,
                    g,
                    next,
                    Some(line),
                    theme,
                )?;
            }
        }
    }

    poll_control(control, Stage::Render, total, total)?;
    canvas.take()
}

fn remap_ink_color(color: u32, theme: Option<&Theme>) -> u32 {
    let Some(th) = theme else {
        return color;
    };
    let [r, g, b, a] = color.to_be_bytes();
    if a == 0 {
        return color;
    }
    // Remap dark default ink and default blue link color while keeping custom accent hues intact.
    if r <= 0x22 && g <= 0x22 && b <= 0x22 {
        let [tr, tg, tb, _] = th.foreground.to_be_bytes();
        return u32::from_be_bytes([tr, tg, tb, a]);
    }
    if color == 0x1a56_dbff {
        return th.link;
    }
    color
}

fn draw_box(
    canvas: &mut Canvas,
    layout: &Layout,
    b: &LayoutBox,
    theme: Option<&Theme>,
    control: Option<&Control<'_>>,
) -> Result<()> {
    if b.width <= 0.0 || b.height <= 0.0 {
        return Ok(());
    }
    if b.background != 0 {
        let bg =
            if theme.is_some_and(|t| t.background != 0xffff_ffff) && b.background == 0xffff_ffff {
                theme.unwrap().background
            } else {
                b.background
            };
        canvas.fill_rect(b.x, b.y, b.width, b.height, bg)?;
    }
    if b.kind == BoxKind::Image && (b.flags & BOX_IMAGE_PLACEHOLDER) == 0 {
        if let Some(bm) = layout.image(b.resource) {
            canvas.draw_reflow_image(bm, [b.x, b.y, b.width, b.height], control)?;
        }
    } else if b.kind == BoxKind::Image && (b.flags & BOX_IMAGE_PLACEHOLDER) != 0 {
        let color = theme.map_or(
            if b.border_color != 0 {
                b.border_color
            } else {
                0x8888_88ff
            },
            |t| t.muted,
        );
        let bw = b.border_width.max(1.0);
        canvas.fill_rect(b.x, b.y, b.width, bw, color)?;
        canvas.fill_rect(b.x, b.y + b.height - bw, b.width, bw, color)?;
        canvas.fill_rect(b.x, b.y, bw, b.height, color)?;
        canvas.fill_rect(b.x + b.width - bw, b.y, bw, b.height, color)?;
    }
    if b.border_width > 0.0 && (b.flags & BOX_BORDER) == 0 && b.kind != BoxKind::Image {
        paint_border_box(canvas, b, b.border_color)?;
    }
    Ok(())
}

/// Composite a contiguous node-grouped border layer once so translucent junctions don't double-darken.
fn draw_border_layer(
    canvas: &mut Canvas,
    run: &[&LayoutBox],
    control: Option<&Control<'_>>,
) -> Result<()> {
    check_cancelled(control)?;
    if run.is_empty() {
        return Ok(());
    }
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for b in run {
        min_x = min_x.min(b.x);
        min_y = min_y.min(b.y);
        max_x = max_x.max(b.x + b.width);
        max_y = max_y.max(b.y + b.height);
    }
    let lx = min_x.floor().max(0.0) as i32;
    let ly = min_y.floor().max(0.0) as i32;
    let rx = max_x.ceil().min(canvas.width() as f32).max(0.0) as i32;
    let by = max_y.ceil().min(canvas.height() as f32).max(0.0) as i32;
    if rx <= lx || by <= ly {
        return Ok(());
    }
    let lw = (rx - lx) as u32;
    let lh = (by - ly) as u32;
    let layer_bytes = u64::from(lw)
        .saturating_mul(u64::from(lh))
        .saturating_mul(4);
    if layer_bytes > exreader_core::error::Limits::DEFAULT_LAYER_BUDGET as u64 {
        return Err(Error::limit("Border layer exceeds memory limit"));
    }
    let mut layer = Bitmap::new(lw, lh, PixelFormat::Rgba8)?;
    // Layout already splits dashed and double lines into solid strips.
    for b in run {
        replace_rect(&mut layer, [lx, ly], b);
    }
    canvas.draw_image_rect(
        &layer, lx as f32, ly as f32, lw as f32, lh as f32, 1.0, false, control,
    )
}

/// Replace the pixels of a strip in a layer which starts at `origin`. The edges
/// are rounded on the page, since a strip can end exactly between two pixels.
fn replace_rect(layer: &mut Bitmap, origin: [i32; 2], strip: &LayoutBox) {
    let [red, green, blue, alpha] = strip.background.to_be_bytes();
    let edges = |at: f32, size: f32, origin: i32, limit: u32| {
        let start = (at.floor() as i32 - origin).max(0) as u32;
        let end = ((at + size).ceil() as i32 - origin).max(0) as u32;
        (start, end.min(limit))
    };
    let (x0, x1) = edges(strip.x, strip.width, origin[0], layer.width);
    let (y0, y1) = edges(strip.y, strip.height, origin[1], layer.height);
    for yy in y0..y1 {
        let row = yy as usize * layer.stride as usize;
        for xx in x0..x1 {
            let px = &mut layer.pixels[row + xx as usize * 4..row + xx as usize * 4 + 4];
            px.copy_from_slice(&[red, green, blue, alpha]);
        }
    }
}

fn paint_border_box(canvas: &mut Canvas, b: &LayoutBox, color: u32) -> Result<()> {
    let bw = b.border_width.min(b.width.min(b.height) * 0.5);
    if bw <= 0.0 || color.trailing_zeros() >= 8 {
        return Ok(());
    }
    if b.flags & BOX_DOUBLE != 0 {
        let third = bw / 3.;
        for start in [b.y, b.y + b.height - bw] {
            for top in [start, start + 2. * third] {
                canvas.fill_rect(b.x, top, b.width, third, color)?;
            }
        }
        for start in [b.x, b.x + b.width - bw] {
            for left in [start, start + 2. * third] {
                canvas.fill_rect(left, b.y, third, b.height, color)?;
            }
        }
        return Ok(());
    }
    if b.flags & (BOX_DASHED | BOX_DOTTED) != 0 {
        let dash = if b.flags & BOX_DOTTED != 0 {
            bw
        } else {
            3. * bw
        };
        let top = (b.y + bw).ceil();
        let bottom = (b.y + b.height - bw).floor().max(top);
        let right = (b.x + b.width - bw).floor().max((b.x + bw).ceil());
        let (end_x, end_y) = ((b.x + b.width).ceil(), (b.y + b.height).ceil());
        for [x, y, w, h] in [
            [b.x, b.y, b.width, bw],
            [b.x, bottom, b.width, end_y - bottom],
            [b.x, top, bw, bottom - top],
            [right, top, end_x - right, bottom - top],
        ] {
            let mut at = 0.;
            while at < w.max(h) {
                let len = dash.min(w.max(h) - at);
                if w >= h {
                    canvas.fill_rect(x + at, y, len, h, color)?;
                } else {
                    canvas.fill_rect(x, y + at, w, len, color)?;
                }
                at += dash + 2. * bw;
            }
        }
        return Ok(());
    }
    // Paint the exact union of the four device-pixel edge strips once so
    // translucent borders never double-blend at corners or fractional seams.
    let tx0 = b.x.floor();
    let tx1 = (b.x + b.width).ceil();
    let ty0 = b.y.floor();
    let ty1 = (b.y + bw).ceil();
    let by0 = (b.y + b.height - bw).floor().max(ty1);
    let by1 = (b.y + b.height).ceil();
    let lx0 = tx0;
    let lx1 = (b.x + bw).ceil();
    let rx0 = (b.x + b.width - bw).floor().max(lx1);
    let rx1 = tx1;

    if tx1 > tx0 && ty1 > ty0 {
        canvas.fill_rect(tx0, ty0, tx1 - tx0, ty1 - ty0, color)?;
    }
    if tx1 > tx0 && by1 > by0 {
        canvas.fill_rect(tx0, by0, tx1 - tx0, by1 - by0, color)?;
    }
    if by0 > ty1 {
        if lx1 > lx0 {
            canvas.fill_rect(lx0, ty1, lx1 - lx0, by0 - ty1, color)?;
        }
        if rx1 > rx0 {
            canvas.fill_rect(rx0, ty1, rx1 - rx0, by0 - ty1, color)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_glyph(
    canvas: &mut Canvas,
    font_opt: Option<&FontSet>,
    scale_ctx: &mut RasterContext,
    glyph_work: &mut usize,
    control: Option<&Control<'_>>,
    g: &Glyph,
    next: Option<&Glyph>,
    line: Option<&Line>,
    theme: Option<&Theme>,
) -> Result<()> {
    if (g.flags & GLYPH_HIDDEN) != 0 || g.size < MIN_GLYPH_SIZE {
        return Ok(());
    }
    let color = remap_ink_color(g.color, theme);
    if color.trailing_zeros() >= 8 {
        return Ok(());
    }
    let Some(font) = font_opt else {
        let is_visible_text =
            g.glyph != 0 || char::from_u32(g.codepoint).is_some_and(|ch| !ch.is_whitespace());
        if is_visible_text {
            return Err(Error::new(
                Status::Font,
                "No font available to render visible text; pass a FontSet to layout or render",
            ));
        }
        return Ok(());
    };
    let metrics = font
        .decoration_metrics(g.font_index)
        .ok_or_else(|| Error::new(Status::Font, "The rendering font lacks a required face"))?;
    draw_ink(
        canvas, font, scale_ctx, g, color, false, control, glyph_work,
    )?;

    // Decorations (underline / strikethrough).
    if (g.flags & (GLYPH_UNDERLINE | GLYPH_STRIKE)) != 0 {
        draw_decoration(canvas, g, next, line, metrics, color)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_ink(
    canvas: &mut Canvas,
    font: &FontSet,
    scale_ctx: &mut RasterContext,
    g: &Glyph,
    color: u32,
    outline_only: bool,
    control: Option<&Control<'_>>,
    work: &mut usize,
) -> Result<()> {
    check_cancelled(control)?;
    let face_idx = g.font_index;
    let sideways = g.flags & GLYPH_SIDEWAYS != 0;
    let vertical = g.flags & GLYPH_VERTICAL != 0;
    // CSS layout already masks GLYPH_BOLD/GLYPH_ITALIC against the chosen face's
    // native style; honor explicit flags directly like native raster.c.
    let fake_italic = g.flags & GLYPH_ITALIC != 0;
    let fake_bold = g.flags & GLYPH_BOLD != 0;
    let [_, _, _, _, tx, ty] = crate::text::glyph_matrix(g)?;
    // Vector glyphs are rasterized on a device-pixel grid. Only embedded
    // bitmap strikes retain a fractional origin and need resampling.
    let (origin_x, origin_y) = ((tx as f32).round(), (ty as f32).round());
    let color_face = font.is_color_face(face_idx);
    let intrinsic = !outline_only && color_face;
    let embolden = fake_bold;
    // Only plain outlines are always loaded at a 26.6 size. A color
    // surface or an embedded strike can depend on the original scale.
    let cache_size = if color_face || font.has_bitmap_strikes(face_idx) {
        g.size
    } else {
        font.painted_size(face_idx, g.size)
    };
    let key = GlyphCacheKey {
        font_index: face_idx,
        glyph_id: g.glyph,
        size_bits: cache_size.to_bits(),
        sideways,
        fake_italic,
        embolden,
        color: if intrinsic { color } else { 0 },
        outline_only,
    };
    let raster = font.raster(key, || {
        if intrinsic {
            if let Some(img) = font.glyph_image_with_control(face_idx, g.glyph, g.size, control)? {
                return Ok(Raster::Strike(img));
            }
            match font
                .color_info_with_control(face_idx, g.glyph, control)?
                .kind
            {
                FontColorKind::ColrV0 => {
                    return Ok(Raster::Layers(font.color_layers_with_control(
                        face_idx, g.glyph, 0, color, control,
                    )?));
                }
                FontColorKind::Svg => {
                    if let Some(surface) = svg::render(font, g, color, control)? {
                        return Ok(Raster::Surface(surface));
                    }
                }
                FontColorKind::ColrV1 => {
                    return colr::render(font, g, color, control).map(Raster::Surface);
                }
                FontColorKind::None if font.is_bitmap_only(face_idx) => {
                    // An absent strike on a bitmap-only face cannot fall back
                    // to the outline renderer.
                    return Err(Error::new(Status::Font, "Bitmap glyph has no image"));
                }
                FontColorKind::None => {}
            }
        }
        let mask = rasterize_glyph_swash(font, face_idx, g, scale_ctx)?;
        check_cancelled(control)?;
        Ok(Raster::Mask(mask))
    })?;
    match raster.as_ref() {
        Raster::Mask(Some(img)) => {
            *work = work.saturating_add(img.data.len());
            if *work > exreader_core::error::Limits::DEFAULT_WORK_BUDGET {
                return Err(Error::limit("Page glyph work limit exceeded"));
            }
            blit_swash_image(canvas, img, origin_x, origin_y, color, g)?;
        }
        Raster::Mask(None) => {}
        Raster::Strike(img) | Raster::Surface(img) => {
            let clip = if vertical {
                [0., g.clip_left, canvas.width() as f32, g.clip_right]
            } else {
                [g.clip_left, 0., g.clip_right, canvas.height() as f32]
            };
            let width = f64::from(img.bitmap.width as f32 * img.scale);
            let height = f64::from(img.bitmap.height as f32 * img.scale);
            *work =
                work.saturating_add((width.ceil() as usize).saturating_mul(height.ceil() as usize));
            if *work > exreader_core::error::Limits::DEFAULT_WORK_BUDGET {
                return Err(Error::limit("Page bitmap glyph work limit exceeded"));
            }
            if matches!(raster.as_ref(), Raster::Surface(_)) {
                let left = img.left.round();
                let top = img.top.round();
                let origin = if sideways {
                    [origin_x - top - img.bitmap.height as f32, origin_y + left]
                } else {
                    [origin_x + left, origin_y + top]
                };
                canvas.glyph_surface(
                    &img.bitmap,
                    origin.map(|v| v as i32),
                    sideways,
                    color as u8,
                    clip,
                )?;
                return Ok(());
            }
            let (x, y) = (tx as f32, ty as f32);
            let matrix = if sideways {
                [
                    0.,
                    width,
                    -height,
                    0.,
                    f64::from(x - img.top),
                    f64::from(y + img.left),
                ]
            } else {
                [
                    width,
                    0.,
                    0.,
                    height,
                    f64::from(x + img.left),
                    f64::from(y + img.top),
                ]
            };
            canvas.glyph_bitmap(&img.bitmap, matrix, color as u8, clip)?;
            if img.flags & GLYPH_IMAGE_OUTLINE_OVERLAY != 0 {
                draw_ink(canvas, font, scale_ctx, g, color, true, control, work)?;
            }
        }
        Raster::Layers(layers) => {
            for l in layers {
                if l.color as u8 == 0 {
                    continue;
                }
                let layer = Glyph {
                    glyph: l.glyph,
                    color: l.color,
                    ..*g
                };
                draw_ink(
                    canvas, font, scale_ctx, &layer, l.color, true, control, work,
                )?;
            }
        }
    }
    Ok(())
}

fn rasterize_glyph_swash(
    font: &FontSet,
    face_idx: usize,
    g: &Glyph,
    scale_ctx: &mut RasterContext,
) -> Result<Option<SwashImage>> {
    let sideways = g.flags & GLYPH_SIDEWAYS != 0;
    let fake_italic = g.flags & GLYPH_ITALIC != 0;
    let embolden = g.flags & GLYPH_BOLD != 0;
    if let Some(mut bitmap) = font.embedded_bitmap(face_idx, g.glyph, g.size) {
        if embolden {
            bitmap.embolden(g.size);
        }
        return Ok(Some(turned_mask(
            bitmap.data,
            Placement {
                left: bitmap.left,
                top: bitmap.top,
                width: bitmap.width,
                height: bitmap.height,
            },
            sideways,
        )));
    }
    let size = font.painted_size(face_idx, g.size).max(1.);
    let gid = u16::try_from(g.glyph).map_err(|_| Error::argument("Glyph index out of range"))?;
    if let Some(mask) = scale_ctx.gray.take_mask(face_idx, size, gid, g.flags) {
        return mask.map(Some);
    }
    let finish = |outline: &mut coverage::Outline, overlap: bool| {
        outline_mask(outline, overlap, size, g.flags).map(Some)
    };
    if let Some((outline, overlap)) =
        scale_ctx
            .gray
            .outline(font, face_idx, size, gid, embolden || fake_italic)
    {
        return finish(outline, overlap);
    }
    let src = font.face_input(face_idx)?;
    let swash_font =
        swash::FontRef::from_index(src.data.as_slice(), src.collection_index() as usize)
            .ok_or_else(|| Error::new(Status::Font, "Cannot initialize outline scaler"))?;
    let coords = font.normalized_coords(face_idx).unwrap_or(&[]);
    // FontRef::from_index assigns a fresh identity on every call. This
    // scale context is local to a single render and FontSet, so a face
    // index is stable for its lifetime. Swash keys size and axis coords
    // separately when reusing the hinter.
    let scale_id = [face_idx as u64, u64::from(src.collection_index())];
    let mut scaler = scale_ctx
        .swash
        .builder_with_id(swash_font, scale_id)
        .size(size)
        .hint(true)
        .normalized_coords(coords)
        .build();
    let Some(outline) = scaler.scale_outline(gid) else {
        return Ok(None);
    };
    finish(
        &mut coverage::Outline::new(outline.points(), outline.verbs()),
        overlaps(src, gid),
    )
}

/// Shared by serial paint and independent first-page mask generation.
/// Rotation follows scan conversion, including for synthetic styles.
fn outline_mask(
    outline: &mut coverage::Outline,
    overlap: bool,
    size: f32,
    flags: u32,
) -> Result<SwashImage> {
    if flags & GLYPH_BOLD != 0 {
        outline.embolden(size);
    }
    if flags & GLYPH_ITALIC != 0 {
        outline.slant();
    }
    let (data, placement) = outline.coverage(overlap, size)?;
    Ok(turned_mask(data, placement, flags & GLYPH_SIDEWAYS != 0))
}

/// Only the Swash fallback needs a separate lookup for the overlap flag.
fn overlaps(src: &crate::text::FaceInput, gid: u16) -> bool {
    use skrifa::{FontRef, GlyphId, MetadataProvider};
    FontRef::from_index(&src.data, src.collection_index())
        .ok()
        .and_then(|face| face.outline_glyphs().get(GlyphId::from(gid)))
        .and_then(|glyph| glyph.has_overlaps())
        .unwrap_or(false)
}

/// A finished coverage mask, turned clockwise for a column if requested.
fn turned_mask(mut data: Vec<u8>, mut placement: Placement, rotate: bool) -> SwashImage {
    if rotate {
        let (w, h) = (placement.width as usize, placement.height as usize);
        let mut rotated = vec![0; data.len()];
        for row in 0..h {
            for col in 0..w {
                rotated[col * h + h - 1 - row] = data[row * w + col];
            }
        }
        data = rotated;
        (placement.left, placement.top) = (
            placement
                .top
                .saturating_sub(i32::try_from(h).unwrap_or(i32::MAX)),
            placement.left.saturating_neg(),
        );
        std::mem::swap(&mut placement.width, &mut placement.height);
    }
    SwashImage {
        data,
        placement,
        source: Source::Outline,
        content: Content::Mask,
    }
}

fn blit_swash_image(
    canvas: &mut Canvas,
    img: &SwashImage,
    origin_x: f32,
    origin_y: f32,
    color: u32,
    g: &Glyph,
) -> Result<()> {
    let dx = (origin_x as i32).saturating_add(img.placement.left);
    let dy = (origin_y as i32).saturating_sub(img.placement.top);
    let mw = img.placement.width;
    let mh = img.placement.height;
    if mw == 0 || mh == 0 {
        return Ok(());
    }
    let clip_rect = if (g.flags & GLYPH_VERTICAL) != 0 {
        Some([0.0, g.clip_left, canvas.width() as f32, g.clip_right])
    } else {
        Some([g.clip_left, 0.0, g.clip_right, canvas.height() as f32])
    };
    canvas.blend_alpha_mask(dx, dy, mw, mh, &img.data, color, clip_rect)
}

fn draw_decoration(
    canvas: &mut Canvas,
    g: &Glyph,
    next: Option<&Glyph>,
    line: Option<&Line>,
    metrics: &crate::text::DecorationMetrics,
    color: u32,
) -> Result<()> {
    let deco_mask = GLYPH_UNDERLINE | GLYPH_STRIKE;
    // Match the 16.16 face scale and 26.6 pixel rounding before the
    // rectangle edges are snapped to whole pixels.
    let scale =
        (f64::from((g.size * 64.).round()) * 65536. / f64::from(metrics.units_per_em)).round();
    let pixels = |units: f32| {
        if metrics.bitmap_only {
            units * g.size / metrics.units_per_em
        } else {
            ((f64::from(units) * scale / 65536.).round() / 64.) as f32
        }
    };
    let width = |units| pixels(units).clamp(1.0, (g.size / 6.0).max(1.0));
    let (position, weight) = metrics.underline;
    let thickness = width(weight);
    if (g.flags & GLYPH_VERTICAL) != 0 {
        let top = g.baseline.floor().max(g.clip_left.ceil());
        let mut bottom = g.baseline + g.advance;
        if let Some(n) = next
            && (n.flags & GLYPH_HIDDEN) == 0
            && (n.flags & deco_mask) == (g.flags & deco_mask)
            && n.color == g.color
        {
            bottom = bottom.max(n.baseline);
        }
        bottom = bottom.ceil().min(g.clip_right.ceil());
        if (g.flags & GLYPH_UNDERLINE) != 0 {
            let edge = line.map_or(g.x + g.size * 0.5 - thickness, |l| {
                l.x + l.width - thickness
            });
            canvas.fill_rect(edge, top, thickness, (bottom - top).max(0.0), color)?;
        }
        if (g.flags & GLYPH_STRIKE) != 0 {
            let center = line.map_or(g.x, |l| l.x + l.width * 0.5);
            canvas.fill_rect(center, top, thickness, (bottom - top).max(0.0), color)?;
        }
        return Ok(());
    }
    let left = g.x.floor().max(g.clip_left.ceil());
    let mut right = g.x + g.advance;
    if let Some(n) = next
        && (n.flags & GLYPH_HIDDEN) == 0
        && (n.flags & deco_mask) == (g.flags & deco_mask)
        && n.color == g.color
        && (n.baseline - g.baseline).abs() < 0.01
    {
        right = right.max(n.x);
    }
    right = right.ceil().min(g.clip_right.ceil());
    if (g.flags & GLYPH_UNDERLINE) != 0 {
        let y = g.baseline - pixels(position);
        canvas.fill_rect(left, y, (right - left).max(0.0), thickness, color)?;
    }
    if (g.flags & GLYPH_STRIKE) != 0 {
        let (offset, stroke) = metrics
            .strike
            .map_or((g.size * 0.3, thickness), |(pos, weight)| {
                (pixels(pos), width(weight))
            });
        canvas.fill_rect(
            left,
            g.baseline - offset,
            (right - left).max(0.0),
            stroke,
            color,
        )?;
    }
    Ok(())
}

/// Synchronously warm glyph shaping/raster caches for the first `pages` screens (`exr_publication_warmup`).
pub fn publication_warmup(
    publication: &mut Publication,
    font: Option<&Arc<FontSet>>,
    config: Option<&LayoutConfig>,
    pages: usize,
    control: Option<&Control<'_>>,
) -> Result<()> {
    if pages == 0 {
        return Ok(());
    }
    let cfg = config.cloned().unwrap_or_default();
    let mut rendered = 0usize;
    let part_count = publication.parts().len();
    for part in 0..part_count {
        if rendered >= pages {
            break;
        }
        check_cancelled(control)?;
        if !publication.parts()[part].linear {
            continue;
        }
        let doc = publication.load(part)?;
        let mut pager = Pager::create(doc, font.cloned(), &cfg)?;
        while rendered < pages {
            check_cancelled(control)?;
            let Some(page_layout) = pager.next(control)? else {
                break;
            };
            let _ = render_page_ex(&page_layout, font.map(Arc::as_ref), 0, 4, control)?;
            rendered += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Page, PaintCmd, PositionedInput, PositionedPage};
    use crate::text::FontInput;

    fn noto_bytes() -> Vec<u8> {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../bindings/assets/NotoSans-Regular.ttf"),
        )
        .unwrap()
    }

    fn with_bold_italic_metrics(mut bytes: Vec<u8>) -> Vec<u8> {
        let num_tables = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
        let mut head_off = None;
        let mut os2_off = None;
        for i in 0..num_tables {
            let rec = 12 + i * 16;
            let tag = &bytes[rec..rec + 4];
            let off = u32::from_be_bytes(bytes[rec + 8..rec + 12].try_into().unwrap()) as usize;
            if tag == b"head" {
                head_off = Some(off);
            } else if tag == b"OS/2" {
                os2_off = Some(off);
            }
        }
        let head = head_off.expect("head table");
        bytes[head + 44..head + 46].copy_from_slice(&0x0003_u16.to_be_bytes());
        let os2 = os2_off.expect("OS/2 table");
        bytes[os2 + 4..os2 + 6].copy_from_slice(&700_u16.to_be_bytes());
        bytes[os2 + 62..os2 + 64].copy_from_slice(&0x0021_u16.to_be_bytes());
        bytes
    }

    fn render_positioned_glyph(font: Arc<FontSet>, gid: u32, flags: u32) -> Vec<u8> {
        let mut cfg = LayoutConfig::default();
        cfg.page.width = 64.;
        cfg.page.height = 64.;
        cfg.page.margin = 0.;
        cfg.page.font_size = 24.;
        let input = PositionedInput {
            pages: vec![PositionedPage {
                width: 64.,
                height: 64.,
                content: Page {
                    start: 0,
                    end: 1,
                    line_start: 0,
                    line_count: 1,
                    box_start: 0,
                    box_count: 0,
                },
                paint_start: 0,
                paint_count: 1,
            }],
            glyphs: vec![Glyph {
                start: 0,
                end: 1,
                codepoint: u32::from('A'),
                glyph: gid,
                x: 16.,
                baseline: 44.,
                advance: 16.,
                size: 24.,
                page: 0,
                node: 0,
                color: 0x0000_00ff,
                flags,
                clip_left: 0.,
                clip_right: 64.,
                line_height: 24.,
                cluster_start: 0,
                cluster_end: 1,
                boundaries: 0,
                font_index: 0,
                offset_x: 0.,
                offset_y: 0.,
                bidi_level: 0,
            }],
            lines: vec![Line {
                start: 0,
                end: 1,
                glyph_start: 0,
                glyph_count: 1,
                x: 0.,
                y: 0.,
                width: 64.,
                height: 64.,
                page: 0,
            }],
            boxes: Vec::new(),
            paints: vec![PaintCmd {
                kind: PaintKind::Glyph,
                flags: 0,
                index: 0,
            }],
        };
        let layout = Layout::create_positioned(Some(font), input, &cfg).unwrap();
        render_page_color(&layout, None, 0).unwrap().pixels
    }

    #[test]
    fn explicit_positioned_bold_and_italic_flags_apply_to_bold_italic_faces() {
        let regular_bytes = noto_bytes();
        let styled_bytes = with_bold_italic_metrics(regular_bytes.clone());
        let regular = Arc::new(FontSet::create(&[FontInput::from_vec(regular_bytes, 0)]).unwrap());
        let styled = Arc::new(FontSet::create(&[FontInput::from_vec(styled_bytes, 0)]).unwrap());
        let metrics = styled.metrics(0).unwrap();
        assert!(metrics.weight >= 600);
        assert!(metrics.is_italic);
        let gid = regular.nominal_glyph(0, u32::from('A'));
        assert_eq!(gid, styled.nominal_glyph(0, u32::from('A')));

        let plain = render_positioned_glyph(styled.clone(), gid, 0);
        for flags in [GLYPH_BOLD, GLYPH_ITALIC, GLYPH_BOLD | GLYPH_ITALIC] {
            let from_regular = render_positioned_glyph(regular.clone(), gid, flags);
            let from_styled = render_positioned_glyph(styled.clone(), gid, flags);
            assert_eq!(from_styled, from_regular, "flags={flags}");
            assert_ne!(from_styled, plain, "flags={flags}");
        }

        // Reflow CSS layout masks GLYPH_BOLD/GLYPH_ITALIC against face style
        // via synthetic_style so native bold/italic faces are not double-styled.
        let doc = exreader_formats::open_memory(
            exreader_core::error::Format::Html,
            b"<html><body><p>A <b><i>A</i></b></p></body></html>",
        )
        .unwrap();
        let layout = Layout::create_ex(&doc, Some(styled), &LayoutConfig::default(), None).unwrap();
        for g in layout.glyphs() {
            assert_eq!(g.flags & (GLYPH_BOLD | GLYPH_ITALIC), 0);
        }
    }

    #[test]
    fn bold_flag_on_color_face_emboldens_outline_vertically_as_well_as_horizontally() {
        let color_bytes = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../tests/fixtures/fonts/color.ttf"),
        )
        .unwrap();
        let font = Arc::new(FontSet::create(&[FontInput::from_vec(color_bytes, 0)]).unwrap());
        assert!(font.is_color_face(0));
        let gid = font.nominal_glyph(0, u32::from('A'));
        let plain = render_positioned_glyph(font.clone(), gid, 0);
        let bold = render_positioned_glyph(font, gid, GLYPH_BOLD);
        assert_ne!(bold, plain);
        let top_ink_row = |pixels: &[u8]| {
            (0..64)
                .find(|&y| {
                    (0..64).any(|x| {
                        let i = (y * 64 + x) * 4;
                        pixels[i..i + 3] != [255, 255, 255]
                    })
                })
                .expect("ink")
        };
        // Outline emboldening expands both right and upward (unlike a horizontal-only double blit).
        assert!(top_ink_row(&bold) < top_ink_row(&plain));
    }
}
