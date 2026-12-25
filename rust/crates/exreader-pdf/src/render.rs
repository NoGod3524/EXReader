// SPDX-License-Identifier: MIT

//! Full-page and tile/viewport PDF rendering via pure-Rust `hayro` 0.10.

use exreader_core::bitmap::{Bitmap, PixelFormat};
use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use exreader_core::fixed::{RenderOptions, TileRect};
use exreader_core::viewport::{PageGeometry, Viewport};
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::page::Page;
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::{AlphaColor, Srgb};
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings, render_into};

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
    render_cached(
        page,
        geometry,
        scale,
        tile,
        options,
        interpreter_settings,
        control,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_cached(
    page: &Page<'_>,
    geometry: &PageGeometry,
    scale: f64,
    tile: Option<TileRect>,
    options: &RenderOptions,
    interpreter_settings: &InterpreterSettings,
    control: Option<&Control<'_>>,
    slot: Option<&std::sync::OnceLock<crate::validate::ContentWork>>,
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
    let work = crate::validate::checked_work(page, slot, control)?;
    let pixels = rgba_bytes / 4;
    let budget = if options.work_budget == 0 {
        Limits::DEFAULT_WORK_BUDGET
    } else {
        options.work_budget
    };
    // Preflight counts output pixels, decoded source image pixels and operators.
    let charge = pixels
        .saturating_add(work.image_pixels)
        .saturating_add(work.operators);
    if charge > budget {
        return Err(Error::limit("PDF page render work budget exceeded"));
    }
    if work.soft_mask && options.mask_budget != 0 && pixels > options.mask_budget {
        return Err(Error::limit("PDF soft mask budget exceeded"));
    }
    if (work.group || work.soft_mask)
        && options.layer_budget > 0
        && rgba_bytes > options.layer_budget
    {
        return Err(Error::limit("Group depth/byte budget exceeded"));
    }

    let (render_w, render_h, crop_origin, transform) = if let Some(rect) = tile
        && options.work_budget == 0
        && options.mask_budget == 0
        && options.layer_budget == 0
        && let Ok((fw, fh)) = base_view.pixel_size()
        && let Some(full_pixels) = (fw as usize).checked_mul(fh as usize)
        && full_pixels <= 512 * 512
        && full_pixels
            .saturating_add(work.image_pixels)
            .saturating_add(work.operators)
            <= budget
    {
        (fw, fh, Some(rect), Affine::new(base_view.matrix))
    } else {
        (pixel_w, pixel_h, None, Affine::new(view.matrix))
    };

    let w_u16 = u16::try_from(render_w)
        .map_err(|_| Error::limit("Render width exceeds backend ceiling"))?;
    let h_u16 = u16::try_from(render_h)
        .map_err(|_| Error::limit("Render height exceeds backend ceiling"))?;

    let mut ctx = RenderContext::new(w_u16, h_u16);
    let cache = RenderCache::new();
    let render_settings = RenderSettings::default();

    check_cancelled(control)?;
    render_into(
        page,
        &cache,
        interpreter_settings,
        &render_settings,
        &mut ctx,
        transform,
    );
    check_cancelled(control)?;
    ctx.flush();
    check_cancelled(control)?;

    let [br, bg, bb, ba] = options.background.to_be_bytes();
    let bg_color = AlphaColor::<Srgb>::from_rgba8(br, bg, bb, ba);
    let mut pixmap = Pixmap::new(w_u16, h_u16);
    ctx.render_with(
        &mut pixmap,
        &mut Resources::default(),
        RasterizerSettings {
            target_init: TargetInit::Clear(bg_color),
            ..Default::default()
        },
    );

    check_cancelled(control)?;
    let mut rgba = if let Some(rect) = crop_origin {
        let src = pixmap.data_as_u8_slice();
        let full_stride = (render_w as usize) * 4;
        let row_bytes = (rect.width as usize) * 4;
        let x_off = (rect.x as usize) * 4;
        let mut cropped = Vec::with_capacity(rgba_bytes);
        for row in 0..(rect.height as usize) {
            let start = (rect.y as usize + row) * full_stride + x_off;
            cropped.extend_from_slice(&src[start..start + row_bytes]);
        }
        cropped
    } else {
        pixmap.data_as_u8_slice().to_vec()
    };
    for chunk in rgba.chunks_mut(256 * 1024) {
        check_cancelled(control)?;
        unpremultiply_rgba_in_place(chunk);
    }
    let bitmap = Bitmap::from_raw(pixel_w, pixel_h, stride, 4, rgba)?;
    let output = match format {
        PixelFormat::Rgba8 => bitmap,
        PixelFormat::Gray8 => bitmap.to_gray()?,
    };
    poll_control(control, Stage::Render, 1, 1)?;
    Ok(output)
}

fn unpremultiply_rgba_in_place(pixels: &mut [u8]) {
    for px in pixels.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            let af = f32::from(a);
            px[0] = ((f32::from(px[0]) * 255.0) / af).round().clamp(0.0, 255.0) as u8;
            px[1] = ((f32::from(px[1]) * 255.0) / af).round().clamp(0.0, 255.0) as u8;
            px[2] = ((f32::from(px[2]) * 255.0) / af).round().clamp(0.0, 255.0) as u8;
        }
    }
}
