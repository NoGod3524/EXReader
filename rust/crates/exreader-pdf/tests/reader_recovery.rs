// SPDX-License-Identifier: MIT
//! Keep native read recovery separate from strict PDF access and editing.
use exreader_core::{
    error::Status,
    fixed::{FixedDocument, RenderOptions},
};
use exreader_pdf::{PdfDocument, PdfOpenOptions, metadata_write};
use std::path::Path;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures")
            .join(name),
    )
    .unwrap()
}

#[test]
fn damaged_embedded_font_keeps_the_declared_text_cell() {
    let doc = PdfDocument::open_reader_memory(
        &fixture("pdf-public.pdf"),
        &PdfOpenOptions::default(),
        None,
    )
    .unwrap();
    let layer = doc.load_text(3, None).unwrap();
    assert_eq!(layer.as_str(), "A");
    assert_eq!(layer.regions().len(), 1);
    let expected = [0., -2., 5., -2., 5., 8., 0., 8.];
    for (actual, want) in layer.regions()[0].quad.into_iter().zip(expected) {
        assert!((actual - want).abs() < 1e-6, "{actual} vs {want}");
    }
}

#[test]
fn text_validation_resolves_later_xobject_dictionaries() {
    let doc = PdfDocument::open_reader_memory(
        &fixture("pdf-blend/softmask-nested.pdf"),
        &PdfOpenOptions::default(),
        None,
    )
    .unwrap();
    let layer = doc.load_text(0, None).unwrap();
    assert_eq!(layer.as_str(), "");
    assert_eq!(layer.regions(), []);
}

#[test]
fn malformed_text_content_is_not_an_empty_or_partial_layer() {
    let options = PdfOpenOptions::default();
    for (name, page) in [
        ("pdf-pages.pdf", 0),
        ("pdf-pages.pdf", 1),
        ("pdf-pages-bad-content-stream.pdf", 1),
        ("pdf-pages-bad-content-type.pdf", 1),
        ("pdf-blend/group-malformed.pdf", 0),
        ("pdf-blend/mask-scope-bad-content.pdf", 0),
    ] {
        let doc = PdfDocument::open_reader_memory(&fixture(name), &options, None).unwrap();
        // A failed validation must not fill the successful-page cache.
        for _ in 0..2 {
            let error = doc.load_text(page, None).err().unwrap();
            assert_eq!(error.status, Status::Format, "{name} page {page}");
        }
    }
}

#[test]
fn repair_only_framing_and_preserve_strict_writers() {
    let bytes = fixture("pdf-object-stream.pdf");
    let options = PdfOpenOptions::default();
    let offset = bytes.windows(8).position(|w| w == b"12 0 obj").unwrap();
    let torn = &bytes[..offset];
    assert_eq!(
        PdfDocument::open_memory(torn, &options, None)
            .unwrap_err()
            .status,
        Status::Format
    );
    let doc = PdfDocument::open_reader_memory(torn, &options, None).unwrap();
    assert_eq!(doc.page_count(), 1);
    assert_eq!(
        metadata_write(torn, &[], None).unwrap_err().status,
        Status::Format
    );
}

#[test]
fn valid_indices_must_not_be_replaced_when_the_target_is_invalid() {
    let options = PdfOpenOptions::default();
    for name in [
        "pdf-bad-object-stream-index.pdf",
        "pdf-bad-object-stream-number.pdf",
        "pdf-bad-object-stream-missing.pdf",
        "pdf-bad-hybrid.pdf",
        "pdf-hybrid-edge/bad-index.pdf",
        "pdf-hybrid-edge/bad-width.pdf",
        "pdf-pages-bad-cycle.pdf",
        "pdf-pages-bad-repeated.pdf",
    ] {
        let err = PdfDocument::open_reader_memory(&fixture(name), &options, None).unwrap_err();
        assert_eq!(err.status, Status::Format, "{name}");
    }
}

/// Two versions of page 6 live in the same container. Only the xref slot
/// tells the reader which page width to use.
fn indexed_pages(slot: u16, extends: u32) -> Vec<u8> {
    use std::io::Write;
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for body in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Count 1 /Kids [6 0 R] >>",
        "<< /Length 0 >>\nstream\n\nendstream",
    ] {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj\n{body}\nendobj", offsets.len()).unwrap();
    }
    let page = |w| format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} 64] >>\n");
    let first = page(60);
    let header = format!("6 0 6 {} ", first.len());
    let contents = format!("{header}{first}{}", page(68));
    offsets.push(pdf.len());
    writeln!(pdf,
        "4 0 obj\n<< /Type /ObjStm /N 2 /First {} /Extends {extends} 0 R /Length {} >>\nstream\n{contents}endstream\nendobj",
        header.len(), contents.len()).unwrap();
    let xref = pdf.len();
    offsets.push(xref);
    writeln!(
        pdf,
        "5 0 obj\n<< /Type /XRef /Root 1 0 R /Size 7 /W [1 4 2] /Length 49 >>\nstream"
    )
    .unwrap();
    pdf.extend_from_slice(&[0, 0, 0, 0, 0, 255, 255]);
    for offset in offsets {
        pdf.push(1);
        pdf.extend_from_slice(&u32::try_from(offset).unwrap().to_be_bytes());
        pdf.extend_from_slice(&[0, 0]);
    }
    pdf.extend_from_slice(&[2, 0, 0, 0, 4]);
    pdf.extend_from_slice(&slot.to_be_bytes());
    writeln!(pdf, "\nendstream\nendobj\nstartxref\n{xref}\n%%EOF").unwrap();
    pdf
}

#[test]
fn only_readers_with_a_valid_slot_can_open_duplicate_members() {
    use exreader_core::source::MemorySource;
    use exreader_pdf::{PdfSourceDocument, PdfSourceOptions};
    use std::sync::Arc;
    let opts = PdfOpenOptions::default();
    for (slot, width) in [(0, 60.), (1, 68.)] {
        let data = indexed_pages(slot, 3);
        let doc = PdfDocument::open_reader_memory(&data, &opts, None).unwrap();
        assert_eq!(doc.page_at(0).unwrap().geometry.bounds[2], width);
        assert!(PdfDocument::open_memory(&data, &opts, None).is_err());
        let ranged = PdfSourceDocument::open_reader(
            Arc::new(MemorySource::from_vec(data)),
            "",
            &opts,
            PdfSourceOptions::default(),
            None,
        )
        .unwrap();
        assert_eq!(ranged.page_at(0).unwrap().geometry.bounds[2], width);
    }
    for (slot, extends) in [(2, 3), (0, 2)] {
        let raw = indexed_pages(slot, extends);
        let err = PdfDocument::open_reader_memory(&raw, &opts, None).unwrap_err();
        assert_eq!(err.status, Status::Format);
    }
}

#[test]
fn damaged_index_can_recover_without_making_the_source_editable() {
    for name in [
        "pdf-bad-xref-width.pdf",
        "pdf-bad-xref-offset.pdf",
        "pdf-bad-object-stream-self.pdf",
        "pdf-bad-prev-offset.pdf",
    ] {
        let data = fixture(name);
        let options = PdfOpenOptions::default();
        let doc = PdfDocument::open_reader_memory(&data, &options, None).unwrap();
        assert!(doc.page_count() > 0);
        doc.render(0, 1., &RenderOptions::default(), None).unwrap();
        assert!(PdfDocument::open_memory(&data, &options, None).is_err());
        assert!(metadata_write(&data, &[], None).is_err());
    }
}

#[test]
fn recovery_retains_password_requirements() {
    let data = fixture("pdf-crypto/r4-objects.pdf");
    let idx = data.windows(9).rposition(|w| w == b"startxref").unwrap();
    let torn = &data[..idx];
    for password in [None, Some("wrong")] {
        let options = PdfOpenOptions {
            password: password.map(str::to_owned),
            ..Default::default()
        };
        assert_eq!(
            PdfDocument::open_reader_memory(torn, &options, None)
                .unwrap_err()
                .status,
            Status::Password
        );
    }
    let options = PdfOpenOptions {
        password: Some("reader".to_owned()),
        ..Default::default()
    };
    let doc = PdfDocument::open_reader_memory(torn, &options, None).unwrap();
    assert!(doc.security_info().encrypted);
    assert_eq!(doc.security_info().revision, 4);
}
