// SPDX-License-Identifier: MIT
//! Cubic masks on the embedded Type1C path.
use exreader_core::bitmap::Bitmap;
use exreader_pdf::renderer::{DRAW_FILL, PdfCanvas, PdfCanvasConfig, PdfDevice, PdfPathStyle};
use hayro_interpret::kurbo::BezPath;

fn arch(height: f64, origin: f64, cubic: bool) -> Bitmap {
    let config = PdfCanvasConfig {
        width: 5,
        height: 5,
        channels: 4,
        background: 0,
        mask_budget: 0,
        layer_budget: 0,
        work_budget: 0,
    };
    let mut canvas = PdfCanvas::create(&config, None).unwrap();
    let mut outline = BezPath::new();
    outline.move_to((0., 0.));
    outline.curve_to((25., height), (75., height), (100., 0.));
    outline.line_to((100., -100.));
    outline.line_to((0., -100.));
    outline.close_path();
    let matrix = [0.01, 0., 0., -0.01, origin, 2.];
    let style = PdfPathStyle {
        flags: DRAW_FILL,
        fill: 0x0000_00ff,
        ..PdfPathStyle::default()
    };
    if cubic {
        canvas
            .type1c_glyph(&outline, matrix, &style, None, true)
            .unwrap();
    } else {
        canvas
            .embedded_glyph(&outline, matrix, &style, None, true)
            .unwrap();
    }
    canvas.take().unwrap()
}

#[test]
fn cubic_control_polygon_uses_a_third_of_the_chord_as_reference() {
    // After 26.6 quantization, three times the height is 30/64 or
    // 36/64. Only the latter exceeds half a pixel and needs a split.
    let shallow = arch(15.625, 1., true);
    let steep = arch(18.75, 1., true);
    assert_eq!(shallow.pixel_rgba(1, 1).unwrap()[3], 0);
    assert_eq!(shallow.pixel_rgba(1, 2).unwrap()[3], 255);
    // One bisection leaves a triangular cap of area (9/64)/2.
    assert_eq!(steep.pixel_rgba(1, 1).unwrap()[3], 18);
    let other = arch(15.625, 1., false);
    assert!(other.pixel_rgba(1, 1).unwrap()[3] > 0);
}

#[test]
fn cubic_subdivision_is_invariant_under_integer_translation() {
    let a = arch(215.625, 1.25, true);
    let b = arch(215.625, 2.25, true);
    for y in 0..5 {
        for x in 0..4 {
            assert_eq!(a.pixel_rgba(x, y), b.pixel_rgba(x + 1, y));
        }
    }
}
