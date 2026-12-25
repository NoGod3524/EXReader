// SPDX-License-Identifier: MIT
//! Independent limits of the Python bookmark visitor.
use exreader_core::error::Status;
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::fmt::Write;

fn document(catalog: &str, objects: impl IntoIterator<Item = String>) -> PdfDocument {
    let mut pdf = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    let header = [
        format!("<< /Type /Catalog /Pages 2 0 R /Outlines << /First 4 0 R >> {catalog} >>"),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>".to_owned(),
    ];
    for body in header.into_iter().chain(objects) {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj\n{body}\nendobj", offsets.len()).unwrap();
    }
    let start = pdf.len();
    let n = offsets.len() + 1;
    writeln!(pdf, "xref\n0 {n}\n0000000000 65535 f ").unwrap();
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    writeln!(
        pdf,
        "trailer\n<< /Size {n} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF"
    )
    .unwrap();
    PdfDocument::open_memory(
        pdf.as_bytes(),
        &PdfOpenOptions::default().host_fonts_only(),
        None,
    )
    .expect("fixture")
}

#[test]
fn cycle_is_a_format_error_unless_caller_stops_first() {
    let doc = document("", ["<< /Title (entry) /Next 4 0 R >>".to_owned()]);
    for (keep_going, status) in [(true, Status::Format), (false, Status::Cancelled)] {
        let mut calls = 0;
        let err = doc
            .visit_bookmarks(|_, _, _| {
                calls += 1;
                keep_going
            })
            .expect_err("invalid cycle");
        assert_eq!(err.status, status);
        assert_eq!(calls, 1);
    }
}

#[test]
fn depth_and_item_limits_apply_during_traversal() {
    for (link, count) in [("First", 64), ("Next", 10_000)] {
        let doc = document(
            "",
            (0..=count).map(|i| {
                if i == count {
                    return "<< /Title (last) >>".to_owned();
                }
                format!("<< /Title (n) /{link} {} 0 R >>", i + 5)
            }),
        );
        let mut calls = 0;
        let err = doc
            .visit_bookmarks(|_, _, _| {
                calls += 1;
                true
            })
            .expect_err("limit");
        assert_eq!(err.status, Status::Limit);
        assert_eq!(calls, count);
    }
}

#[test]
fn titleless_parent_and_distinct_destination_namespaces() {
    let doc = document(
        "/Dests << /place << /D [3 0 R /Fit] >> >>",
        [
            "<< /First 5 0 R /Next 6 0 R >>".to_owned(),
            "<< /Title <FEFFD83DDE00> /Dest /place >>".to_owned(),
            "<< /Title (unknown) /Dest (place) >>".to_owned(),
        ],
    );
    let mut items = Vec::new();
    doc.visit_bookmarks(|t, l, p| {
        items.push((t.to_owned(), l, p));
        true
    })
    .expect("visit");
    assert_eq!(
        items,
        [
            ("😀".to_owned(), 2, Some(0)),
            ("unknown".to_owned(), 1, None)
        ]
    );
}

#[test]
fn bad_titles_and_name_tree_cycles_are_bounded() {
    for (catalog, node, status) in [
        ("", "<< /Title /bad >>", Status::Format),
        ("", "<< /Title <FEFFD800> >>", Status::Format),
        (
            "/Names << /Dests 5 0 R >>",
            "<< /Title (x) /Dest (unknown) >>",
            Status::Limit,
        ),
    ] {
        let doc = document(catalog, [node.to_owned(), "<< /Kids [5 0 R] >>".to_owned()]);
        let err = doc
            .visit_bookmarks(|_, _, _| panic!("invalid entry reached sink"))
            .expect_err("invalid");
        assert_eq!(err.status, status);
    }
}

#[test]
fn sparse_bookmarks_use_original_page_ids_without_reading_gap() {
    use exreader_core::{
        error::{Error, Result},
        source::ByteSource,
    };
    use exreader_pdf::{PdfSourceDocument, PdfSourceOptions};
    const SIZE: usize = i32::MAX as usize;
    const LAST: usize = SIZE / 4096 * 4096;
    struct Sparse {
        head: Vec<u8>,
        tail: Vec<u8>,
    }
    impl ByteSource for Sparse {
        fn size(&self) -> u64 {
            SIZE as u64
        }
        fn read_at(&self, pos: u64, buf: &mut [u8]) -> Result<usize> {
            let data = match pos as usize {
                0 => &self.head,
                LAST => &self.tail,
                _ => return Err(Error::io("unexpected read in sparse gap")),
            };
            buf.copy_from_slice(data);
            Ok(data.len())
        }
    }
    let sample = include_bytes!("../../../../bindings/python/tests/bookmarks.pdf");
    let xref = sample.windows(5).position(|w| w == b"xref\n").unwrap();
    let mut head = sample[..xref].to_vec();
    head.resize(4096, b' ');
    let trailer = std::str::from_utf8(&sample[xref..])
        .unwrap()
        .split("startxref")
        .next()
        .unwrap();
    let mut tail = vec![b' '; SIZE - LAST - 512];
    let offset = LAST + tail.len();
    tail.extend_from_slice(format!("{trailer}startxref\n{offset}\n%%EOF\n").as_bytes());
    assert!(tail.len() <= SIZE - LAST);
    tail.resize(SIZE - LAST, b' ');
    let source = Sparse { head, tail };
    let doc = PdfSourceDocument::borrowed(
        &source,
        "",
        &PdfOpenOptions::default().host_fonts_only(),
        PdfSourceOptions {
            chunk_size: 4096,
            cache_budget: 8192,
        },
        None,
    )
    .expect("sparse document");
    let mut pages = Vec::new();
    doc.visit_bookmarks(|_, _, page| {
        pages.push(page);
        true
    })
    .expect("sparse outline");
    assert_eq!(pages, [Some(0), Some(1), Some(1), None]);
}

#[test]
fn titles_charge_decoded_bytes_even_when_the_string_is_shared() {
    let mut objects = Vec::new();
    for id in 4..=132 {
        let next = if id == 132 {
            String::new()
        } else {
            format!("/Next {} 0 R", id + 1)
        };
        objects.push(format!("<< /Title 133 0 R {next} >>"));
    }
    objects.push(format!("({})", "x".repeat(65536)));
    let doc = document("", objects);
    let mut calls = 0;
    let err = doc
        .visit_bookmarks(|title, _, _| {
            assert_eq!(title.len(), 65536);
            calls += 1;
            true
        })
        .expect_err("title limit");
    assert_eq!(calls, 128);
    assert_eq!(err.status, Status::Limit);
}
