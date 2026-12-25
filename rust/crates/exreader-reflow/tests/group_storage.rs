// SPDX-License-Identifier: MIT
//! Direct group flag semantics, DeviceGray luminance compositing, crop
//! storage/mask/work budgeting, and nested group lifetime accounting.

use exreader_core::{
    bitmap::{Bitmap, PixelFormat},
    error::{Control, Status},
};
use exreader_reflow::graphics::{GROUP_GRAY, GROUP_WHOLE_BUFFER};
use exreader_reflow::*;
use std::cell::Cell;

const ID: [f64; 6] = [1., 0., 0., 1., 0., 0.];

fn rect(x: f64, y: f64, w: f64, h: f64) -> [PathSegment; 5] {
    [
        PathSegment::move_to(x, y),
        PathSegment::line_to(x + w, y),
        PathSegment::line_to(x + w, y + h),
        PathSegment::line_to(x, y + h),
        PathSegment::close(),
    ]
}

fn canvas(size: u32, bg: u32) -> Canvas<'static> {
    Canvas::create(&CanvasConfig::rgba(size, size, bg)).unwrap()
}

fn fill_all(c: &mut Canvas<'_>, size: f64, color: u32, cmyk: bool) {
    let style = DrawStyle {
        fill: color,
        ..DrawStyle::default()
    };
    let p = rect(0., 0., size, size);
    if cmyk {
        let inks = [0.3, 0.6, 0.2, 0.1];
        c.draw_path_cmyk(&p, ID, &style, inks, inks).unwrap();
    } else {
        c.draw_path(&p, ID, &style).unwrap();
    }
}

fn expected_gray_byte([red, green, blue]: [u8; 3]) -> u8 {
    if red == green && green == blue {
        return red;
    }
    let linear = |channel: u8| {
        let value = f64::from(channel) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    let lum = 0.2126 * linear(red) + 0.7152 * linear(green) + 0.0722 * linear(blue);
    let encoded = if lum <= 0.003_130_8 {
        12.92 * lum
    } else {
        1.055 * lum.powf(1.0 / 2.4) - 0.055
    };
    (encoded.clamp(0., 1.) * 255.).round() as u8
}

#[test]
fn group_flag_validation_and_space_restrictions() {
    // Unknown flag bits and multi-space combinations are rejected with Argument.
    for bad_flags in [
        0x4u32,
        0x40,
        0x800,
        GROUP_RGB | GROUP_GRAY,
        GROUP_RGB | GROUP_CMYK,
        GROUP_GRAY | GROUP_CMYK,
        GROUP_RGB | GROUP_GRAY | GROUP_CMYK,
        GROUP_ISOLATED | GROUP_GRAY | GROUP_CMYK,
    ] {
        let mut c = canvas(8, 0);
        assert_eq!(
            c.begin_group(1., BlendMode::Normal, bad_flags)
                .unwrap_err()
                .status,
            Status::Argument,
            "flags=0x{bad_flags:x}"
        );
    }

    // Non-isolated space switching restrictions match src/canvas.c.
    for (parent, child) in [
        (GROUP_GRAY, GROUP_RGB),
        (GROUP_CMYK, GROUP_RGB),
        (GROUP_GRAY, GROUP_CMYK),
        (GROUP_CMYK, GROUP_GRAY),
    ] {
        let mut c = canvas(8, 0);
        c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | parent)
            .unwrap();
        assert_eq!(
            c.begin_group(1., BlendMode::Normal, child)
                .unwrap_err()
                .status,
            Status::Unsupported,
            "parent=0x{parent:x} child=0x{child:x}"
        );
    }

    // Isolated transitions between all three spaces succeed and restore parent space on end.
    for parent in [GROUP_RGB, GROUP_GRAY, GROUP_CMYK] {
        for child in [GROUP_RGB, GROUP_GRAY, GROUP_CMYK] {
            let mut c = canvas(8, 0);
            c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | parent)
                .unwrap();
            let want_parent_image = if parent == GROUP_CMYK {
                GROUP_CMYK
            } else {
                GROUP_RGB
            };
            assert_eq!(c.image_space(), want_parent_image);
            c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | child)
                .unwrap();
            let want_child_image = if child == GROUP_CMYK {
                GROUP_CMYK
            } else {
                GROUP_RGB
            };
            assert_eq!(c.image_space(), want_child_image);
            c.end_layer(true).unwrap();
            assert_eq!(c.image_space(), want_parent_image);
            c.end_layer(true).unwrap();
            assert_eq!(c.image_space(), GROUP_RGB);
        }
    }

    // Inherited space (0) keeps Gray/CMYK; begin_layer forces isolated RGB.
    let mut c = canvas(8, 0);
    c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_CMYK)
        .unwrap();
    c.begin_group(1., BlendMode::Normal, 0).unwrap();
    assert_eq!(c.image_space(), GROUP_CMYK);
    c.begin_layer(1., BlendMode::Normal).unwrap();
    assert_eq!(c.image_space(), GROUP_RGB);
    c.end_layer(true).unwrap();
    assert_eq!(c.image_space(), GROUP_CMYK);
    c.end_layer(true).unwrap();
    c.end_layer(true).unwrap();
}

#[test]
fn gray_group_converts_paths_images_paint_and_children() {
    let red = [255u8, 0, 0];
    let green = [0u8, 255, 0];
    let red_gray = expected_gray_byte(red);
    let green_gray = expected_gray_byte(green);

    // Isolated Gray group reduces paths, images, procedural paint (still receiving GROUP_RGB),
    // and inherited nested groups to Rec.709 sRGB luminance.
    let mut c = canvas(8, 0);
    c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_GRAY)
        .unwrap();
    assert_eq!(c.image_space(), GROUP_RGB);
    // Inherited child stays in DeviceGray.
    c.begin_group(1., BlendMode::Normal, 0).unwrap();
    c.draw_path(
        &rect(0., 0., 2., 2.),
        ID,
        &DrawStyle {
            fill: 0xff00_00ff,
            ..DrawStyle::default()
        },
    )
    .unwrap();
    let layer = ImageLayer {
        bitmap: Bitmap::filled(2, 2, PixelFormat::Rgba8, 0x00ff_00ff).unwrap(),
        mask: None,
        interpolate: false,
        mask_mode: 0,
        matte: None,
    };
    c.image(&layer, [2., 0., 0., 2., 2., 0.], 1.).unwrap();
    let mut sampled_space = 0u32;
    c.save().unwrap();
    c.clip_path(&rect(4., 0., 2., 2.), ID, FillRule::NonZero)
        .unwrap();
    c.paint(
        &mut |_, _, space| {
            sampled_space = space;
            Ok(PaintSample {
                components: [1., 0., 0., 0.],
                shape: 1.,
                opacity: 1.,
            })
        },
        ID,
        1.,
    )
    .unwrap();
    c.restore().unwrap();
    assert_eq!(sampled_space, GROUP_RGB);
    c.end_layer(true).unwrap();
    c.end_layer(true).unwrap();
    let out = c.take().unwrap();
    assert_eq!(
        out.pixel_rgba(0, 0),
        Some([red_gray, red_gray, red_gray, 255])
    );
    assert_eq!(
        out.pixel_rgba(2, 0),
        Some([green_gray, green_gray, green_gray, 255])
    );
    assert_eq!(
        out.pixel_rgba(4, 0),
        Some([red_gray, red_gray, red_gray, 255])
    );

    // Isolated RGB child inside a Gray parent blends in full RGB first, then converts once at commit.
    let mut c = canvas(4, 0);
    c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_GRAY)
        .unwrap();
    c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_RGB)
        .unwrap();
    c.fill_rect(0., 0., 4., 4., 0xff00_00ff).unwrap();
    c.set_blend(BlendMode::Lighten).unwrap();
    c.fill_rect(0., 0., 4., 4., 0x00ff_00ff).unwrap(); // Yellow (255, 255, 0) in RGB!
    c.end_layer(true).unwrap();
    c.end_layer(true).unwrap();
    let yellow_gray = expected_gray_byte([255, 255, 0]);
    assert_eq!(
        c.take().unwrap().pixel_rgba(2, 2),
        Some([yellow_gray, yellow_gray, yellow_gray, 255])
    );

    // Non-isolated Gray group over a colored RGB backdrop preserves the RGB backdrop
    // while reducing its own painted color to luminance.
    let mut c = canvas(4, 0x2080_e0ff);
    c.begin_group(0.5, BlendMode::Normal, GROUP_GRAY).unwrap();
    c.fill_rect(0., 0., 4., 4., 0xff00_00ff).unwrap();
    let live = c.bitmap().pixel_rgba(1, 1).unwrap();
    assert_eq!(live, [red_gray, red_gray, red_gray, 255]);
    c.end_layer(true).unwrap();
    let out = c.take().unwrap();
    let px = out.pixel_rgba(1, 1).unwrap();
    let want = [
        f64::midpoint(f64::from(0x20), f64::from(red_gray)).round() as u8,
        f64::midpoint(f64::from(0x80), f64::from(red_gray)).round() as u8,
        f64::midpoint(f64::from(0xe0), f64::from(red_gray)).round() as u8,
        255,
    ];
    assert!(
        px.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1),
        "{px:?} != {want:?}"
    );

    // CMYK path and isolated CMYK child inside a Gray parent produce neutral luminance.
    let mut c = canvas(4, 0);
    c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_GRAY)
        .unwrap();
    let inks = [0., 1., 1., 0.];
    c.draw_path_cmyk(&rect(0., 0., 2., 4.), ID, &DrawStyle::default(), inks, inks)
        .unwrap();
    c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_CMYK)
        .unwrap();
    c.draw_path_cmyk(&rect(2., 0., 2., 4.), ID, &DrawStyle::default(), inks, inks)
        .unwrap();
    c.end_layer(true).unwrap();
    c.end_layer(true).unwrap();
    let out = c.take().unwrap();
    let p_direct = out.pixel_rgba(0, 0).unwrap();
    let p_child = out.pixel_rgba(2, 0).unwrap();
    assert_eq!(p_direct[0], p_direct[1]);
    assert_eq!(p_direct[1], p_direct[2]);
    assert_eq!(p_direct, p_child);

    // Isolated Gray child committed to a CMYK parent charges ICC conversion work when enabled.
    let mut c = canvas(8, u32::MAX);
    c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_CMYK)
        .unwrap();
    c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_GRAY)
        .unwrap();
    c.fill_rect(0., 0., 8., 8., 0xff00_00ff).unwrap();
    c.end_layer(true).unwrap();
    c.end_layer(true).unwrap();
    let px = c.take().unwrap().pixel_rgba(4, 4).unwrap();
    assert_eq!(px[3], 255);

    #[cfg(feature = "icc")]
    {
        // Committing an isolated CMYK child into a Gray parent charges the 64-unit ICC display work.
        let mut c = canvas(8, u32::MAX);
        c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_GRAY)
            .unwrap();
        c.set_work_budget(64 * 66).unwrap();
        c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_CMYK)
            .unwrap();
        c.draw_path_cmyk(
            &rect(0., 0., 8., 8.),
            ID,
            &DrawStyle::default(),
            [0.2, 0.4, 0.6, 0.1],
            [0.2, 0.4, 0.6, 0.1],
        )
        .unwrap();
        assert_eq!(c.end_layer(true).unwrap_err().status, Status::Limit);
    }
}

#[test]
fn nested_crop_scenarios_match_whole_buffers_and_reduce_working_set() {
    let mut largest_pct = 0usize;
    for space in [0u32, GROUP_CMYK] {
        for kind in [GROUP_ISOLATED, 0, GROUP_KNOCKOUT] {
            for variant in 0..4u32 {
                let mut results = Vec::with_capacity(2);
                for whole in [false, true] {
                    let mut c = canvas(256, 0x3366_99c0);
                    let flags = kind | space;
                    let whole_bit = if whole { GROUP_WHOLE_BUFFER } else { 0 };
                    let shear = [1., 0.15, -0.1, 1., 0., 0.];
                    c.begin_group(1., BlendMode::Normal, flags | GROUP_WHOLE_BUFFER)
                        .unwrap();
                    fill_all(&mut c, 256., 0xaa66_33c0, space != 0);
                    c.clip_path(
                        &rect(96.25, 96.5, 48., 32.),
                        if variant == 1 { shear } else { ID },
                        FillRule::NonZero,
                    )
                    .unwrap();
                    let before = c.memory_size();
                    c.begin_group(0.625, BlendMode::Multiply, flags | whole_bit)
                        .unwrap();
                    let added = c.memory_size() - before;
                    let full = 256
                        * 256
                        * (4 + if (flags & GROUP_ISOLATED != 0) && space == 0 {
                            0
                        } else {
                            20
                        } + if space != 0 { 24 } else { 0 });
                    if !whole {
                        assert!(added * 100 <= full * 20, "added={added} full={full}");
                        largest_pct = largest_pct.max(added * 100 / full);
                    }
                    fill_all(&mut c, 256., 0x20a0_e080, space != 0);
                    c.clip_path(&rect(104.5, 104.25, 16., 12.), ID, FillRule::NonZero)
                        .unwrap();
                    c.begin_group(0.75, BlendMode::Screen, flags | whole_bit)
                        .unwrap();
                    if variant == 2 {
                        c.set_soft_mask(Some(vec![128; 256 * 256])).unwrap();
                    }
                    fill_all(&mut c, 256., 0xff80_4080, space != 0);
                    if variant == 2 {
                        c.set_soft_mask(None).unwrap();
                    }
                    c.end_layer(variant != 3).unwrap();
                    c.end_layer(true).unwrap();
                    c.end_layer(true).unwrap();
                    results.push(c.take().unwrap());
                }
                assert_eq!(
                    results[0].pixels, results[1].pixels,
                    "space=0x{space:x} kind=0x{kind:x} variant={variant}"
                );
            }
        }
    }
    assert!(
        100 - largest_pct >= 97,
        "expected >=97% working set reduction, got {}%",
        100 - largest_pct
    );
}

#[test]
fn crop_threshold_empty_clip_churn_and_budgets() {
    // >50% clipped area keeps the parent buffer; <=50% crops; empty clip yields 1x1 preview.
    let mut c = canvas(16, 0);
    c.clip_path(&rect(0., 0., 12., 12.), ID, FillRule::NonZero)
        .unwrap(); // 144 > 128
    c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED)
        .unwrap();
    assert_eq!((c.bitmap().width, c.bitmap().height), (16, 16));
    c.end_layer(false).unwrap();

    let mut c = canvas(16, 0);
    c.clip_path(&rect(2., 3., 8., 8.), ID, FillRule::NonZero)
        .unwrap(); // 64 <= 128
    c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED)
        .unwrap();
    assert_eq!((c.bitmap().width, c.bitmap().height), (8, 8));
    c.end_layer(false).unwrap();

    let mut c = canvas(256, 0);
    c.clip_path(&rect(300., 300., 5., 5.), ID, FillRule::NonZero)
        .unwrap();
    c.begin_group(1., BlendMode::Normal, 0).unwrap();
    assert_eq!((c.bitmap().width, c.bitmap().height), (1, 1));
    c.end_layer(true).unwrap();

    // 1000-iteration churn inside a knockout whole-buffer parent stays leak-free.
    let mut c = canvas(128, 0x3366_99c0);
    c.begin_group(1., BlendMode::Normal, GROUP_KNOCKOUT | GROUP_WHOLE_BUFFER)
        .unwrap();
    c.clip_path(&rect(40., 40., 8., 8.), ID, FillRule::NonZero)
        .unwrap();
    c.begin_group(1., BlendMode::Normal, 0).unwrap();
    c.end_layer(false).unwrap();
    let stable = c.memory_size();
    for i in 0..1000u32 {
        c.begin_group(0.5, BlendMode::Normal, 0).unwrap();
        fill_all(&mut c, 128., 0xff33_6680, false);
        c.end_layer(i % 2 == 1).unwrap();
        assert_eq!(c.memory_size(), stable);
    }
    c.end_layer(false).unwrap();

    // Layer budget distinguishes WHOLE_BUFFER (1.5+1.5 MiB > 2 MiB -> Limit) from cropped.
    for whole in [false, true] {
        let mut c = canvas(256, 0);
        c.set_layer_budget(2 * 1024 * 1024).unwrap();
        c.begin_group(1., BlendMode::Normal, GROUP_WHOLE_BUFFER)
            .unwrap();
        c.clip_path(&rect(100., 100., 16., 16.), ID, FillRule::NonZero)
            .unwrap();
        let res = c.begin_group(
            1.,
            BlendMode::Normal,
            if whole { GROUP_WHOLE_BUFFER } else { 0 },
        );
        if whole {
            assert_eq!(res.unwrap_err().status, Status::Limit);
        } else {
            res.unwrap();
            c.end_layer(false).unwrap();
        }
    }

    // Cropped soft mask budget (mirrors test_render_audit.c::soft_mask_budget).
    for limit in [64usize, 68] {
        let mut c = Canvas::create(&CanvasConfig {
            width: 8,
            height: 8,
            channels: 4,
            background: 0,
            mask_budget: limit,
        })
        .unwrap();
        c.clip_path(
            &rect(0., 0., 8., 8.),
            [0.25, 0., 0., 0.25, 2., 2.],
            FillRule::NonZero,
        )
        .unwrap();
        c.begin_layer(1., BlendMode::Normal).unwrap();
        assert_eq!((c.bitmap().width, c.bitmap().height), (2, 2));
        let before = c.memory_size();
        if limit == 64 {
            assert_eq!(
                c.set_soft_mask(Some(vec![128; 64])).unwrap_err().status,
                Status::Limit
            );
            assert_eq!(c.memory_size(), before);
        } else {
            c.set_soft_mask(Some(vec![128; 64])).unwrap();
            assert_eq!(c.memory_size(), before + 4);
            c.set_soft_mask(Some(vec![200; 64])).unwrap();
            assert_eq!(c.memory_size(), before + 4);
            c.set_soft_mask(None).unwrap();
            assert_eq!(c.memory_size(), before);
            c.end_layer(false).unwrap();
        }
    }
}

#[test]
fn group_clip_scan_enforces_work_budget_and_cancellation() {
    // Cropped begin_group scans the clip and honors work budget; WHOLE_BUFFER skips scan.
    let mut c = canvas(16, 0);
    c.clip_path(&rect(2., 2., 4., 4.), ID, FillRule::NonZero)
        .unwrap();
    c.set_work_budget(100).unwrap(); // 16*16 = 256 > 100
    assert_eq!(
        c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED)
            .unwrap_err()
            .status,
        Status::Limit
    );

    let mut c = canvas(16, 0);
    c.clip_path(&rect(2., 2., 4., 4.), ID, FillRule::NonZero)
        .unwrap();
    c.set_work_budget(100).unwrap();
    c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_WHOLE_BUFFER)
        .unwrap();
    c.end_layer(false).unwrap();

    // Cancellation during begin_group clip scan stops promptly and poisons the canvas.
    let polls = Cell::new(0u32);
    let cancel = || {
        let next = polls.get() + 1;
        polls.set(next);
        next >= 5
    };
    let control = Control::with_cancel(&cancel);
    let mut c =
        Canvas::create_with_control(&CanvasConfig::rgba(32, 32, 0), Some(&control)).unwrap();
    c.clip_path(&rect(4., 4., 4., 4.), ID, FillRule::NonZero)
        .unwrap();
    polls.set(0);
    assert_eq!(
        c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED)
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    assert!(polls.get() <= 6);
    assert_eq!(c.take().unwrap_err().status, Status::Cancelled);
}
