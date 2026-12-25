// SPDX-License-Identifier: MIT

//! Reference pixels from the public C canvas using uncompressed RGBA layers.

use exreader_core::bitmap::Bitmap;
use exreader_pdf::renderer::{MASK_GRAY, PdfCanvas, PdfCanvasConfig, PdfDevice, PdfImageLayer};

fn layer(pixels: [u8; 16], interpolate: bool) -> PdfImageLayer {
    PdfImageLayer {
        bitmap: Bitmap {
            width: 2,
            height: 2,
            stride: 8,
            channels: 4,
            pixels: pixels.to_vec(),
        },
        interpolate,
        mask: None,
        mask_mode: MASK_GRAY,
        matte: None,
    }
}

fn image() -> PdfImageLayer {
    // The transparent texel has a nonzero red channel. Interpolating
    // straight colour would bleed it into the adjacent opaque pixels.
    layer(
        [
            238, 52, 61, 255, 51, 220, 40, 95, 191, 47, 3, 0, 18, 90, 254, 240,
        ],
        true,
    )
}

fn mask() -> PdfImageLayer {
    layer(
        [
            81, 81, 81, 255, 234, 234, 234, 255, 18, 18, 18, 255, 150, 150, 150, 255,
        ],
        false,
    )
}

const SCALE: [f64; 6] = [3., 0., 0., 2., 0., 0.];

fn render(layer: &PdfImageLayer, matrix: [f64; 6], width: u32) -> Bitmap {
    let mut canvas = PdfCanvas::create(
        &PdfCanvasConfig {
            width,
            height: 2,
            channels: 4,
            background: 0x376a_99ff,
            mask_budget: 0,
            layer_budget: 0,
            work_budget: 0,
        },
        None,
    )
    .unwrap();
    canvas.image(layer, None, matrix, 0.875).unwrap();
    canvas.take().unwrap()
}

fn check(layer: &PdfImageLayer, mut matrix: [f64; 6], reference: [u32; 6]) {
    let full = render(layer, matrix, 3);
    matrix[4] -= 1.;
    let tile = render(layer, matrix, 2);
    for y in 0..2 {
        for x in 0..3 {
            let pixel = full.pixel_rgba(x, y).unwrap();
            assert_eq!(
                u32::from_be_bytes(pixel),
                reference[(3 * y + x) as usize],
                "pixel ({x}, {y})"
            );
            if x > 0 {
                assert_eq!(tile.pixel_rgba(x - 1, y).unwrap(), pixel);
            }
        }
    }
}

#[test]
fn premultiplied_bilinear_samples_are_averaged_before_quantization() {
    check(
        &image(),
        SCALE,
        [
            0xc341_53ff,
            0x7a65_6bff,
            0x3289_83ff,
            0x4b64_8fff,
            0x3463_b6ff,
            0x1c63_ddff,
        ],
    );
}

#[test]
fn nearest_mask_and_bilinear_colour_use_independent_subpixel_taps() {
    let mut src = image();
    src.mask = Some(Box::new(mask()));
    check(
        &src,
        [2.5, 0.25, -0.25, 1.5, 0.25, 0.1],
        [
            0x625d_83ff,
            0x4c6a_8aff,
            0x3672_93ff,
            0x376a_99ff,
            0x3168_abff,
            0x2f68_adff,
        ],
    );
    src.matte = Some([0.25, 0.5, 0.75]);
    check(
        &src,
        SCALE,
        [
            0x6850_74ff,
            0x6162_76ff,
            0x3288_82ff,
            0x3969_98ff,
            0x3363_a6ff,
            0x1e5d_c7ff,
        ],
    );
}

#[test]
fn masked_rgb_rounds_once_before_blending_with_the_destination() {
    let mut src = image();
    for pixel in src.bitmap.pixels.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    src.mask = Some(Box::new(mask()));
    check(
        &src,
        SCALE,
        [
            0x685b_7dff,
            0x5d7c_67ff,
            0x31b9_54ff,
            0x4066_90ff,
            0x4064_97ff,
            0x266a_bfff,
        ],
    );
}

#[test]
fn masked_sampling_obeys_exact_work_budget_and_cancellation() {
    use exreader_core::error::{Control, Status};
    use std::cell::Cell;
    let mut src = image();
    src.mask = Some(Box::new(mask()));
    // Six output pixels, each with one bilinear and one nearest layer.
    let mut config = PdfCanvasConfig {
        width: 3,
        height: 2,
        channels: 4,
        background: 0,
        mask_budget: 0,
        layer_budget: 0,
        work_budget: 6 * (24 + 12),
    };
    let mut exact = PdfCanvas::create(&config, None).unwrap();
    exact.image(&src, None, SCALE, 1.).unwrap();
    config.work_budget -= 1;
    let mut short = PdfCanvas::create(&config, None).unwrap();
    assert_eq!(
        short.image(&src, None, SCALE, 1.).unwrap_err().status,
        Status::Limit
    );

    config.work_budget += 1;
    let stop = Cell::new(false);
    let cancelled = || stop.get();
    let control = Control {
        cancelled: Some(&cancelled),
        progress: None,
    };
    let mut stopped = PdfCanvas::create(&config, Some(&control)).unwrap();
    stop.set(true);
    assert_eq!(
        stopped.image(&src, None, SCALE, 1.).unwrap_err().status,
        Status::Cancelled
    );
}
