// SPDX-License-Identifier: MIT
//! DeviceCMYK groups composed as inks and displayed through the default profile.
#![cfg(feature = "icc")]
use exreader_core::{
    bitmap::{Bitmap, PixelFormat},
    error::{Control, Status},
    icc::{IccProfile, Intent},
};
use exreader_reflow::*;

const ID: [f64; 6] = [1., 0., 0., 1., 0., 0.];
const BASE: [f64; 4] = [0.2, 0.4, 0.6, 0.1];
const RICH: [f64; 4] = [1., 1., 0., 1.];

fn rect(w: f64, h: f64) -> [PathSegment; 5] {
    [
        PathSegment::move_to(0., 0.),
        PathSegment::line_to(w, 0.),
        PathSegment::line_to(w, h),
        PathSegment::line_to(0., h),
        PathSegment::close(),
    ]
}
fn canvas() -> Canvas<'static> {
    Canvas::create(&CanvasConfig::rgba(8, 8, u32::MAX)).unwrap()
}
fn solid(fill: u32) -> DrawStyle {
    DrawStyle {
        fill,
        ..DrawStyle::default()
    }
}
fn fill_inks(c: &mut Canvas<'_>, inks: [f64; 4], alpha: u32) {
    c.draw_path_cmyk(&rect(8., 8.), ID, &solid(alpha), inks, inks)
        .unwrap();
}
fn display(inks: [f64; 4]) -> [f64; 3] {
    IccProfile::default_cmyk(None)
        .unwrap()
        .to_rgb(&inks, Intent::RelativeColorimetric)
        .unwrap()
}
fn inverse(rgb: [f64; 3]) -> [f64; 4] {
    IccProfile::default_cmyk(None)
        .unwrap()
        .from_rgb(rgb)
        .unwrap()
}
fn mix(a: [f64; 4], b: [f64; 4], t: f64) -> [f64; 4] {
    std::array::from_fn(|i| a[i] * (1. - t) + b[i] * t)
}
/// Compare one pixel with display color at `alpha` over white.
fn check(px: [u8; 4], rgb: [f64; 3], alpha: f64, context: &str) {
    let want = rgb.map(|v| ((v * alpha + 1. - alpha) * 255.).round() as u8);
    assert!(
        px.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1) && px[3] == 255,
        "{context}: {px:?} != {want:?}"
    );
}

/// `display` and `inverse` supply the colors expected below, so every color
/// they are used for is first checked against the C library LittleCMS 2.19.
/// To reproduce, compile `tests/cmyk_reference.h` with `EXR_ENABLE_ICC` and
/// print `cmyk_reference(inks)`. `inverse_reference` in
/// `tests/test_pdf_groupcs.c` is the opposite transform.
#[test]
fn expected_colors_match_the_c_library() {
    for (inks, want) in [
        ([0.; 4], [255, 255, 255]),
        ([0., 0., 0., 1.], [12, 0, 19]),
        ([1.; 4], [0, 0, 20]),
        ([0., 1., 1., 0.], [231, 0, 17]),
        ([1., 1., 0., 0.], [28, 0, 119]),
        (RICH, [0, 0, 3]),
        (BASE, [180, 133, 96]),
        // Rich black under white, both half opaque.
        (
            [0.332_460_733, 0.332_460_733, 0., 0.332_460_733],
            [123, 116, 145],
        ),
        // Blue knocked out of red: half opaque and opaque, edge and corner.
        ([0.334_203_655, 1., 0.665_796_345, 0.], [165, 18, 70]),
        ([0.5, 1., 0.5, 0.], [136, 15, 88]),
        ([0.143_337_066, 1., 0.856_662_934, 0.], [199, 1, 46]),
        ([0.25, 1., 0.75, 0.], [179, 12, 60]),
        // Gray RGB children, normal and multiplied, then the RGB backdrop.
        (
            [0.106_005_383, 0.212_025_108, 0.318_030_490, 0.225_057_226],
            [177, 153, 135],
        ),
        (
            [0.2, 0.400_008_606, 0.600_005_737, 0.254_849_081],
            [156, 117, 85],
        ),
        (
            [0.798_055_983, 0.657_807_279, 0.600_408_942, 0.264_948_505],
            [55, 63, 76],
        ),
        // Image samples, nearest and interpolated.
        (
            [0.501_960_784, 0.501_960_784, 0.501_960_784, 0.],
            [131, 112, 112],
        ),
        (
            [0.313_725_490, 0.313_725_490, 0.313_725_490, 0.188_235_294],
            [145, 133, 131],
        ),
    ] {
        let got = display(inks).map(|v| (v * 255.).round() as u8);
        assert_eq!(got, want, "{inks:?}");
    }
    for (rgb, want) in [
        (
            [1., 0., 0.],
            [0., 0.972_381_175, 0.995_361_269, 0.000_488_289],
        ),
        ([0., 0., 1.], [0.900_404_394, 0.710_505_843, 0., 0.]),
        (
            [0.; 3],
            [0.116_334_781, 0.000_091_554, 0.561_593_056, 0.982_421_577],
        ),
        ([1.; 3], [0., 0., 0.000_015_259, 0.000_015_259]),
        (
            [0.2, 0.4, 0.6],
            [0.747_569_978, 0.429_678_798, 0.001_022_354, 0.183_276_117],
        ),
        (
            [170. / 255.; 3],
            [0., 0.000_030_518, 0.000_030_518, 0.366_094_440],
        ),
    ] {
        let got = inverse(rgb);
        // One step of the profile's 16-bit tables.
        assert!(
            got.iter()
                .zip(want)
                .all(|(a, b): (&f64, f64)| (a - b).abs() <= 1. / 65535.),
            "{rgb:?}: {got:?} != {want:?}"
        );
    }
}

#[test]
fn inks_blend_before_display() {
    // Rich black outside a group is converted directly.
    let mut c = canvas();
    fill_inks(&mut c, RICH, 255);
    check(c.bitmap().pixel_rgba(4, 4).unwrap(), display(RICH), 1., "");

    let a = 128. / 255.;
    let total = a + a - a * a;
    let v = a * (1. - a) / total;
    let mut c = canvas();
    c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_CMYK)
        .unwrap();
    fill_inks(&mut c, RICH, 128);
    fill_inks(&mut c, [0.; 4], 128);
    // The public working surface already shows the converted colors.
    let live = c.bitmap().pixel_rgba(4, 4).unwrap();
    let rgb = display([v, v, 0., v]);
    let want = rgb.map(|v| (v * 255.).round() as u8);
    assert!(live.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1));
    c.end_layer(true).unwrap();
    check(c.bitmap().pixel_rgba(4, 4).unwrap(), rgb, total, "blend");
}

#[test]
fn knockout_edges_keep_ink_proportions() {
    let (red, blue) = ([0., 1., 1., 0.], [1., 1., 0., 0.]);
    for (native_image, nested, opaque, corner) in (0..24).map(|i| {
        let nested = [None, Some(0), Some(GROUP_ISOLATED)][i / 8];
        (i & 1 != 0, nested, i & 2 != 0, i & 4 != 0)
    }) {
        let mut c = canvas();
        c.begin_group(
            1.,
            BlendMode::Normal,
            GROUP_ISOLATED | GROUP_KNOCKOUT | GROUP_CMYK,
        )
        .unwrap();
        fill_inks(&mut c, red, 255);
        if let Some(flags) = nested {
            c.begin_group(1., BlendMode::Normal, flags).unwrap();
        }
        let height = if corner { 4.5 } else { 8. };
        let alpha = if opaque { 255 } else { 128 };
        let opacity = f64::from(alpha) / 255.;
        if native_image {
            let layer = ImageLayer {
                bitmap: Bitmap::filled(1, 1, PixelFormat::Rgba8, 0x0000_ffff).unwrap(),
                mask: None,
                interpolate: false,
                mask_mode: 0,
                matte: None,
            };
            let inks = Bitmap::filled(1, 1, PixelFormat::Rgba8, 0xffff_0000).unwrap();
            c.image_cmyk(&layer, &inks, [4.5, 0., 0., height, 0., 0.], opacity)
                .unwrap();
        } else {
            c.draw_path_cmyk(&rect(4.5, height), ID, &solid(alpha), blue, blue)
                .unwrap();
        }
        if nested.is_some() {
            c.end_layer(true).unwrap();
        }
        c.end_layer(true).unwrap();
        let shape = if corner { 0.25 } else { 0.5 };
        let painted = shape * opacity;
        let total = 1. - shape + painted;
        let context = format!("{native_image} {nested:?} {opaque} {corner}");
        check(
            c.bitmap().pixel_rgba(4, 4).unwrap(),
            display(mix(red, blue, painted / total)),
            total,
            &context,
        );
    }
}

#[test]
fn rgb_children_convert_once_at_commit() {
    let a = 128_f64 / 255.;
    let alpha = a + a - a * a;
    // Half black then half white in RGB, divided by the group's alpha.
    let gray = ((a / alpha) * 255.).round() / 255.;
    let source = inverse([gray; 3]);
    for mode in [BlendMode::Normal, BlendMode::Multiply] {
        let mut c = canvas();
        c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_CMYK)
            .unwrap();
        fill_inks(&mut c, BASE, 255);
        c.begin_group(0.625, mode, GROUP_ISOLATED | GROUP_RGB)
            .unwrap();
        assert_eq!(c.image_space(), GROUP_RGB);
        for color in [0x80, 0xffff_ff80] {
            c.draw_path(&rect(8., 8.), ID, &solid(color)).unwrap();
        }
        c.end_layer(true).unwrap();
        assert_eq!(c.image_space(), GROUP_CMYK);
        c.end_layer(true).unwrap();
        let blended = if mode == BlendMode::Multiply {
            std::array::from_fn(|i| BASE[i] + source[i] - BASE[i] * source[i])
        } else {
            source
        };
        check(
            c.bitmap().pixel_rgba(4, 4).unwrap(),
            display(mix(BASE, blended, alpha * 0.625)),
            1.,
            &format!("{mode:?}"),
        );
    }
}

#[test]
fn nonisolated_group_reads_rgb_backdrop_as_inks() {
    let mut c = Canvas::create(&CanvasConfig::rgba(8, 8, 0x3366_99ff)).unwrap();
    c.begin_group(1., BlendMode::Normal, GROUP_CMYK).unwrap();
    c.set_blend(BlendMode::Multiply).unwrap();
    fill_inks(&mut c, BASE, 255);
    c.end_layer(true).unwrap();
    let back = inverse([0.2, 0.4, 0.6]);
    let inks = std::array::from_fn(|i| back[i] + BASE[i] - back[i] * BASE[i]);
    check(
        c.bitmap().pixel_rgba(4, 4).unwrap(),
        display(inks),
        1.,
        "backdrop",
    );
}

#[test]
fn threads_agree_and_commits_respect_limits() {
    let paint = || {
        let mut c = canvas();
        c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_CMYK)
            .unwrap();
        fill_inks(&mut c, BASE, 200);
        c.end_layer(true).unwrap();
        c.take().unwrap()
    };
    let here = paint();
    let there: Vec<_> = (0..3).map(|_| std::thread::spawn(paint)).collect();
    for thread in there {
        assert_eq!(thread.join().unwrap().pixels, here.pixels);
    }

    // Converting a commit costs more work than drawing its flat source.
    let mut c = canvas();
    c.set_work_budget(64 * 66).unwrap();
    c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_CMYK)
        .unwrap();
    fill_inks(&mut c, BASE, 255);
    assert_eq!(c.end_layer(true).unwrap_err().status, Status::Limit);
    assert!(c.try_bitmap().is_none());

    let stopped = std::cell::Cell::new(false);
    let poll = || stopped.get();
    let control = Control::with_cancel(&poll);
    let mut c = Canvas::create_with_control(&CanvasConfig::rgba(8, 8, 0), Some(&control)).unwrap();
    stopped.set(true);
    let error = c
        .begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_CMYK)
        .unwrap_err();
    assert_eq!(error.status, Status::Cancelled);
}

#[test]
fn image_inks_interpolate_before_display() {
    let raw = vec![0, 0, 0, 128, 128, 128, 128, 0];
    let inks = Bitmap::from_raw(2, 1, 8, 4, raw).unwrap();
    let v = 128. / 255.;
    for (interpolate, grouped) in [(false, true), (true, true), (false, false)] {
        let layer = ImageLayer {
            bitmap: Bitmap::filled(2, 1, PixelFormat::Rgba8, 0x8080_80ff).unwrap(),
            mask: None,
            interpolate,
            mask_mode: 0,
            matte: None,
        };
        let mut c = canvas();
        if grouped {
            c.begin_group(1., BlendMode::Normal, GROUP_ISOLATED | GROUP_CMYK)
                .unwrap();
        }
        c.image_cmyk(&layer, &inks, [8., 0., 0., 8., 0., 0.], 1.)
            .unwrap();
        if grouped {
            c.end_layer(true).unwrap();
        }
        // The pixel center lies 5/8 of the way towards the second sample.
        let mix = if interpolate { 0.625 } else { 1. };
        let rgb = if grouped {
            display([v * mix, v * mix, v * mix, v * (1. - mix)])
        } else {
            // RGB consumers keep the fallback samples.
            [v; 3]
        };
        let context = format!("{interpolate} {grouped}");
        check(c.bitmap().pixel_rgba(4, 4).unwrap(), rgb, 1., &context);
    }
}
