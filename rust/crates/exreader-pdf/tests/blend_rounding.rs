// SPDX-License-Identifier: MIT
//! Group opacity and knockout shape at an RGBA8 compositing boundary.

use exreader_pdf::renderer::{
    GROUP_ISOLATED, GROUP_KNOCKOUT, PdfBlendMode, PdfCanvas, PdfCanvasConfig, PdfDevice,
    PdfPathStyle,
};
use hayro_interpret::kurbo::{BezPath, Rect, Shape};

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
    canvas
        .path(&path, [1., 0., 0., 1., 0., 0.], &style, None)
        .unwrap();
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
