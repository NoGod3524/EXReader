// SPDX-License-Identifier: MIT
//! Embedded ICC profiles, rendering intents and DeviceCMYK display color.
//!
//! Expected values come from the shared profile service, or from the closed
//! sRGB formulas of the small matrix profiles assembled below.
#![cfg(feature = "icc")]

use std::cell::Cell;
use std::fmt::Write as _;

use exreader_core::bitmap::Bitmap;
use exreader_core::error::{Control, Status};
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_core::icc::{IccProfile, Intent, MAX_PROFILE_BYTES, default_cmyk_bytes};
use exreader_pdf::{PdfDocument, PdfOpenOptions};

const REL: Intent = Intent::RelativeColorimetric;
const INTENTS: [(&str, Intent); 4] = [
    ("Perceptual", Intent::Perceptual),
    ("RelativeColorimetric", REL),
    ("Saturation", Intent::Saturation),
    ("AbsoluteColorimetric", Intent::AbsoluteColorimetric),
];
/// `.5 .25 .75` in linear light, encoded to sRGB.
const LINEAR: [u8; 3] = [188, 137, 225];

/// An ICC v2 input profile with linear curves and D50-adapted sRGB primaries.
fn linear_profile(space: &[u8]) -> Vec<u8> {
    let xyz = |v: [f64; 3]| {
        let mut tag = b"XYZ \0\0\0\0".to_vec();
        for value in v {
            tag.extend(((value * 65536.0).round() as i32).to_be_bytes());
        }
        tag
    };
    let white = xyz([0.9642, 1.0, 0.8249]);
    let curve = b"curv\0\0\0\0\0\0\0\0".to_vec();
    let tags: Vec<(&[u8; 4], Vec<u8>)> = if space == b"GRAY" {
        vec![(b"wtpt", white), (b"kTRC", curve)]
    } else {
        vec![
            (b"wtpt", white),
            (b"rXYZ", xyz([0.436_074_7, 0.222_504_5, 0.013_932_2])),
            (b"gXYZ", xyz([0.385_064_9, 0.716_878_6, 0.097_104_5])),
            (b"bXYZ", xyz([0.143_080_4, 0.060_616_9, 0.714_173_3])),
            (b"rTRC", curve.clone()),
            (b"gTRC", curve.clone()),
            (b"bTRC", curve),
        ]
    };
    let mut table = (tags.len() as u32).to_be_bytes().to_vec();
    let mut data = Vec::new();
    let start = 132 + tags.len() * 12;
    for (name, tag) in tags {
        table.extend(name);
        table.extend(((start + data.len()) as u32).to_be_bytes());
        table.extend((tag.len() as u32).to_be_bytes());
        data.extend(tag);
    }
    let mut profile = vec![0; 128];
    profile[..4].copy_from_slice(&((start + data.len()) as u32).to_be_bytes());
    profile[8] = 2;
    profile[12..16].copy_from_slice(b"scnr");
    profile[16..20].copy_from_slice(space);
    profile[20..24].copy_from_slice(b"XYZ ");
    profile[36..40].copy_from_slice(b"acsp");
    for (slot, value) in profile[68..80]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip([0xf6d6_u32, 0x1_0000, 0xd32d])
    {
        *slot = value.to_be_bytes();
    }
    profile.extend(table);
    profile.extend(data);
    profile
}

/// Build a 64x16 page. `objects` start at number 5 and are complete bodies.
fn book(resources: &str, content: &str, objects: &[Vec<u8>]) -> Vec<u8> {
    let mut bodies = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 16] /Contents 4 0 R \
             /Resources << {resources} >> >>"
        )
        .into_bytes(),
        stream("", content.as_bytes()),
    ];
    bodies.extend_from_slice(objects);
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend(format!("{} 0 obj\n", index + 1).bytes());
        pdf.extend(body);
        pdf.extend(b"\nendobj\n");
    }
    let xref = pdf.len();
    let size = bodies.len() + 1;
    pdf.extend(format!("xref\n0 {size}\n0000000000 65535 f \n").bytes());
    for offset in offsets {
        pdf.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    pdf.extend(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").bytes(),
    );
    pdf
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut body = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    body.extend(data);
    body.extend(b"\nendstream");
    body
}

fn open(pdf: &[u8]) -> PdfDocument {
    PdfDocument::open_memory(pdf, &PdfOpenOptions::default(), None).unwrap()
}

fn render(pdf: &[u8]) -> Bitmap {
    open(pdf)
        .render(0, 1.0, &RenderOptions::default(), None)
        .unwrap()
}

fn status(pdf: &[u8]) -> Status {
    open(pdf)
        .render(0, 1.0, &RenderOptions::default(), None)
        .unwrap_err()
        .status
}

/// Pixel in the middle row.
#[track_caller]
fn check(image: &Bitmap, x: usize, expected: [u8; 3], tolerance: u8, what: &str) {
    let at = 8 * image.stride as usize + x * 4;
    let got = &image.pixels[at..at + 4];
    assert_eq!(got[3], 255, "{what}: alpha");
    assert!(
        got.iter()
            .zip(expected)
            .all(|(&a, b)| a.abs_diff(b) <= tolerance),
        "{what}: got {got:?}, expected {expected:?}"
    );
}

fn reference(profile: &IccProfile, values: &[f64], intent: Intent) -> [u8; 3] {
    profile
        .to_rgb(values, intent)
        .unwrap()
        .map(|v| (v * 255.0).round() as u8)
}

#[test]
fn profile_replaces_its_alternate_in_every_paint_path() {
    let profile = linear_profile(b"RGB ");
    let space = "[/ICCBased 5 0 R]";
    let content = "/S cs .5 .25 .75 sc 0 0 8 16 re f \
        /S CS .5 .25 .75 SC 8 w 12 0 m 12 16 l S \
        q 8 0 0 16 16 0 cm /Im Do Q /Sh sh \
        /I cs 0 sc 32 0 8 16 re f \
        /P cs .5 .25 .75 /T scn 40 0 8 16 re f \
        /N cs .5 sc 48 0 8 16 re f";
    let resources = format!(
        "/ColorSpace << /S {space} /I [/Indexed {space} 0 <8040BF>] /P [/Pattern {space}] \
         /N [/Separation /Spot {space} << /FunctionType 2 /Domain [0 1] /C0 [0 0 0] \
         /C1 [1 .5 1.5] /N 1 >>] >> /XObject << /Im 6 0 R >> /Pattern << /T 7 0 R >> \
         /Shading << /Sh << /ShadingType 2 /ColorSpace {space} /Coords [24 0 32 0] \
         /BBox [24 0 32 16] /Function << /FunctionType 2 /Domain [0 1] /C0 [.5 .25 .75] \
         /C1 [.5 .25 .75] /N 1 >> >> >>"
    );
    // A usable profile must not even look at the Alternate.
    for dict in ["/N 3 /Alternate /Missing", "/N 3 /Alternate /DeviceRGB"] {
        let pdf = book(
            &resources,
            content,
            &[
                stream(dict, &profile),
                stream(
                    &format!(
                        "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace {space}"
                    ),
                    b"\x80\x40\xbf",
                ),
                stream(
                    "/PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 8 16] \
                     /XStep 8 /YStep 16 /Resources << >>",
                    b"0 0 8 16 re f",
                ),
            ],
        );
        let image = render(&pdf);
        for (x, what) in [
            (4, "fill"),
            (12, "stroke"),
            (20, "image"),
            (28, "shading"),
            (36, "indexed"),
            (44, "uncolored pattern"),
            (52, "separation"),
        ] {
            check(&image, x, LINEAR, 1, what);
        }
    }
}

#[test]
fn unusable_profiles_select_the_alternate() {
    let content = "/S cs .5 .25 .75 sc 0 0 16 16 re f";
    let resources = "/ColorSpace << /S [/ICCBased 5 0 R] >>";
    let rgb = linear_profile(b"RGB ");
    let mut directory = rgb.clone();
    directory[128..132].fill(0xff);
    for (what, data) in [
        ("absent", Vec::new()),
        ("truncated", rgb[..200].to_vec()),
        ("bad directory", directory),
        ("other channel count", linear_profile(b"GRAY")),
    ] {
        let pdf = book(resources, content, &[stream("/N 3", &data)]);
        check(&render(&pdf), 8, [128, 64, 191], 1, what);
        // The fallback still validates a declared Alternate.
        let pdf = book(
            resources,
            content,
            &[stream("/N 3 /Alternate /DeviceGray", &data)],
        );
        assert_eq!(status(&pdf), Status::Format, "{what}");
    }
    let oversized = vec![0; MAX_PROFILE_BYTES + 1];
    let pdf = book(resources, content, &[stream("/N 3", &oversized)]);
    assert_eq!(status(&pdf), Status::Limit);
    let pdf = book(
        resources,
        content,
        &[stream("/N 3 /Filter /FlateDecode", b"not a zlib stream")],
    );
    assert_eq!(status(&pdf), Status::Format);
}

#[test]
fn streams_with_one_profile_keep_their_ranges() {
    let gray = linear_profile(b"GRAY");
    let pdf = book(
        "/ColorSpace << /A [/ICCBased 5 0 R] /B [/ICCBased 6 0 R] >>",
        "/A cs .5 sc 0 0 16 16 re f /B cs .5 sc 16 0 16 16 re f /A cs .5 sc 32 0 16 16 re f",
        &[stream("/N 1", &gray), stream("/N 1 /Range [0 .25]", &gray)],
    );
    let image = render(&pdf);
    check(&image, 8, [188; 3], 1, "full range");
    check(&image, 24, [137; 3], 1, "clipped range");
    check(&image, 40, [188; 3], 1, "full range again");
}

#[test]
fn oversized_profiled_image_reduces_before_color_conversion() {
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;

    // Larger than the 16 MP full RGBA budget. Keep the test generator bounded too.
    let encode = |pixel: &[u8]| {
        let row = pixel.repeat(8194);
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        for _ in 0..2048 {
            encoder.write_all(&row).unwrap();
        }
        encoder.finish().unwrap()
    };
    for (profile, sample, expected) in [
        (b"RGB ", &[128, 64, 191][..], LINEAR),
        (b"GRAY", &[128][..], [188; 3]),
    ] {
        let dict = "/Type /XObject /Subtype /Image /Width 8194 /Height 2048 /BitsPerComponent 8 /Filter /FlateDecode";
        let pdf = book(
            "/XObject << /Im 6 0 R >>",
            "64 0 0 16 0 0 cm /Im Do",
            &[
                stream(&format!("/N {}", sample.len()), &linear_profile(profile)),
                stream(
                    &format!("{dict} /ColorSpace [/ICCBased 5 0 R] /SMask 7 0 R"),
                    &encode(sample),
                ),
                stream(&format!("{dict} /ColorSpace /DeviceGray"), &encode(&[255])),
            ],
        );
        check(&render(&pdf), 32, expected, 1, "banded ICC and mask");
    }
}

#[test]
fn intents_reach_paint_images_and_palettes() {
    let bytes = default_cmyk_bytes().unwrap();
    let profile = IccProfile::open(bytes, 4, None).unwrap().unwrap();
    let inks = [51, 204, 204, 26].map(|v| f64::from(v) / 255.0);
    let expected = INTENTS.map(|(_, intent)| reference(&profile, &inks, intent));
    assert_ne!(expected[0], expected[1]);
    assert_ne!(expected[1], expected[3]);
    let icc = stream("/N 4 /Alternate /DeviceCMYK", bytes);
    let picture = |intent: &str| {
        stream(
            &format!(
                "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 \
                 /ColorSpace [/ICCBased 5 0 R] {intent}"
            ),
            &[51, 204, 204, 26],
        )
    };
    for (index, (name, _)) in INTENTS.into_iter().enumerate() {
        let resources = format!(
            "/ColorSpace << /S [/ICCBased 5 0 R] /I [/Indexed [/ICCBased 5 0 R] 0 <33CCCC1A>] >> \
             /XObject << /Own 6 0 R /Plain 7 0 R >> /ExtGState << /G << /RI /{name} >> >>"
        );
        // The intent applies when painting, also to a color selected before.
        let content = format!(
            "/S cs .2 .8 .8 .10196 sc q /{name} ri 0 0 8 16 re f Q \
             q /G gs 8 0 8 16 re f 8 0 0 16 16 0 cm /Plain Do Q \
             q /{name} ri /I cs 0 sc 24 0 8 16 re f Q \
             q 8 0 0 16 32 0 cm /Own Do Q 40 0 8 16 re f"
        );
        let own = picture(&format!("/Intent /{name}"));
        let image = render(&book(
            &resources,
            &content,
            &[icc.clone(), own, picture("")],
        ));
        for (x, what) in [
            (4, "ri"),
            (12, "RI"),
            (20, "image state"),
            (28, "palette"),
            (36, "image Intent"),
        ] {
            check(&image, x, expected[index], 1, &format!("{name} {what}"));
        }
        check(&image, 44, expected[1], 1, "restored intent");
    }
}

#[test]
fn device_cmyk_uses_the_display_profile() {
    let profile = IccProfile::default_cmyk(None).unwrap();
    let inks = [0.0, 1.0, 1.0, 0.0];
    let mut content = "0 1 1 0 k ".to_owned();
    for (i, (name, _)) in INTENTS.iter().enumerate() {
        write!(content, "/{name} ri {} 0 16 16 re f ", i * 16).unwrap();
    }
    let image = render(&book("", &content, &[]));
    let known = INTENTS.map(|(_, intent)| reference(&profile, &inks, intent));
    for (i, (name, _)) in INTENTS.into_iter().enumerate() {
        check(&image, i * 16 + 8, known[i], 0, name);
    }
    // The other two intents scale the source black differently between
    // LittleCMS releases, so only these are fixed values.
    assert_eq!(known[1], [231, 0, 17]);
    assert_eq!(known[3], [223, 28, 41]);
    // An explicit intent does not outlast its graphics state, and the memo
    // of the last conversion has to notice the change.
    let content = "0 1 1 0 k 0 0 32 16 re f q /Perceptual ri 32 0 32 16 re f Q 0 0 64 2 re f";
    let image = render(&book("", content, &[]));
    for x in [16, 48] {
        let at = 15 * image.stride as usize + x * 4;
        assert_eq!(image.pixels[at..at + 3], known[1]);
    }
}

#[test]
fn defaults_keep_device_ranges_and_initial_color() {
    let bytes = default_cmyk_bytes().unwrap();
    let profile = IccProfile::default_cmyk(None).unwrap();
    let black = reference(&profile, &[0.0, 0.0, 0.0, 1.0], REL);
    let icc = stream("/N 4", bytes);
    let content = "/DeviceCMYK cs 0 0 16 16 re f /S cs 16 0 16 16 re f";
    let pdf = book(
        "/ColorSpace << /DefaultCMYK [/ICCBased 5 0 R] /S [/ICCBased 5 0 R] >>",
        content,
        &[icc],
    );
    let image = render(&pdf);
    check(&image, 8, black, 1, "device initial color");
    check(&image, 24, [255; 3], 1, "ICCBased initial color");

    // Palette bytes of a substituted base span 0..1, not the ICC Range.
    let gray = linear_profile(b"GRAY");
    let pdf = book(
        "/ColorSpace << /DefaultGray [/ICCBased 5 0 R] /I [/Indexed /DeviceGray 0 <80>] >>",
        "/I cs 0 sc 0 0 16 16 re f 1 g 16 0 16 16 re f",
        &[stream("/N 1 /Range [0 .25]", &gray)],
    );
    let image = render(&pdf);
    check(&image, 8, [137; 3], 1, "substituted palette");
    check(&image, 24, [137; 3], 1, "clamped operand");
}

#[test]
fn luminosity_backdrop_mixes_inks_before_conversion() {
    let profile = IccProfile::default_cmyk(None).unwrap();
    // Half cyan over the default black backdrop.
    let rgb = reference(&profile, &[0.5, 0.0, 0.0, 0.5], REL).map(f64::from);
    let lum = (0.3 * rgb[0] + 0.59 * rgb[1] + 0.11 * rgb[2]) / 255.0;
    let faded = (255.0 * (1.0 - lum)).round() as u8;
    let pdf = book(
        "/ExtGState << /M << /SMask << /S /Luminosity /G 5 0 R >> >> >>",
        "/M gs 1 0 0 rg 0 0 64 16 re f",
        &[stream(
            "/Subtype /Form /BBox [16 0 32 16] /Group << /S /Transparency /I true \
             /CS /DeviceCMYK >> /Resources << /ExtGState << /H << /ca .5 >> >> >>",
            b"/H gs 1 0 0 0 k 0 0 64 16 re f",
        )],
    );
    let image = render(&pdf);
    check(&image, 24, [255, faded, faded], 2, "masked group");
    let black = reference(&profile, &[0.0, 0.0, 0.0, 1.0], REL).map(f64::from);
    let lum = (0.3 * black[0] + 0.59 * black[1] + 0.11 * black[2]) / 255.0;
    let faded = (255.0 * (1.0 - lum)).round() as u8;
    for x in [8, 40] {
        check(&image, x, [255, faded, faded], 2, "backdrop only");
    }
}

#[test]
fn converted_cmyk_is_not_native_ink() {
    // Multiply separates native inks from colors that passed the display
    // profile. Both spaces show the same color on their own.
    let bytes = default_cmyk_bytes().unwrap();
    let profile = IccProfile::default_cmyk(None).unwrap();
    let (base, top) = ([0.2, 0.4, 0.6, 0.1], [0.6, 0.2, 0.1, 0.3]);
    let shown = profile.to_rgb(&top, REL).unwrap();
    let converted = profile
        .from_rgb(shown.map(|v| (v * 255.0).round() / 255.0))
        .unwrap();
    let multiply = |source: [f64; 4]| {
        let inks: Vec<f64> = base
            .iter()
            .zip(source)
            .map(|(b, s)| b + s - b * s)
            .collect();
        reference(&profile, &inks, REL)
    };
    let pdf = book(
        "/XObject << /F 6 0 R >>",
        "/F Do",
        &[
            stream("/N 4 /Alternate /DeviceCMYK", bytes),
            stream(
                "/Subtype /Form /BBox [0 0 64 16] /Group << /S /Transparency /I true \
                 /CS /DeviceCMYK >> /Resources << /ColorSpace << /S [/ICCBased 5 0 R] >> \
                 /ExtGState << /X << /BM /Multiply >> >> >>",
                b".2 .4 .6 .1 k 0 0 64 16 re f /X gs .6 .2 .1 .3 k 0 0 16 16 re f \
                  /S cs .6 .2 .1 .3 sc 16 0 16 16 re f",
            ),
        ],
    );
    let image = render(&pdf);
    check(&image, 8, multiply(top), 1, "native");
    check(&image, 24, multiply(converted), 2, "ICCBased");
}

#[test]
fn cancellation_does_not_poison_the_document() {
    let pdf = book(
        "/ColorSpace << /S [/ICCBased 5 0 R] >>",
        "/S cs .5 .25 .75 sc 0 0 16 16 re f",
        &[stream("/N 3", &linear_profile(b"RGB "))],
    );
    let doc = open(&pdf);
    let options = RenderOptions::default();
    let mut cancelled = 0;
    for limit in 0..24 {
        let polls = Cell::new(0);
        let stop = || {
            polls.set(polls.get() + 1);
            polls.get() > limit
        };
        if let Err(error) = doc.render(0, 1.0, &options, Some(&Control::with_cancel(&stop))) {
            assert_eq!(error.status, Status::Cancelled);
            cancelled += 1;
        }
        let image = doc.render(0, 1.0, &options, None).unwrap();
        check(&image, 8, LINEAR, 1, "after cancellation");
    }
    assert!(cancelled > 0);
}

#[test]
fn threads_render_one_document() {
    let bytes = default_cmyk_bytes().unwrap();
    let pdf = book(
        "/ColorSpace << /S [/ICCBased 5 0 R] >>",
        "/S cs .2 .8 .8 .1 sc 0 0 16 16 re f /Perceptual ri 0 1 1 0 k 16 0 16 16 re f",
        &[stream("/N 4", bytes)],
    );
    let expected = render(&pdf);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..4 {
                    assert_eq!(render(&pdf), expected);
                }
            });
        }
    });
}
