// SPDX-License-Identifier: MIT
//! Read-only recovery must rebuild the page tree from complete objects, not
//! from the first convenient %%EOF in a linearized, incrementally saved PDF.

use std::io::Write as _;

use exreader_core::error::Status;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions, annotation_remove};

fn sample(pointer: u8, separator: &[u8], updated: bool) -> Vec<u8> {
    let mut bytes = b"%PDF-1.6\n".to_vec();
    if updated {
        bytes.extend_from_slice(b"5 0 obj\n<< /Linearized 1 /L 0 /N 1 /O 3 /T 0 >>\nendobj\n");
    }
    bytes.extend_from_slice(
        b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
          2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] >>\nendobj\n\
          3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 8 8] /Resources <<>> /Contents 4 0 R >>\nendobj\n",
    );
    if updated {
        writeln!(
            bytes,
            "trailer << /Size 6 /Root 1 0 R >>\nstartxref\n{pointer}\n%%EOF"
        )
        .unwrap();
    }
    let content = b"0 g 0 0 8 8 re f\0";
    writeln!(bytes, "4 0 obj\n<< /Length {} >>\nstream", content.len()).unwrap();
    bytes.extend_from_slice(content);
    bytes.extend_from_slice(b"\nendstream\n");
    bytes.extend_from_slice(separator);
    bytes.extend_from_slice(b"endobj\n");
    if !updated {
        writeln!(
            bytes,
            "trailer << /Size 5 /Root 1 0 R >>\nstartxref\n{pointer}\n%%EOF"
        )
        .unwrap();
        return bytes;
    }
    bytes.extend_from_slice(
        b"2 0 obj\n<< /Type /Pages /Count 2 /Kids [3 0 R 6 0 R] >>\nendobj\n\
          6 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] /Resources <<>> >>\nendobj\n",
    );
    // The stream has a redundant unindexed row. A strict editor must reject it.
    let offset = u16::try_from(bytes.len()).unwrap();
    bytes.extend_from_slice(
        b"7 0 obj\n<< /Type /XRef /Root 1 0 R /Size 9 /Index [7 1] /W [1 2 1] /Length 8 >>\nstream\n",
    );
    for _ in 0..2 {
        bytes.push(1);
        bytes.extend_from_slice(&offset.to_be_bytes());
        bytes.push(0);
    }
    writeln!(bytes, "\nendstream\nendobj\nstartxref\n{offset}\n%%EOF").unwrap();
    bytes
}

#[test]
fn recovered_linearized_file_includes_later_pages_but_is_not_editable() {
    let bytes = sample(0, b"\0", true);
    let options = PdfOpenOptions::default();
    let doc = PdfDocument::open_reader_memory(&bytes, &options, None).unwrap();
    assert_eq!(doc.page_count(), 2);
    let render = RenderOptions::default();
    let first = doc.render(0, 1., &render, None).unwrap();
    assert_eq!(first.pixel_rgba(4, 4), Some([0, 0, 0, 255]));
    let second = doc.render(1, 1., &render, None).unwrap();
    assert_eq!((second.width, second.height), (9, 9));
    assert_eq!(
        annotation_remove(&bytes, 0, "missing", None)
            .unwrap_err()
            .status,
        Status::Format
    );
}

#[test]
fn zero_is_a_recoverable_placeholder_even_without_linearization() {
    let options = PdfOpenOptions::default();
    for separator in [b"".as_slice(), b"\0", b"\0\r\n\0"] {
        let bytes = sample(0, separator, false);
        let doc = PdfDocument::open_reader_memory(&bytes, &options, None).unwrap();
        assert_eq!(doc.page_count(), 1);
    }
}

#[test]
fn signature_offsets_and_invalid_object_boundaries_stay_invalid() {
    let options = PdfOpenOptions::default();
    let reject = |bytes: &[u8]| {
        let error = PdfDocument::open_reader_memory(bytes, &options, None).unwrap_err();
        assert_eq!(error.status, Status::Format);
    };
    for pointer in 1..=7 {
        reject(&sample(pointer, b"", false));
        reject(&sample(pointer, b"", true));
    }
    reject(&sample(0, b"\x01", false));
    let mut update = sample(0, b"", true);
    let last = update.windows(9).rposition(|w| w == b"startxref").unwrap();
    update.truncate(last);
    update.extend_from_slice(b"startxref\n1\n%%EOF\n");
    reject(&update);
}
