// SPDX-License-Identifier: MIT

//! Integration and repository-fixture regression tests for `exreader-pdf`.

use std::fmt::Write as _;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use exreader_core::error::Status;
use exreader_core::fixed::{
    AnchorState, FixedAnchor, FixedDocument, LINK_PAGE, LINK_URI, PageAnnotation, REGION_INVISIBLE,
    REGION_VERTICAL, RenderOptions, TileRect,
};
use exreader_core::text::{MetadataEntry, SearchOptions};
use exreader_core::viewport::PageGeometry;
use exreader_pdf::annotations_edit::{
    PdfAnnotationWriteOptions, annotation_remove, annotation_write,
};
use exreader_pdf::encoding::decode_pdf_text_string;
use exreader_pdf::labels::apply_page_labels;
use exreader_pdf::{PdfDocument, PdfOpenOptions, inspect_linearized, parse_xmp};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .canonicalize()
        .expect("repo root")
}

fn fixtures_dir() -> PathBuf {
    repo_root().join("tests").join("fixtures")
}

fn open_fixture(rel: &str) -> PdfDocument {
    let path = fixtures_dir().join(rel);
    PdfDocument::open(path, &PdfOpenOptions::default(), None).expect("open fixture")
}

fn open_sample(rel: &str) -> PdfDocument {
    let path = repo_root().join("showcase").join("samples").join(rel);
    PdfDocument::open(path, &PdfOpenOptions::default(), None).expect("open sample")
}

#[test]
fn pdf_pages_geometry_matches_c_spec() {
    let doc = open_fixture("pdf-pages.pdf");
    let pages = doc.pages().expect("pages");
    assert_eq!(pages.len(), 3);
    assert_eq!(pages[0].geometry.bounds, [-10.0, -20.0, 200.0, 300.0]);
    assert_eq!(pages[0].geometry.rotation, 270);
    assert_eq!(pages[0].geometry.unit_scale, 1.0);

    assert_eq!(pages[1].geometry.bounds, [10.0, 20.0, 300.0, 450.0]);
    assert_eq!(pages[1].geometry.rotation, 90);
    assert_eq!(pages[1].geometry.unit_scale, 2.5);

    assert_eq!(pages[2].geometry.bounds, [10.0, 20.0, 100.0, 150.0]);
    assert_eq!(pages[2].geometry.rotation, 0);
    assert_eq!(pages[2].geometry.unit_scale, 1.0);
}

#[test]
fn pdf_public_render_and_tile_pixels() {
    let doc = open_fixture("pdf-public.pdf");
    let pages = doc.pages().expect("pages");
    assert_eq!(pages.len(), 5);
    assert_eq!(pages[0].id, "page-1");
    assert_eq!(pages[1].geometry.bounds[3], 16.0);

    let opts = RenderOptions::default();
    let p0 = doc.render(0, 1.0, &opts, None).expect("render page 0");
    assert_eq!((p0.width, p0.height, p0.channels), (12, 12, 4));
    assert_eq!(p0.pixel_rgba(6, 10), Some([0, 0, 0, 255]));
    assert_eq!(p0.pixel_rgba(1, 10), Some([255, 255, 255, 255]));

    // Tile render must match the corresponding slice of the full-page render.
    let tile = doc
        .render_tile(
            0,
            1.0,
            TileRect {
                x: 4,
                y: 8,
                width: 6,
                height: 4,
            },
            &opts,
            None,
        )
        .expect("render tile");
    assert_eq!((tile.width, tile.height), (6, 4));
    for ty in 0..4 {
        for tx in 0..6 {
            assert_eq!(
                tile.pixel_rgba(tx, ty),
                p0.pixel_rgba(tx + 4, ty + 8),
                "tile pixel mismatch at ({tx}, {ty})"
            );
        }
    }

    let p0_gray = doc
        .render(
            0,
            1.0,
            &RenderOptions {
                channels: 1,
                ..opts
            },
            None,
        )
        .expect("render gray");
    assert_eq!(p0_gray.channels, 1);
    assert_eq!(p0_gray.pixel_rgba(6, 10), Some([0, 0, 0, 255]));
    assert_eq!(p0_gray.pixel_rgba(1, 10), Some([255, 255, 255, 255]));

    // Invalid tile outside page bounds must fail cleanly.
    assert_eq!(
        doc.render_tile(
            0,
            1.0,
            TileRect {
                x: 10,
                y: 0,
                width: 5,
                height: 4,
            },
            &opts,
            None
        )
        .unwrap_err()
        .status,
        Status::Argument
    );

    let p4 = doc.render(4, 1.0, &opts, None).expect("render page 4");
    assert_eq!(p4.pixel_rgba(0, 5).map(|c| c[0]), Some(255));
    assert_eq!(p4.pixel_rgba(0, 10).map(|c| c[2]), Some(255));

    // Page 2 is an image-only page (no text layer); pages 1 and 3 carry 1 byte of text.
    assert_eq!(doc.load_text(1, None).expect("p1 text").as_bytes().len(), 1);
    assert_eq!(doc.load_text(3, None).expect("p3 text").as_bytes().len(), 1);
    assert_eq!(
        doc.page_text(2, None).unwrap_err().status,
        Status::NoTextLayer
    );
}

#[test]
fn pdf_public_text_search_hit_and_anchor() {
    let doc = open_fixture("pdf-public-text.pdf");
    let text = doc.load_text(0, None).expect("page 0 text");
    let s = text.as_str();
    let r = text.regions();
    assert_eq!(s.len(), 14);
    assert_eq!(s, "Afi\u{4e00}\0AAA\u{1f600}");
    assert_eq!(r.len(), 8);
    assert_eq!((r[0].start, r[0].end), (0, 1));
    assert_eq!((r[1].start, r[1].end), (1, 3));
    assert_eq!((r[3].start, r[3].end), (6, 7));
    assert_eq!(r[0].flags, 0);
    assert_eq!(r[4].flags, REGION_INVISIBLE);
    assert_eq!(r[6].flags, REGION_VERTICAL);
    assert_eq!(r[7].flags, REGION_VERTICAL);
    assert!((r[0].quad[0] - 210.0).abs() < 1e-6);
    assert!((r[0].quad[2] - 215.0).abs() < 1e-6);
    assert!((r[5].quad[0] - 15.0).abs() < 1e-6);
    let (hit_at_c_point, ch) = doc
        .character_at(0, 211.0, 630.0, None)
        .expect("hit (211, 630)");
    assert_eq!(hit_at_c_point.start, 0);
    assert_eq!(ch, 'A');

    let (start, end) = text.find("fi", 0, None).expect("find").expect("fi match");
    let sel = text.select(start, end, None).expect("select");
    assert_ne!(sel.len(), 0);

    let m_ci = doc
        .search_with_options(0, "FI", SearchOptions::unicode_insensitive(), None)
        .expect("unicode search")
        .expect("FI match");
    assert_eq!(m_ci.start_page, 0);

    let anchor = FixedAnchor::create("page-1", &text, start, end).expect("anchor");
    let resolved = anchor.resolve("page-1", &text, None).expect("resolve");
    assert_eq!(resolved.state, AnchorState::Found);
    assert_eq!(resolved.range, Some((start, end)));

    // Hit testing the first visible region's center should find text.
    let first_vis = text
        .regions()
        .iter()
        .find(|r| (r.flags & REGION_INVISIBLE) == 0 && r.start < r.end)
        .expect("visible region");
    let cx = (first_vis.quad[0] + first_vis.quad[2] + first_vis.quad[4] + first_vis.quad[6]) * 0.25;
    let cy = (first_vis.quad[1] + first_vis.quad[3] + first_vis.quad[5] + first_vis.quad[7]) * 0.25;
    let (hit_region, _) = doc.character_at(0, cx, cy, None).expect("character_at");
    assert_eq!(hit_region.start, first_vis.start);
}

#[test]
fn pdf_links_outlines_and_structure() {
    let doc = open_fixture("pdf-reader-links.pdf");
    let annots = doc.load_annotations(0, None).expect("annotations");
    assert_eq!(annots.len(), 4);
    assert_eq!(annots[0].properties.len(), 1);
    assert_eq!(annots[0].properties[0].key, LINK_URI);
    assert_eq!(annots[0].properties[0].value, "https://example.org/");
    assert_eq!(annots[1].properties.len(), 0);
    for annot in &annots[2..4] {
        assert_eq!(annot.properties.len(), 1);
        assert_eq!(annot.properties[0].key, LINK_PAGE);
        assert_eq!(annot.properties[0].value, "0");
    }

    let (nav, _refs) = doc.navigation(None).expect("navigation");
    assert_eq!(nav.len(), 2);
    assert!(!nav[0].tagged);
    assert_eq!(nav[0].title.as_deref(), Some("Home"));
    assert_eq!(nav[0].page, Some(0));
    assert_eq!(nav[0].parent, None);

    assert!(nav[1].tagged);
    assert_eq!(nav[1].role, "Figure");
    assert_eq!(nav[1].alt.as_deref(), Some("Red and blue rectangles"));
    assert_eq!(nav[1].page, Some(0));
}

#[test]
fn showcase_samples_end_to_end() {
    let atlas = open_sample("atlas.pdf");
    assert_eq!(atlas.page_count(), 16);
    let atlas_png = atlas
        .render(0, 1.0, &RenderOptions::default(), None)
        .expect("atlas render")
        .encode_png()
        .expect("atlas png");
    assert!(atlas_png.starts_with(b"\x89PNG\r\n\x1a\n"));

    let shs = open_sample("shs.pdf");
    assert_eq!(shs.page_count(), 36);
    let shs_meta = shs.load_metadata(None).expect("shs metadata");
    assert_ne!(shs_meta.len(), 0);
    let hit = shs
        .search(0, "FIPS", None)
        .expect("shs search")
        .expect("FIPS found");
    assert!(hit.end > hit.start);
    let hit_ci = shs
        .search_with_options(0, "fips", SearchOptions::unicode_insensitive(), None)
        .expect("shs ci search")
        .expect("fips found");
    assert_eq!(hit_ci.start_page, hit.start_page);

    let field = open_sample("interactive/field-notes.pdf");
    let outlines = field.outlines(None).expect("field-notes outlines");
    assert!(outlines.len() >= 2);
    let annots = field.load_annotations(0, None).expect("field-notes annots");
    assert_ne!(annots.len(), 0);

    let stream = open_sample("stream.pdf");
    assert_eq!(stream.page_count(), 1);
    let tile = stream
        .render_tile(
            0,
            0.5,
            TileRect {
                x: 0,
                y: 0,
                width: 64,
                height: 64,
            },
            &RenderOptions::default(),
            None,
        )
        .expect("stream tile");
    assert_eq!((tile.width, tile.height), (64, 64));
}

#[test]
fn pdf_encoding_and_xmp_and_linearized() {
    assert_eq!(decode_pdf_text_string(b"Hello").unwrap(), "Hello");
    assert_eq!(
        decode_pdf_text_string(&[0x18, 0x80, 0xa0]).unwrap(),
        "\u{02d8}\u{2022}\u{20ac}"
    );
    assert_eq!(
        decode_pdf_text_string(&[0xfe, 0xff, 0x7a, 0xe0]).unwrap(),
        "章"
    );
    assert_eq!(
        decode_pdf_text_string(b"\xef\xbb\xbfUTF8-\xe4\xb8\xad").unwrap(),
        "UTF8-中"
    );
    assert_eq!(
        decode_pdf_text_string(&[0x7f]).unwrap_err().status,
        Status::Format
    );

    let xmp = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
      <dc:title>
        <rdf:Alt>
          <rdf:li xml:lang="fr">Bonjour</rdf:li>
          <rdf:li xml:lang="x-default">Hello XMP</rdf:li>
        </rdf:Alt>
      </dc:title>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>"#;
    let entries = parse_xmp(xmp, None).expect("xmp parse");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].key, "http://purl.org/dc/terms/title");
    assert_eq!(entries[0].value, "Hello XMP");

    let bad_xmp =
        b"<!DOCTYPE foo []><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"/>";
    assert_eq!(parse_xmp(bad_xmp, None).unwrap_err().status, Status::Format);

    let mixed_xmp = br#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:v="urn:vendor:">
  <rdf:Description rdf:about="">
    <dc:title>Native XMP XMP</dc:title>
    <dc:creator><rdf:Seq><rdf:li>Alice</rdf:li><rdf:li>Bob</rdf:li></rdf:Seq></dc:creator>
    <dc:subject><rdf:Bag><rdf:li>One</rdf:li><rdf:li>One</rdf:li></rdf:Bag></dc:subject>
    <v:note>Mixed <!--ignored-->text text</v:note>
  </rdf:Description>
</rdf:RDF>"#;
    let mixed = parse_xmp(mixed_xmp, None).expect("mixed xmp parse");
    let values = |key: &str| -> Vec<&str> {
        mixed
            .iter()
            .filter(|entry| entry.key == key)
            .map(|entry| entry.value.as_str())
            .collect()
    };
    assert_eq!(values("http://purl.org/dc/terms/title"), ["Native XMP XMP"]);
    assert_eq!(values("http://purl.org/dc/terms/creator"), ["Alice", "Bob"]);
    assert_eq!(values("http://purl.org/dc/terms/subject"), ["One", "One"]);
    assert_eq!(values("urn:vendor:note"), ["Mixed text text"]);

    let lin_bytes = b"%PDF-1.7\n1 0 obj\n<< /Linearized 1 /L 1234 /H [ 200 50 ] /O 5 /E 900 /N 3 /T 1100 /P 0 >>\nendobj\n";
    let lin = inspect_linearized(lin_bytes).expect("inspect linearized");
    assert!(lin.linearized);
    assert_eq!(lin.file_length, 1234);
    assert_eq!(lin.hint_offset, 200);
    assert_eq!(lin.hint_length, 50);
    assert_eq!(lin.first_page_object, 5);
    assert_eq!(lin.first_page_end, 900);
    assert_eq!(lin.page_count, 3);
    assert_eq!(lin.main_xref, 1100);
    assert_eq!(lin.first_page_index, 0);

    let plain = inspect_linearized(b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog >>\nendobj\n").unwrap();
    assert!(!plain.linearized);
}

#[test]
fn pdf_page_labels_synthetic_tree_matches_c_test() {
    let mut pdf = Vec::new();
    let mut offsets = [0usize; 32];
    pdf.extend_from_slice(b"%PDF-1.7\n");
    let push_obj = |buf: &mut Vec<u8>, off: &mut [usize; 32], id: usize, body: &str| {
        off[id] = buf.len();
        buf.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
    };
    push_obj(
        &mut pdf,
        &mut offsets,
        1,
        "<< /Type /Catalog /Pages 2 0 R /PageLabels 20 0 R >>",
    );
    let mut kids = String::new();
    for i in 3..20 {
        let _ = write!(kids, "{i} 0 R ");
    }
    push_obj(
        &mut pdf,
        &mut offsets,
        2,
        &format!("<< /Type /Pages /Count 17 /MediaBox [0 0 80 80] /Kids [{kids}] >>"),
    );
    for i in 3..20 {
        push_obj(&mut pdf, &mut offsets, i, "<< /Type /Page /Parent 2 0 R >>");
    }
    push_obj(&mut pdf, &mut offsets, 20, "<< /Kids [21 0 R 22 0 R] >>");
    push_obj(
        &mut pdf,
        &mut offsets,
        21,
        "<< /Limits [0 5] /Nums [0 << /S /r >> 3 25 0 R 5 << /S /D /P (A-) >>] >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        22,
        "<< /Limits [7 16] /Kids [23 0 R 24 0 R] >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        23,
        "<< /Limits [7 10] /Nums [7 << /S /A /St 26 >> 10 << /S /a /St 52 >>] >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        24,
        "<< /Limits [12 16] /Nums [12 << /P <FEFF7AE0> >> 14 << /S /D /St 27 /P (App. ) >> 16 <<>>] >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        25,
        "<< /Type /PageLabel /S 26 0 R /St 27 0 R /P 28 0 R >>",
    );
    push_obj(&mut pdf, &mut offsets, 26, "/R");
    push_obj(&mut pdf, &mut offsets, 27, "944");
    push_obj(&mut pdf, &mut offsets, 28, "(Vol. )");
    let xref_pos = pdf.len();
    pdf.extend_from_slice(b"xref\n0 29\n0000000000 65535 f \n");
    for &off in &offsets[1..29] {
        if off > 0 {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        } else {
            pdf.extend_from_slice(b"0000000000 00000 f \n");
        }
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size 29 /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n").as_bytes(),
    );

    let doc = PdfDocument::open_memory(&pdf, &PdfOpenOptions::default(), None).expect("open");
    let expected = [
        "i",
        "ii",
        "iii",
        "Vol. CMXLIV",
        "Vol. CMXLV",
        "A-1",
        "A-2",
        "Z",
        "AA",
        "BB",
        "zz",
        "aaa",
        "章",
        "章",
        "App. 27",
        "App. 28",
        "",
    ];
    let pages = doc.pages().expect("pages");
    assert_eq!(pages.len(), expected.len());
    for (i, exp) in expected.iter().enumerate() {
        assert_eq!(pages[i].label, *exp, "label mismatch on page {i}");
    }

    // Smoke-check helper visibility directly.
    let _ = apply_page_labels;
    let _ = PageGeometry::y_up([0.0, 0.0, 80.0, 80.0], 1.0, 0);
}

#[test]
fn pdf_encrypted_requires_password_and_invalid_inputs_fail_cleanly() {
    assert_eq!(
        PdfDocument::open_memory(b"not a pdf", &PdfOpenOptions::default(), None)
            .unwrap_err()
            .status,
        Status::Format
    );
    assert_eq!(
        PdfDocument::open_memory(b"", &PdfOpenOptions::default(), None)
            .unwrap_err()
            .status,
        Status::Argument
    );

    let enc_path = fixtures_dir().join("pdf-crypto").join("r6.pdf");
    if enc_path.exists() {
        let bytes = fs::read(&enc_path).expect("read r6.pdf");
        let err = PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap_err();
        assert_eq!(err.status, Status::Password, "unexpected error: {err}");
    }
}

#[test]
fn pdf_jpeg_cmyk_renders() {
    let doc = open_fixture("pdf-jpeg-cmyk.pdf");
    let bmp = doc
        .render(0, 1.0, &RenderOptions::default(), None)
        .expect("cmyk render");
    assert_eq!((bmp.width, bmp.height, bmp.channels), (17, 9, 4));
    let px = bmp.pixel_rgba(8, 4).expect("center pixel");
    assert_eq!(px[3], 255);
}

#[test]
fn atlas_640px_tile_matches_full_within_antialiasing_tolerance() {
    let doc = open_sample("atlas.pdf");
    let page = doc.page_at(0).expect("page 0");
    let scale = 640.0 / page.geometry.rotated_width();
    let opts = RenderOptions::default();
    let tile = TileRect {
        x: 120,
        y: 60,
        width: 96,
        height: 120,
    };
    let full = doc.render(0, scale, &opts, None).expect("full render");
    let cropped = doc
        .render_tile(0, scale, tile, &opts, None)
        .expect("tile render");
    assert_eq!(cropped.width, tile.width);
    assert_eq!(cropped.height, tile.height);
    assert_eq!(cropped.channels, 4);

    // Tolerance of 1 per channel accounts for observed sub-pixel antialiasing
    // rounding differences between full-page rasterization and the shifted tile clip.
    let mut max_diff = 0u8;
    for y in 0..tile.height {
        for x in 0..tile.width {
            let fp = full
                .pixel_rgba(tile.x + x, tile.y + y)
                .expect("full pixel in range");
            let tp = cropped.pixel_rgba(x, y).expect("tile pixel in range");
            for ch in 0..4 {
                let d = fp[ch].abs_diff(tp[ch]);
                if d > max_diff {
                    max_diff = d;
                }
                assert!(
                    d <= 1,
                    "channel {ch} mismatch at tile ({x},{y}): full={fp:?}, tile={tp:?}"
                );
            }
        }
    }
    println!("atlas.pdf 640px tile (120,60,96,120) vs full: max_channel_diff={max_diff}");
}

#[test]
fn scan_repository_pdf_fixtures_without_panics() {
    // Probes only page 0 with a 1x1 tile at scale 0.25 (NOT full pages or full multi-page renders).
    let dir = fixtures_dir();
    let mut pdfs = Vec::new();
    collect_pdfs(&dir, &mut pdfs);
    pdfs.sort();
    assert!(!pdfs.is_empty(), "expected PDF fixtures in repository");

    let mut opened = 0usize;
    let mut failed = 0usize;
    let mut panics = Vec::new();
    let mut rendered = 0usize;
    let mut text_ok = 0usize;

    for path in &pdfs {
        let rel = path
            .strip_prefix(&dir)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned();
        let Ok(data) = fs::read(path) else {
            continue;
        };
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let Ok(doc) = PdfDocument::open_memory(&data, &PdfOpenOptions::default(), None) else {
                return (false, false, false);
            };
            let _ = doc.load_metadata(None);
            let _ = doc.outlines(None);
            let _ = doc.load_annotations(0, None);
            let txt = doc.load_text(0, None).is_ok();
            let ren = doc
                .render_tile(
                    0,
                    0.25,
                    TileRect {
                        x: 0,
                        y: 0,
                        width: 1,
                        height: 1,
                    },
                    &RenderOptions::default(),
                    None,
                )
                .is_ok();
            (true, txt, ren)
        }));
        match outcome {
            Ok((true, txt, ren)) => {
                opened += 1;
                if txt {
                    text_ok += 1;
                }
                if ren {
                    rendered += 1;
                }
            }
            Ok((false, _, _)) => {
                failed += 1;
            }
            Err(_) => {
                panics.push(rel);
            }
        }
    }

    println!(
        "PDF fixture scan (page 0, 1x1 tile at scale 0.25): total={}, opened={}, failed={}, text_ok={}, rendered={}, panics={}",
        pdfs.len(),
        opened,
        failed,
        text_ok,
        rendered,
        panics.len()
    );
    assert!(panics.is_empty(), "Panics on PDF fixtures: {panics:?}");
    assert!(
        opened >= 40,
        "expected substantial fixture coverage, got {opened}"
    );
}

fn collect_pdfs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_pdfs(&path, out);
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        {
            out.push(path);
        }
    }
}

#[test]
fn pdf_annotation_incremental_roundtrip_classic_and_compressed() {
    fn build_classic(compressed: bool) -> Vec<u8> {
        if compressed {
            let mut pdf = b"%PDF-1.7\n".to_vec();
            let existing = b"<< /Type /Annot /Subtype /Text /NM (keep) /Rect [30 30 38 38] /Contents (Existing) /Vendor << /Annots (annotation-nested) /Token <00FF23> >> >>";
            let offset4 = pdf.len();
            pdf.extend_from_slice(
                format!("4 0 obj\n{}\nendobj\n", String::from_utf8_lossy(existing)).as_bytes(),
            );
            let body = [
                "<< /Type /Catalog /Pages 2 0 R >>",
                "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 40] /Annots [4 0 R] /Payload << /Annots (compressed-nested) >> >>",
            ];
            let mut header = String::new();
            let mut at = 0usize;
            for (index, item) in body.iter().enumerate() {
                let _ = write!(&mut header, "{} {} ", index + 1, at);
                at += item.len() + 1;
            }
            let first = header.len();
            let stream_size = first + at;
            let offset5 = pdf.len();
            pdf.extend_from_slice(format!("5 0 obj\n<< /Type /ObjStm /N 3 /First {first} /Length {stream_size} >>\nstream\n{header}").as_bytes());
            for item in &body {
                pdf.extend_from_slice(item.as_bytes());
                pdf.push(b'\n');
            }
            pdf.extend_from_slice(b"\nendstream\nendobj\n");
            let offset6 = pdf.len();
            pdf.extend_from_slice(b"6 0 obj\n<< /Type /XRef /Size 7 /Root 1 0 R /Info << /Title (Compressed title) /Vendor /Info#23Name >> /ID [<002380FF> <FEFF0041>] /W [1 4 2] /Length 49 >>\nstream\n");
            let row = |kind: u8, f2: u32, f3: u16, out: &mut Vec<u8>| {
                out.push(kind);
                out.extend_from_slice(&f2.to_be_bytes());
                out.extend_from_slice(&f3.to_be_bytes());
            };
            row(0, 0, 65535, &mut pdf);
            row(2, 5, 0, &mut pdf);
            row(2, 5, 1, &mut pdf);
            row(2, 5, 2, &mut pdf);
            row(1, offset4 as u32, 0, &mut pdf);
            row(1, offset5 as u32, 0, &mut pdf);
            row(1, offset6 as u32, 0, &mut pdf);
            pdf.extend_from_slice(b"\nendstream\nendobj\n");
            pdf.extend_from_slice(format!("startxref\n{offset6}\n%%EOF\n").as_bytes());
            pdf
        } else {
            let mut pdf = b"%PDF-1.7\n".to_vec();
            let mut offsets = [0usize; 7];
            let objects = [
                (
                    1,
                    0,
                    "<< /Type /Catalog /Pages 2 0 R /Custom (catalog untouched) >>",
                ),
                (2, 0, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>"),
                (
                    3,
                    0,
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 40] /Annots 4 2 R /Payload << /Annots (nested-value) /Tiny 0.00000000125 /Huge 1000000000000000000000000000000000000000000000000000000000000.0 /Big 999999.25 /Weird /A#00B#23 >> >>",
                ),
                (4, 2, "[5 4 R]"),
                (
                    5,
                    4,
                    "<< /Type /Annot /Subtype /Text /NM (keep) /Rect [30 30 38 38] /Contents (Existing) /Vendor << /Annots (annotation-nested) /Token <00FF23> >> >>",
                ),
                (
                    6,
                    0,
                    "<< /Title (Original title) /Author (Original author) >>",
                ),
            ];
            for (id, generation, body) in objects {
                offsets[id] = pdf.len();
                pdf.extend_from_slice(
                    format!("{id} {generation} obj\n{body}\nendobj\n").as_bytes(),
                );
            }
            let xref = pdf.len();
            pdf.extend_from_slice(b"xref\n0 7\n0000000000 65535 f \n");
            for (id, offset) in offsets.iter().enumerate().skip(1) {
                let generation = match id {
                    4 => 2,
                    5 => 4,
                    _ => 0,
                };
                pdf.extend_from_slice(format!("{offset:010} {generation:05} n \n").as_bytes());
            }
            pdf.extend_from_slice(format!("trailer\n<< /Size 7 /Root 1 0 R /Info 6 0 R /ID [<002380FF> <FEFF0041>] >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
            pdf
        }
    }

    for compressed in [false, true] {
        let input = build_classic(compressed);
        let annotation = PageAnnotation {
            id: "reader-highlight".to_owned(),
            kind: "Highlight".to_owned(),
            bounds: [4.0, 4.0, 26.0, 18.0],
            quads: vec![[4.0, 18.0, 26.0, 18.0, 4.0, 4.0, 26.0, 4.0]],
            properties: vec![
                MetadataEntry::new(
                    "http://purl.org/dc/terms/description",
                    "Chinese: 中文; emoji 😀 (a) \\ \n",
                ),
                MetadataEntry::new("http://purl.org/dc/terms/creator", "Writer"),
                MetadataEntry::new("http://purl.org/dc/terms/subject", "Review"),
                MetadataEntry::new(
                    "http://ns.adobe.com/xap/1.0/CreateDate",
                    "D:20261017090000Z",
                ),
                MetadataEntry::new(
                    "http://ns.adobe.com/xap/1.0/ModifyDate",
                    "D:20261017100000Z",
                ),
            ],
        };
        let options = PdfAnnotationWriteOptions {
            color: 0x00ff_0000,
            opacity: 0.5,
        };
        let first = annotation_write(&input, 0, &annotation, Some(&options), None)
            .expect("annotation_write");
        assert!(first.starts_with(&input));
        assert!(first.len() > input.len());
        let doc = PdfDocument::open_memory(&first, &PdfOpenOptions::default(), None)
            .expect("reopen edited PDF");
        let loaded = doc.load_annotations(0, None).expect("load annotations");
        assert_eq!(loaded.len(), 2);
        let entry = loaded
            .iter()
            .find(|item| item.id == "reader-highlight")
            .expect("new annotation");
        assert_eq!(entry.kind, "Highlight");
        assert_eq!(entry.bounds, annotation.bounds);
        assert_eq!(entry.quads, annotation.quads);
        assert_eq!(entry.properties.len(), 5);
        assert_eq!(entry.properties[0].value, annotation.properties[0].value);
        // Existing annotation and unknown nested values survive verbatim.
        assert!(loaded.iter().any(|item| item.id == "keep"));
        let revision = &first[input.len()..];
        if compressed {
            assert!(
                revision
                    .windows(34)
                    .any(|w| w == b"636F6D707265737365642D6E6573746564")
            );
        } else {
            let revision_text = String::from_utf8_lossy(revision);
            assert!(revision_text.contains("0.00000000125"));
            assert!(
                revision_text
                    .contains("1000000000000000000000000000000000000000000000000000000000000.0")
            );
            assert!(revision_text.contains("/A#00B#23"));
            assert!(revision_text.contains("/Payload"));
        }
        let rendered = doc
            .render(0, 1.0, &RenderOptions::default(), None)
            .expect("render edited");
        let colored = (0..rendered.width)
            .flat_map(|x| (0..rendered.height).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                rendered
                    .pixel_rgba(x, y)
                    .is_some_and(|p| p[0] != 255 || p[1] != 255 || p[2] != 255)
            })
            .count();
        assert!(colored > 0);

        // Upsert preserves one annotation object and still preserves its unknown keys.
        let mut updated = annotation.clone();
        updated.kind = "Text".to_owned();
        updated.quads.clear();
        updated.properties.truncate(1);
        let second = annotation_write(&first, 0, &updated, None, None).expect("update annotation");
        assert!(second.starts_with(&first));
        let doc2 = PdfDocument::open_memory(&second, &PdfOpenOptions::default(), None)
            .expect("reopen second revision");
        let loaded2 = doc2.load_annotations(0, None).expect("annotations second");
        assert_eq!(loaded2.len(), 2);
        assert_eq!(
            loaded2
                .iter()
                .find(|item| item.id == "reader-highlight")
                .expect("updated")
                .kind,
            "Text"
        );
        // Update the original indirect annotation and verify unknown keys and
        // values survive the incremental dictionary rewrite.
        let mut keep = annotation.clone();
        keep.id = "keep".to_owned();
        keep.kind = "Text".to_owned();
        keep.quads.clear();
        keep.bounds = [10.0, 10.0, 20.0, 24.0];
        keep.properties.truncate(1);
        let kept = annotation_write(&second, 0, &keep, None, None).expect("update existing keep");
        assert!(kept.starts_with(&second));
        let kept_revision = String::from_utf8_lossy(&kept[second.len()..]);
        assert!(kept_revision.contains("/Vendor"));
        // Nested strings in revised dictionaries use lossless hexadecimal
        // PDF syntax, also required by the native annotation writer contract.
        assert!(kept_revision.contains("<616E6E6F746174696F6E2D6E6573746564>"));
        let doc_kept =
            PdfDocument::open_memory(&kept, &PdfOpenOptions::default(), None).expect("reopen kept");
        let loaded_kept = doc_kept
            .load_annotations(0, None)
            .expect("kept annotations");
        let kept_entry = loaded_kept
            .iter()
            .find(|item| item.id == "keep")
            .expect("kept annotation");
        assert_eq!(kept_entry.bounds, keep.bounds);
        assert_eq!(kept_entry.kind, "Text");
        let removed =
            annotation_remove(&second, 0, "reader-highlight", None).expect("annotation_remove");
        assert!(removed.starts_with(&second));
        let doc3 = PdfDocument::open_memory(&removed, &PdfOpenOptions::default(), None)
            .expect("reopen third revision");
        let loaded3 = doc3.load_annotations(0, None).expect("annotations third");
        assert_eq!(loaded3.len(), 1);
        assert_eq!(loaded3[0].id, "keep");
        let absent = annotation_remove(&second, 0, "absent", None).expect("absent remove");
        assert_eq!(absent, second);
    }
}
