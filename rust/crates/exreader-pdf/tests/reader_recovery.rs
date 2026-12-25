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
