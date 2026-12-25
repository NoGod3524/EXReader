// SPDX-License-Identifier: MIT
//! Native read compatibility for physically empty Flate Form XObjects.
use exreader_core::error::Status;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::io::Write as _;

fn sample(properties: &str, declared: usize, stream: &[u8]) -> Vec<u8> {
    let paint = "1 0 0 rg 1 1 3 3 re f /F Do 0 0 1 rg 5 5 2 2 re f";
    let mut pdf = b"%PDF-1.5\n".to_vec();
    let mut offsets = Vec::new();
    for (id,value) in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 8 8] /Resources << /XObject << /F 5 0 R >> >> /Contents 4 0 R >>",
        &format!("<< /Length {} >>\nstream\n{paint}\nendstream",paint.len()),
    ].iter().enumerate(){
        offsets.push(pdf.len());
        writeln!(pdf,"{} 0 obj\n{value}\nendobj",id+1).unwrap();
    }
    offsets.push(pdf.len());
    writeln!(
        pdf,
        "5 0 obj\n<< /Type /XObject /Subtype /Form /Length {declared} {properties} >>\nstream"
    )
    .unwrap();
    pdf.extend_from_slice(stream);
    writeln!(pdf, "\nendstream\nendobj").unwrap();
    let xref = pdf.len();
    writeln!(pdf, "xref\n0 6\n0000000000 65535 f ").unwrap();
    for pos in offsets {
        writeln!(pdf, "{pos:010} 00000 n ").unwrap();
    }
    writeln!(
        pdf,
        "trailer\n<< /Root 1 0 R /Size 6 >>\nstartxref\n{xref}\n%%EOF"
    )
    .unwrap();
    pdf
}

#[test]
fn empty_filtered_form_retains_the_parent_paint_and_native_scope() {
    for props in [
        "/BBox [2 2 2 2] /Filter /FlateDecode /Group << /S /Transparency /I true >>",
        "/BBox [1 1 3 3] /Filter /FlateDecode /DecodeParms null",
        "/BBox [1 1 3 3] /Filter [/FlateDecode] /DecodeParms [null]",
    ] {
        let data = sample(props, 0, &[]);
        let options = PdfOpenOptions::default().host_fonts_only();
        let doc = PdfDocument::open_reader_memory(&data, &options, None).unwrap();
        let bitmap = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
        assert_eq!(bitmap.pixel_rgba(2, 5), Some([255, 0, 0, 255]));
        assert_eq!(bitmap.pixel_rgba(6, 2), Some([0, 0, 255, 255]));
        let strict = PdfDocument::open_memory(&data, &options, None).unwrap();
        assert_eq!(
            strict
                .render(0, 1., &RenderOptions::default(), None)
                .unwrap_err()
                .status,
            Status::Format
        );
    }
}

#[test]
fn invalid_or_nonempty_data_cannot_use_the_empty_form_exception() {
    for (filters, declared, bytes) in [
        ("/Filter /FlateDecode", 1, b"x".as_slice()),
        ("/Filter /FlateDecode", 0, b"x"),
        ("/Filter /FlateDecode /DecodeParms << >>", 0, b""),
        ("/Filter /FlateDecode /FormType 2", 0, b""),
        ("/Filter /FlateDecode /Resources 12", 0, b""),
        ("/Filter /FlateDecode /Group << /S /Invalid >>", 0, b""),
        ("/Filter [/FlateDecode /FlateDecode]", 0, b""),
        ("/Filter /Fl", 0, b""),
    ] {
        let data = sample(&format!("/BBox [2 2 2 2] {filters}"), declared, bytes);
        let doc = PdfDocument::open_reader_memory(&data, &PdfOpenOptions::default(), None).unwrap();
        assert_eq!(
            doc.render(0, 1., &RenderOptions::default(), None)
                .unwrap_err()
                .status,
            Status::Format,
            "{filters}, declared {declared}, {bytes:?}"
        );
    }
}
