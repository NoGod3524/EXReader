// SPDX-License-Identifier: MIT
//! Group opacity, compound paints and knockout shape at an RGBA8 compositing boundary.

use exreader_core::bitmap::Bitmap;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::renderer::{
    DRAW_FILL, DRAW_STROKE, GROUP_ISOLATED, GROUP_KNOCKOUT, PdfBlendMode, PdfCanvas,
    PdfCanvasConfig, PdfDevice, PdfFillRule, PdfPathStyle,
};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use hayro_interpret::kurbo::{BezPath, Rect, Shape};

const IDENTITY: [f64; 6] = [1., 0., 0., 1., 0., 0.];

fn preview(data: &[u8]) -> Bitmap {
    let doc = PdfDocument::open_reader_memory(data, &PdfOpenOptions::default(), None).unwrap();
    doc.render(0, 192. / 256., &RenderOptions::default(), None)
        .unwrap()
}

// In addition to the edge probes, check all sixteen blend modes against
// the native SDK's packed RGBA output at extent 192.
fn rgba_fnv1a(bitmap: &Bitmap) -> u64 {
    bitmap
        .pixels
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |hash, &b| {
            (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        })
}

#[test]
fn compound_preview_preserves_fill_coverage_with_a_clear_stroke() {
    let bitmap = preview(include_bytes!(
        "../../../../tests/fixtures/pdf-blend/compound.pdf"
    ));
    assert_eq!((bitmap.width, bitmap.height), (192, 36));
    // In the middle row the stroke is transparent. The corner has 64
    // levels of fill coverage and the vertical edge has 128. Both weight
    // the fully covered blend against the original backdrop.
    for (x, y, expected) in [
        (1, 13, [121, 122, 155, 255]),
        (13, 13, [101, 122, 155, 255]),
        (37, 13, [106, 122, 160, 255]),
        (37, 17, [111, 105, 142, 255]),
    ] {
        assert_eq!(bitmap.pixel_rgba(x, y), Some(expected), "({x}, {y})");
    }
    assert_eq!(rgba_fnv1a(&bitmap), 0xa26f_353c_719b_f425);
}

#[test]
fn primitives_preview_rasterizes_blended_rectangular_glyphs_as_outlines() {
    let bitmap = preview(include_bytes!(
        "../../../../tests/fixtures/pdf-blend/primitives.pdf"
    ));
    assert_eq!((bitmap.width, bitmap.height), (192, 108));
    // The right edge of A covers 0.9 pixels. Using rectangle area in
    // place of glyph scanlines can round the coverage to 229 instead of
    // 230 at some translations. Check Multiply, Screen and Overlay.
    for (x, expected) in [
        (21, [87, 73, 70, 255]),
        (33, [176, 133, 145, 255]),
        (45, [108, 89, 98, 255]),
    ] {
        assert_eq!(bitmap.pixel_rgba(x, 27), Some(expected), "x={x}");
    }
    assert_eq!(rgba_fnv1a(&bitmap), 0x70c2_a2f3_b8e9_a20d);
}

fn white_canvas() -> PdfCanvas<'static> {
    PdfCanvas::create(
        &PdfCanvasConfig {
            width: 4,
            height: 4,
            channels: 4,
            background: 0xffff_ffff,
            mask_budget: 0,
            layer_budget: 0,
            work_budget: 0,
        },
        None,
    )
    .unwrap()
}

fn fill(canvas: &mut PdfCanvas<'_>, color: u32) {
    let path: BezPath = Rect::new(0., 0., 4., 4.).to_path(0.1);
    let style = PdfPathStyle {
        fill: color,
        ..PdfPathStyle::default()
    };
    canvas.path(&path, IDENTITY, &style, None).unwrap();
}

#[test]
fn isolated_group_rounds_the_product_of_opacity_and_source_alpha() {
    // The public C canvas rounds 11 * 0.5 to six alpha levels before
    // compositing over white. Rounding the group opacity first changes RGB.
    for (alpha, opacity, expected) in [
        (11, 0.5, [249, 250, 251, 255]),
        (128, 0.4, [208, 214, 221, 255]),
        (245, 0.63, [112, 132, 153, 255]),
    ] {
        let mut canvas = white_canvas();
        canvas
            .begin_group(opacity, PdfBlendMode::Normal, GROUP_ISOLATED)
            .unwrap();
        fill(&mut canvas, 0x1234_5600 | alpha);
        canvas.end_layer(true).unwrap();
        let bitmap = canvas.take().unwrap();
        assert_eq!(bitmap.pixels.as_chunks::<4>().0, &[expected; 16]);
    }
}

#[test]
fn transparent_isolated_child_still_knocks_out_earlier_paint() {
    let mut canvas = white_canvas();
    canvas
        .begin_group(1., PdfBlendMode::Normal, GROUP_ISOLATED | GROUP_KNOCKOUT)
        .unwrap();
    fill(&mut canvas, 0xff00_00ff);
    canvas
        .begin_group(1., PdfBlendMode::Normal, GROUP_ISOLATED)
        .unwrap();
    fill(&mut canvas, 0x0000_ff00);
    canvas.end_layer(true).unwrap();
    canvas.end_layer(true).unwrap();
    let bitmap = canvas.take().unwrap();
    assert_eq!(bitmap.pixels.as_chunks::<4>().0, &[[255; 4]; 16]);
}

#[test]
fn compound_blends_each_color_before_applying_clip_and_soft_mask() {
    let mut canvas = white_canvas();
    fill(&mut canvas, 0x3366_99ff);
    canvas.blend(PdfBlendMode::Difference).unwrap();
    let clip = Rect::new(0., 1.5, 4., 4.).to_path(0.1);
    canvas
        .clip(&clip, IDENTITY, PdfFillRule::NonZero, false)
        .unwrap();
    let mut mask = [0; 16];
    mask[4..8].copy_from_slice(&[0, 255, 128, 255]);
    canvas.soft_mask(Some(&mask), 4, 4).unwrap();
    let path = Rect::new(-2., 1., 6., 6.).to_path(0.1);
    let style = PdfPathStyle {
        fill: 0xff00_00ff,
        stroke: 0x00ff_00ff,
        flags: DRAW_FILL | DRAW_STROKE,
        ..PdfPathStyle::default()
    };
    canvas.path(&path, IDENTITY, &style, None).unwrap();
    let bitmap = canvas.take().unwrap();
    // Difference produces [204, 102, 153] for red and [51, 153, 153] for
    // green against the original backdrop. Row 1 has full fill, half stroke
    // and half clip. Only the soft mask varies between neighboring pixels.
    assert_eq!(bitmap.pixel_rgba(0, 1), Some([51, 102, 153, 255]));
    assert_eq!(bitmap.pixel_rgba(1, 1), Some([89, 115, 153, 255]));
    assert_eq!(bitmap.pixel_rgba(2, 1), Some([70, 108, 153, 255]));
    assert_eq!(bitmap.pixel_rgba(3, 1), Some([89, 115, 153, 255]));
}

#[test]
fn transparent_compound_keeps_both_shapes_only_when_both_paints_are_clear() {
    for (stroke, edge, interior) in [
        (0x0000_ff00, [255, 128, 128, 255], [255; 4]),
        (0x0000_ffff, [127, 0, 128, 255], [255, 0, 0, 255]),
    ] {
        let mut canvas = white_canvas();
        canvas
            .begin_group(1., PdfBlendMode::Normal, GROUP_ISOLATED | GROUP_KNOCKOUT)
            .unwrap();
        fill(&mut canvas, 0xff00_00ff);
        let path = Rect::new(1., -2., 6., 6.).to_path(0.1);
        let style = PdfPathStyle {
            fill: 0x00ff_0000,
            stroke,
            flags: DRAW_FILL | DRAW_STROKE,
            ..PdfPathStyle::default()
        };
        canvas.path(&path, IDENTITY, &style, None).unwrap();
        canvas.end_layer(true).unwrap();
        let bitmap = canvas.take().unwrap();
        assert_eq!(bitmap.pixel_rgba(0, 1), Some(edge));
        assert_eq!(bitmap.pixel_rgba(2, 1), Some(interior));
    }
}
