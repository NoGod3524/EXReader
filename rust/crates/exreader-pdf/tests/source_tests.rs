// SPDX-License-Identifier: MIT
//! Range, cancellation, transport and fixture parity tests.
use exreader_core::error::{Control, Error, Result, Status};
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_core::source::ByteSource;
use exreader_pdf::{
    PdfDocument, PdfOpenOptions, PdfSourceDocument, PdfSourceOptions, inspect_linearized,
};
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

const FIRST_STREAM: usize = 2048;
const END: usize = 3072;
const LATE: usize = 2 * 1024 * 1024;
struct Source {
    data: Vec<u8>,
    reads: Mutex<Vec<(usize, usize)>>,
    fail: AtomicBool,
}
impl Source {
    fn new(data: Vec<u8>) -> Self {
        Self {
            data,
            reads: Mutex::default(),
            fail: AtomicBool::new(false),
        }
    }
    fn render_reads(&self) -> usize {
        self.reads
            .lock()
            .unwrap()
            .iter()
            .filter(|&&(off, _)| off == FIRST_STREAM)
            .count()
    }
}
impl ByteSource for Source {
    fn size(&self) -> u64 {
        self.data.len() as u64
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let offset = offset as usize;
        if self.fail.load(Ordering::Relaxed) && offset == FIRST_STREAM {
            return Err(Error::io("simulated I/O error"));
        }
        let n = buf.len().min(53);
        self.reads.lock().unwrap().push((offset, buf.len()));
        buf[..n].copy_from_slice(&self.data[offset..offset + n]);
        Ok(n)
    }
}
fn stream(buf: &mut Vec<u8>, id: u32, ops: &str) {
    writeln!(
        buf,
        "{id} 0 obj\n<< /Length {} >>\nstream\n{ops}\nendstream\nendobj",
        ops.len()
    )
    .unwrap();
}
fn fixture(linear: bool, stale: bool) -> Vec<u8> {
    let mut b = b"%PDF-1.7\n".to_vec();
    let mut at = [0usize; 9];
    at[5] = b.len();
    if linear {
        writeln!(b,"5 0 obj << /Linearized 1 /O 7 /N 2 /P 1 /E {END} /H [0 0] /L LLLLLLLLLL /T TTTTTTTTTT >> endobj").unwrap();
        b.push(b'%');
        b.resize(540, b'x');
        b.push(b'\n');
    } else {
        writeln!(b, "5 0 obj << /Note (/Linearized 1) >> endobj").unwrap();
    }
    let early = b.len();
    if linear {
        writeln!(b, "xref\n5 4").unwrap();
        for id in 5..9 {
            writeln!(b, "OOOOOOOOO{id} 00000 n ").unwrap();
        }
        writeln!(
            b,
            "trailer << /Size 9 /Root 6 0 R /Prev TTTTTTTTTT >>\nstartxref\n0\n%%EOF"
        )
        .unwrap();
    }
    at[6] = b.len();
    writeln!(b, "6 0 obj << /Type /Catalog /Pages 1 0 R >> endobj").unwrap();
    at[7] = b.len();
    writeln!(b,"7 0 obj << /Type /Page /Parent 1 0 R /MediaBox [0 0 70 32] /Resources <<>> /Contents 8 0 R >> endobj").unwrap();
    b.resize(FIRST_STREAM, b' ');
    at[8] = b.len();
    stream(&mut b, 8, "1 0 0 rg 0 0 20 20 re f");
    b.resize(END, b' ');
    at[4] = b.len();
    writeln!(b, "4 0 obj << /Length 1048576 >>\nstream").unwrap();
    b.resize(b.len() + 1_048_576, b' ');
    writeln!(b, "\nendstream\nendobj").unwrap();
    b.resize(LATE, b' ');
    at[1] = b.len();
    writeln!(
        b,
        "1 0 obj << /Type /Pages /Count 2 /Kids [2 0 R 7 0 R] /MediaBox [0 0 60 32] >> endobj"
    )
    .unwrap();
    at[2] = b.len();
    writeln!(
        b,
        "2 0 obj << /Type /Page /Parent 1 0 R /Contents 3 0 R >> endobj"
    )
    .unwrap();
    at[3] = b.len();
    stream(&mut b, 3, "0 0 1 rg 0 0 30 30 re f");
    let xref = b.len();
    let size = if linear { 5 } else { 9 };
    writeln!(b, "xref\n0 {size}\n0000000000 65535 f ").unwrap();
    for offset in &at[1..size] {
        writeln!(b, "{offset:010} 00000 n ").unwrap();
    }
    writeln!(
        b,
        "trailer << /Size {size} /Root 6 0 R >>\nstartxref\n{}\n%%EOF",
        if linear { early } else { xref }
    )
    .unwrap();
    if linear {
        let len = b.len() + usize::from(stale);
        let mut head = String::from_utf8(b[..1024].to_vec())
            .unwrap()
            .replace("LLLLLLLLLL", &format!("{len:010}"))
            .replace("TTTTTTTTTT", &format!("{xref:010}"));
        for (id, offset) in at.iter().enumerate().skip(5) {
            head = head.replace(&format!("OOOOOOOOO{id}"), &format!("{offset:010}"));
        }
        b[..1024].copy_from_slice(head.as_bytes());
    }
    b
}
#[test]
fn sparse_pixels_ranges_eviction_and_stale_hints() {
    for (linear, stale) in [(false, false), (true, false), (true, true)] {
        for budget in [512, 16384] {
            let source = Source::new(fixture(linear, stale));
            assert_eq!(
                inspect_linearized(&source.data[..512]).unwrap().linearized,
                linear
            );
            let full =
                PdfDocument::open_memory(&source.data, &PdfOpenOptions::default(), None).unwrap();
            let doc = PdfSourceDocument::borrowed(
                &source,
                "test",
                &PdfOpenOptions::default(),
                PdfSourceOptions {
                    chunk_size: 512,
                    cache_budget: budget,
                },
                None,
            )
            .unwrap();
            assert_eq!(doc.page_count(), 2);
            assert_eq!(doc.page_at(1).unwrap().geometry.bounds, [0., 0., 70., 32.]);
            assert_eq!(source.render_reads(), 0);
            let render = |p| doc.render(p, 1., &RenderOptions::default(), None).unwrap();
            let first = render(1);
            assert_eq!(first.pixel_rgba(4, 20), Some([255, 0, 0, 255]));
            assert_eq!(
                first,
                full.render(1, 1., &RenderOptions::default(), None).unwrap()
            );
            assert_eq!(source.render_reads(), 1);
            let calls = source.reads.lock().unwrap().len();
            assert_eq!(render(1), first);
            assert_eq!(source.reads.lock().unwrap().len(), calls);
            assert_eq!(
                source
                    .reads
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|&(pos, n)| pos + n <= END),
                linear && !stale
            );
            assert_eq!(render(0).pixel_rgba(4, 20), Some([0, 0, 255, 255]));
            assert_eq!(doc.pages().unwrap()[0].geometry.bounds, [0., 0., 60., 32.]);
            assert_eq!(render(1), first);
            assert_eq!(source.render_reads(), if budget == 512 { 2 } else { 1 });
            assert!(!doc.is_materialized());
            let log = source.reads.lock().unwrap();
            assert!(
                log.iter()
                    .all(|&(pos, n)| n <= 512 && !(END + 512..LATE - 2048).contains(&pos))
            );
            assert!(log.iter().map(|&(_, n)| n.min(53)).sum::<usize>() < source.data.len() / 100);
        }
    }
}

#[test]
fn failed_and_cancelled_reads_can_retry() {
    let src = Source::new(fixture(false, false));
    let doc = PdfSourceDocument::borrowed(
        &src,
        "",
        &PdfOpenOptions::default(),
        PdfSourceOptions {
            chunk_size: 512,
            cache_budget: 1024,
        },
        None,
    )
    .unwrap();
    let cancel = Control::with_cancel(&|| true);
    let calls = src.reads.lock().unwrap().len();
    assert_eq!(
        doc.page_at_with_control(1, Some(&cancel))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
    assert_eq!(src.reads.lock().unwrap().len(), calls);
    src.fail.store(true, Ordering::Relaxed);
    assert_eq!(
        doc.render(1, 1., &RenderOptions::default(), None)
            .unwrap_err()
            .status,
        Status::Io
    );
    src.fail.store(false, Ordering::Relaxed);
    assert_eq!(
        doc.render(1, 1., &RenderOptions::default(), None)
            .unwrap()
            .pixel_rgba(5, 20),
        Some([255, 0, 0, 255])
    );
}

#[test]
fn escaped_linearization_names_and_invalid_ranges() {
    let good = "%PDF-1.6\n% comment\n42 0 obj << /#4Cinearized 1 /H [321 50 920 9] /O 4 /E 570 /P 1 /N 2 /L 1000 /T 990 >>";
    let info = inspect_linearized(good.as_bytes()).unwrap();
    assert!(info.linearized);
    assert_eq!(
        (info.first_page_index, info.hint_offset, info.main_xref),
        (1, 321, 990)
    );
    for (a, b) in [
        ("990", "1000"),
        ("920 9", "920 81"),
        ("920 9", "920"),
        ("/N 2", "/N 1"),
        ("/E 570", "/E -1"),
        ("/O 4", "/O 4294967296"),
    ] {
        assert_eq!(
            inspect_linearized(good.replace(a, b).as_bytes())
                .unwrap_err()
                .status,
            Status::Format
        );
    }
}

fn read(name: &str) -> Vec<u8> {
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures")
            .join(name),
    )
    .unwrap()
}
#[test]
fn reader_source_keeps_native_glyph_metrics_after_materialization() {
    use exreader_core::fixed::TileRect;
    use std::sync::Arc;

    let src = Arc::new(Source::new(read("pdf-ppt/deck.pdf")));
    let opts = PdfOpenOptions::default();
    let full = PdfDocument::open_reader_memory(&src.data, &opts, None).unwrap();
    let sparse = PdfSourceDocument::open_reader(
        src,
        "deck.pdf",
        &opts,
        PdfSourceOptions {
            chunk_size: 769,
            cache_budget: 1538,
        },
        None,
    )
    .unwrap();
    let tile = TileRect {
        x: 400,
        y: 64,
        width: 256,
        height: 128,
    };
    let options = RenderOptions::default();
    let expected = full.render_tile(0, 2., tile, &options, None).unwrap();
    let expected_text = full.load_text(0, None).unwrap();
    for complete in [false, true] {
        if complete {
            sparse.materialize(None).unwrap();
        }
        let actual = sparse.render_tile(0, 2., tile, &options, None).unwrap();
        assert!(
            actual == expected,
            "reader tile differed, complete={complete}"
        );
        assert_eq!(
            sparse.load_text(0, None).unwrap().as_bytes(),
            expected_text.as_bytes()
        );
        assert_eq!(sparse.is_materialized(), complete);
    }
}

#[test]
fn source_real_files() {
    for name in [
        "pdf-reader-links.pdf",
        "pdf-object-stream.pdf",
        "pdf-xref-stream.pdf",
        "pdf-ppt/deck.pdf",
        "pdf-crypto/r4-objects.pdf",
    ] {
        let src = Source::new(read(name));
        let mut opts = PdfOpenOptions::default();
        if name.contains("crypto") {
            assert_eq!(
                PdfDocument::open_source(&src, "", &opts, None)
                    .unwrap_err()
                    .status,
                Status::Password
            );
            opts.password = Some("reader".into());
        }
        let doc = PdfSourceDocument::borrowed(
            &src,
            "",
            &opts,
            PdfSourceOptions {
                chunk_size: 127,
                cache_budget: 508,
            },
            None,
        )
        .unwrap_or_else(|e| panic!("{name} {e:?}"));
        let full = PdfDocument::open_memory(&src.data, &opts, None).unwrap();
        assert_eq!(doc.page_count(), full.page_count());
        assert_eq!(
            doc.render(0, 1., &RenderOptions::default(), None).unwrap(),
            full.render(0, 1., &RenderOptions::default(), None).unwrap(),
            "{name}"
        );
        assert_eq!(
            doc.load_text(0, None).unwrap().as_bytes(),
            full.load_text(0, None).unwrap().as_bytes()
        );
        if name.contains("crypto") {
            assert_eq!(doc.load_text(0, None).unwrap().as_bytes(), b"Secret text");
        } else {
            assert_eq!(
                doc.load_metadata(None).unwrap(),
                full.load_metadata(None).unwrap(),
                "{name}"
            );
            assert_eq!(
                doc.load_annotations(0, None).unwrap(),
                full.load_annotations(0, None).unwrap(),
                "{name}"
            );
            assert_eq!(
                doc.navigation(None).unwrap(),
                full.navigation(None).unwrap(),
                "{name}"
            );
            assert_eq!(doc.ocgs(None).unwrap(), full.ocgs(None).unwrap(), "{name}");
            assert!(!doc.is_materialized(), "{name}");
        }
    }
}

#[test]
fn sparse_two_gigabyte_transport_never_allocates_the_gap() {
    struct Sparse {
        head: Vec<u8>,
        tail: Vec<u8>,
        calls: Mutex<Vec<(u64, usize)>>,
    }
    const TOTAL: usize = i32::MAX as usize;
    const LAST: usize = TOTAL / 4096 * 4096;
    impl ByteSource for Sparse {
        fn size(&self) -> u64 {
            TOTAL as u64
        }
        fn read_at(&self, pos: u64, buf: &mut [u8]) -> Result<usize> {
            self.calls.lock().unwrap().push((pos, buf.len()));
            let data = match pos as usize {
                0 => &self.head,
                LAST => &self.tail,
                _ => return Err(Error::io("Unexpected read inside sparse gap")),
            };
            buf.copy_from_slice(data);
            Ok(buf.len())
        }
    }
    let mut head = b"%PDF-1.7\n".to_vec();
    let mut tail = b"xref\n0 4\n0000000000 65535 f \n".to_vec();
    for (index, body) in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 8 8] >>",
    ]
    .iter()
    .enumerate()
    {
        writeln!(tail, "{:010} 00000 n ", head.len()).unwrap();
        writeln!(head, "{} 0 obj {body} endobj", index + 1).unwrap();
    }
    head.resize(4096, b' ');
    writeln!(
        tail,
        "trailer << /Size 4 /Root 1 0 R >>\nstartxref\n{LAST}\n%%EOF"
    )
    .unwrap();
    let mut last = vec![b' '; TOTAL - LAST];
    let start = last.len() - tail.len();
    // The xref is offset within the final chunk.
    let tail = String::from_utf8(tail)
        .unwrap()
        .replace(&LAST.to_string(), &(LAST + start).to_string());
    last[start..].copy_from_slice(tail.as_bytes());
    let source = Sparse {
        head,
        tail: last,
        calls: Mutex::default(),
    };
    let doc = PdfSourceDocument::borrowed(
        &source,
        "",
        &PdfOpenOptions::default(),
        PdfSourceOptions {
            chunk_size: 4096,
            cache_budget: 8192,
        },
        None,
    )
    .unwrap();
    let bitmap = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
    assert_eq!((bitmap.width, bitmap.height), (8, 8));
    assert_eq!(doc.forms(None, None).unwrap().len(), 0);
    assert_eq!(doc.xfa(None).unwrap().len(), 0);
    assert_eq!(doc.xfa_layout(None).unwrap().len(), 0);
    assert_eq!(doc.signatures(None).unwrap().len(), 0);
    assert_eq!(doc.ocgs(None).unwrap().len(), 0);
    assert_eq!(bitmap.pixels, vec![255; 8 * 8 * 4]);
    assert_eq!(
        *source.calls.lock().unwrap(),
        vec![(0, 4096), (LAST as u64, 4095)]
    );
    assert_eq!(doc.materialize(None).unwrap_err().status, Status::Limit);
}

#[test]
fn short_read_cancel_and_bad_callback_counts() {
    use std::sync::atomic::AtomicUsize;
    struct Bad(usize, AtomicUsize);
    impl ByteSource for Bad {
        fn size(&self) -> u64 {
            2048
        }
        fn read_at(&self, _: u64, buf: &mut [u8]) -> Result<usize> {
            self.1.fetch_add(1, Ordering::Relaxed);
            match self.0 {
                0 => Ok(0),
                1 => Ok(buf.len() + 1),
                2 => Err(Error::cancelled()),
                _ => Ok(1),
            }
        }
    }
    for (kind, status) in [Status::Io, Status::Io, Status::Cancelled, Status::Cancelled]
        .into_iter()
        .enumerate()
    {
        let src = Bad(kind, AtomicUsize::new(0));
        let cancel = || src.1.load(Ordering::Relaxed) >= 7;
        assert_eq!(
            PdfDocument::open_source(
                &src,
                "",
                &PdfOpenOptions::default(),
                Some(&Control::with_cancel(&cancel))
            )
            .unwrap_err()
            .status,
            status
        );
        assert_eq!(src.1.load(Ordering::Relaxed), if kind == 3 { 7 } else { 1 });
    }
    let src = Bad(0, AtomicUsize::new(0));
    for (chunk_size, cache_budget, status) in [
        (512, 511, Status::Argument),
        (usize::MAX, 0, Status::Limit),
        (1, usize::MAX, Status::Limit),
    ] {
        let result = PdfSourceDocument::borrowed(
            &src,
            "",
            &PdfOpenOptions::default(),
            PdfSourceOptions {
                chunk_size,
                cache_budget,
            },
            None,
        );
        assert_eq!(result.unwrap_err().status, status);
    }
    assert_eq!(src.1.load(Ordering::Relaxed), 0);
}
