// SPDX-License-Identifier: MIT

//! Full-page and tile/viewport PDF rendering via the pure-Rust ISO 32000
//! PDF interpreter and compositing engine in [`crate::renderer`].

use exreader_core::bitmap::{Bitmap, PixelFormat};
use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use exreader_core::fixed::{RenderOptions, TileRect};
use exreader_core::viewport::{PageGeometry, Viewport};
use hayro_interpret::InterpreterSettings;
use hayro_interpret::kurbo::BezPath;
use hayro_syntax::page::Page;

use crate::renderer::interpreter::{InterpretOptions, PageTarget, interpret_page};
use crate::renderer::surface::{PdfCanvas, PdfCanvasConfig, PdfDevice, PdfFillRule};

mod cache;
mod shared;
pub(crate) use cache::{ImageKey, MAX_IMAGE_BYTES, PageCache};
pub(crate) use shared::{FontChecks, SharedFonts};

/// Render a page or viewport tile to a straight-RGBA or grayscale [`Bitmap`].
pub fn render_page_or_tile(
    page: &Page<'_>,
    geometry: &PageGeometry,
    scale: f64,
    tile: Option<TileRect>,
    options: &RenderOptions,
    interpreter_settings: &InterpreterSettings,
    control: Option<&Control<'_>>,
) -> Result<Bitmap> {
    render_with_policy(
        false,
        page,
        geometry,
        scale,
        tile,
        options,
        interpreter_settings,
        control,
        None,
        &SharedFonts::default(),
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_with_policy(
    native_reader: bool,
    page: &Page<'_>,
    geometry: &PageGeometry,
    scale: f64,
    tile: Option<TileRect>,
    options: &RenderOptions,
    interpreter_settings: &InterpreterSettings,
    control: Option<&Control<'_>>,
    cache: Option<&PageCache>,
    fonts: &SharedFonts,
    font_checks: Option<&FontChecks>,
) -> Result<Bitmap> {
    poll_control(control, Stage::Render, 0, 1)?;
    let format = PixelFormat::from_channels(options.channels)?;
    let base_view = Viewport::new(geometry, scale)?;
    let view = match tile {
        Some(rect) => base_view.crop_tile(rect.x, rect.y, rect.width, rect.height)?,
        None => base_view,
    };

    let (pixel_w, pixel_h) = match tile {
        Some(rect) => {
            if rect.width > Limits::MAX_BITMAP_DIM || rect.height > Limits::MAX_BITMAP_DIM {
                return Err(Error::limit(format!(
                    "Fixed page bitmap dimensions exceed {}",
                    Limits::MAX_BITMAP_DIM
                )));
            }
            (rect.width, rect.height)
        }
        None => view.pixel_size()?,
    };

    let stride = pixel_w
        .checked_mul(4)
        .ok_or_else(|| Error::limit("Render buffer stride overflows"))?;
    let rgba_bytes = (stride as usize)
        .checked_mul(pixel_h as usize)
        .ok_or_else(|| Error::limit("Render buffer size overflows"))?;
    if rgba_bytes > Limits::MAX_BITMAP_BYTES {
        return Err(Error::limit("Rendered bitmap exceeds 64 MiB pixel budget"));
    }

    let mut canvas = PdfCanvas::for_page(
        &PdfCanvasConfig {
            width: pixel_w,
            height: pixel_h,
            channels: 4,
            background: options.background,
            mask_budget: options.mask_budget,
            layer_budget: options.layer_budget,
            work_budget: options.work_budget,
        },
        control,
    )?;

    check_cancelled(control)?;
    canvas.tile_origin = Some(tile.map_or((0, 0), |t| (t.x, t.y)));
    let grid = tile
        .filter(|rect| {
            rect.x != 0
                || rect.y != 0
                || base_view.pixel_size().ok() != Some((rect.width, rect.height))
        })
        .map(|rect| crate::renderer::interpreter::ImageGrid {
            matrix: base_view.matrix,
            origin: [rect.x, rect.y],
        });
    if let Some(grid) = grid {
        canvas.image_origin = grid.origin;
    }
    // Clip to the intersected page CropBox/MediaBox so fractional page bounds
    // match exact edge coverage (e.g. CropBox [2 1 5.5 2.5]).
    let [bx0, by0, bx1, by1] = geometry.bounds;
    let mut crop_path = BezPath::new();
    crop_path.move_to((bx0, by0));
    crop_path.line_to((bx1, by0));
    crop_path.line_to((bx1, by1));
    crop_path.line_to((bx0, by1));
    crop_path.close_path();
    canvas.clip(&crop_path, view.matrix, PdfFillRule::NonZero, false)?;

    canvas.glyph_masks = fonts.take_glyphs();
    let target = match cache {
        Some(cache) => PageTarget::Cached(&mut canvas, cache),
        None => PageTarget::Device(&mut canvas),
    };
    let result = interpret_page(
        page,
        view.matrix,
        target,
        &InterpretOptions {
            native_reader,
            tile: grid,
            settings: interpreter_settings,
            font_checks,
            control,
        },
    );
    fonts.put_glyphs(std::mem::take(&mut canvas.glyph_masks));
    result?;
    check_cancelled(control)?;

    let bitmap = canvas.take()?;
    let output = match format {
        PixelFormat::Rgba8 => bitmap,
        PixelFormat::Gray8 => rgba_to_gray8(&bitmap, control)?,
    };
    poll_control(control, Stage::Render, 1, 1)?;
    Ok(output)
}

fn rgba_to_gray8(rgba: &Bitmap, control: Option<&Control<'_>>) -> Result<Bitmap> {
    let w = rgba.width;
    let h = rgba.height;
    let mut gray = Vec::with_capacity((w as usize).saturating_mul(h as usize));
    for (y, row) in rgba.pixels.chunks_exact(rgba.stride as usize).enumerate() {
        if y.is_multiple_of(64) {
            check_cancelled(control)?;
        }
        for px in row[..(w as usize * 4)].as_chunks::<4>().0 {
            let lum =
                (77 * u32::from(px[0]) + 150 * u32::from(px[1]) + 29 * u32::from(px[2]) + 128) >> 8;
            gray.push(lum as u8);
        }
    }
    Bitmap::from_raw(w, h, w, 1, gray)
}
