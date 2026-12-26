// SPDX-License-Identifier: MIT

//! Reflow page rasterization via `swash`, supporting anti-aliased outlines,
//! COLR/CBDT/sbix color glyphs, synthetic bold/italic, vertical/sideways/tate-chu-yoko
//! transforms, decorations, bilinear images, translucent border layers, themes,
//! and publication warmup mirroring `include/exr/render.h` and `src/raster.c`.
//!
//! If no font is attached to either the layout or the render call, blank,
//! whitespace-only, and box/image-only pages still render normally, while
//! visible text glyphs return [`Status::Font`] instead of producing a blank image.

mod colr;
mod gray;
mod stem;
mod svg;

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
use swash::zeno::{Angle, Format as ZenoFormat, Mask, Origin, Placement, Transform, Vector};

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
    sub_x: i8,
    sub_y: i8,
    sideways: bool,
    fake_italic: bool,
    embolden: bool,
}

pub(crate) enum Raster {
    Mask(Option<SwashImage>),
    Color(GlyphImage),
    Layers(Vec<crate::text::FontColorLayer>),
}
impl Raster {
    pub(crate) fn bytes(&self) -> usize {
        match self {
            Self::Mask(m) => m.as_ref().map_or(0, |v| v.data.len()),
            Self::Color(img) => img.bitmap.pixels.len(),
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
                        layout.fixed_viewport().fixed,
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
                    layout.fixed_viewport().fixed,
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
    for b in run {
        let color = if b.border_color != 0 {
            b.border_color
        } else {
            b.background
        };
        if color.trailing_zeros() >= 8 {
            continue;
        }
        let bx = b.x - lx as f32;
        let by0 = b.y - ly as f32;
        if b.border_width > 0.0 && b.width > b.border_width * 2.0 && b.height > b.border_width * 2.0
        {
            paint_border_to_layer(
                &mut layer,
                bx,
                by0,
                b.width,
                b.height,
                b.border_width,
                color,
                b.flags,
            );
        } else if (b.flags & BOX_DOUBLE) != 0 {
            if b.width >= b.height {
                let third = (b.height / 3.0).floor().max(1.0);
                if b.height >= 3.0 {
                    replace_rect(&mut layer, bx, by0, b.width, third, color);
                    replace_rect(
                        &mut layer,
                        bx,
                        by0 + b.height - third,
                        b.width,
                        third,
                        color,
                    );
                } else {
                    replace_rect(&mut layer, bx, by0, b.width, b.height, color);
                }
            } else {
                let third = (b.width / 3.0).floor().max(1.0);
                if b.width >= 3.0 {
                    replace_rect(&mut layer, bx, by0, third, b.height, color);
                    replace_rect(
                        &mut layer,
                        bx + b.width - third,
                        by0,
                        third,
                        b.height,
                        color,
                    );
                } else {
                    replace_rect(&mut layer, bx, by0, b.width, b.height, color);
                }
            }
        } else if (b.flags & (BOX_DASHED | BOX_DOTTED)) != 0 {
            let thickness = b.width.min(b.height).max(1.0);
            let dash = if (b.flags & BOX_DOTTED) != 0 {
                thickness
            } else {
                3.0 * thickness
            };
            let gap = 2.0 * thickness;
            dashed_side_layer(&mut layer, bx, by0, b.width, b.height, color, dash, gap);
        } else {
            replace_rect(&mut layer, bx, by0, b.width, b.height, color);
        }
    }
    canvas.draw_image_rect(
        &layer, lx as f32, ly as f32, lw as f32, lh as f32, 1.0, false, control,
    )
}

fn replace_rect(layer: &mut Bitmap, left: f32, top: f32, width: f32, height: f32, color: u32) {
    let [red, green, blue, alpha] = color.to_be_bytes();
    if alpha == 0 || width <= 0.0 || height <= 0.0 {
        return;
    }
    let x0 = left.floor().max(0.0) as u32;
    let y0 = top.floor().max(0.0) as u32;
    let x1 = (left + width).ceil().min(layer.width as f32).max(0.0) as u32;
    let y1 = (top + height).ceil().min(layer.height as f32).max(0.0) as u32;
    for yy in y0..y1 {
        let row = yy as usize * layer.stride as usize;
        for xx in x0..x1 {
            let px = &mut layer.pixels[row + xx as usize * 4..row + xx as usize * 4 + 4];
            px.copy_from_slice(&[red, green, blue, alpha]);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_border_to_layer(
    layer: &mut Bitmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    bw: f32,
    color: u32,
    flags: u32,
) {
    let bw = bw.min(w.min(h) * 0.5);
    let top = (y + bw).ceil();
    let bottom = (y + h - bw).floor().max(top);
    let right = (x + w - bw).floor().max((x + bw).ceil());
    if (flags & BOX_DOUBLE) != 0 {
        let third = bw / 3.0;
        replace_rect(layer, x, y, w, third, color);
        replace_rect(layer, x, y + 2.0 * third, w, third, color);
        let inn = y + h - bw;
        replace_rect(layer, x, inn, w, third, color);
        replace_rect(layer, x, inn + 2.0 * third, w, third, color);
        let ix = x + w - bw;
        replace_rect(layer, x, y, third, h, color);
        replace_rect(layer, x + 2.0 * third, y, third, h, color);
        replace_rect(layer, ix, y, third, h, color);
        replace_rect(layer, ix + 2.0 * third, y, third, h, color);
    } else if (flags & (BOX_DASHED | BOX_DOTTED)) != 0 {
        let dash = if (flags & BOX_DOTTED) != 0 {
            bw
        } else {
            3.0 * bw
        };
        let gap = 2.0 * bw;
        dashed_side_layer(layer, x, y, w, bw, color, dash, gap);
        dashed_side_layer(
            layer,
            x,
            bottom,
            w,
            (y + h).ceil() - bottom,
            color,
            dash,
            gap,
        );
        dashed_side_layer(layer, x, top, bw, bottom - top, color, dash, gap);
        dashed_side_layer(
            layer,
            right,
            top,
            (x + w).ceil() - right,
            bottom - top,
            color,
            dash,
            gap,
        );
    } else {
        replace_rect(layer, x, y, w, bw, color);
        replace_rect(layer, x, bottom, w, (y + h).ceil() - bottom, color);
        replace_rect(layer, x, top, bw, bottom - top, color);
        replace_rect(
            layer,
            right,
            top,
            (x + w).ceil() - right,
            bottom - top,
            color,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn dashed_side_layer(
    layer: &mut Bitmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: u32,
    dash: f32,
    gap: f32,
) {
    if w >= h {
        let mut at = x;
        while at < x + w {
            let len = dash.min(x + w - at);
            replace_rect(layer, at, y, len, h, color);
            at += dash + gap;
        }
    } else {
        let mut at = y;
        while at < y + h {
            let len = dash.min(y + h - at);
            replace_rect(layer, x, at, w, len, color);
            at += dash + gap;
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
    fixed: bool,
    next: Option<&Glyph>,
    line: Option<&Line>,
    theme: Option<&Theme>,
) -> Result<()> {
    if (g.flags & GLYPH_HIDDEN) != 0 || g.size <= 0.0 {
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
        canvas, font, scale_ctx, g, color, fixed, false, control, glyph_work,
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
    fixed: bool,
    outline_only: bool,
    control: Option<&Control<'_>>,
    work: &mut usize,
) -> Result<()> {
    check_cancelled(control)?;
    let face_idx = g.font_index;
    let metrics = font.metrics(face_idx)?;
    let sideways = g.flags & GLYPH_SIDEWAYS != 0;
    let vertical = g.flags & GLYPH_VERTICAL != 0;
    let fake_italic = g.flags & GLYPH_ITALIC != 0 && !metrics.is_italic;
    let fake_bold = g.flags & GLYPH_BOLD != 0 && metrics.weight < 600;
    let [_, _, _, _, tx, ty] = crate::text::glyph_matrix(g)?;
    // The SDK places a horizontal outline mask at the nearest integer
    // destination after GPOS offsets. Fixed viewport and color glyphs
    // retain their own image-space transforms.
    let (origin_x, origin_y) = if !fixed && !font.is_color_face(face_idx) {
        ((tx as f32).round(), (ty as f32).round())
    } else {
        (tx as f32, ty as f32)
    };
    let sub_x = ((origin_x - origin_x.floor()) * 4.).round() as i8;
    let sub_y = ((origin_y - origin_y.floor()) * 4.).round() as i8;
    let intrinsic = !outline_only && font.is_color_face(face_idx);
    let embolden = fake_bold && !font.is_color_face(face_idx);
    let key = GlyphCacheKey {
        font_index: face_idx,
        glyph_id: g.glyph,
        size_bits: g.size.to_bits(),
        sub_x,
        sub_y,
        sideways,
        fake_italic,
        embolden,
        color: if intrinsic { color } else { 0 },
        outline_only,
    };
    let raster = font.raster(key, || {
        if intrinsic {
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
                    return svg::render(font, g, color, control).map(Raster::Color);
                }
                FontColorKind::ColrV1 => {
                    return colr::render(font, g, color, control).map(Raster::Color);
                }
                FontColorKind::None => {
                    if let Some(img) =
                        font.glyph_image_with_control(face_idx, g.glyph, g.size, control)?
                    {
                        return Ok(Raster::Color(img));
                    }
                }
            }
        }
        let mask = rasterize_glyph_swash(
            font,
            face_idx,
            g,
            scale_ctx,
            sub_x,
            sub_y,
            sideways,
            fake_italic,
            embolden,
        )?;
        check_cancelled(control)?;
        Ok(Raster::Mask(mask))
    })?;
    match raster.as_ref() {
        Raster::Mask(Some(img)) => {
            *work = work.saturating_add(img.data.len());
            if *work > exreader_core::error::Limits::DEFAULT_WORK_BUDGET {
                return Err(Error::limit("Page glyph work limit exceeded"));
            }
            blit_swash_image(
                canvas,
                img,
                origin_x,
                origin_y,
                color,
                g,
                fake_bold && !embolden,
            )?;
        }
        Raster::Mask(None) => {}
        Raster::Color(img) => {
            let width = f64::from(img.bitmap.width) * f64::from(img.scale);
            let height = f64::from(img.bitmap.height) * f64::from(img.scale);
            *work = work.saturating_add((width * height) as usize);
            if *work > exreader_core::error::Limits::DEFAULT_WORK_BUDGET {
                return Err(Error::limit("Page bitmap glyph work limit exceeded"));
            }
            let (l, t) = (f64::from(img.left), f64::from(img.top));
            let matrix = if sideways {
                [0., width, -height, 0., tx - t, ty + l]
            } else {
                [width, 0., 0., height, tx + l, ty + t]
            };
            let clip = if vertical {
                [0., g.clip_left, canvas.width() as f32, g.clip_right]
            } else {
                [g.clip_left, 0., g.clip_right, canvas.height() as f32]
            };
            canvas.glyph_bitmap(&img.bitmap, matrix, color as u8, clip)?;
            if img.flags & GLYPH_IMAGE_OUTLINE_OVERLAY != 0 {
                draw_ink(
                    canvas, font, scale_ctx, g, color, fixed, true, control, work,
                )?;
            }
        }
        Raster::Layers(layers) => {
            for l in layers {
                let layer = Glyph {
                    glyph: l.glyph,
                    color: l.color,
                    ..*g
                };
                draw_ink(
                    canvas, font, scale_ctx, &layer, l.color, fixed, true, control, work,
                )?;
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn rasterize_glyph_swash(
    font: &FontSet,
    face_idx: usize,
    g: &Glyph,
    scale_ctx: &mut RasterContext,
    sub_x: i8,
    sub_y: i8,
    sideways: bool,
    fake_italic: bool,
    embolden: bool,
) -> Result<Option<SwashImage>> {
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
    let src = font.source(face_idx)?;
    let gid = u16::try_from(g.glyph).map_err(|_| Error::argument("Glyph index out of range"))?;
    // Rotate grid-aligned coverage bytes after scan conversion to
    // preserve the same edge quantization in either writing direction.
    // Synthetic styles are applied before that rotation.
    let rotate_mask = sideways && sub_x == 0 && sub_y == 0;
    let transform =
        (sideways && !rotate_mask).then(|| Transform::rotation(Angle::from_degrees(-90.0)));
    // Page Y increases downwards, but the outline mask has a bottom-left
    // origin. A positive fractional baseline moves ink down the page.
    let offset = Vector::new(f32::from(sub_x) * 0.25, -f32::from(sub_y) * 0.25);
    let fitted = if gid == 0 {
        None
    } else {
        scale_ctx.gray.path(font, face_idx, size, gid)
    };
    if !embolden
        && !fake_italic
        && (!sideways || rotate_mask)
        && let Some(path) = fitted
    {
        return scan_mask(path, offset, rotate_mask);
    }
    let swash_font =
        swash::FontRef::from_index(src.data.as_slice(), src.collection_index() as usize)
            .ok_or_else(|| Error::new(Status::Font, "Cannot initialize outline scaler"))?;
    let coords = font.normalized_coords(face_idx).unwrap_or(&[]);
    // FontRef::from_index assigns a fresh identity on every call. This
    // scale context is local to a single render and FontSet, so a face
    // index is stable for its lifetime. Swash keys size and axis coords
    // separately when reusing the hinter.
    let scale_id = [face_idx as u64, u64::from(src.collection_index())];
    let mut scale = |hint| {
        scale_ctx
            .swash
            .builder_with_id(swash_font, scale_id)
            .size(size)
            .hint(hint)
            .normalized_coords(coords)
            .build()
            .scale_outline(gid)
    };
    // An automatically fitted path already has final grayscale coordinates.
    // For synthesis we only need Swash's layer structure, so avoid a second
    // (LCD) hint pass if an unhinted outline has the same topology.
    let template = fitted.and_then(|(points, verbs)| {
        scale(false).filter(|o| o.verbs() == verbs && o.points().len() == points.len())
    });
    let Some(mut outline) = template.or_else(|| scale(true)) else {
        return Ok(None);
    };
    // Swash applies synthesis to its own layered outline. Use the normal
    // fitted points only when every contour and control point corresponds.
    if let Some((points, verbs)) = fitted
        && outline.verbs() == verbs
        && outline.points().len() == points.len()
    {
        outline.points_mut().copy_from_slice(points);
    }
    // The missing-glyph box has no script or baseline. When the hinter
    // translates a rectangular fallback, finish grid-fitting the nearer
    // horizontal edge, preserving the distance between both edges.
    if gid == 0
        && (!sideways || rotate_mask)
        && let [a, b, c, d] = outline.points_mut()
        && a.y.to_bits() == b.y.to_bits()
        && c.y.to_bits() == d.y.to_bits()
        && a.x.to_bits() == d.x.to_bits()
        && b.x.to_bits() == c.x.to_bits()
    {
        let first = a.y;
        let second = c.y;
        let mut plain = scale_ctx
            .swash
            .builder_with_id(swash_font, scale_id)
            .size(size)
            .hint(false)
            .normalized_coords(coords)
            .build();
        if let Some(mut original) = plain.scale_outline(gid)
            && let [start, _, end, _] = original.points_mut()
            && (first - start.y).abs() > 1. / 64.
            && ((first - start.y) - (second - end.y)).abs() <= 1. / 64.
        {
            let da = first.round() - first;
            let db = second.round() - second;
            let shift = if da.abs() <= db.abs() { da } else { db };
            for point in outline.points_mut() {
                point.y += shift;
            }
        }
    }
    if embolden {
        // Swash expands each side by the supplied radius. Quantize the
        // radius, then skew the resulting contour for combined styles.
        let radius = (crate::text::embolden_strength(g.size) * 32.).floor() / 64.;
        outline.embolden(radius, radius);
    }
    if fake_italic {
        for p in outline.points_mut() {
            p.x += (p.y * 64. * (f32::from(0x366a_u16) / 65_536.)).round() / 64.;
        }
    }
    if let Some(transform) = transform {
        outline.transform(&transform);
    }
    if fake_italic
        && sub_x == 0
        && sub_y == 0
        && let Some(image) = stem::mask(outline.points_mut())
    {
        return Ok(Some(turned_mask(image.data, image.placement, rotate_mask)));
    }
    scan_mask(outline.path(), offset, rotate_mask)
}

fn scan_mask(
    path: impl swash::zeno::PathData,
    offset: Vector,
    rotate_mask: bool,
) -> Result<Option<SwashImage>> {
    let mut mask = Mask::new(path);
    let mut too_large = false;
    mask.origin(Origin::BottomLeft)
        .format(ZenoFormat::Alpha)
        .offset(offset)
        .render_offset(offset)
        .inspect(|_, w, h| too_large = w.max(h) > 8192 || u64::from(w) * u64::from(h) > 16_777_216);
    if too_large {
        return Err(Error::limit("Outline raster exceeds glyph surface limits"));
    }
    let (data, placement) = mask.render();
    Ok(Some(turned_mask(data, placement, rotate_mask)))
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
    fake_bold: bool,
) -> Result<()> {
    let dx = (origin_x.floor() as i32).saturating_add(img.placement.left);
    let dy = (origin_y.floor() as i32).saturating_sub(img.placement.top);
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
    canvas.blend_alpha_mask(dx, dy, mw, mh, &img.data, color, clip_rect)?;
    if fake_bold {
        canvas.blend_alpha_mask(
            dx.saturating_add(1),
            dy,
            mw,
            mh,
            &img.data,
            color,
            clip_rect,
        )?;
    }
    Ok(())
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
