// SPDX-License-Identifier: MIT
//! Pixel and error checks from the native canvas, blend and paint fixtures.
use exreader_core::{
    bitmap::{Bitmap, PixelFormat},
    error::{Control, Error, Status},
};
use exreader_reflow::*;
const ID: [f64; 6] = [1., 0., 0., 1., 0., 0.];
fn rect(l: f64, t: f64, r: f64, b: f64) -> [PathSegment; 5] {
    [
        PathSegment::move_to(l, t),
        PathSegment::line_to(r, t),
        PathSegment::line_to(r, b),
        PathSegment::line_to(l, b),
        PathSegment::close(),
    ]
}
fn canvas(size: u32, bg: u32) -> Canvas<'static> {
    Canvas::create(&CanvasConfig::rgba(size, size, bg)).unwrap()
}
fn image(b: Bitmap) -> ImageLayer {
    ImageLayer {
        bitmap: b,
        mask: None,
        interpolate: false,
        mask_mode: 0,
        matte: None,
    }
}
fn near(px: [u8; 4], want: [u8; 4]) {
    assert!(
        px.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 2),
        "{px:?} != {want:?}"
    );
}

#[test]
fn paint_coordinates_masks_and_failures() {
    for grouped in [false, true] {
        let mut c = canvas(8, 0);
        let sink = c.get_sink_ex().unwrap();
        sink.clip(&rect(2., 4., 4., 6.), ID, FillRule::NonZero, false)
            .unwrap();
        if grouped {
            sink.begin_layer(1., BlendMode::Normal).unwrap();
        }
        let mut samples = Vec::new();
        sink.paint(
            &mut |x, y, space| {
                samples.push((x, y, space));
                Ok(PaintSample {
                    components: [x / 8., y / 8., 1., 0.],
                    shape: 1.,
                    opacity: 1.,
                })
            },
            [0., 2., -2., 0., 8., 0.],
            1.,
        )
        .unwrap();
        assert_eq!(samples.len(), 16);
        assert_eq!(samples[0], (2.125, 2.875, GROUP_RGB));
        if grouped {
            sink.end_layer(true).unwrap();
        }
        assert_eq!(c.bitmap().pixel_rgba(2, 4), Some([72, 88, 255, 255]));
    }
    let mut c = canvas(1, 0);
    let err = c
        .paint(&mut |_, _, _| Err(Error::cancelled()), ID, 1.)
        .unwrap_err();
    assert_eq!(err.status, Status::Cancelled);
    assert!(c.try_bitmap().is_none());
    assert_eq!(c.take().unwrap_err().status, Status::Cancelled);
    let stopped = std::cell::Cell::new(false);
    let cb = || stopped.get();
    let ctl = Control::with_cancel(&cb);
    let mut c = Canvas::create_with_control(&CanvasConfig::rgba(1, 1, 0), Some(&ctl)).unwrap();
    c.begin_layer(1., BlendMode::Normal).unwrap();
    stopped.set(true);
    assert_eq!(c.end_layer(true).unwrap_err().status, Status::Cancelled);
    assert_eq!(c.take().unwrap_err().status, Status::Cancelled);
}
/// Display bytes for the ink group in `knockout_and_soft_mask_edges`, indexed
/// by alpha-is-shape, corner and opacity. They come from the C library
/// LittleCMS 2.19, not from the Rust transforms: red and blue are converted
/// from sRGB to the bundled profile, mixed by painted coverage and converted
/// back, both ways in doubles, relative colorimetric with black point
/// compensation and no optimization. `tests/cmyk_reference.h` and
/// `inverse_reference` in `tests/test_pdf_groupcs.c` are the two transforms.
/// The C engine built with ICC produces the same bytes.
const PROFILE_KNOCKOUT: [[[[u8; 3]; 3]; 2]; 2] = [
    [
        [[232, 10, 18], [194, 41, 56], [172, 53, 76]],
        [[232, 10, 18], [216, 27, 37], [204, 37, 48]],
    ],
    [
        [[232, 10, 18], [207, 35, 45], [186, 46, 63]],
        [[232, 10, 18], [219, 24, 34], [207, 35, 45]],
    ],
];
#[test]
fn knockout_and_soft_mask_edges() {
    for space in [GROUP_RGB, GROUP_CMYK] {
        for image_source in [false, true] {
            for nested in [None, Some(0), Some(GROUP_ISOLATED)] {
                for ais in [false, true] {
                    for corner in [false, true] {
                        for (level, opacity) in [0., 128. / 255., 1.].into_iter().enumerate() {
                            let mut c = canvas(8, 0);
                            let sink = c.get_sink_ex().unwrap();
                            sink.begin_group(
                                1.,
                                BlendMode::Normal,
                                GROUP_ISOLATED | GROUP_KNOCKOUT | space,
                            )
                            .unwrap();
                            sink.path(
                                &rect(0., 0., 8., 8.),
                                ID,
                                &DrawStyle {
                                    fill: 0xff00_00ff,
                                    ..DrawStyle::default()
                                },
                            )
                            .unwrap();
                            if let Some(flags) = nested {
                                sink.begin_group(1., BlendMode::Normal, flags).unwrap();
                            }
                            sink.alpha_source(if ais { ALPHA_CONSTANT_SHAPE } else { 0 })
                                .unwrap();
                            sink.soft_mask(Some(&[128; 64]), 8, 8).unwrap();
                            let h = if corner { 4.5 } else { 8. };
                            if image_source {
                                let layer = image(
                                    Bitmap::filled(1, 1, PixelFormat::Rgba8, 0x0000_ffff).unwrap(),
                                );
                                sink.image(&layer, [4.5, 0., 0., h, 0., 0.], opacity)
                                    .unwrap();
                            } else {
                                sink.path(
                                    &rect(0., 0., 4.5, h),
                                    ID,
                                    &DrawStyle {
                                        fill: 0xff00 | (255. * opacity) as u32,
                                        ..DrawStyle::default()
                                    },
                                )
                                .unwrap();
                            }
                            if nested.is_some() {
                                sink.end_layer(true).unwrap();
                            }
                            sink.end_layer(true).unwrap();
                            let f = if corner { 0.25 } else { 0.5 };
                            let a = f * opacity * 128. / 255.;
                            let remain = 1. - if ais { a } else { f };
                            let total = remain + a;
                            let [red, green, blue] = if cfg!(feature = "icc") && space == GROUP_CMYK
                            {
                                PROFILE_KNOCKOUT[usize::from(ais)][usize::from(corner)][level]
                            } else {
                                [
                                    (255. * remain / total).round() as u8,
                                    0,
                                    (255. * a / total).round() as u8,
                                ]
                            };
                            near(
                                c.bitmap().pixel_rgba(4, 4).unwrap(),
                                [red, green, blue, (255. * total).round() as u8],
                            );
                        }
                    }
                }
            }
        }
    }
}
#[test]
fn native_inks_and_bilinear_alpha() {
    // With ICC the group colors are LittleCMS bytes for the interpolated inks,
    // composited over white: [v, v, v, 0], [5v/8, 5v/8, 5v/8, 3v/8] and
    // [v, v, v, 0] at 5/8 alpha, where v = 128/255. Without a group the RGB
    // fallback is used. The C engine built with ICC gives the same bytes.
    let (images, blend) = if cfg!(feature = "icc") {
        (
            [[131, 112, 112], [145, 133, 131], [177, 166, 166], [128; 3]],
            [156, 151, 172],
        )
    } else {
        ([[127; 3], [127; 3], [175; 3], [128; 3]], [128, 128, 191])
    };
    let inks = Bitmap::from_raw(2, 1, 8, 4, vec![0, 0, 0, 128, 128, 128, 128, 0]).unwrap();
    for (scenario, [r, g, b]) in images.into_iter().enumerate() {
        let mut c = canvas(8, u32::MAX);
        let mut layer = image(Bitmap::filled(2, 1, PixelFormat::Rgba8, 0x8080_80ff).unwrap());
        layer.interpolate = matches!(scenario, 1 | 2);
        if scenario == 2 {
            layer.bitmap.pixels[3] = 0;
        }
        if scenario != 3 {
            c.begin_group(1., BlendMode::Normal, GROUP_CMYK | GROUP_ISOLATED)
                .unwrap();
        }
        c.image_cmyk(&layer, &inks, [8., 0., 0., 8., 0., 0.], 1.)
            .unwrap();
        if scenario != 3 {
            c.end_layer(true).unwrap();
        }
        near(c.bitmap().pixel_rgba(4, 4).unwrap(), [r, g, b, 255]);
    }
    let mut c = canvas(8, u32::MAX);
    c.begin_group(1., BlendMode::Normal, GROUP_CMYK | GROUP_ISOLATED)
        .unwrap();
    for ink in [[1., 1., 0., 1.], [0.; 4]] {
        c.draw_path_cmyk(
            &rect(0., 0., 8., 8.),
            ID,
            &DrawStyle {
                fill: 128,
                ..DrawStyle::default()
            },
            ink,
            ink,
        )
        .unwrap();
    }
    c.end_layer(true).unwrap();
    let [r, g, b] = blend;
    near(c.bitmap().pixel_rgba(4, 4).unwrap(), [r, g, b, 255]);
}
#[test]
fn group_precision_and_clip_union() {
    let mut c = canvas(1, 0);
    c.begin_group(1., BlendMode::Normal, 0).unwrap();
    for _ in 0..1000 {
        c.begin_group(1., BlendMode::Normal, 0).unwrap();
        c.fill_rect(0., 0., 1., 1., 0xff01).unwrap();
        c.end_layer(true).unwrap();
    }
    c.end_layer(true).unwrap();
    assert_eq!(c.bitmap().pixel_rgba(0, 0), Some([0, 0, 255, 250]));
    let mut c = canvas(8, u32::MAX);
    let sink = c.get_sink().unwrap();
    sink.state(DrawState::BeginClip).unwrap();
    for a in [1., 5.] {
        sink.clip(&rect(a, a, a + 1., a + 1.), ID, FillRule::EvenOdd, true)
            .unwrap();
    }
    sink.state(DrawState::EndClip).unwrap();
    sink.path(&rect(0., 0., 8., 8.), ID, &DrawStyle::default())
        .unwrap();
    for a in [1, 5] {
        assert_eq!(c.bitmap().pixel_rgba(a, a), Some([0, 0, 0, 255]));
    }
    assert_eq!(c.bitmap().pixel_rgba(3, 3), Some([255; 4]));
    let mut c = canvas(1, 0x3366_99ff);
    c.begin_group(0.5, BlendMode::Normal, 0).unwrap();
    c.set_blend(BlendMode::Multiply).unwrap();
    c.fill_rect(0., 0., 1., 1., 0xcc4d_1a80).unwrap();
    c.end_layer(true).unwrap();
    assert_eq!(c.bitmap().pixel_rgba(0, 0), Some([48, 84, 119, 255]));
}

fn encoded(format: &str, name: &str) -> Vec<u8> {
    let ext = if format == "tiff" { "tif" } else { format };
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/images")
            .join(format)
            .join(format!("{name}.{ext}")),
    )
    .unwrap()
}

#[test]
fn image_dimensions_frames_formats_and_limits() {
    for format in ["png", "bmp", "gif", "webp", "tiff", "avif"] {
        for (name, w, h) in [
            ("solid", 4, 4),
            ("alpha", 8, 6),
            ("checker", 16, 16),
            ("odd", 17, 9),
            ("one", 1, 1),
            ("wide", 255, 1),
            ("tall", 1, 255),
            ("gray", 32, 8),
            ("palette", 12, 12),
            ("transparent", 5, 5),
            ("gradient", 100, 100),
        ] {
            if format == "bmp" && name == "transparent" {
                continue;
            }
            let data = encoded(format, name);
            assert_eq!(image_page_count(&data).unwrap(), 1);
            assert_eq!(image_page_dimensions(&data, 0).unwrap(), (w, h));
            let image = decode_image_page(&data, 0).unwrap();
            assert_eq!(
                (image.width, image.height, image.channels, image.stride),
                (w, h, 4, w * 4)
            );
            if matches!(name, "solid" | "one") {
                let expected = if name == "solid" {
                    [220, 30, 40, 255]
                } else {
                    [255, 0, 255, 255]
                };
                for (&actual, want) in image.pixels.iter().zip(expected) {
                    assert!(
                        actual.abs_diff(want) <= 16,
                        "{format}/{name} {actual} != {want}"
                    );
                }
            }
            if name == "transparent" {
                assert_eq!(image.pixels[3], 0, "{format}/{name}");
            }
            assert_eq!(
                decode_image_page(&data, 1).unwrap_err().status,
                Status::Limit
            );
        }
        if !matches!(format, "bmp" | "png") {
            let data = encoded(format, "animation");
            assert_eq!(image_page_count(&data).unwrap(), 4);
            for i in 0..4 {
                assert_eq!(image_page_dimensions(&data, i).unwrap(), (8, 8));
            }
            assert_ne!(
                decode_image_page(&data, 0).unwrap().pixels,
                decode_image_page(&data, 3).unwrap().pixels
            );
            assert_eq!(
                image_page_dimensions(&data, 4).unwrap_err().status,
                Status::Limit
            );
            assert_eq!(
                decode_image_page(&data, 4).unwrap_err().status,
                Status::Limit
            );
        }
        assert_eq!(
            image_page_count(&encoded(format, "badmagic"))
                .unwrap_err()
                .status,
            Status::Format,
            "{format}"
        );
    }
    let bmp = decode_image(&encoded("bmp", "alpha32")).unwrap();
    assert_eq!((bmp.pixels[3], bmp.pixels[19]), (0, 255));
    let gif = encoded("gif", "expansion");
    assert_eq!(image_page_count(&gif).unwrap(), 4);
    assert_eq!(decode_image(&gif).unwrap_err().status, Status::Limit);
    assert_eq!(
        image_page_count(&encoded("png", "huge"))
            .unwrap_err()
            .status,
        Status::Limit
    );
}

#[test]
fn viewport_fringe_survives_identity_clip_and_group_commit() {
    let mut c = Canvas::create(&CanvasConfig {
        mask_budget: 1,
        ..CanvasConfig::rgba(8, 6, 0)
    })
    .unwrap();
    let base = c.memory_size();
    c.clip_path(&rect(0.00001, 0., 8., 6.), ID, FillRule::NonZero)
        .unwrap();
    assert_eq!(c.memory_size(), base);
    c.clip_path(&rect(0., 0., 8., 5.5), ID, FillRule::NonZero)
        .unwrap();
    assert_eq!(c.memory_size(), base + 32);
    c.save().unwrap();
    c.clip_path(&rect(0.00001, 0., 8., 5.5), ID, FillRule::NonZero)
        .unwrap();
    assert_eq!(c.memory_size(), base + 64);
    c.restore().unwrap();
    c.clip_path(&rect(0., 0., 8., 6.), ID, FillRule::NonZero)
        .unwrap();
    assert_eq!(c.memory_size(), base + 32);
    c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_RGB)
        .unwrap();
    c.clip_path(&rect(0.00001, 0., 8., 5.5), ID, FillRule::NonZero)
        .unwrap();
    c.fill_rect(0., 0., 8., 6., 0x2040_80ff).unwrap();
    c.end_layer(true).unwrap();
    let bitmap = c.take().unwrap();
    assert_eq!(
        &bitmap.pixels[160..168],
        &[32, 64, 128, 63, 32, 64, 128, 64]
    );
}

#[test]
fn transformed_dashes_and_independent_stroke_matrix() {
    let path = [PathSegment::move_to(1., 2.), PathSegment::line_to(3., 2.)];
    let style = DrawStyle {
        flags: DRAW_STROKE,
        dashes: vec![1., 1.],
        ..DrawStyle::default()
    };
    let m = [2., 0., 0., 2., 0., 0.];
    let mut c = canvas(8, 0xffff_ffff);
    c.draw_path(&path, m, &style).unwrap();
    let b = c.take().unwrap();
    assert_eq!((b.pixels[3 * 32 + 8], b.pixels[3 * 32 + 20]), (0, 255));
    let style = DrawStyle {
        dashes: Vec::new(),
        stroke_matrix: Some(ID),
        ..style
    };
    let mut c = canvas(8, 0xffff_ffff);
    c.draw_path(&path, m, &style).unwrap();
    let b = c.take().unwrap();
    assert!((101..150).contains(&b.pixels[3 * 32 + 12]));
}

#[test]
fn raster_work_budget_is_shared_and_checked_before_overflow() {
    let mut c = canvas(2, 0);
    c.set_work_budget(4).unwrap();
    c.fill_rect(0., 0., 1., 1., 0xffff_ffff).unwrap();
    let err = c.fill_rect(1., 0., 1., 1., 0xff).unwrap_err();
    assert_eq!(err.status, Status::Limit);
    assert!(err.message.contains("work budget"));
    assert_eq!(c.take().unwrap_err(), err);

    let source = image(Bitmap::filled(128, 128, PixelFormat::Rgba8, 0xff).unwrap());
    let mut c = canvas(8, 0);
    c.set_work_budget(8 * 8 * 12).unwrap();
    c.image(&source, [8., 0., 0., 8., 200., 200.], 1.).unwrap();
    c.image(&source, [8., 0., 0., 8., 0., 0.], 1.).unwrap();
    assert_eq!(c.charge_work(1).unwrap_err().status, Status::Limit);
    let mut c = canvas(8, 0);
    c.set_work_budget(1).unwrap();
    c.set_work_budget(0).unwrap();
    c.draw_path(&rect(0., 0., 8., 8.), ID, &DrawStyle::default())
        .unwrap();
    assert_eq!(c.take().unwrap().pixel_rgba(0, 0), Some([0, 0, 0, 255]));

    let mut c = canvas(1, 0);
    c.set_work_budget(usize::MAX).unwrap();
    c.charge_work(usize::MAX).unwrap();
    assert_eq!(c.charge_work(1).unwrap_err().status, Status::Limit);
    let mut c = canvas(1, 0);
    c.set_work_budget(47).unwrap();
    assert_eq!(
        c.paint(&mut |_, _, _| panic!("must reject before sampling"), ID, 1.)
            .unwrap_err()
            .status,
        Status::Limit
    );
}
