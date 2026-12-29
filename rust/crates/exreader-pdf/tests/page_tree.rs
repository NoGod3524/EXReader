// SPDX-License-Identifier: MIT
//! Streaming page-tree selection must use child spans, never Kids array positions.

use exreader_core::error::{Control, Error, Result, Status};
use exreader_core::fixed::FixedDocument;
use exreader_core::source::ByteSource;
use exreader_pdf::{PdfOpenOptions, PdfSourceDocument, PdfSourceOptions};
use std::fmt::Write as _;
use std::io::Write;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct Source {
    data: Vec<u8>,
    content: Range<usize>,
    bytes: AtomicUsize,
    fail: AtomicBool,
}

impl ByteSource for Source {
    fn size(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let at = offset as usize;
        assert!(buf.len() <= 512);
        assert!(
            at + buf.len() <= self.content.start + 512 || at + 512 >= self.content.end,
            "page selection fetched the shared content stream at {at}"
        );
        if self.fail.load(Ordering::Relaxed) {
            return Err(Error::io("page dictionary unavailable"));
        }
        self.bytes.fetch_add(buf.len(), Ordering::Relaxed);
        buf.copy_from_slice(&self.data[at..at + buf.len()]);
        Ok(buf.len())
    }
}

impl Source {
    fn open(&self) -> PdfSourceDocument<'_> {
        PdfSourceDocument::borrowed(
            self,
            "",
            &PdfOpenOptions::default(),
            PdfSourceOptions {
                chunk_size: 512,
                cache_budget: 8192,
            },
            None,
        )
        .unwrap()
    }
}

// Objects 1 and 2 are the catalog and root. Object 3 is deliberately large
// and immediately follows the root, even when its Kids array spans many chunks.
fn tree(count: usize, kids: &str, objects: Vec<String>) -> Source {
    let mut data = b"%PDF-1.7\n".to_vec();
    let mut offsets = vec![data.len()];
    writeln!(data, "1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj").unwrap();
    offsets.push(data.len());
    writeln!(
        data,
        "2 0 obj <</Type/Pages/Count {count}/Kids [{kids}]/MediaBox [0 0 56 48]>> endobj"
    )
    .unwrap();
    offsets.push(data.len());
    writeln!(data, "3 0 obj <</Length 2097152>>\nstream").unwrap();
    let content = data.len()..data.len() + 2 * 1024 * 1024;
    data.resize(content.end, b' ');
    writeln!(data, "\nendstream\nendobj").unwrap();
    for (i, object) in objects.into_iter().enumerate() {
        offsets.push(data.len());
        writeln!(data, "{} 0 obj {object} endobj", i + 4).unwrap();
    }
    let start = data.len();
    let size = offsets.len() + 1;
    writeln!(data, "xref\n0 {size}\n0000000000 65535 f ").unwrap();
    for offset in offsets {
        writeln!(data, "{offset:010} 00000 n ").unwrap();
    }
    writeln!(
        data,
        "trailer <</Size {size}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF"
    )
    .unwrap();
    Source {
        data,
        content,
        bytes: AtomicUsize::new(0),
        fail: AtomicBool::new(false),
    }
}

#[test]
fn empty_and_multi_page_branches_can_balance_the_child_count() {
    for kids in [
        "4 0 R 6 0 R 5 0 R",
        "6 0 R 5 0 R 4 0 R",
        "6 0 R 4 0 R 5 0 R",
    ] {
        let src = tree(
            3,
            kids,
            vec![
                "<</Type/Pages/Parent 2 0 R/Count 0/Kids []>>".into(),
                "<</Type/Pages/Parent 2 0 R/Count 2/Kids 9 0 R/Rotate 90/MediaBox [0 0 64 48]>>"
                    .into(),
                "<</Type/Page/Parent 2 0 R>>".into(),
                "<</Type/Page/Parent 5 0 R>>".into(),
                "<</Type/Page/Parent 5 0 R/MediaBox [0 0 72 48]/Rotate 180>>".into(),
                "[7 0 R 8 0 R]".into(),
            ],
        );
        let doc = src.open();
        for (page, width, rotation) in [(2, 72., 180), (0, 56., 0), (1, 64., 90)] {
            let g = doc.page_at(page).unwrap().geometry;
            assert_eq!(g.bounds, [0., 0., width, 48.]);
            assert_eq!(g.rotation, rotation);
        }
        assert!(!doc.is_materialized());
    }
}

#[test]
fn invalid_later_children_do_not_hide_valid_pages() {
    for kid in ["4 0 R", "2 0 R", "5 0 R", "6 0 R", "null"] {
        let src = tree(
            2,
            &format!("4 0 R {kid}"),
            vec![
                "<</Type/Page/Parent 2 0 R>>".into(),
                "<</Type/Pages/Parent 2 0 R/Count 2/Kids []>>".into(),
                "<</Type/Page/Parent 5 0 R>>".into(),
            ],
        );
        let doc = src.open();
        for _ in 0..2 {
            assert_eq!(doc.page_at(1).unwrap_err().status, Status::Format);
            assert_eq!(doc.page_at(0).unwrap().geometry.bounds[2], 56.);
        }
    }
}

fn flat(n: usize) -> Source {
    let mut ids = String::new();
    for id in 4..4 + n {
        write!(ids, "{id} 0 R ").unwrap();
    }
    tree(
        n,
        &ids,
        (0..n)
            .map(|i| {
                format!(
                    "<</Type/Page/Parent 2 0 R/MediaBox [0 0 {} 48]/Contents 3 0 R>>",
                    100 + i
                )
            })
            .collect(),
    )
}

#[test]
fn directory_walk_resumes_without_refetching_a_long_kids_array() {
    let n = 2048;
    let src = flat(n);
    let doc = src.open();
    assert_eq!(doc.page_count(), n);
    assert_eq!(doc.page_at(0).unwrap().geometry.bounds[2], 100.);
    let after_first = src.bytes.load(Ordering::Relaxed);
    assert_eq!(doc.page_at(1).unwrap().geometry.bounds[2], 101.);
    assert!(src.bytes.load(Ordering::Relaxed) <= after_first + 1024);
    let polls = AtomicUsize::new(0);
    let cancel = || polls.fetch_add(1, Ordering::Relaxed) >= 100;
    let control = Control::with_cancel(&cancel);
    assert_eq!(
        doc.page_at_with_control(n - 1, Some(&control))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    src.fail.store(true, Ordering::Relaxed);
    assert_eq!(doc.page_at(n - 1).unwrap_err().status, Status::Io);
    src.fail.store(false, Ordering::Relaxed);
    for page in 0..n {
        assert_eq!(
            doc.page_at(page).unwrap().geometry.bounds[2],
            (page + 100) as f64
        );
    }
    assert!(src.bytes.load(Ordering::Relaxed) < src.data.len() / 2);
    assert!(!doc.is_materialized());
}
