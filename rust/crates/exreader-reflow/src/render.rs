// SPDX-License-Identifier: MIT

//! Reflow page rasterization via `swash`, supporting anti-aliased outlines,
//! COLR/CBDT/sbix color glyphs, synthetic bold/italic, vertical/sideways/tate-chu-yoko
//! transforms, decorations, bilinear images, translucent border layers, themes,
//! and publication warmup mirroring `include/exr/render.h` and `src/raster.c`.
//!
//! If no font is attached to either the layout or the render call, blank,
//! whitespace-only, and box/image-only pages still render normally, while
//! visible text glyphs return [`Status::Font`] instead of producing a blank image.

use std::collections::HashMap;
use std::sync::Arc;

use exreader_core::bitmap::{Bitmap, PixelFormat};
use exreader_core::error::{Control, Error, Result, Status, check_cancelled};
use swash::scale::image::{Content, Image as SwashImage};
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::zeno::{Angle, Format as ZenoFormat, Transform, Vector};

use crate::graphics::{Canvas, CanvasConfig, sample_rgba_bilinear};
use crate::layout::{
    BOX_BORDER, BOX_DASHED, BOX_DOTTED, BOX_DOUBLE, BOX_IMAGE_PLACEHOLDER, BoxKind, Layout,
    LayoutBox, LayoutConfig, Line, PaintKind,
};
use crate::pager::{Pager, Publication};
use crate::text::{
    FontSet, GLYPH_BOLD, GLYPH_COMBINED, GLYPH_HIDDEN, GLYPH_ITALIC, GLYPH_MISSING, GLYPH_SIDEWAYS,
    GLYPH_STRIKE, GLYPH_UNDERLINE, GLYPH_VERTICAL, Glyph,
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

/// Render a page to an opaque-white RGBA bitmap (`exr_render_page`).
pub fn render_page(layout: &Layout, font: Option<&FontSet>, page: usize) -> Result<Bitmap> {
    render_page_background(layout, font, page, 4, 0xffff_ffff, None)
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
struct GlyphCacheKey {
    font_index: usize,
    glyph_id: u32,
    size_bits: u32,
    sub_x: i8,
    sub_y: i8,
    sideways: bool,
    fake_italic: bool,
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
    check_cancelled(control)?;

    let w = layout.width().ceil().max(1.0) as u32;
    let h = layout.height().ceil().max(1.0) as u32;
    let mut canvas = Canvas::create(&CanvasConfig {
        width: w,
        height: h,
        channels,
        background: background_rgba,
        mask_budget: 64 * 1024 * 1024,
    })?;

    let eff_font = caller_font.or_else(|| layout.font().map(Arc::as_ref));
    let mut scale_ctx = ScaleContext::new();
    let mut glyph_cache: HashMap<GlyphCacheKey, Option<SwashImage>> = HashMap::new();

    // Paint selection highlights beneath ink.
    if let Some(th) = theme {
        for r in selection_rects {
            canvas.fill_rect(r[0], r[1], r[2], r[3], th.selection)?;
        }
    }

    if let Some(paints) = layout.paints(page) {
        // Positioned layout preserves explicit caller paint order and groups border layers.
        let mut i = 0usize;
        while i < paints.len() {
            if i.trailing_zeros() >= 6 {
                check_cancelled(control)?;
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
                        &mut glyph_cache,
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
            if i.trailing_zeros() >= 5 {
                check_cancelled(control)?;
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
            if li.trailing_zeros() >= 4 {
                check_cancelled(control)?;
            }
            let slice = &all_glyphs[line.glyph_start..line.glyph_start + line.glyph_count];
            for (gi, g) in slice.iter().enumerate() {
                let next = slice.get(gi + 1);
                draw_glyph(
                    &mut canvas,
                    eff_font,
                    &mut scale_ctx,
                    &mut glyph_cache,
                    g,
                    next,
                    Some(line),
                    theme,
                )?;
            }
        }
    }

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
            canvas.draw_image_rect(bm, b.x, b.y, b.width, b.height, 1.0, true, control)?;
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
    canvas.fill_rect(b.x, b.y, b.width, bw, color)?;
    canvas.fill_rect(b.x, b.y + b.height - bw, b.width, bw, color)?;
    canvas.fill_rect(b.x, b.y + bw, bw, (b.height - 2.0 * bw).max(0.0), color)?;
    canvas.fill_rect(
        b.x + b.width - bw,
        b.y + bw,
        bw,
        (b.height - 2.0 * bw).max(0.0),
        color,
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_glyph(
    canvas: &mut Canvas,
    font_opt: Option<&FontSet>,
    scale_ctx: &mut ScaleContext,
    glyph_cache: &mut HashMap<GlyphCacheKey, Option<SwashImage>>,
    g: &Glyph,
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
    let face_idx = g.font_index.min(font.count().saturating_sub(1));
    let Ok(metrics) = font.metrics(face_idx) else {
        return Ok(());
    };

    // Draw missing-glyph tofu box if no face covered the scalar.
    if (g.flags & GLYPH_MISSING) != 0 && g.glyph == 0 {
        let bx = if (g.flags & GLYPH_VERTICAL) != 0 {
            g.x - g.size * 0.35
        } else {
            g.x + g.size * 0.1
        };
        let by = if (g.flags & GLYPH_VERTICAL) != 0 {
            g.baseline + g.size * 0.1
        } else {
            g.baseline - g.size * 0.75
        };
        let bw = (g.size * 0.65).max(3.0);
        let bh = (g.size * 0.75).max(3.0);
        let t = (g.size / 14.0).max(1.0);
        canvas.fill_rect(bx, by, bw, t, color)?;
        canvas.fill_rect(bx, by + bh - t, bw, t, color)?;
        canvas.fill_rect(bx, by, t, bh, color)?;
        canvas.fill_rect(bx + bw - t, by, t, bh, color)?;
        return Ok(());
    }

    let vertical = (g.flags & GLYPH_VERTICAL) != 0;
    let sideways = (g.flags & GLYPH_SIDEWAYS) != 0;
    let combined = (g.flags & GLYPH_COMBINED) != 0;
    let fake_italic = (g.flags & GLYPH_ITALIC) != 0 && !metrics.is_italic;
    let fake_bold = (g.flags & GLYPH_BOLD) != 0 && metrics.weight < 600;

    let (origin_x, origin_y) = if vertical && !combined {
        if sideways {
            (g.x - g.size * 0.25 + g.offset_y, g.baseline + g.offset_x)
        } else {
            (
                g.x - g.size * 0.5 + g.offset_x,
                g.baseline + metrics.ascent_em * g.size - g.offset_y,
            )
        }
    } else if combined {
        (g.x + g.offset_x, g.baseline + g.size * 0.9 - g.offset_y)
    } else {
        (g.x + g.offset_x, g.baseline - g.offset_y)
    };
    let sub_x = (origin_x.fract() * 4.0).round() as i8;
    let sub_y = (origin_y.fract() * 4.0).round() as i8;
    let key = GlyphCacheKey {
        font_index: face_idx,
        glyph_id: g.glyph,
        size_bits: g.size.to_bits(),
        sub_x,
        sub_y,
        sideways,
        fake_italic,
    };

    if let Some(cached) = glyph_cache.get(&key) {
        font.record_glyph_cache(true, false);
        if let Some(img) = cached {
            blit_swash_image(canvas, img, origin_x, origin_y, color, g, fake_bold)?;
        }
    } else {
        let evicted = glyph_cache.len() >= 4_096;
        if evicted {
            glyph_cache.clear();
        }
        font.record_glyph_cache(false, evicted);
        let rendered = rasterize_glyph_swash(
            font,
            face_idx,
            g,
            scale_ctx,
            sub_x,
            sub_y,
            sideways,
            fake_italic,
        );
        if let Some(ref img) = rendered {
            blit_swash_image(canvas, img, origin_x, origin_y, color, g, fake_bold)?;
        }
        glyph_cache.insert(key, rendered);
    }

    // Decorations (underline / strikethrough).
    if (g.flags & (GLYPH_UNDERLINE | GLYPH_STRIKE)) != 0 {
        draw_decoration(
            canvas,
            g,
            next,
            line,
            metrics.underline_pos_em,
            metrics.underline_thickness_em,
            metrics.strike_pos_em,
            metrics.strike_thickness_em,
            color,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn rasterize_glyph_swash(
    font: &FontSet,
    face_idx: usize,
    g: &Glyph,
    scale_ctx: &mut ScaleContext,
    sub_x: i8,
    sub_y: i8,
    sideways: bool,
    fake_italic: bool,
) -> Option<SwashImage> {
    let src = font.source(face_idx).ok()?;
    let swash_font = swash::FontRef::from_index(src.data.as_slice(), src.face_index as usize)?;
    let coords = font.normalized_coords(face_idx).unwrap_or(&[]);
    let gid = u16::try_from(g.glyph).ok()?;
    let mut scaler = scale_ctx
        .builder(swash_font)
        .size(g.size.max(1.0))
        .hint(true)
        .normalized_coords(coords)
        .build();
    let transform = match (sideways, fake_italic) {
        (true, true) => Some(
            Transform::skew(Angle::from_degrees(14.0), Angle::from_degrees(0.0))
                .then_rotate(Angle::from_degrees(-90.0)),
        ),
        (true, false) => Some(Transform::rotation(Angle::from_degrees(-90.0))),
        (false, true) => Some(Transform::skew(
            Angle::from_degrees(14.0),
            Angle::from_degrees(0.0),
        )),
        (false, false) => None,
    };
    let offset = Vector::new(f32::from(sub_x) * 0.25, f32::from(sub_y) * 0.25);
    let has_cbdt = font.has_cbdt_tables(face_idx);
    if has_cbdt && let Ok(Some(cbdt)) = font.glyph_image(face_idx, g.glyph, g.size) {
        let mut img = SwashImage::new();
        img.content = Content::Color;
        img.placement = swash::zeno::Placement {
            left: cbdt.left.round() as i32,
            top: (-cbdt.top).round() as i32,
            width: cbdt.bitmap.width,
            height: cbdt.bitmap.height,
        };
        img.data = cbdt.bitmap.pixels;
        return Some(img);
    }
    let sources: &[Source] = if has_cbdt {
        &[Source::ColorOutline(0), Source::Outline]
    } else {
        &[
            Source::ColorOutline(0),
            Source::ColorBitmap(StrikeWith::BestFit),
            Source::Outline,
        ]
    };
    Render::new(sources)
        .format(ZenoFormat::Alpha)
        .offset(offset)
        .transform(transform)
        .render(&mut scaler, gid)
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
    let dx = origin_x.floor() as i32 + img.placement.left;
    let dy = origin_y.floor() as i32 - img.placement.top;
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
    match img.content {
        Content::Color => {
            if let Ok(bm) = Bitmap::from_raw(mw, mh, mw * 4, 4, img.data.clone()) {
                let alpha = f64::from(color & 0xff) / 255.0;
                canvas.draw_image_rect(
                    &bm, dx as f32, dy as f32, mw as f32, mh as f32, alpha, false, None,
                )?;
            }
        }
        Content::Mask | Content::SubpixelMask => {
            let alpha_buf = if img.content == Content::SubpixelMask {
                // Convert RGB subpixel coverage into average scalar alpha for straight RGBA output.
                img.data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| ((u16::from(c[0]) + u16::from(c[1]) + u16::from(c[2])) / 3) as u8)
                    .collect()
            } else {
                img.data.clone()
            };
            canvas.blend_alpha_mask(dx, dy, mw, mh, &alpha_buf, color, clip_rect)?;
            if fake_bold {
                canvas.blend_alpha_mask(dx + 1, dy, mw, mh, &alpha_buf, color, clip_rect)?;
            }
        }
    }
    let _ = sample_rgba_bilinear;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_decoration(
    canvas: &mut Canvas,
    g: &Glyph,
    next: Option<&Glyph>,
    line: Option<&Line>,
    u_pos_em: f32,
    u_thk_em: f32,
    s_pos_em: f32,
    s_thk_em: f32,
    color: u32,
) -> Result<()> {
    let deco_mask = GLYPH_UNDERLINE | GLYPH_STRIKE;
    let thickness = (u_thk_em * g.size).clamp(1.0, (g.size / 6.0).max(1.0));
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
        let y = g.baseline - u_pos_em * g.size;
        canvas.fill_rect(left, y, (right - left).max(0.0), thickness, color)?;
    }
    if (g.flags & GLYPH_STRIKE) != 0 {
        let st = (s_thk_em * g.size).clamp(1.0, (g.size / 6.0).max(1.0));
        let y = g.baseline - s_pos_em * g.size;
        canvas.fill_rect(left, y, (right - left).max(0.0), st, color)?;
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
