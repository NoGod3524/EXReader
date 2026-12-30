// SPDX-License-Identifier: MIT
//! An all-opaque soft mask exercises the full precision compositor without
//! changing the expected coverage. Compare each byte and the commit charges.
use super::super::{
    ALPHA_CONSTANT_SHAPE, ALPHA_IMAGE_SHAPE, Bitmap, DRAW_FILL, DRAW_STROKE, GROUP_ISOLATED,
    GROUP_RGB, IDENTITY, PdfBlendMode, PdfCanvas, PdfCanvasConfig, PdfDevice, PdfFillRule,
    PdfImageLayer, PdfPathStyle, PixelFormat,
};
use hayro_interpret::kurbo::{Rect, Shape};
use std::sync::Arc;

const MODES: [PdfBlendMode; 16] = [
    PdfBlendMode::Normal,
    PdfBlendMode::Multiply,
    PdfBlendMode::Screen,
    PdfBlendMode::Overlay,
    PdfBlendMode::Darken,
    PdfBlendMode::Lighten,
    PdfBlendMode::ColorDodge,
    PdfBlendMode::ColorBurn,
    PdfBlendMode::HardLight,
    PdfBlendMode::SoftLight,
    PdfBlendMode::Difference,
    PdfBlendMode::Exclusion,
    PdfBlendMode::Hue,
    PdfBlendMode::Saturation,
    PdfBlendMode::Color,
    PdfBlendMode::Luminosity,
];

fn canvas(background: u32) -> PdfCanvas<'static> {
    let mut c = PdfCanvas::create(
        &PdfCanvasConfig {
            width: 37,
            height: 17,
            channels: 4,
            background,
            mask_budget: 0,
            layer_budget: 0,
            work_budget: 0,
        },
        None,
    )
    .unwrap();
    c.tile_origin = Some((0, 0));
    c
}

fn mask(c: &mut PdfCanvas<'_>, scalar: bool) {
    if scalar {
        c.state.soft = Some(Arc::new(vec![255; c.area()]));
    }
}

#[test]
fn clip_bounds_match_full_mask_scans_through_intersections_groups_and_restore() {
    use super::super::PdfDrawState;
    use hayro_interpret::kurbo::BezPath;

    let verify = |c: &PdfCanvas<'_>| {
        let pixels = c.state.clip.as_ref().unwrap();
        let exact = c.region().tight(pixels, c.width());
        let cached = c.clipped();
        assert_eq!(
            (cached.columns(), cached.rows()),
            (exact.columns(), exact.rows())
        );
    };
    let triangle = |right: f64, bottom: f64| {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.line_to((right, 0.));
        path.line_to((0., bottom));
        path.close_path();
        path
    };
    let rect = |l, t, r, b| Rect::new(l, t, r, b).to_path(0.1);
    for spanning in [false, true] {
        let mut c = canvas(0xffff_ffff);
        c.state(PdfDrawState::Save).unwrap();
        if spanning {
            c.clip(
                &rect(0., 2.75, 37., 13.),
                IDENTITY,
                PdfFillRule::NonZero,
                false,
            )
            .unwrap();
        }
        c.clip(
            &rect(3.9999, 1.75, 17.5, 14.0001),
            IDENTITY,
            PdfFillRule::NonZero,
            false,
        )
        .unwrap();
        verify(&c);
        let before = c.clipped();
        c.begin_group(1., PdfBlendMode::Normal, GROUP_ISOLATED)
            .unwrap();
        c.clip(&triangle(19., 12.), IDENTITY, PdfFillRule::EvenOdd, false)
            .unwrap();
        verify(&c);
        c.clip(&triangle(37., 17.), IDENTITY, PdfFillRule::NonZero, false)
            .unwrap();
        verify(&c);
        c.end_layer(true).unwrap();
        verify(&c);
        assert_eq!(c.clipped().columns(), before.columns());
        assert_eq!(c.clipped().rows(), before.rows());
        c.state(PdfDrawState::BeginClip).unwrap();
        c.clip(&triangle(15., 14.), IDENTITY, PdfFillRule::NonZero, true)
            .unwrap();
        c.clip(
            &rect(11., 6., 28., 11.),
            IDENTITY,
            PdfFillRule::NonZero,
            true,
        )
        .unwrap();
        c.state(PdfDrawState::EndClip).unwrap();
        verify(&c);
        c.state(PdfDrawState::Save).unwrap();
        c.clip(
            &rect(25., 0., 28., 13.),
            IDENTITY,
            PdfFillRule::NonZero,
            false,
        )
        .unwrap();
        verify(&c);
        assert_eq!(c.clipped().area(), 0);
        c.state(PdfDrawState::Restore).unwrap();
        verify(&c);
        c.state(PdfDrawState::Restore).unwrap();
        assert_eq!(c.clipped().area(), c.area());
    }
}

#[test]
fn narrow_clips_reuse_storage_but_still_charge_a_full_mask() {
    use super::super::PdfDrawState;
    use exreader_core::error::Status;
    let mut c = canvas(0xffff_ffff);
    c.mask_budget = c.area();
    for left in [0., 7., 19., 36.] {
        c.state(PdfDrawState::Save).unwrap();
        let rect = Rect::new(left, 2., left + 1., 3.).to_path(0.1);
        c.clip(&rect, IDENTITY, PdfFillRule::NonZero, false)
            .unwrap();
        assert_eq!(c.masks, 1);
        assert_eq!(c.clipped().area(), 1);
        assert_eq!(
            c.state
                .clip
                .as_ref()
                .unwrap()
                .iter()
                .filter(|&&v| v != 0)
                .count(),
            1
        );
        c.state(PdfDrawState::Restore).unwrap();
    }
    let rect = Rect::new(3., 2., 4., 3.).to_path(0.1);
    c.clip(&rect, IDENTITY, PdfFillRule::NonZero, false)
        .unwrap();
    assert_eq!(
        c.clip(&rect, IDENTITY, PdfFillRule::NonZero, false)
            .unwrap_err()
            .status,
        Status::Limit
    );
}

fn pattern(c: &mut PdfCanvas<'_>, mode: PdfBlendMode) {
    c.blend(mode).unwrap();
    for (i, &color) in [
        0x9555_2fff,
        0x05c1_9f80,
        0x415c_3c50,
        0x3020_c701,
        0xbc94_0600,
    ]
    .iter()
    .enumerate()
    {
        let x = i as f64 * 5.25;
        let path = Rect::new(x, 1.25, x + 14.125, 12.5).to_path(0.1);
        for flags in [DRAW_FILL, DRAW_STROKE, DRAW_FILL | DRAW_STROKE] {
            c.path(
                &path,
                IDENTITY,
                &PdfPathStyle {
                    fill: color,
                    stroke: if flags == DRAW_FILL | DRAW_STROKE {
                        color ^ 0xa7f3_2487
                    } else {
                        color
                    },
                    flags,
                    ..PdfPathStyle::default()
                },
                None,
            )
            .unwrap();
        }
    }
}

#[test]
fn page_storage_matches_explicit_paper_across_group_scopes() {
    for background in [0xffff_ffff, 0x1a32_70ff, 0x6780_45a4, 0x1020_3000, 0] {
        for (flags, crop, commit) in [
            (GROUP_ISOLATED, false, true),
            (GROUP_ISOLATED, false, false),
            (GROUP_ISOLATED, true, true),
            (GROUP_ISOLATED | super::super::GROUP_KNOCKOUT, false, true),
            (GROUP_RGB, false, true),
        ] {
            let render = |reuse: bool| {
                let config = PdfCanvasConfig {
                    width: 37,
                    height: 17,
                    channels: 4,
                    background,
                    mask_budget: 0,
                    layer_budget: 0,
                    work_budget: 0,
                };
                let mut c = if reuse {
                    PdfCanvas::for_page(&config, None)
                } else {
                    PdfCanvas::create(&config, None)
                }
                .unwrap();
                c.tile_origin = Some((7, 11));
                if crop {
                    c.clip(
                        &Rect::new(0.2, 0., 36.5, 16.75).to_path(0.1),
                        IDENTITY,
                        PdfFillRule::NonZero,
                        false,
                    )
                    .unwrap();
                }
                let output = c.bitmap.pixels.as_ptr();
                c.begin_group(1., PdfBlendMode::Normal, flags).unwrap();
                if reuse && flags == GROUP_ISOLATED && !crop {
                    assert_eq!(c.bitmap.pixels.capacity(), 0);
                }
                pattern(&mut c, PdfBlendMode::Multiply);
                c.begin_group(0.75, PdfBlendMode::Normal, GROUP_RGB)
                    .unwrap();
                pattern(&mut c, PdfBlendMode::Screen);
                c.end_layer(true).unwrap();
                c.end_layer(commit).unwrap();
                assert_eq!(output, c.bitmap.pixels.as_ptr());
                // Annotation appearances blend against the committed paper.
                pattern(&mut c, PdfBlendMode::Overlay);
                (c.work_used(), c.take().unwrap())
            };
            assert_eq!(
                render(true),
                render(false),
                "{background:x}, {flags}, {crop}, {commit}"
            );
        }
    }
}

#[test]
fn packed_paths_and_groups_match_scalar_with_alpha_and_clipping() {
    for mode in MODES {
        for (bg, opacity) in [(0x307f_d6ff, 1.0), (0x50b0_3294, 0.6), (0x8046_5900, 0.5)] {
            let paint = |scalar| {
                let mut c = canvas(bg);
                c.clip(
                    &Rect::new(1.25, 0.25, 36.75, 15.5).to_path(0.1),
                    IDENTITY,
                    PdfFillRule::NonZero,
                    false,
                )
                .unwrap();
                mask(&mut c, scalar);
                pattern(&mut c, mode);
                c.begin_group(opacity, mode, GROUP_ISOLATED | GROUP_RGB)
                    .unwrap();
                mask(&mut c, scalar);
                c.alpha_source(ALPHA_CONSTANT_SHAPE).unwrap();
                pattern(&mut c, mode);
                c.begin_group(1.0, PdfBlendMode::Normal, GROUP_ISOLATED)
                    .unwrap();
                mask(&mut c, scalar);
                pattern(&mut c, mode);
                c.end_layer(true).unwrap();
                c.end_layer(true).unwrap();
                c.take().unwrap().pixels
            };
            assert_eq!(paint(false), paint(true), "{mode:?}, {bg:#x}");
        }
    }
}

#[test]
fn repeated_group_rows_preserve_backdrop_edges_and_work() {
    use super::super::{GROUP_KNOCKOUT, MASK_GRAY};
    let mut gray = Bitmap::new(1, 1, PixelFormat::Gray8).unwrap();
    gray.pixels[0] = 128;
    let mut image = PdfImageLayer {
        bitmap: Bitmap::new(1, 1, PixelFormat::Rgba8).unwrap(),
        interpolate: true,
        mask: Some(Box::new(PdfImageLayer {
            bitmap: gray,
            interpolate: false,
            mask: None,
            mask_mode: 0,
            matte: None,
        })),
        mask_mode: MASK_GRAY,
        matte: None,
    };
    image.bitmap.pixels.copy_from_slice(&[204, 77, 26, 253]);
    for mode in MODES {
        for flags in [GROUP_RGB, GROUP_RGB | GROUP_KNOCKOUT] {
            let render = |scalar| {
                let mut c = canvas(0x386b_c08f);
                // Vary one pixel in the middle of an otherwise uniform backdrop.
                c.bitmap.pixels[(4 * 37 + 19) * 4] = 237;
                c.begin_group(0.84, mode, flags).unwrap();
                mask(&mut c, scalar);
                c.blend(mode).unwrap();
                c.path(
                    &Rect::new(0., 0., 37., 16.75).to_path(0.1),
                    IDENTITY,
                    &PdfPathStyle {
                        flags: DRAW_FILL,
                        fill: 0xf041_7281,
                        ..PdfPathStyle::default()
                    },
                    None,
                )
                .unwrap();
                c.alpha_source(ALPHA_IMAGE_SHAPE | ALPHA_CONSTANT_SHAPE)
                    .unwrap();
                for matrix in [[37., 0., 0., 17., 0., 0.], [33.5, 0., 0., 14.5, 0.5, 1.5]] {
                    c.image(&image, None, matrix, 0.7).unwrap();
                }
                c.begin_group(0.63, mode, GROUP_RGB).unwrap();
                mask(&mut c, scalar);
                c.blend(mode).unwrap();
                c.clip(
                    &Rect::new(0.25, 0.75, 36.75, 16.).to_path(0.1),
                    IDENTITY,
                    PdfFillRule::NonZero,
                    false,
                )
                .unwrap();
                c.path(
                    &Rect::new(0., 0., 37., 17.).to_path(0.1),
                    IDENTITY,
                    &PdfPathStyle {
                        flags: DRAW_FILL | DRAW_STROKE,
                        fill: 0x3399_ff81,
                        stroke: 0xb551_0323,
                        ..PdfPathStyle::default()
                    },
                    None,
                )
                .unwrap();
                c.end_layer(true).unwrap();
                c.end_layer(true).unwrap();
                (c.work_used(), c.take().unwrap().pixels)
            };
            assert_eq!(render(false), render(true), "{mode:?}, {flags}");
        }
    }
}

#[test]
fn normal_source_over_rounds_half_bytes_before_the_page_background() {
    let rect = Rect::new(0., 0., 4., 4.).to_path(0.1);
    let fill = |c: &mut PdfCanvas<'_>, color| {
        c.path(
            &rect,
            IDENTITY,
            &PdfPathStyle {
                fill: color,
                flags: DRAW_FILL,
                ..PdfPathStyle::default()
            },
            None,
        )
        .unwrap();
    };
    // At red=223, black coverage 150 over opacity 18 gives exactly
    // 223 * 18 * 105 / (150 * 255 + 18 * 105) = 10.5.
    for (red, straight, on_white) in [
        (222, [10, 10, 10, 157], [104, 104, 104, 255]),
        (223, [11, 10, 10, 157], [105, 104, 104, 255]),
        (224, [11, 10, 10, 157], [105, 104, 104, 255]),
    ] {
        let backdrop = u32::from_be_bytes([red, 219, 213, 18]);
        for scalar in [false, true] {
            let mut c = canvas(backdrop);
            mask(&mut c, scalar);
            fill(&mut c, 150);
            assert_eq!(c.take().unwrap().pixel_rgba(1, 1), Some(straight));
            let mut c = canvas(0xffff_ffff);
            c.begin_group(1., PdfBlendMode::Normal, GROUP_ISOLATED)
                .unwrap();
            fill(&mut c, backdrop);
            mask(&mut c, scalar);
            fill(&mut c, 150);
            c.end_layer(true).unwrap();
            assert_eq!(c.take().unwrap().pixel_rgba(1, 1), Some(on_white));
        }
    }
}

#[test]
fn isolated_group_rows_charge_source_alpha_before_clip_opacity_and_blending() {
    use super::super::Buffer;

    for nested in [false, true] {
        for (mode, opacity, clipped) in [
            (PdfBlendMode::Normal, 1., false),
            (PdfBlendMode::Normal, 1., true),
            (PdfBlendMode::Normal, 0., false),
            (PdfBlendMode::Multiply, 0.625, false),
        ] {
            let commit = |scalar| {
                let mut c = canvas(0x3080_a0ff);
                if nested {
                    c.begin_group(1., PdfBlendMode::Normal, GROUP_ISOLATED)
                        .unwrap();
                }
                if clipped {
                    c.clip(
                        &Rect::new(0.25, 0.25, 36.75, 16.75).to_path(0.1),
                        IDENTITY,
                        PdfFillRule::NonZero,
                        false,
                    )
                    .unwrap();
                }
                mask(&mut c, scalar);
                c.begin_group(opacity, mode, GROUP_ISOLATED | GROUP_RGB)
                    .unwrap();
                let Buffer::Isolated(image, _) = &mut c.layers.last_mut().unwrap().data else {
                    unreachable!()
                };
                assert_eq!(image.width, 37);
                let rows = image.pixels.as_chunks_mut::<4>().0.as_chunks_mut::<37>().0;
                // Hidden RGB must have no effect. Both extremes may also
                // appear at the start of a nonuniform row.
                rows[0].fill([1, 2, 3, 0]);
                rows[1].fill([91, 33, 71, 255]);
                rows[2][19] = [163, 51, 203, 127];
                rows[2][36] = [235, 33, 42, 255];
                rows[3].fill([0, 92, 117, 255]);
                rows[3][35][3] = 0;
                let before = c.work_used();
                c.end_layer(true).unwrap();
                assert_eq!(c.work_used() - before, 2 * (37 + 2 + 36));
                if nested {
                    c.end_layer(true).unwrap();
                }
                (c.work_used(), c.take().unwrap().pixels)
            };
            assert_eq!(
                commit(false),
                commit(true),
                "{mode:?}, {opacity}, {clipped}, {nested}"
            );
        }
    }
}

#[test]
fn isolated_group_counts_only_covered_pixels_and_obeys_exact_budget() {
    let mut c = canvas(0x3080_a0ff);
    c.begin_group(1.0, PdfBlendMode::Normal, GROUP_ISOLATED | GROUP_RGB)
        .unwrap();
    let box_path = Rect::new(3., 2., 9., 5.).to_path(0.1);
    c.path(
        &box_path,
        IDENTITY,
        &PdfPathStyle {
            fill: 0x7f22_94bd,
            ..PdfPathStyle::default()
        },
        None,
    )
    .unwrap();
    let cost = c.work_used() + 2 * 6 * 3;
    c.work_budget = cost;
    c.end_layer(true).unwrap();
    assert_eq!(c.work_used(), cost);
    c.take().unwrap();
}

#[test]
fn image_samples_match_scalar_at_edges_and_tile_origins() {
    let mut src = PdfImageLayer {
        bitmap: Bitmap::new(13, 7, PixelFormat::Rgba8).unwrap(),
        interpolate: false,
        mask: None,
        mask_mode: 0,
        matte: None,
    };
    for (i, p) in src
        .bitmap
        .pixels
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        *p = [
            (i * 27) as u8,
            (i * 3) as u8,
            (i * 17) as u8,
            if i < 52 { 255 } else { (i * 249) as u8 },
        ];
    }
    let mut gray = Bitmap::new(9, 11, PixelFormat::Gray8).unwrap();
    for (i, value) in gray.pixels.iter_mut().enumerate() {
        *value = match i / 9 {
            0 | 1 | 8 => 0,
            2 | 3 | 9 => 255,
            _ => (27 * i) as u8,
        };
    }
    let soft = PdfImageLayer {
        bitmap: gray,
        interpolate: false,
        mask: None,
        mask_mode: 0,
        matte: None,
    };
    for (linear, masked) in [(false, false), (true, false), (true, true), (false, true)] {
        src.interpolate = linear;
        src.mask = masked.then(|| Box::new(soft.clone()));
        src.mask_mode = super::super::MASK_GRAY;
        for matrix in [
            [31.25, 0., 0., 13.5, 3.5, 4.25],
            [31.25, 0.000_030_518, 0., 13.5, 3.5, 4.25],
            [0., 14., -31., 0., 34., 2.],
            [22., -3.25, 5.75, 14.5, 3., 4.25],
            [-5.5, 0., 0., -6.375, 12.25, 9.75],
            [13., 0., 0., 7., 4., 3.],
            [0.75, 0., 0., 0.75, 9.25, 12.75],
        ] {
            for mode in [
                PdfBlendMode::Normal,
                PdfBlendMode::SoftLight,
                PdfBlendMode::Hue,
            ] {
                let paint = |scalar| {
                    let mut c = canvas(0x307f_d6ff);
                    c.image_origin = [2, 1];
                    mask(&mut c, scalar);
                    c.blend(mode).unwrap();
                    c.image(&src, None, matrix, 1.0).unwrap();
                    c.begin_group(1.0, PdfBlendMode::Normal, GROUP_ISOLATED)
                        .unwrap();
                    mask(&mut c, scalar);
                    c.alpha_source(ALPHA_IMAGE_SHAPE | ALPHA_CONSTANT_SHAPE)
                        .unwrap();
                    c.state.clip = Some(Arc::new((0..c.area()).map(|i| (17 * i) as u8).collect()));
                    c.blend(mode).unwrap();
                    c.image(&src, None, matrix, 0.7).unwrap();
                    c.image(&src, None, matrix, 0.4).unwrap();
                    c.end_layer(true).unwrap();
                    c.take().unwrap().pixels
                };
                assert_eq!(paint(false), paint(true), "{mode:?}, {matrix:?}");
            }
        }
    }
    src.bitmap = Bitmap::filled(13, 7, PixelFormat::Rgba8, 0x2387_eaff).unwrap();
    src.interpolate = false;
    src.mask = Some(Box::new(soft));
    for alpha in [1., 0.55, 0.25] {
        let paint = |scalar| {
            let mut c = canvas(0x1050_99cc);
            // Both paths pay for a compositing state. The scalar path
            // also has an opaque soft mask solely to disable packing.
            c.alpha_source(ALPHA_CONSTANT_SHAPE).unwrap();
            mask(&mut c, scalar);
            c.image(&src, None, [-29.75, 0., 0., 14.75, 31.5, 0.375], alpha)
                .unwrap();
            (c.work_used(), c.take().unwrap().pixels)
        };
        assert_eq!(paint(false), paint(true));
    }
}

#[test]
fn opaque_affine_rows_match_scalar_at_half_bytes_and_after_translucent_taps() {
    let mut src = PdfImageLayer {
        bitmap: Bitmap::new(51, 27, PixelFormat::Rgba8).unwrap(),
        interpolate: true,
        mask: None,
        mask_mode: 0,
        matte: None,
    };
    for (i, p) in src
        .bitmap
        .pixels
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        *p = [
            (i * 173) as u8,
            if i % 2 == 0 { 94 } else { 95 },
            (i * 245) as u8,
            255,
        ];
    }
    for alpha in [255, 254, 0] {
        src.bitmap.pixels[4 * (51 * 12 + 25) + 3] = alpha;
        for matrix in [
            [25.5, 0., 0., 13.5, 3., 1.],
            [25.5, 0., 0., 13.5, 3. + 1e-11, 1. - 1e-11],
            [38.25, 0., 0., 29.125, -4.25, -8.5],
            [-20.125, 0., 0., -11.75, 23.625, 12.25],
        ] {
            let render = |scalar| {
                let mut c = canvas(0x659f_e9cc);
                c.image_origin = [2, 1];
                c.alpha_source(ALPHA_CONSTANT_SHAPE).unwrap();
                mask(&mut c, scalar);
                c.image(&src, None, matrix, 1.).unwrap();
                (c.work_used(), c.take().unwrap().pixels)
            };
            assert_eq!(render(false), render(true), "{matrix:?} alpha={alpha}");
        }
    }
}

#[test]
fn sampled_rgb_reuses_only_its_placement_and_reapplies_clipping_and_blend() {
    use crate::render::PageCache;
    use crate::renderer::image::{Decoded, RgbImage};
    use hayro_syntax::object::ObjectIdentifier;
    use std::cell::Cell;

    let mut bitmap = Bitmap::filled(41, 20, PixelFormat::Rgba8, 0x295a_a1ff).unwrap();
    for (i, pixel) in bitmap
        .pixels
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
        .skip(410)
    {
        *pixel = [(i * 31) as u8, (i * 97) as u8, (i * 73) as u8, 255];
    }
    let cache = PageCache::default();
    for (masked, solid, shear) in [
        (false, false, 0.),
        (false, false, 0.000_030_518),
        (false, false, -2.75),
        (true, false, 0.),
        (true, true, 0.),
    ] {
        let source = if solid {
            Bitmap::filled(41, 20, PixelFormat::Rgba8, 0x7391_62ff).unwrap()
        } else {
            bitmap.clone()
        };
        let decoded = Arc::new(Decoded {
            layer: PdfImageLayer {
                bitmap: source,
                interpolate: !solid,
                mask: masked.then(|| {
                    let mut bitmap = Bitmap::new(5, 8, PixelFormat::Gray8).unwrap();
                    for (i, value) in bitmap.pixels.iter_mut().enumerate() {
                        *value = (i * 47) as u8;
                    }
                    Box::new(PdfImageLayer {
                        bitmap,
                        interpolate: false,
                        mask: None,
                        mask_mode: 0,
                        matte: None,
                    })
                }),
                mask_mode: super::super::MASK_GRAY,
                matte: None,
            },
            inks: None,
            shaped: false,
            scan_matrix: None,
        });
        let calls = Cell::new(0);
        let paint = |id: u32, width: f64, alpha: f64, left: u32, mode, clip: bool| {
            let matrix = [width, shear, 0., 13.5, 3.375, 0.125];
            let render = |cached| {
                let mut c = canvas(if clip { 0x5129_6aaa } else { 0x5387_91ff });
                // The same mask run crosses several changes of backdrop.
                for pixel in c.bitmap.pixels.as_chunks_mut::<4>().0.iter_mut().step_by(4) {
                    pixel[0] ^= 0xcf;
                }
                c.image_origin = [left, 0];
                c.blend(mode).unwrap();
                if clip {
                    c.state.clip = Some(Arc::new((0..c.area()).map(|i| (i * 17) as u8).collect()));
                }
                if cached {
                    assert!(
                        c.cached_image(
                            &cache,
                            RgbImage {
                                source: ObjectIdentifier::new(id, 0),
                                mask: masked.then(|| ObjectIdentifier::new(42, 0)),
                                matte: None,
                                interpolate: !solid,
                                size: [width.to_bits(), 13.5f64.to_bits()],
                                intent: 0,
                                tile: false,
                                reduce_masks: false,
                            },
                            matrix,
                            alpha,
                            || {
                                calls.set(calls.get() + 1);
                                Ok(Some(Arc::clone(&decoded)))
                            }
                        )
                        .unwrap()
                    );
                } else {
                    c.image(&decoded.layer, None, matrix, alpha).unwrap();
                }
                (c.work_used(), c.take().unwrap().pixels)
            };
            assert_eq!(render(true), render(false));
            calls.get()
        };
        let normal = PdfBlendMode::Normal;
        assert_eq!(paint(2, 31.5, 1., 0, normal, true), 1);
        assert_eq!(paint(2, 31.5, 1., 0, normal, false), 1);
        assert_eq!(paint(2, 31.5, 1., 0, PdfBlendMode::Multiply, true), 1);
        assert_eq!(paint(2, 31.5, 1., 1, normal, false), 2);
        assert_eq!(paint(2, 31.5, 0.7, 1, normal, false), 3);
        assert_eq!(paint(2, 31.25, 0.7, 1, normal, false), 4);
        assert_eq!(paint(3, 31.25, 0.7, 1, normal, false), 5);
    }
}

#[test]
fn uniform_masked_sources_fit_the_cache_beyond_the_rgba_limit() {
    use crate::render::{ImageKey, MAX_IMAGE_BYTES, PageCache};
    use crate::renderer::image::{Decoded, RgbImage};
    use hayro_syntax::object::ObjectIdentifier;

    // One column beyond the RGBA cap. The same mask covers every source
    // pixel, including the final pixel which disproves uniformity.
    let [width, height] = [1025, 1024];
    let matrix = [f64::from(width), 0., 0., f64::from(height), 0., 0.];
    let cache = PageCache::default();
    for solid in [true, false] {
        let object = RgbImage {
            source: ObjectIdentifier::new(if solid { 1 } else { 2 }, 0),
            mask: Some(ObjectIdentifier::new(3, 0)),
            matte: None,
            interpolate: false,
            size: [matrix[0].to_bits(), matrix[3].to_bits()],
            intent: 0,
            tile: false,
            reduce_masks: false,
        };
        let mut bitmap = Bitmap::filled(2, 2, PixelFormat::Rgba8, 0x7e65_01ff).unwrap();
        if !solid {
            bitmap.pixels[14] = 2;
        }
        let decoded = Decoded {
            layer: PdfImageLayer {
                bitmap,
                interpolate: false,
                mask: Some(Box::new(PdfImageLayer {
                    bitmap: Bitmap::from_raw(1, 4, 1, 1, vec![0, 255, 123, 123]).unwrap(),
                    interpolate: false,
                    mask: None,
                    mask_mode: 0,
                    matte: None,
                })),
                mask_mode: super::super::MASK_GRAY,
                matte: None,
            },
            inks: None,
            shaped: false,
            scan_matrix: None,
        };
        let config = PdfCanvasConfig {
            width,
            height,
            channels: 4,
            background: 0,
            mask_budget: 0,
            layer_budget: 0,
            work_budget: 0,
        };
        let mut c = PdfCanvas::create(&config, None).unwrap();
        assert!(
            c.cached_image(&cache, object, matrix, 1., || Ok(Some(Arc::new(decoded))))
                .unwrap()
        );
        let first = c.take().unwrap();
        assert!(first.pixels.len() > MAX_IMAGE_BYTES);
        let hit = cache.sampled_image(ImageKey {
            object,
            matrix: matrix.map(f64::to_bits),
            alpha: 1f64.to_bits(),
            origin: [0; 2],
            rect: [0, 0, width, height],
        });
        assert_eq!(hit.is_some(), solid);
        if let Some(stored) = hit {
            assert_eq!(stored.solid, Some([126, 101, 1, 255]));
            assert_eq!(stored.bitmap.pixels.len(), first.pixels.len() / 4);
            let mut c = PdfCanvas::create(&config, None).unwrap();
            assert!(
                c.cached_image(&cache, object, matrix, 1., || unreachable!())
                    .unwrap()
            );
            let second = c.take().unwrap();
            assert_eq!(second.pixels.len(), first.pixels.len());
            let difference = first
                .pixels
                .iter()
                .zip(&second.pixels)
                .position(|(a, b)| a != b);
            assert_eq!(difference, None, "a cache hit changed a rendered byte");
        }
    }
}

#[test]
fn soft_mask_spans_match_float_layers_after_clips_repainting_and_budget_limits() {
    use super::super::{Buffer, PdfPaintSample, PdfPaintSource};
    use exreader_core::error::{Control, Status};
    use std::cell::Cell;

    struct Vertical;
    impl PdfPaintSource for Vertical {
        fn constant_axes(&self, _: [f64; 6], _: u32) -> [Option<f64>; 2] {
            // Interior columns can be filled together. The remaining
            // samples extend each stored span one pixel at a time.
            [Some(26.), None]
        }
        fn sample(
            &mut self,
            _: f64,
            y: f64,
            _: u32,
        ) -> exreader_core::error::Result<PdfPaintSample> {
            Ok(PdfPaintSample {
                components: [y / 17., 0.25, 0.6, 0.],
                shape: 1.,
                opacity: 1.,
            })
        }
    }

    let bytes = 37 * 17 * 24;
    let cancelled = Cell::new(false);
    let poll = || cancelled.get();
    let control = Control::with_cancel(&poll);
    let config = PdfCanvasConfig {
        width: 37,
        height: 17,
        channels: 4,
        background: 0x8312_75ff,
        mask_budget: 0,
        layer_budget: bytes,
        work_budget: 0,
    };
    let render = |controlled: bool, repaint: bool, limit: Option<usize>| {
        let mut c = PdfCanvas::create(&config, controlled.then_some(&control)).unwrap();
        c.mask_viewport = Some([3, 0, 34, 17]);
        c.clip(
            &Rect::new(0., 0.75, 37., 16.5).to_path(0.1),
            IDENTITY,
            PdfFillRule::NonZero,
            false,
        )
        .unwrap();
        c.begin_group(1., PdfBlendMode::Normal, GROUP_RGB).unwrap();
        assert_eq!(c.layer_bytes, bytes);
        c.paint(&mut Vertical, IDENTITY, 1.).unwrap();
        assert_eq!(matches!(c.layers[0].data, Buffer::Mask(_)), !controlled);
        if repaint {
            c.path(
                &Rect::new(11., 5., 12., 6.).to_path(0.1),
                IDENTITY,
                &PdfPathStyle {
                    fill: 0xa635_11ad,
                    flags: DRAW_FILL,
                    ..PdfPathStyle::default()
                },
                None,
            )
            .unwrap();
            assert!(matches!(c.layers[0].data, Buffer::Rgb(_)));
        }
        if let Some(budget) = limit {
            c.work_budget = budget;
        }
        let error = c.end_layer(true).err().map(|e| e.status);
        (c.work_used(), error, c.bitmap.pixels)
    };
    for repaint in [false, true] {
        let full = render(true, repaint, None);
        assert_eq!(full.1, None);
        assert_eq!(render(false, repaint, None), full);
        assert_eq!(render(false, repaint, Some(full.0)), full);
        let low = Some(full.0 - 1);
        let failed = render(false, repaint, low);
        assert_eq!(failed.1, Some(Status::Limit));
        assert_eq!(failed, render(true, repaint, low));
    }
    let mut c = PdfCanvas::create(&config, Some(&control)).unwrap();
    c.mask_viewport = Some([0, 0, 37, 17]);
    c.begin_group(1., PdfBlendMode::Normal, GROUP_RGB).unwrap();
    cancelled.set(true);
    assert_eq!(
        c.paint(&mut Vertical, IDENTITY, 1.).unwrap_err().status,
        Status::Cancelled
    );
    let mut c = PdfCanvas::create(
        &PdfCanvasConfig {
            layer_budget: bytes - 1,
            ..config
        },
        None,
    )
    .unwrap();
    c.mask_viewport = Some([0, 0, 37, 17]);
    assert_eq!(
        c.begin_group(1., PdfBlendMode::Normal, GROUP_RGB)
            .unwrap_err()
            .status,
        Status::Limit
    );
}

#[test]
fn edge_reuse_preserves_every_bayer_boundary_and_charges_each_pixel() {
    use super::super::{PdfPaintSample, PdfPaintSource};

    struct Edge {
        reuse: bool,
        dither: bool,
        calls: usize,
    }
    impl PdfPaintSource for Edge {
        fn constant_axes(&self, _: [f64; 6], _: u32) -> [Option<f64>; 2] {
            [self.reuse.then_some(20.), None]
        }
        fn rgb_row_bound(&self, _: [f64; 6]) -> Option<(f64, f64)> {
            Some((40., 1e-7))
        }
        fn dither(&self, _: [f64; 6]) -> bool {
            self.dither
        }
        fn sample(
            &mut self,
            x: f64,
            y: f64,
            _: u32,
        ) -> exreader_core::error::Result<PdfPaintSample> {
            self.calls += 1;
            // Only the outer columns can drift under renormalization.
            // Some rows are ties at one or more device phases.
            let n = y.floor();
            let phase = if self.dither {
                (n * 4. + 0.5) / 64.
            } else {
                0.5
            };
            let offset = if x <= 20. { -1e-9 } else { 1e-9 };
            let red = if n >= 16. {
                0.2
            } else {
                (90. + phase) / 255. + offset
            };
            Ok(PdfPaintSample {
                components: [red, 0.6, 0.4, 0.],
                opacity: 1.,
                shape: 1.,
            })
        }
    }
    for dither in [false, true] {
        let draw = |reuse| {
            let mut c = canvas(0x1234_56ff);
            c.tile_origin = Some((43, 729));
            let mut source = Edge {
                reuse,
                dither,
                calls: 0,
            };
            c.paint(&mut source, IDENTITY, 1.).unwrap();
            let work = c.work_used();
            (c.take().unwrap().pixels, work, source.calls)
        };
        let full = draw(false);
        let optimized = draw(true);
        assert_eq!((full.0, full.1), (optimized.0, optimized.1));
        // 16 sensitive rows sample the 17 outer pixels individually.
        // The last one is clear of all boundaries.
        assert_eq!(optimized.2, 4 * (2 * 17 + 16 * 17));
    }
}

#[test]
fn gradient_reuse_keeps_phase_clip_transparency_and_work() {
    use super::super::{PdfPaintSample, PdfPaintSource};
    struct Ramp {
        reuse: Option<f64>,
        rows: bool,
        dither: bool,
        calls: usize,
    }
    impl PdfPaintSource for Ramp {
        fn dither(&self, _: [f64; 6]) -> bool {
            self.dither
        }
        fn constant_axes(&self, _: [f64; 6], _: u32) -> [Option<f64>; 2] {
            [self.rows, !self.rows].map(|fixed| self.reuse.filter(|_| fixed))
        }
        fn sample(
            &mut self,
            x: f64,
            y: f64,
            _: u32,
        ) -> exreader_core::error::Result<PdfPaintSample> {
            self.calls += 1;
            let t = if self.rows { y / 17. } else { x / 37. };
            Ok(PdfPaintSample {
                components: [t, 1. - t, 0.5 * t, 0.],
                shape: if t < 0.17 { 0. } else { 1. },
                opacity: if t < 0.5 { 1. } else { t },
            })
        }
    }
    for mode in MODES {
        for rows in [false, true] {
            for dither in [false, true] {
                let paint = |reuse| {
                    let mut c = canvas(0x4321_91ff);
                    c.tile_origin = Some((5, 3));
                    c.blend(mode).unwrap();
                    let mut ramp = Ramp {
                        reuse,
                        rows,
                        dither,
                        calls: 0,
                    };
                    c.paint(&mut ramp, IDENTITY, 1.).unwrap();
                    c.begin_group(0.68, PdfBlendMode::Normal, GROUP_ISOLATED)
                        .unwrap();
                    c.alpha_source(ALPHA_CONSTANT_SHAPE).unwrap();
                    c.state.clip = Some(Arc::new(
                        (0..c.area())
                            .map(|i| if i < 37 { 0 } else { (i * 53) as u8 })
                            .collect(),
                    ));
                    c.blend(mode).unwrap();
                    c.paint(&mut ramp, IDENTITY, 0.73).unwrap();
                    c.state.soft = Some(Arc::new((0..c.area()).map(|i| (i * 43) as u8).collect()));
                    c.paint(&mut ramp, IDENTITY, 0.25).unwrap();
                    c.state.clip = Some(Arc::new(vec![255; c.area()]));
                    c.state.soft = Some(Arc::new(
                        (0..c.area()).map(|i| (i / 37 * 17) as u8).collect(),
                    ));
                    c.paint(&mut ramp, IDENTITY, 0.67).unwrap();
                    c.end_layer(true).unwrap();
                    let work = c.work_used();
                    (c.take().unwrap().pixels, work, ramp.calls)
                };
                let a = paint(None);
                let b = paint(Some(f64::INFINITY));
                assert_eq!(a.0, b.0, "{mode:?}, rows={rows}, dither={dither}");
                assert_eq!(a.1, b.1);
                assert!(b.2 <= 4 * 4 * 37 && b.2 < a.2);
                let partial = paint(Some(11.5));
                assert_eq!((a.0, a.1), (partial.0, partial.1));
                assert!(partial.2 > b.2 && partial.2 < a.2);
            }
        }
    }
}

#[test]
fn nonisolated_ramp_matches_float_compositing_and_work() {
    use super::super::{PdfPaintSample, PdfPaintSource};
    struct Ramp(bool);
    impl PdfPaintSource for Ramp {
        fn constant_axes(&self, _: [f64; 6], _: u32) -> [Option<f64>; 2] {
            [self.0.then_some(f64::INFINITY), None]
        }
        fn sample(
            &mut self,
            _: f64,
            y: f64,
            _: u32,
        ) -> exreader_core::error::Result<PdfPaintSample> {
            let t = y / 17.;
            Ok(PdfPaintSample {
                components: [t, t * 0.5, 1. - t, 0.],
                shape: if y < 2. { 0. } else { 1. },
                opacity: if y < 8. { 1. } else { t },
            })
        }
    }
    for isolated in [false, true] {
        for opacity in [1., 0.67] {
            let render = |scalar, mode, clipped| {
                let mut c = canvas(0x76c4_8190);
                c.tile_origin = None;
                if isolated {
                    c.begin_group(1., PdfBlendMode::Normal, GROUP_ISOLATED)
                        .unwrap();
                    pattern(&mut c, PdfBlendMode::Normal);
                }
                c.clip(
                    &Rect::new(1.5, 1.25, 36.75, 16.5).to_path(0.1),
                    IDENTITY,
                    PdfFillRule::NonZero,
                    false,
                )
                .unwrap();
                mask(&mut c, scalar);
                c.begin_group(opacity, mode, GROUP_RGB).unwrap();
                if clipped {
                    c.clip(
                        &Rect::new(0., 2.5, 37., 15.25).to_path(0.1),
                        IDENTITY,
                        PdfFillRule::NonZero,
                        false,
                    )
                    .unwrap();
                }
                c.paint(&mut Ramp(!scalar), IDENTITY, 1.).unwrap();
                c.end_layer(true).unwrap();
                if isolated {
                    c.end_layer(true).unwrap();
                }
                (c.work_used(), c.take().unwrap().pixels)
            };
            for mode in MODES {
                for clipped in [false, true] {
                    assert_eq!(
                        render(false, mode, clipped),
                        render(true, mode, clipped),
                        "{isolated}, {opacity}, {mode:?}, {clipped}"
                    );
                }
            }
        }
    }
}
