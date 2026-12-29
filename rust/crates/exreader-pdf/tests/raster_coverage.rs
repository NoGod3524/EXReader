// SPDX-License-Identifier: MIT

//! Regression tests for PDF path coverage rasterization.

use exreader_core::bitmap::Bitmap;
use exreader_pdf::renderer::{
    DRAW_FILL, DRAW_STROKE, PdfCanvas, PdfCanvasConfig, PdfDevice, PdfFillRule, PdfLineCap,
    PdfLineJoin, PdfPathStroke, PdfPathStyle,
};
use hayro_interpret::kurbo::{BezPath, Circle, Rect, Shape};

const IDENTITY: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn render_canvas(w: u32, h: u32, draw: impl FnOnce(&mut PdfCanvas<'_>)) -> Bitmap {
    let config = PdfCanvasConfig {
        width: w,
        height: h,
        channels: 4,
        background: 0xffff_ffff,
        mask_budget: 0,
        layer_budget: 0,
        work_budget: 0,
    };
    let mut canvas = PdfCanvas::create(&config, None).unwrap();
    draw(&mut canvas);
    canvas.take().unwrap()
}

#[test]
fn axis_rectangle_exact_area_and_four_subrow_slant() {
    // Axis-aligned rectangle uses exact pixel overlap area.
    let rect = Rect::new(1.25, 1.2, 4.5, 3.8).to_path(0.1);
    let style = PdfPathStyle {
        fill: 0x0000_00ff,
        flags: DRAW_FILL,
        rule: PdfFillRule::NonZero,
        ..Default::default()
    };
    let bmp = render_canvas(8, 6, |c| c.path(&rect, IDENTITY, &style, None).unwrap());
    // Row 1: height = 0.8; col 2..4: 0.8 * 255 = 204 -> 255 - 204 = 51.
    assert_eq!(bmp.pixel_rgba(2, 1).unwrap()[0], 51);
    // Col 1, row 1: 0.75 * 0.8 = 0.6 -> 153 -> 255 - 153 = 102.
    assert_eq!(bmp.pixel_rgba(1, 1).unwrap()[0], 102);

    // Slightly tilted horizontal stroke (2.5 px wide) uses 4-subrow coverage.
    let mut line = BezPath::new();
    line.move_to((0.0, 4.87568));
    line.line_to((8.0, 4.87568 + 0.0005));
    let stroke_style = PdfPathStyle {
        stroke: 0x0000_00ff,
        flags: DRAW_STROKE,
        line: PdfPathStroke {
            width: 2.5,
            cap: PdfLineCap::Butt,
            join: PdfLineJoin::Round,
            ..Default::default()
        },
        ..Default::default()
    };
    let bmp = render_canvas(8, 10, |c| {
        c.path(&line, IDENTITY, &stroke_style, None).unwrap();
    });
    // Top edge at ~3.62568 (> 3.625 -> 1 of 4 subrows = 64/255 -> 191 on white).
    // Bottom edge at ~6.12568 (> 6.125 -> 1 of 4 subrows = 64/255 -> 191 on white).
    assert_eq!(bmp.pixel_rgba(4, 3).unwrap()[0], 191);
    assert_eq!(bmp.pixel_rgba(4, 4).unwrap()[0], 0);
    assert_eq!(bmp.pixel_rgba(4, 5).unwrap()[0], 0);
    assert_eq!(bmp.pixel_rgba(4, 6).unwrap()[0], 191);
}

#[test]
fn stroked_box_continuous_horizontal_coverage() {
    // 1.5-wide stroke around integer box [2, 2]..[10, 10] has 0.75 coverage
    // on both outer and inner border pixels -> 191/255 (not quantized to 192).
    let rect = Rect::new(2.0, 2.0, 10.0, 10.0).to_path(0.1);
    let style = PdfPathStyle {
        stroke: 0x0000_00ff,
        flags: DRAW_STROKE,
        line: PdfPathStroke {
            width: 1.5,
            ..Default::default()
        },
        ..Default::default()
    };
    let bmp = render_canvas(12, 12, |c| c.path(&rect, IDENTITY, &style, None).unwrap());
    assert_eq!(bmp.pixel_rgba(1, 5).unwrap()[0], 255 - 191);
    assert_eq!(bmp.pixel_rgba(2, 5).unwrap()[0], 255 - 191);
    assert_eq!(bmp.pixel_rgba(5, 1).unwrap()[0], 255 - 191);
    assert_eq!(bmp.pixel_rgba(5, 2).unwrap()[0], 255 - 191);
}

#[test]
fn analytic_glyph_coverage_matches_exact_circle_area() {
    // Verify smooth analytic glyph fill on curved geometry (no 1/16 staircase).
    let circle = Circle::new((500.0, 500.0), 350.0).to_path(0.01);
    let style = PdfPathStyle {
        fill: 0x0000_00ff,
        flags: DRAW_FILL,
        rule: PdfFillRule::NonZero,
        ..Default::default()
    };
    // Matrix inside small_upright [0.001..=0.016].
    let m = [0.012, 0.0, 0.0, -0.012, 1.0, 13.0];
    let config = PdfCanvasConfig {
        width: 16,
        height: 16,
        channels: 4,
        background: 0xffff_ffff,
        mask_budget: 0,
        layer_budget: 0,
        work_budget: 0,
    };
    let mut c = PdfCanvas::create(&config, None).unwrap();
    c.embedded_glyph(&circle, m, &style, None, false).unwrap();
    let bmp = c.take().unwrap();
    // Total ink should equal pi * (350 * 0.012)^2 = pi * 4.2^2 = 55.4177 px.
    let mut area = 0.0;
    for y in 0..16 {
        for x in 0..16 {
            area += f64::from(255 - bmp.pixel_rgba(x, y).unwrap()[0]) / 255.0;
        }
    }
    let expected = std::f64::consts::PI * 4.2 * 4.2;
    assert!(
        (area - expected).abs() < 0.35,
        "area={area}, expected={expected}"
    );
}

#[test]
fn curved_strokes_use_pen_space_for_flatness_and_dash_distance() {
    // Public SDK reference samples, including points next to dash ends
    // and shallow joins. The viewport flips the PDF y axis.
    type StrokeCase = (f64, bool, [f64; 6], (f64, f64), &'static [(u32, u32, u8)]);
    let cases: [StrokeCase; 3] = [
        (
            1.4,
            false,
            [1., 0., 0., -1., 0., 16.],
            (44., 62.),
            &[(40, 8, 191), (46, 8, 161), (58, 8, 77)],
        ),
        (
            1.4,
            true,
            [1., 0., 0., -1., 0., 16.],
            (44., 62.),
            &[(29, 9, 87), (3, 11, 184)],
        ),
        (
            1.25,
            true,
            [1.25, -0.1, -0.2, -0.8, 0., 16.],
            (36., 50.),
            &[(28, 7, 107), (28, 8, 130), (3, 11, 58)],
        ),
    ];
    for (width, dashed, matrix, (control, end), samples) in cases {
        let mut curve = BezPath::new();
        curve.move_to((2., 5.));
        curve.curve_to((18., 11.), (control, 3.), (end, 9.));
        let style = PdfPathStyle {
            flags: DRAW_STROKE,
            line: PdfPathStroke {
                width,
                ..Default::default()
            },
            dashes: if dashed { vec![5., 2.] } else { Vec::new() },
            dash_phase: if dashed { 1. } else { 0. },
            ..Default::default()
        };
        let bitmap = render_canvas(64, 16, |c| c.path(&curve, matrix, &style, None).unwrap());
        for &(x, y, gray) in samples {
            assert_eq!(bitmap.pixel_rgba(x, y).unwrap(), [gray, gray, gray, 255]);
        }
    }
}

#[test]
fn clipping_a_glyph_to_a_short_tile_preserves_coverage() {
    let mut glyph = BezPath::new();
    glyph.move_to((100., 100.));
    glyph.quad_to((1200., 2700.), (1400., 4000.));
    glyph.line_to((1500., 100.));
    glyph.close_path();
    let draw = |offset: f64, height| {
        render_canvas(32, height, |canvas| {
            canvas
                .embedded_glyph(
                    &glyph,
                    [0.012, 0., 0., -0.012, 0.21, 50.32 - offset],
                    &PdfPathStyle::default(),
                    None,
                    false,
                )
                .unwrap();
        })
    };
    let full = draw(0., 54);
    let tile = draw(13., 12);
    for y in 0..12 {
        for x in 0..32 {
            assert_eq!(tile.pixel_rgba(x, y), full.pixel_rgba(x, y + 13));
        }
    }
}

#[test]
fn glyph_half_subpixel_ties_follow_the_baseline_across_tiles() {
    // The two local baselines straddle zero. Both have the same
    // displacement of 31.5/64 px from the nearest integral baseline.
    let glyph = Rect::new(0., -200., 200., 0.).to_path(0.1);
    let draw = |ty| {
        render_canvas(4, 6, |canvas| {
            canvas
                .embedded_glyph(
                    &glyph,
                    [0.01, 0., 0., -0.01, 0., ty],
                    &PdfPathStyle::default(),
                    None,
                    false,
                )
                .unwrap();
        })
    };
    let full = draw(2.5 + 1.0 / 128.0);
    let tile = draw(-0.5 + 1.0 / 128.0);
    assert_eq!(full.pixel_rgba(1, 4).unwrap()[0], 127);
    assert_eq!(full.pixel_rgba(1, 4), tile.pixel_rgba(1, 1));
}

#[test]
fn large_transformed_curves_keep_global_dash_phase_inside_a_tile() {
    let mut curve = BezPath::new();
    curve.move_to((-16000., 0.));
    curve.curve_to((-3000., 25000.), (3000., -25000.), (16000., 0.));
    for dashed in [false, true] {
        let draw = |left: u32, top: u32, w, h| {
            let tx = 64. - f64::from(left);
            let ty = 48. - f64::from(top);
            let style = PdfPathStyle {
                flags: DRAW_STROKE,
                line: PdfPathStroke {
                    width: 2.,
                    cap: PdfLineCap::Round,
                    join: PdfLineJoin::Round,
                    ..Default::default()
                },
                stroke_matrix: Some([0., 1., -2., 0., tx, ty]),
                dashes: if dashed { vec![7., 3., 2.] } else { Vec::new() },
                dash_phase: 0.25,
                ..Default::default()
            };
            render_canvas(w, h, |canvas| {
                canvas
                    .path(&curve, [0.125, 0.03125, 0., -0.125, tx, ty], &style, None)
                    .unwrap();
            })
        };
        let full = draw(0, 0, 128, 96);
        let tile = draw(47, 29, 32, 35);
        let mut ink = 0;
        for y in 0..35 {
            for x in 0..32 {
                let pixel = tile.pixel_rgba(x, y).unwrap();
                ink += u32::from(255 - pixel[0]);
                assert_eq!(pixel, full.pixel_rgba(x + 47, y + 29).unwrap());
            }
        }
        assert!(ink > 0);
    }
}

#[test]
fn translated_glyphs_use_their_own_color_and_phase() {
    let mut shape = BezPath::new();
    shape.move_to((0., 0.));
    shape.curve_to((35., 720.), (570., 720.), (625., 0.));
    shape.close_path();
    let draw = |items: &[(f64, u32)]| {
        render_canvas(40, 12, |c| {
            for &(x, fill) in items {
                let style = PdfPathStyle {
                    fill,
                    ..Default::default()
                };
                c.type1c_glyph(&shape, [0.012, 0., 0., -0.012, x, 10.], &style, None, true)
                    .unwrap();
            }
        })
    };
    let items = [
        (0.25, 0xff),
        (10.25, 0xe687_49ff),
        (20.5, 0x1719_1bff),
        (30.25, 0xff),
    ];
    let row = draw(&items);
    for (i, &item) in items.iter().enumerate() {
        let single = draw(&[item]);
        for x in i as u32 * 10..i as u32 * 10 + 10 {
            for y in 0..12 {
                assert_eq!(row.pixel_rgba(x, y), single.pixel_rgba(x, y));
            }
        }
    }
    assert!(row.pixels.contains(&0));
}

#[test]
fn type1c_display_coverage_is_local_to_the_opaque_glyph() {
    use exreader_pdf::renderer::{GROUP_ISOLATED, PdfBlendMode};
    let stem = Rect::new(0., 0., 50., 100.).to_path(0.1);
    let paint = |background| {
        let mut canvas = PdfCanvas::create(
            &PdfCanvasConfig {
                width: 2,
                height: 1,
                channels: 4,
                background,
                mask_budget: 0,
                layer_budget: 0,
                work_budget: 0,
            },
            None,
        )
        .unwrap();
        let style = PdfPathStyle::default();
        // Every page begins with an isolated group, including a normal RGB page.
        canvas
            .begin_group(1., PdfBlendMode::Normal, GROUP_ISOLATED)
            .unwrap();
        let mut matrix = [0.01, 0., 0., -0.01, 0., 1.];
        canvas
            .type1c_glyph(&stem, matrix, &style, None, true)
            .unwrap();
        matrix[4] = 1.;
        canvas
            .embedded_glyph(&stem, matrix, &style, None, true)
            .unwrap();
        canvas.end_layer(true).unwrap();
        canvas.take().unwrap()
    };
    // For black at half coverage the sRGB transfer curve yields gray 164.
    // Geometric coverage remains 128 for an ordinary embedded glyph and
    // for either glyph on a transparent canvas.
    let opaque = paint(0xffff_ffff);
    assert_eq!(opaque.pixel_rgba(0, 0), Some([164, 164, 164, 255]));
    assert_eq!(opaque.pixel_rgba(1, 0), Some([127, 127, 127, 255]));
    let clear = paint(0);
    for x in 0..2 {
        assert_eq!(clear.pixel_rgba(x, 0), Some([0, 0, 0, 128]));
    }
}
