// SPDX-License-Identifier: MIT
//! Regressions for knockout RGB and CMYK groups, Form cover-clip
//! huge `re W n` rectangles, EMU path coordinates, and mode-3 `<latexit>` text
//! metadata matrices.

use exreader_core::error::Status;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::io::Write as _;

#[test]
fn isolated_rgb_knockout_packs_straight_color_before_parent_compositing() {
    for bytes in [
        &include_bytes!("../../../../tests/fixtures/pdf-blend/zero-mask-iso-opacity-explicit.pdf")
            [..],
        &include_bytes!("../../../../tests/fixtures/pdf-blend/zero-mask-iso-opacity-key.pdf")[..],
    ] {
        let doc = PdfDocument::open_reader_memory(bytes, &PdfOpenOptions::default(), None).unwrap();
        let page = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
        for y in 0..16 {
            assert_eq!(page.pixel_rgba(0, y), Some([255, 0, 0, 255]));
            assert_eq!(page.pixel_rgba(7, y), Some([154, 22, 90, 255]));
            assert_eq!(page.pixel_rgba(15, y), Some([25, 51, 204, 255]));
        }
    }
}

fn build_pdf(
    page_dict_extra: &str,
    page_resources: &str,
    content: &str,
    extras: &[String],
) -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 32 32] {page_dict_extra} \
             /Resources << {page_resources} >> /Contents 4 0 R >>"
        ),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ),
    ];
    objects.extend(extras.iter().cloned());
    for (idx, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj\n{body}\nendobj", idx + 1).unwrap();
    }
    let xref = pdf.len();
    writeln!(pdf, "xref\n0 {}", objects.len() + 1).unwrap();
    writeln!(pdf, "0000000000 65535 f ").unwrap();
    for pos in offsets {
        writeln!(pdf, "{pos:010} 00000 n ").unwrap();
    }
    writeln!(
        pdf,
        "trailer\n<< /Root 1 0 R /Size {} >>\nstartxref\n{xref}\n%%EOF",
        objects.len() + 1
    )
    .unwrap();
    pdf
}

fn form_obj(dict_extra: &str, body: &str) -> String {
    format!(
        "<< /Type /XObject /Subtype /Form {dict_extra} /Length {} >>\nstream\n{body}\nendstream",
        body.len()
    )
}

fn render_status(pdf: &[u8]) -> Result<exreader_core::bitmap::Bitmap, Status> {
    let doc = PdfDocument::open_memory(pdf, &PdfOpenOptions::default(), None).unwrap();
    doc.render(0, 1.0, &RenderOptions::default(), None)
        .map_err(|e| e.status)
}

#[test]
fn graphics_state_lookups_are_local_to_the_current_stream() {
    let form = form_obj(
        "/BBox [0 0 32 32] /Resources << /ExtGState << /A << /ca 0 >> >> >>",
        "/A gs 0 1 0 rg 8 0 8 32 re f",
    );
    let data = build_pdf(
        "",
        "/ExtGState << /A << /ca 1 >> >> /XObject << /Child 5 0 R >>",
        "0 0 1 rg 0 0 32 32 re f /A gs 1 0 0 rg 0 0 8 32 re f /Child Do /A gs 16 0 8 32 re f",
        &[form],
    );
    let prefixed = [b"transport header\n".as_slice(), &data].concat();
    for input in [data, prefixed] {
        let doc =
            PdfDocument::open_reader_memory(&input, &PdfOpenOptions::default(), None).unwrap();
        let page = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
        for (x, rgb) in [
            (4, [255, 0, 0, 255]),
            (12, [0, 0, 255, 255]),
            (20, [255, 0, 0, 255]),
        ] {
            assert_eq!(page.pixel_rgba(x, 16), Some(rgb));
        }
    }
}

#[test]
fn sampled_rgb_is_packed_before_fractional_clip_and_opacity() {
    let points = [(0, 28), (1, 28), (0, 29), (1, 29), (0, 31), (4, 31)];
    for (alpha, expected) in [
        (
            "1",
            [
                0x004b_5f74,
                0x0068_5c4e,
                0x0051_5f6b,
                0x0073_5a40,
                0x0044_607c,
                0x0054_5e67,
            ],
        ),
        (
            "0.62",
            [
                0x0038_628c,
                0x004a_6074,
                0x003d_6186,
                0x0051_5f6b,
                0x0034_6391,
                0x003e_6184,
            ],
        ),
    ] {
        let data = build_pdf(
            "",
            &format!(
                "/ExtGState << /GS << /Type /ExtGState /ca {alpha} >> >> \
                 /Shading << /S << /ShadingType 2 /ColorSpace /DeviceRGB \
                 /Coords [0 0 6 0] /Extend [true true] /Function << /FunctionType 2 \
                 /Domain [0 1] /C0 [0.451 0.351 0.251] /C1 [0.451 0.351 0.251] /N 1 >> >> >>"
            ),
            "0.1 0.4 0.7 rg 0 0 6 5 re f q /GS gs 0.375 0.25 4.5 3.625 re W n /S sh Q",
            &[],
        );
        let doc = PdfDocument::open_reader_memory(&data, &PdfOpenOptions::default(), None).unwrap();
        let page = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
        for ((x, y), rgb) in points.into_iter().zip(expected) {
            let want = ((rgb as u32) << 8 | 255).to_be_bytes();
            assert_eq!(
                page.pixel_rgba(x, y),
                Some(want),
                "alpha {alpha} at {x},{y}"
            );
        }
    }
}

#[test]
fn nonisolated_knockout_cmyk_over_rgb_uses_parent_rgb_and_restores_backdrop() {
    // Backdrop is pure blue (0, 0, 255). Inside a non-isolated knockout /DeviceCMYK
    // form, first draw opaque red (255, 0, 0), then 50% green (0, 255, 0).
    // Knockout over the RGB parent backdrop must blend 50% green with the initial
    // blue backdrop -> (0, 128, 128), NOT over the preceding red sibling!
    // Also nest a non-isolated /DeviceRGB child to prove inherited group_cs is RGB.
    for cs in ["/DeviceCMYK", "/CMYK"] {
        let nested_rgb = form_obj(
            "/BBox [16 0 32 32] /Group << /S /Transparency /I false /K false /CS /DeviceRGB >>",
            "0 1 0 rg 16 0 16 32 re f",
        );
        let outer = form_obj(
            &format!(
                "/BBox [0 0 32 32] /Group << /S /Transparency /I false /K true /CS {cs} >> \
                 /Resources << /ExtGState << /Half << /ca 0.5 >> >> /XObject << /Inner 6 0 R >> >>"
            ),
            "1 0 0 rg 0 0 16 32 re f q /Half gs 0 1 0 rg 0 0 16 32 re f Q /Inner Do",
        );
        let pdf = build_pdf(
            "",
            "/XObject << /Outer 5 0 R >>",
            "0 0 1 rg 0 0 32 32 re f /Outer Do",
            &[outer, nested_rgb],
        );
        let bmp = render_status(&pdf).expect("non-isolated knockout CMYK over RGB must succeed");
        let left = bmp.pixel_rgba(8, 16).unwrap();
        assert_eq!(
            left[0], 0,
            "{cs}: knockout must restore RGB backdrop, not blend red"
        );
        assert!((i32::from(left[1]) - 128).abs() <= 1, "{cs}: left={left:?}");
        assert!((i32::from(left[2]) - 128).abs() <= 1, "{cs}: left={left:?}");
        assert_eq!(left[3], 255);
        // Nested non-isolated RGB form inherits RGB and paints pure green.
        assert_eq!(bmp.pixel_rgba(24, 16), Some([0, 255, 0, 255]));
    }
}

#[test]
fn nonisolated_knockout_cmyk_child_preserves_rgb_validation_for_nested_nonknockout_cmyk() {
    // Because the outer non-isolated knockout /DeviceCMYK form resolves to parent RGB,
    // a nested non-isolated NON-knockout /DeviceCMYK form must still be rejected.
    let nested_bad = form_obj(
        "/BBox [0 0 32 32] /Group << /S /Transparency /I false /K false /CS /DeviceCMYK >>",
        "1 0 0 rg 0 0 32 32 re f",
    );
    let outer = form_obj(
        "/BBox [0 0 32 32] /Group << /S /Transparency /I false /K true /CS /DeviceCMYK >> \
         /Resources << /XObject << /Inner 6 0 R >> >>",
        "/Inner Do",
    );
    let pdf = build_pdf(
        "",
        "/XObject << /Outer 5 0 R >>",
        "/Outer Do",
        &[outer, nested_bad],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Format);
}

#[test]
fn group_space_negative_controls_and_icc_and_mask_root_semantics() {
    // 1. Non-isolated non-knockout /DeviceCMYK over RGB -> Format
    let f_non_ko = form_obj(
        "/BBox [0 0 32 32] /Group << /S /Transparency /I false /K false /CS /DeviceCMYK >>",
        "1 0 0 rg 0 0 32 32 re f",
    );
    let pdf = build_pdf("", "/XObject << /F 5 0 R >>", "/F Do", &[f_non_ko]);
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Format);

    // 2. Non-isolated knockout /DeviceGray over RGB -> Format
    let f_gray = form_obj(
        "/BBox [0 0 32 32] /Group << /S /Transparency /I false /K true /CS /DeviceGray >>",
        "0.5 g 0 0 32 32 re f",
    );
    let pdf = build_pdf("", "/XObject << /F 5 0 R >>", "/F Do", &[f_gray]);
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Format);

    // 3. Non-isolated knockout /DeviceCMYK over Gray page -> Format
    let f_cmyk_ko = form_obj(
        "/BBox [0 0 32 32] /Group << /S /Transparency /I false /K true /CS /DeviceCMYK >>",
        "1 0 0 0 k 0 0 32 32 re f",
    );
    let pdf = build_pdf(
        "/Group << /S /Transparency /CS /DeviceGray >>",
        "/XObject << /F 5 0 R >>",
        "/F Do",
        &[f_cmyk_ko],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Format);

    // 4. Non-isolated knockout /DeviceRGB over CMYK page -> Format
    let f_rgb_ko = form_obj(
        "/BBox [0 0 32 32] /Group << /S /Transparency /I false /K true /CS /DeviceRGB >>",
        "1 0 0 rg 0 0 32 32 re f",
    );
    let pdf = build_pdf(
        "/Group << /S /Transparency /CS /DeviceCMYK >>",
        "/XObject << /F 5 0 R >>",
        "/F Do",
        &[f_rgb_ko],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Format);

    // 5. Non-isolated knockout 4-channel ICCBased over RGB -> Unsupported (not device CMYK)
    let icc4 = "<< /N 4 /Alternate /DeviceCMYK /Length 4 >>\nstream\n1234\nendstream".to_string();
    let f_icc4_noniso = form_obj(
        "/BBox [0 0 32 32] /Group << /S /Transparency /I false /K true /CS [/ICCBased 6 0 R] >>",
        "1 0 0 0 k 0 0 32 32 re f",
    );
    let pdf = build_pdf(
        "",
        "/XObject << /F 5 0 R >>",
        "/F Do",
        &[f_icc4_noniso, icc4.clone()],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Unsupported);

    // 6. Isolated 4-channel ICCBased with /Alternate /DeviceCMYK succeeds; without -> Unsupported
    let f_icc4_iso = form_obj(
        "/BBox [0 0 32 32] /Group << /S /Transparency /I true /K true /CS [/ICCBased 6 0 R] >>",
        "0 1 1 0 k 0 0 32 32 re f",
    );
    let pdf = build_pdf("", "/XObject << /F 5 0 R >>", "/F Do", &[f_icc4_iso, icc4]);
    assert!(render_status(&pdf).is_ok());

    let icc4_no_alt = "<< /N 4 /Length 4 >>\nstream\n1234\nendstream".to_string();
    let f_icc4_iso_no_alt = form_obj(
        "/BBox [0 0 32 32] /Group << /S /Transparency /I true /CS [/ICCBased 6 0 R] >>",
        "0 1 1 0 k 0 0 32 32 re f",
    );
    let pdf = build_pdf(
        "",
        "/XObject << /F 5 0 R >>",
        "/F Do",
        &[f_icc4_iso_no_alt, icc4_no_alt],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Unsupported);

    // 7. Non-isolated knockout 3-channel ICCBased over RGB succeeds (like pmlr-0178's 435 indirect forms)
    let icc3 = "<< /N 3 /Length 4 >>\nstream\n1234\nendstream".to_string();
    let f_icc3 = form_obj(
        "/BBox [0 0 32 32] /Group << /S /Transparency /I false /K true /CS [/ICCBased 6 0 R] >>",
        "0 1 0 rg 0 0 32 32 re f",
    );
    let pdf = build_pdf("", "/XObject << /F 5 0 R >>", "/F Do", &[f_icc3, icc3]);
    let bmp = render_status(&pdf).unwrap();
    assert_eq!(bmp.pixel_rgba(16, 16), Some([0, 255, 0, 255]));

    // 8. Soft-mask root with /I false /K true /CS /DeviceCMYK stays CMYK (does NOT coerce to RGB),
    // so a nested non-isolated /DeviceRGB child inside the mask root fails with Format.
    let mask_child_rgb = form_obj(
        "/BBox [0 0 32 32] /Group << /S /Transparency /I false /CS /DeviceRGB >>",
        "1 0 0 rg 0 0 32 32 re f",
    );
    let mask_root = form_obj(
        "/BBox [0 0 32 32] /Group << /S /Transparency /I false /K true /CS /DeviceCMYK >> \
         /Resources << /XObject << /Child 6 0 R >> >>",
        "/Child Do",
    );
    let pdf = build_pdf(
        "",
        "/ExtGState << /M << /SMask << /S /Luminosity /G 5 0 R >> >> >>",
        "/M gs 1 0 0 rg 0 0 32 32 re f",
        &[mask_root, mask_child_rgb],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Format);

    // 9. Non-boolean /I on page group -> Format
    let pdf = build_pdf("/Group << /S /Transparency /I 1 >>", "", "", &[]);
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Format);
}

#[test]
fn small_print_units_preserve_dash_phase_width_and_control_points() {
    // In the first case the inverse translation alone exceeds 10^7.
    // In the second case the pen origin is zero and a curve control
    // point is outside that range. Both describe ordinary page paths.
    for y in [0, 32] {
        let draw = |factor: i32| {
            let scale = 1.0 / f64::from(factor);
            let content = format!(
                "{scale} 0 0 {scale} 0 {y} cm {} w [{} {}] {} d 1 J \
                 {} {} m {} {} {} {} {} {} c S",
                2 * factor,
                3 * factor,
                2 * factor,
                factor,
                4 * factor,
                (12 - y) * factor,
                4 * factor,
                (24 - y) * factor,
                28 * factor,
                (24 - y) * factor,
                16 * factor,
                (16 - y) * factor,
            );
            render_status(&build_pdf("", "", &content, &[])).unwrap()
        };
        let reference = draw(2);
        let actual = draw(524_288);
        let mut ink = 0;
        for row in 0..32 {
            for col in 0..32 {
                let pixel = actual.pixel_rgba(col, row).unwrap();
                assert_eq!(
                    Some(pixel),
                    reference.pixel_rgba(col, row),
                    "{y} {col} {row}"
                );
                ink += usize::from(pixel[0] != 255);
            }
        }
        assert!(ink > 16);
    }
}

#[test]
fn form_cover_clip_huge_re_and_emu_path_coordinates() {
    // Positive: Form XObject invoked under scale < 1 with huge covering `re W n` and `re W* n`.
    for clip_op in ["W", "W*"] {
        let form = form_obj(
            "/BBox [4 4 28 28]",
            &format!(
                "q -257698014 -257697258 515396064 515396064 re {clip_op} n \
                 1 0 0 rg 4 4 24 24 re f Q"
            ),
        );
        let pdf = build_pdf(
            "",
            "/XObject << /F 5 0 R >>",
            "0.875 0 0 0.875 0 0 cm /F Do",
            &[form],
        );
        let bmp = render_status(&pdf).expect("covering huge re W/W* n in Form must succeed");
        assert_eq!(bmp.pixel_rgba(12, 16), Some([255, 0, 0, 255]));
    }

    // Positive: EMU-scaled integer path coordinates > 1e7 under shrinking CTM whose
    // transformed world coordinates stay within 1e7.
    let pdf = build_pdf(
        "",
        "",
        "q 0.000001 0 0 0.000001 0 0 cm 1 0 0 rg 0 0 32000000 32000000 re f Q",
        &[],
    );
    let bmp = render_status(&pdf).expect("EMU-scaled integer path coordinates must succeed");
    assert_eq!(bmp.pixel_rgba(16, 16), Some([255, 0, 0, 255]));

    // Negative: huge `re` followed by `f` (not W n) -> Limit
    let form_fill = form_obj(
        "/BBox [4 4 28 28]",
        "q -257698014 -257697258 515396064 515396064 re f Q",
    );
    let pdf = build_pdf(
        "",
        "/XObject << /F 5 0 R >>",
        "0.875 0 0 0.875 0 0 cm /F Do",
        &[form_fill],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Limit);

    // Negative: huge `re W` followed by `f` (not n) -> Limit
    let form_wf = form_obj(
        "/BBox [4 4 28 28]",
        "q -257698014 -257697258 515396064 515396064 re W f Q",
    );
    let pdf = build_pdf(
        "",
        "/XObject << /F 5 0 R >>",
        "0.875 0 0 0.875 0 0 cm /F Do",
        &[form_wf],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Limit);

    // Negative: huge `re W n` after CTM modified inside Form -> Limit
    let form_cm = form_obj(
        "/BBox [4 4 28 28]",
        "q 1 0 0 1 1 0 cm -257698014 -257697258 515396064 515396064 re W n Q",
    );
    let pdf = build_pdf(
        "",
        "/XObject << /F 5 0 R >>",
        "0.875 0 0 0.875 0 0 cm /F Do",
        &[form_cm],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Limit);

    // Negative: huge `re W n` that does NOT cover Form BBox -> Limit
    let form_uncovered = form_obj(
        "/BBox [4 4 28 28]",
        "q 10 -257697258 515396064 515396064 re W n Q",
    );
    let pdf = build_pdf(
        "",
        "/XObject << /F 5 0 R >>",
        "0.875 0 0 0.875 0 0 cm /F Do",
        &[form_uncovered],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Limit);

    // Negative: huge `re W n` at page top level (not inside Form) -> Limit
    let pdf = build_pdf(
        "",
        "",
        "0.875 0 0 0.875 0 0 cm -257698014 -257697258 515396064 515396064 re W n",
        &[],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Limit);

    // Negative: huge `re` under non-shrinking CTM (scale >= 1.0) -> Format
    let form_big_scale = form_obj(
        "/BBox [4 4 28 28]",
        "q -257698014 -257697258 515396064 515396064 re W n Q",
    );
    let pdf = build_pdf(
        "",
        "/XObject << /F 5 0 R >>",
        "1.25 0 0 1.25 0 0 cm /F Do",
        &[form_big_scale],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Format);

    // Negative: non-integer path coordinate > 1e7 under shrinking CTM -> Format
    let pdf = build_pdf(
        "",
        "",
        "q 0.000001 0 0 0.000001 0 0 cm 0 0 32000000.5 32000000 re f Q",
        &[],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Format);

    // Negative: huge `re` left unterminated at end of Form -> Format
    let form_eof = form_obj(
        "/BBox [4 4 28 28]",
        "-257698014 -257697258 515396064 515396064 re",
    );
    let pdf = build_pdf(
        "",
        "/XObject << /F 5 0 R >>",
        "0.875 0 0 0.875 0 0 cm /F Do",
        &[form_eof],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Format);
}

#[test]
fn invisible_latexit_metadata_tm_and_text_translation_controls() {
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
        .to_string();

    // Positive: mode 3 tiny uniform scale + huge y (>= 2^63) with integer or real spelling,
    // followed strictly by Tf, <latexit ...>...</latexit> Tj, ET.
    for huge_y in ["18446744073709551616", "18446744073709551616.0"] {
        let content = format!(
            "BT 3 Tr 0.000001 0 0 0.000001 0 {huge_y} Tm \
             /F1 1 Tf (<latexit sha1=\"abc\">x</latexit>) Tj ET \
             0 0 1 rg 0 0 32 32 re f"
        );
        let pdf = build_pdf(
            "",
            "/Font << /F1 5 0 R >>",
            &content,
            std::slice::from_ref(&font),
        );
        let bmp = render_status(&pdf).expect("valid mode-3 latexit metadata run must succeed");
        assert_eq!(bmp.pixel_rgba(16, 16), Some([0, 0, 255, 255]));
    }

    // Positive: tiny text matrix with large Td whose text-space displacement stays <= 1e7.
    let pdf = build_pdf(
        "",
        "/Font << /F1 5 0 R >>",
        "BT 0.0001 0 0 0.0001 0 0 Tm 100000000 100000000 Td ET",
        std::slice::from_ref(&font),
    );
    assert!(render_status(&pdf).is_ok());

    // Negative: large Td under identity text matrix -> Format
    let pdf = build_pdf(
        "",
        "/Font << /F1 5 0 R >>",
        "BT 100000000 0 Td ET",
        std::slice::from_ref(&font),
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Format);

    // Negative: mode 0 (visible) with huge Tm -> Format
    let pdf = build_pdf(
        "",
        "/Font << /F1 5 0 R >>",
        "BT 0 Tr 0.000001 0 0 0.000001 0 18446744073709551616 Tm /F1 1 Tf (<latexit sha1=\"abc\">x</latexit>) Tj ET",
        std::slice::from_ref(&font),
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Format);

    // Negative: mode 3 with huge Tm but non-latexit Tj -> Limit
    let pdf = build_pdf(
        "",
        "/Font << /F1 5 0 R >>",
        "BT 3 Tr 0.000001 0 0 0.000001 0 18446744073709551616 Tm /F1 1 Tf (ordinary invisible text) Tj ET",
        std::slice::from_ref(&font),
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Limit);

    // Negative: mode 3 with huge Tm missing ET after latexit Tj -> Limit
    let pdf = build_pdf(
        "",
        "/Font << /F1 5 0 R >>",
        "BT 3 Tr 0.000001 0 0 0.000001 0 18446744073709551616 Tm /F1 1 Tf (<latexit sha1=\"abc\">x</latexit>) Tj (extra) Tj ET",
        std::slice::from_ref(&font),
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Limit);

    // Negative: mode 3 with Tm scale > 1e-5 -> Format
    let pdf = build_pdf(
        "",
        "/Font << /F1 5 0 R >>",
        "BT 3 Tr 0.0001 0 0 0.0001 0 18446744073709551616 Tm /F1 1 Tf (<latexit sha1=\"abc\">x</latexit>) Tj ET",
        std::slice::from_ref(&font),
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Format);

    // Negative: mode 3 with Tm y between 1e7 and 2^63 -> Format
    let pdf = build_pdf(
        "",
        "/Font << /F1 5 0 R >>",
        "BT 3 Tr 0.000001 0 0 0.000001 0 10000000000 Tm /F1 1 Tf (<latexit sha1=\"abc\">x</latexit>) Tj ET",
        &[font],
    );
    assert_eq!(render_status(&pdf).unwrap_err(), Status::Format);
}
