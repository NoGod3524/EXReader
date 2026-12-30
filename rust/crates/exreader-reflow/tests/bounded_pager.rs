// SPDX-License-Identifier: MIT

//! End-to-end equivalence and fault injection for test_chapter_reader.c,
//! test_source.c, test_pager.c and bounded_txt_scan/view.c.

use exreader_core::anchor::Anchor;
use exreader_core::cfi::CfiPoint;
use exreader_core::error::{Control, Error, Format, Result, Status};
use exreader_core::fixed::AnchorState;
use exreader_core::source::ByteSource;
use exreader_formats::parse_txt;
use exreader_reflow::{ChapterOptions, Layout, LayoutConfig, LayoutOptions, Pager, Publication};
use std::fmt::Write as _;
use std::io::{Cursor, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const MIB: usize = 1024 * 1024;
const OPF: &str = "<package><metadata/><manifest><item id='c' href='c.xhtml' media-type='application/xhtml+xml'/><item id='d' href='d.xhtml' media-type='application/xhtml+xml'/></manifest><spine><itemref idref='c'/><itemref idref='d'/></spine></package>";

fn book(first: &str, second: &str, pad: usize) -> Vec<u8> {
    book_with_styles(first, second, pad, None)
}
fn book_with_styles(first: &str, second: &str, pad: usize, css: Option<&str>) -> Vec<u8> {
    let manifest = if css.is_some() {
        OPF.replace(
            "</manifest>",
            "<item id='css' href='book.css' media-type='text/css'/></manifest>",
        )
    } else {
        OPF.to_owned()
    };
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, data) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            "<container><rootfiles><rootfile full-path='OPS/book.opf'/></rootfiles></container>",
        ),
        ("OPS/book.opf", manifest.as_str()),
        ("OPS/c.xhtml", first),
        ("OPS/d.xhtml", second),
    ] {
        zip.start_file(name, if name == "mimetype" { stored } else { deflated })
            .unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    if let Some(styles) = css {
        zip.start_file("OPS/book.css", deflated).unwrap();
        zip.write_all(styles.as_bytes()).unwrap();
    }
    if pad > 0 {
        zip.set_comment("a".repeat(4096)).unwrap();
        zip.start_file("unused.bin", stored).unwrap();
        zip.write_all(&vec![0; pad]).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[derive(Default)]
struct Counters {
    reads: AtomicUsize,
    bytes: AtomicUsize,
    drops: AtomicUsize,
    fail: AtomicBool,
    oversized: AtomicBool,
}
struct Input {
    bytes: Vec<u8>,
    chunk: usize,
    state: Arc<Counters>,
}
impl Drop for Input {
    fn drop(&mut self) {
        self.state.drops.fetch_add(1, Ordering::SeqCst);
    }
}
impl ByteSource for Input {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }
    fn read_at(&self, offset: u64, out: &mut [u8]) -> Result<usize> {
        self.state.reads.fetch_add(1, Ordering::SeqCst);
        assert!(offset as usize + out.len() <= self.bytes.len());
        if self.state.fail.load(Ordering::SeqCst) {
            return Ok(0);
        }
        if self.state.oversized.load(Ordering::SeqCst) {
            return Ok(out.len() + 1);
        }
        let n = out.len().min(self.chunk);
        out[..n].copy_from_slice(&self.bytes[offset as usize..offset as usize + n]);
        self.state.bytes.fetch_add(n, Ordering::SeqCst);
        Ok(n)
    }
}
fn source(bytes: Vec<u8>, chunk: usize) -> (Arc<Input>, Arc<Counters>) {
    let state = Arc::new(Counters::default());
    (
        Arc::new(Input {
            bytes,
            chunk,
            state: Arc::clone(&state),
        }),
        state,
    )
}
fn config() -> LayoutConfig {
    LayoutConfig {
        page: LayoutOptions {
            width: 240.,
            height: 200.,
            margin: 12.,
            font_size: 14.,
            line_height: 1.4,
            paragraph_spacing: 3.,
        },
        ..LayoutConfig::default()
    }
}

fn compare(a: &Layout, b: &Layout) {
    assert_eq!(a.pages(), b.pages());
    assert_eq!(a.glyphs(), b.glyphs());
    assert_eq!(a.lines(), b.lines());
    assert_eq!(a.blocks(), b.blocks());
    assert_eq!(a.boxes(), b.boxes());
    assert_eq!(a.writing_mode(), b.writing_mode());
}

fn rich_xml(vertical: bool) -> String {
    let mode = if vertical {
        "writing-mode:vertical-rl"
    } else {
        ""
    };
    let mut xml = format!(
        "<html xmlns='http://www.w3.org/1999/xhtml' style='{mode}'><head><style>p{{margin-bottom:3px}}.float{{float:left;width:68px}}table{{width:170px}}td{{padding:2px}}section{{color:#203040}}</style></head><body><section lang='en' style='padding:2px'>"
    );
    for i in 0..400 {
        write!(xml,"<p id='p{i}'>Window {i}: Read the same document with <em>stable global coordinates</em>, words and spaces. The page continues across real paragraph boundaries. More text for wrapping.</p>").unwrap();
        if i == 100 {
            xml.push_str("<p>Unicode 😀 e\u{301} 字 a^b,[x](y);&amp; text.</p>");
        }
        if i % 17 == 3 {
            xml.push_str("<div class='float'><p>Small floated words wrap.</p></div>");
        }
        if i % 17 == 8 {
            xml.push_str("<table><tr><td colspan='2'>first spanning cell</td></tr><tr><td>third row</td><td>fourth cell</td></tr></table>");
        }
        if i % 17 == 12 {
            xml.push_str("<p dir='rtl'>مرحبا بالعالم <span dir='ltr'>abc 123</span> שלום <ruby>字<rt>zi</rt></ruby></p>");
        }
        if vertical && i % 40 == 9 {
            xml.push_str("<div style='writing-mode:horizontal-tb'><p>Local horizontal text inside a vertical viewport.</p></div>");
        }
        if i % 20 == 19 {
            xml.push_str("</section><section lang='en' style='padding:2px'>");
        }
    }
    xml.push_str("</section><style>em{color:#704020}p{letter-spacing:0.1px}</style></body></html>");
    xml
}

#[test]
fn short_reads_retry_drop_and_late_failure() {
    let xml = rich_xml(false);
    let (input, state) = source(book(&xml, "<html><body>unclosed", 8 * MIB), 31);
    let len = input.bytes.len();
    for switch in [&state.fail, &state.oversized] {
        switch.store(true, Ordering::SeqCst);
        assert_eq!(
            Publication::open_source(input.clone()).unwrap_err().status,
            Status::Io
        );
        switch.store(false, Ordering::SeqCst);
    }
    let publication = Publication::open_source(input).unwrap();
    let opened = state.bytes.load(Ordering::SeqCst);
    assert!(opened < len / 4);
    assert!(state.reads.load(Ordering::SeqCst) > 100);
    state.fail.store(true, Ordering::SeqCst);
    assert_eq!(publication.load(0).unwrap_err().status, Status::Io);
    state.fail.store(false, Ordering::SeqCst);
    let doc = publication.load(0).unwrap();
    assert!(doc.text().contains("Window 399:"));
    assert!(publication.load(1).is_err());
    assert_eq!(publication.parts().len(), 2);
    let mut pager =
        Pager::create_publication_chapter(&publication, 0, None, &config(), None).unwrap();
    drop(publication);
    drop(doc);
    assert_eq!(state.drops.load(Ordering::SeqCst), 0);
    state.fail.store(true, Ordering::SeqCst);
    assert_eq!(pager.next(None).unwrap_err().status, Status::Io);
    state.fail.store(false, Ordering::SeqCst);
    assert!(pager.next(None).unwrap().is_some());
    let total = state.bytes.load(Ordering::SeqCst);
    println!(
        "EPUB source={len} open={opened} total={total} calls={}",
        state.reads.load(Ordering::SeqCst)
    );
    assert!(total < len / 2);
    drop(pager);
    assert_eq!(state.drops.load(Ordering::SeqCst), 1);
}

#[test]
fn window_queries_and_spine_routes() {
    let xml = rich_xml(false);
    let publication = Publication::open_memory(Format::Epub, &book(&xml, &xml, 0)).unwrap();
    let opts = ChapterOptions {
        window_bytes: 512,
        ..ChapterOptions::default()
    };
    let stop = Control::with_cancel(&|| true);
    for part in [0, 1] {
        let snapshot = publication.load(part).unwrap();
        let mut pager =
            Pager::create_publication_chapter(&publication, part, None, &config(), Some(opts))
                .unwrap();
        assert_eq!(
            pager.chapter_statistics().projection_bytes,
            snapshot.text().len()
        );
        let mut result = String::new();
        pager
            .read_text(
                0,
                snapshot.text().len(),
                |s| {
                    assert!(s.len() <= 32768);
                    result.push_str(s);
                    Ok(())
                },
                None,
            )
            .unwrap();
        assert_eq!(result, snapshot.text());
        assert_eq!(
            pager
                .read_text(0, 1, |_| Err(Error::io("sink")), None)
                .unwrap_err()
                .status,
            Status::Io
        );
        let split = result.find('😀').unwrap() + 1;
        assert_eq!(
            pager
                .read_text(split, split + 1, |_| Ok(()), None)
                .unwrap_err()
                .status,
            Status::Argument
        );
        let anchor = pager.anchor_create(100, 30000).unwrap();
        assert_eq!(anchor, Anchor::create(&snapshot, 100, 30000).unwrap());
        assert_eq!(
            pager.anchor_resolve(&anchor, None).unwrap().range,
            Some((100, 30000))
        );
        for (needle, offset) in [("Window 239:", 17), ("Unicode", 8)] {
            let node = snapshot
                .nodes()
                .iter()
                .position(|n| n.text.as_ref().is_some_and(|t| t.contains(needle)))
                .unwrap();
            let point = CfiPoint {
                node,
                offset: Some(offset),
                side: 0,
            };
            for count in [0, 1, 16, 32] {
                let reference = publication
                    .cfi_create(part, &snapshot, point, count, None)
                    .unwrap();
                let actual = pager.cfi_create(point, count, None).unwrap();
                assert_eq!(actual, reference);
                let mut publication = publication.clone();
                let href = format!(
                    "#{}",
                    actual
                        .replace('(', "%28")
                        .replace(')', "%29")
                        .replace('!', "%21")
                );
                let target = publication
                    .resolve_href(&publication.parts()[part].path, &href)
                    .unwrap();
                assert_eq!(
                    publication.locate(&target).unwrap(),
                    snapshot.cfi_point_offset(0, point, None).unwrap()
                );
                assert_eq!(pager.cfi_resolve(&actual, None).unwrap(), point);
                if count == 32 && offset == 17 {
                    let altered = actual.replace(":17[", ":18[");
                    assert_ne!(altered, actual);
                    assert_eq!(pager.cfi_resolve(&altered, None).unwrap(), point);
                }
            }
            if offset == 8 {
                assert_eq!(
                    pager
                        .cfi_create(
                            CfiPoint {
                                offset: Some(9),
                                ..point
                            },
                            4,
                            None
                        )
                        .unwrap_err()
                        .status,
                    Status::Argument
                );
            }
            assert_eq!(
                pager.cfi_create(point, 4, Some(&stop)).unwrap_err().status,
                Status::Cancelled
            );
            assert_eq!(
                publication
                    .cfi_create(1 - part, &snapshot, point, 0, None)
                    .unwrap_err()
                    .status,
                Status::Argument
            );
            let other = publication
                .cfi_create(
                    1 - part,
                    &publication.load(1 - part).unwrap(),
                    point,
                    0,
                    None,
                )
                .unwrap();
            assert_eq!(
                pager.cfi_resolve(&other, None).unwrap_err().status,
                Status::Argument
            );
        }
        let mut resident = Pager::create(snapshot, None, &config()).unwrap();
        compare(
            &resident.next(None).unwrap().unwrap(),
            &pager.next(None).unwrap().unwrap(),
        );
    }
}

#[test]
fn chapter_equivalence_replay_and_cancellation() {
    for vertical in [false, true] {
        let xml = rich_xml(vertical);
        let publication = Publication::open_memory(Format::Epub, &book(&xml, &xml, 0)).unwrap();
        let mut resident = Pager::create(publication.load(0).unwrap(), None, &config()).unwrap();
        let expected: Vec<_> = (0..96)
            .map(|_| resident.next(None).unwrap().unwrap())
            .collect();
        let eager =
            Layout::create_ex(&publication.load(0).unwrap(), None, &config(), None).unwrap();
        for (i, page) in expected.iter().enumerate() {
            compare(&eager.slice_page(i).unwrap(), page);
        }
        let stop = Control::with_cancel(&|| true);
        assert_eq!(
            Pager::create_publication_chapter_with_control(
                &publication,
                0,
                None,
                &config(),
                None,
                Some(&stop)
            )
            .unwrap_err()
            .status,
            Status::Cancelled
        );
        for (window, budget, status) in [(0, 8 * MIB, Status::Argument), (512, MIB, Status::Limit)]
        {
            let opts = ChapterOptions {
                window_bytes: window,
                workspace_budget: budget,
            };
            assert_eq!(
                Pager::create_publication_chapter(&publication, 0, None, &config(), Some(opts))
                    .unwrap_err()
                    .status,
                status
            );
        }
        for window in [512, 2048, 16384] {
            let opts = ChapterOptions {
                window_bytes: window,
                workspace_budget: 8 * MIB,
            };
            let mut pager =
                Pager::create_publication_chapter(&publication, 0, None, &config(), Some(opts))
                    .unwrap();
            assert_eq!(
                pager.next(Some(&stop)).unwrap_err().status,
                Status::Cancelled
            );
            for page in &expected {
                compare(page, &pager.next(None).unwrap().unwrap());
            }
            let stats = pager.chapter_statistics();
            assert!(stats.windows_loaded > 1 && stats.windows_evicted > 0);
            assert_eq!(stats.explicit_snapshot_bytes, 0);
            assert!(stats.index_bytes + stats.parse_workspace_bytes <= opts.workspace_budget);
            assert!(stats.peak_parse_workspace_bytes <= opts.workspace_budget);
            println!("vertical={vertical} window={window} {stats:?}");
        }
        if !vertical {
            let mut pager = Pager::create_publication_chapter(
                &publication,
                0,
                None,
                &config(),
                Some(ChapterOptions {
                    window_bytes: 1024,
                    ..Default::default()
                }),
            )
            .unwrap();
            pager.set_cache(1, MIB).unwrap();
            pager.set_checkpoints(4, 2 * MIB, 2).unwrap();
            for index in [95, 3, 48, 1, 94, 4, 36, 2, 93, 92, 72] {
                compare(&expected[index], pager.get(index, None).unwrap());
            }
            assert!(pager.stats().restored_checkpoints > 0);
        }
    }
}

#[test]
fn txt_replay_equivalence_and_lifetime() {
    let mut text = String::new();
    for i in 0..2600 {
        write!(
            text,
            "  Span {i}: 中 😀 mixed text and navigation.  \r\n{}",
            if i % 17 == 0 { "\r\n" } else { "" }
        )
        .unwrap();
    }
    let utf16 = [
        vec![0xff, 0xfe],
        text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
    ]
    .concat();
    for bytes in [text.into_bytes(), utf16] {
        let mut expected =
            Pager::create(Arc::new(parse_txt(&bytes).unwrap()), None, &config()).unwrap();
        let len = bytes.len();
        let (input, state) = source(bytes, 127);
        let mut pager = Pager::create_txt(input.clone(), None, &config()).unwrap();
        let scanned = state.bytes.load(Ordering::SeqCst);
        assert!(scanned <= len + 6);
        state.fail.store(true, Ordering::SeqCst);
        assert_eq!(pager.next(None).unwrap_err().status, Status::Io);
        state.fail.store(false, Ordering::SeqCst);
        let mut count = 0;
        while let Some(page) = expected.next(None).unwrap() {
            compare(&page, &pager.next(None).unwrap().unwrap());
            count += 1;
        }
        assert!(pager.next(None).unwrap().is_none());
        let read = state.bytes.load(Ordering::SeqCst);
        assert!(read <= 2 * len + 6);
        println!(
            "TXT source={len} scanned={scanned} total={read} pages={count} {:?}",
            pager.chapter_statistics()
        );
        assert_eq!(pager.get(0, None).unwrap_err().status, Status::Argument);
        assert_eq!(pager.stats().checkpoint_count, 0);
        drop(pager);
        let mut expected =
            Pager::create(Arc::new(parse_txt(&input.bytes).unwrap()), None, &config()).unwrap();
        let mut pager = Pager::create_txt(input, None, &config()).unwrap();
        for n in [count - 1, 1, 0, 16, 17] {
            compare(expected.get(n, None).unwrap(), pager.get(n, None).unwrap());
        }
        drop(pager);
        assert_eq!(state.drops.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn deep_inline_branches_visit_each_sibling_once() {
    let depth = 192;
    let left = "<span>L".repeat(depth);
    let right = "R</span>".repeat(depth);
    let xml = format!(
        "<html><body><p>Before{left}<i>X</i><span style='display:none'>hidden</span>\
         {right}After</p><p>End</p></body></html>"
    );
    let publication = Publication::open_memory(Format::Epub, &book(&xml, "<html/>", 0)).unwrap();
    let mut pager =
        Pager::create_publication_chapter(&publication, 0, None, &config(), None).unwrap();
    let mut text = String::new();
    while let Some(page) = pager.next(None).unwrap() {
        for glyph in page.glyphs() {
            text.push(char::from_u32(glyph.codepoint).unwrap());
        }
    }
    let expected = format!("Before{}X{}AfterEnd", "L".repeat(depth), "R".repeat(depth));
    assert_eq!(text, expected);
}

#[test]
fn ruby_notes_share_one_scalar_limit_across_inline_branches() {
    let read = |note: &str| {
        let xml = format!("<html><body><p><ruby>字<rt>{note}</rt></ruby></p></body></html>");
        let publication =
            Publication::open_memory(Format::Epub, &book(&xml, "<html/>", 0)).unwrap();
        let mut pager =
            Pager::create_publication_chapter(&publication, 0, None, &config(), None).unwrap();
        pager.next(None)
    };
    let note = format!(
        "{}a<b>b</b>c{}",
        "<span>".repeat(192),
        "</span>".repeat(192)
    );
    let page = read(&note).unwrap().unwrap();
    assert_eq!(page.glyphs().len(), 4);
    let note = format!(
        "<span>{}</span><b>{}</b>",
        "a".repeat(4096),
        "b".repeat(4097)
    );
    for text in [note, "𠀀".repeat(8193)] {
        let err = read(&text).unwrap_err();
        assert_eq!(err.status, Status::Limit);
        assert_eq!(err.message, "Ruby text exceeds 8192 scalars");
    }
}

#[test]
fn long_multilingual_raw_lines_match_resident_pages() {
    let text = "　　甲乙&amp;丙丁\n　　בית ספר\n　　قراءة كتاب\n".repeat(192);
    let xml = format!("<html><body><p>{text}</p><p>End</p></body></html>");
    let publication = Publication::open_memory(Format::Epub, &book(&xml, "<html/>", 0)).unwrap();
    let mut expected = Pager::create(publication.load(0).unwrap(), None, &config()).unwrap();
    let opts = ChapterOptions {
        window_bytes: 512,
        workspace_budget: 3 * MIB,
    };
    let mut paged =
        Pager::create_publication_chapter(&publication, 0, None, &config(), Some(opts)).unwrap();
    let mut count = 0;
    while let Some(page) = expected.next(None).unwrap() {
        compare(&page, &paged.next(None).unwrap().unwrap());
        count += page.lines().len();
    }
    assert!(count >= 192 * 3);
    assert!(paged.next(None).unwrap().is_none());
    assert!(paged.chapter_statistics().peak_parse_workspace_bytes <= opts.workspace_budget);
}

#[test]
fn dense_raw_lines_fit_small_chapter_budgets_and_replay() {
    // The raw and projected text fit easily. Keeping 40,000 full break
    // records would exceed the budget even before shaping the first line.
    let text = format!(
        "{}甲乙\n\n　　𠀀丙丁\n---\n尾文\n{}",
        "---\n".repeat(2050),
        "---\n".repeat(37950)
    );
    let xml = format!("<html><body><p>{text}</p><p>End</p></body></html>");
    let publication = Publication::open_memory(Format::Epub, &book(&xml, "<html/>", 0)).unwrap();
    let opts = ChapterOptions {
        workspace_budget: MIB,
        window_bytes: 512,
    };
    for width in [240., 800.] {
        let mut cfg = config();
        cfg.page.width = width;
        let mut expected = Pager::create(publication.load(0).unwrap(), None, &cfg).unwrap();
        let mut chapter =
            Pager::create_publication_chapter(&publication, 0, None, &cfg, Some(opts)).unwrap();
        chapter.set_cache(1, MIB).unwrap();
        chapter.set_checkpoints(8, 4 * MIB, 48).unwrap();
        // Move across several input windows and restore a checkpoint beyond
        // the first batch. The body after an ornament needs its leading break.
        for page in [0, 250, 255, 256, 257, 380, 3, 379] {
            compare(
                expected.get(page, None).unwrap(),
                chapter.get(page, None).unwrap(),
            );
            let stats = chapter.chapter_statistics();
            assert!(stats.index_bytes + stats.parse_workspace_bytes <= opts.workspace_budget);
            assert!(stats.peak_parse_workspace_bytes <= opts.workspace_budget);
            assert_eq!(stats.explicit_snapshot_bytes, 0);
        }
        assert!(chapter.stats().restored_checkpoints > 0);
    }
}

#[test]
fn dense_raw_lines_preserve_direction_across_workspace_splits() {
    // An ordinary 2048-byte window sees both sides of the split. Test a
    // first strong character at byte 1480, then a change of script there.
    let neutral = "---\n".repeat(370);
    let tail = "---\n".repeat(45_000);
    let mut cfg = config();
    cfg.page.width = 800.;
    let opts = ChapterOptions {
        workspace_budget: MIB,
        window_bytes: 512,
    };
    for head in [format!("{neutral}בית"), format!("בית\n{neutral}Left")] {
        let xml =
            format!("<html><body><p style='text-align:start'>{head}\n{tail}</p></body></html>");
        let publication =
            Publication::open_memory(Format::Epub, &book(&xml, "<html/>", 0)).unwrap();
        let mut expected = Pager::create(publication.load(0).unwrap(), None, &cfg).unwrap();
        let mut chapter =
            Pager::create_publication_chapter(&publication, 0, None, &cfg, Some(opts)).unwrap();
        chapter.set_cache(1, MIB).unwrap();
        chapter.set_checkpoints(8, 4 * MIB, 16).unwrap();
        assert_eq!(expected.get(0, None).unwrap().glyphs()[0].bidi_level, 1);
        for page in [0, 31, 32, 46, 47, 63, 64, 65, 1, 43] {
            compare(
                expected.get(page, None).unwrap(),
                chapter.get(page, None).unwrap(),
            );
        }
        assert!(chapter.stats().restored_checkpoints > 0);
        assert!(chapter.chapter_statistics().peak_parse_workspace_bytes <= opts.workspace_budget);
    }
}

#[test]
fn chapter_prose_keeps_ligatures_and_page_ranges_in_small_batches() {
    use exreader_reflow::{FontInput, FontSet};
    let noto = include_bytes!("../../../../bindings/assets/NotoSans-Regular.ttf");
    let font = Arc::new(FontSet::create(&[FontInput::from_vec(noto.to_vec(), 0)]).unwrap());
    let mut cfg = config();
    cfg.page.width = 480.;
    cfg.page.height = 700.;
    cfg.page.font_size = 17.;
    let opts = ChapterOptions {
        workspace_budget: MIB,
        window_bytes: 4096,
    };
    // The first ffi spans bytes 766..769, across the usual 64-bit batch
    // target. Later lines contain many more ligatures and word boundaries.
    let mut prose = "word ".repeat(153);
    prose.push_str(&"office file and coffee in the afternoon. ".repeat(1600));
    prose.truncate(64 * 1024);
    let xml = format!("<html><body><p>{}</p></body></html>", prose.trim_end());
    let publication = Publication::open_memory(Format::Epub, &book(&xml, "<html/>", 0)).unwrap();
    let mut resident =
        Pager::create(publication.load(0).unwrap(), Some(Arc::clone(&font)), &cfg).unwrap();
    let mut chapter =
        Pager::create_publication_chapter(&publication, 0, Some(font), &cfg, Some(opts)).unwrap();
    let mut ligature = false;
    let mut pages = 0;
    while let Some(page) = resident.next(None).unwrap() {
        let actual = chapter.next(None).unwrap().unwrap();
        compare(&page, &actual);
        ligature |= actual
            .glyphs()
            .iter()
            .any(|g| (g.start, g.end) == (766, 769));
        pages += 1;
    }
    assert!(chapter.next(None).unwrap().is_none());
    assert!(ligature && pages > 1);
    let stats = chapter.chapter_statistics();
    assert_eq!(stats.projection_bytes, prose.trim_end().len());
    assert_eq!(stats.explicit_snapshot_bytes, 0);
    assert!(stats.index_bytes + stats.parse_workspace_bytes <= opts.workspace_budget);
    assert!(stats.peak_parse_workspace_bytes <= 512 * 1024, "{stats:?}");
}

#[test]
fn chapter_batches_retry_wide_lines_and_preserve_mixed_text() {
    let words = "Reading a book with one very long paragraph. ".repeat(160);
    let mixed = format!("{words}中文段落，office 与 file。{words}");
    let unbroken = format!("{} {words}", "w".repeat(2400));
    for (wide, text) in [(true, words), (false, mixed), (false, unbroken)] {
        let mut cfg = config();
        cfg.page.width = if wide { 16384. } else { 480. };
        let xml = format!("<html><body><p>{}</p></body></html>", text.trim_end());
        let publication =
            Publication::open_memory(Format::Epub, &book(&xml, "<html/>", 0)).unwrap();
        let mut resident = Pager::create(publication.load(0).unwrap(), None, &cfg).unwrap();
        let mut chapter =
            Pager::create_publication_chapter(&publication, 0, None, &cfg, None).unwrap();
        let mut longest = 0;
        while let Some(page) = resident.next(None).unwrap() {
            let actual = chapter.next(None).unwrap().unwrap();
            compare(&page, &actual);
            for line in actual.lines() {
                longest = longest.max(line.end - line.start);
            }
        }
        assert!(chapter.next(None).unwrap().is_none());
        if wide {
            assert!(longest > 1024);
        }
    }
}

#[test]
fn long_inline_units_and_document_continuation() {
    for len in [16384, 32768, 2 * MIB] {
        let text = "abcdefg ".repeat(len / 8);
        let xml = format!("<html><body><p><span>{text}</span></p></body></html>");
        let publication =
            Publication::open_memory(Format::Epub, &book(&xml, "<html/>", 0)).unwrap();
        let opts = ChapterOptions {
            window_bytes: 16384,
            workspace_budget: if len > 32768 { MIB } else { 16 * MIB },
        };
        let mut pager =
            Pager::create_publication_chapter(&publication, 0, None, &config(), Some(opts))
                .unwrap();
        if len > 32768 {
            assert_eq!(
                pager.anchor_create(1024, 1088).unwrap_err().status,
                Status::Limit
            );
        } else {
            let anchor = pager.anchor_create(1024, 1088).unwrap();
            assert_eq!(
                pager.anchor_resolve(&anchor, None).unwrap().state,
                AnchorState::Ambiguous
            );
            let mut expected =
                Pager::create(publication.load(0).unwrap(), None, &config()).unwrap();
            compare(
                &expected.next(None).unwrap().unwrap(),
                &pager.next(None).unwrap().unwrap(),
            );
        }
    }
    let doc = Arc::new(parse_txt("AV a aV ".repeat(MIB / 8).as_bytes()).unwrap());
    let mut pager = Pager::create(doc, None, &config()).unwrap();
    let page = pager.next(None).unwrap().unwrap();
    assert!(page.glyphs().len() < 1024 && pager.position() > 0 && pager.position() < MIB / 64);
    assert_eq!(pager.stats().generated_pages, 1);
}

#[test]
fn deferred_kf8_records_assets_and_navigation() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures");
    for name in [
        "kf8-basic.azw3",
        "kf8-flows.azw3",
        "kf8-multirecord.azw3",
        "kf8-hybrid-huff.azw3",
        "kf8-navigation.azw3",
        "kf8-guide-offset.azw3",
        "kf8-hybrid-assets.azw3",
        "kf8-hybrid-svg.azw3",
        "kf8-positions.azw3",
    ] {
        let bytes = std::fs::read(dir.join(name)).unwrap();
        let eager = exreader_formats::parse_mobi(&bytes).unwrap();
        let len = bytes.len();
        let (input, state) = source(bytes, 13);
        let mut publication = Publication::open_format_source(Format::Mobi, input, None)
            .unwrap_or_else(|e| panic!("{name} {e:?}"));
        assert_eq!(publication.title(), eager.title());
        assert_eq!(publication.parts().len(), eager.chapters().len());
        let opened = state.bytes.load(Ordering::SeqCst);
        assert!(opened < len, "{name} read {opened}/{len}");
        state.fail.store(true, Ordering::SeqCst);
        assert_eq!(publication.load(0).unwrap_err().status, Status::Io);
        state.fail.store(false, Ordering::SeqCst);
        for (part, ch) in eager.chapters().iter().enumerate() {
            let doc = publication
                .load(part)
                .unwrap_or_else(|e| panic!("{name} part {part}: {e:?}"));
            assert_eq!(doc.chapters().len(), 1);
            let node = &eager.nodes()[ch.root];
            let expected = &eager.text()[node.start.unwrap()..node.end.unwrap()];
            assert_eq!(doc.text(), expected, "{name} part {part}");
            for res in &doc.resources {
                if res.path.starts_with("embed") || res.media_type == "text/css" {
                    assert!(res.data.as_ref().is_some_and(|b| !b.is_empty()));
                }
            }
        }
        if name == "kf8-navigation.azw3" {
            let nav = publication.navigation(None).unwrap();
            assert!(!nav.is_empty());
            for entry in nav.iter() {
                assert!(entry.href.contains("#kf8-offset-"));
                let target = publication.resolve_href(&entry.base, &entry.href).unwrap();
                assert!(target.part.is_some());
                publication.locate(&target).unwrap();
            }
        }
        println!("KF8 {name} opening read {opened}/{len}");
        drop(publication);
        assert_eq!(state.drops.load(Ordering::SeqCst), 1);
    }
    let malformed = Publication::open(dir.join("kf8-bad-xml.azw3")).unwrap();
    assert_eq!(malformed.load(0).unwrap_err().status, Status::Format);
}

#[test]
fn txt_publication_defers_projection_and_cancels_scans() {
    let (input, state) = source("first line\r\nsecond line\n".repeat(8192).into_bytes(), 31);
    let publication = Publication::open_format_source(Format::Txt, input, None).unwrap();
    assert_eq!(state.reads.load(Ordering::SeqCst), 0);
    let stop = Control::with_cancel(&|| true);
    assert_eq!(
        Pager::create_publication_chapter_with_control(
            &publication,
            0,
            None,
            &config(),
            None,
            Some(&stop)
        )
        .unwrap_err()
        .status,
        Status::Cancelled
    );
    assert_eq!(state.reads.load(Ordering::SeqCst), 0);
    let mut pager =
        Pager::create_publication_chapter(&publication, 0, None, &config(), None).unwrap();
    drop(publication);
    assert!(pager.next(None).unwrap().is_some());
    assert_eq!(pager.chapter_statistics().explicit_snapshot_bytes, 0);
    drop(pager);
    assert_eq!(state.drops.load(Ordering::SeqCst), 1);
}

fn repeated_chapter(count: usize, letters: usize, trailing: &str) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, data) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            "<container><rootfiles><rootfile full-path='OPS/book.opf'/></rootfiles></container>",
        ),
        ("OPS/book.opf", OPF),
        ("OPS/d.xhtml", "<html/>"),
    ] {
        zip.start_file(
            name,
            if name == "mimetype" {
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored)
            } else {
                deflated
            },
        )
        .unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    zip.start_file("OPS/c.xhtml", deflated).unwrap();
    zip.write_all(b"<html><body>").unwrap();
    let row = format!("<p>{}</p>{trailing}", "a".repeat(letters));
    for _ in 0..count {
        zip.write_all(row.as_bytes()).unwrap();
    }
    zip.write_all(b"</body></html>").unwrap();
    zip.finish().unwrap().into_inner()
}

#[test]
fn page_work_budget() {
    let count = 16_386;
    let letters = 256;
    let (input, state) = source(repeated_chapter(count, letters, ""), 97);
    let publication = Publication::open_source(input).unwrap();
    let cfg = LayoutConfig {
        page: LayoutOptions {
            width: 1024.,
            height: 1024.,
            margin: 16.,
            font_size: 8.,
            line_height: 1.25,
            paragraph_spacing: 0.,
        },
        document_css: false,
        ..Default::default()
    };
    let opts = ChapterOptions {
        window_bytes: 2 * MIB,
        ..Default::default()
    };
    let mut pager =
        Pager::create_publication_chapter(&publication, 0, None, &cfg, Some(opts)).unwrap();
    drop(publication);
    let mut total = 0;
    let mut pages = 0;
    while let Some(layout) = pager.next(None).unwrap() {
        total += layout.glyphs().len();
        pages += 1;
        assert!(pages < 10_000);
    }
    let stats = pager.chapter_statistics();
    println!(
        "glyphs={total} pages={pages} reads={} bytes={} {stats:?}",
        state.reads.load(Ordering::SeqCst),
        state.bytes.load(Ordering::SeqCst)
    );
    assert_eq!(total, count * letters);
    assert!(stats.windows_evicted > 0);
    assert_eq!(stats.explicit_snapshot_bytes, 0);
    assert!(stats.peak_parse_workspace_bytes <= opts.workspace_budget);
    assert_eq!(stats.page_cache_bytes, 0);
}

#[test]
fn compressed_body_limits_are_deferred_until_section_load() {
    let (input, _) = source(repeated_chapter(33 * 1024, 1024, ""), 127);
    let publication = Publication::open_source(input).unwrap();
    assert_eq!(publication.load(0).unwrap_err().status, Status::Limit);
    assert_eq!(
        Pager::create_publication_chapter(&publication, 0, None, &config(), None)
            .unwrap_err()
            .status,
        Status::Limit
    );
    assert!(publication.load(1).is_ok());
    let (input, _) = source(repeated_chapter(MIB / 400, 392, "\n"), 127);
    let publication = Publication::open_source(input).unwrap();
    let doc = publication.load(0).unwrap();
    println!(
        "snapshot={} bytes={} nodes={} node_size={}",
        doc.memory_size(),
        doc.text().len(),
        doc.nodes.len(),
        size_of::<exreader_core::document::DocNode>()
    );
    assert!(doc.text().len() > 900 * 1024);
    assert!(doc.memory_size() <= 3 * doc.text().len());
    assert!(doc.nodes.is_compact());
}

#[test]
fn cache_mode_limits_accounting_and_eof() {
    let doc = Arc::new(parse_txt("One line with a page break.\n".repeat(120).as_bytes()).unwrap());
    let mut seq = Pager::create(Arc::clone(&doc), None, &config()).unwrap();
    assert_eq!(seq.set_cache(65, 0).unwrap_err().status, Status::Argument);
    let page = seq.next(None).unwrap().unwrap();
    assert_eq!(seq.cached_count(), 0);
    assert_eq!(seq.set_cache(1, 0).unwrap_err().status, Status::Argument);
    assert_eq!(seq.get(0, None).unwrap_err().status, Status::Argument);
    assert_eq!(
        seq.set_hyphenator(None).unwrap_err().status,
        Status::Argument
    );
    assert_eq!(seq.cache_stats().requests, 1);
    let mut pager = Pager::create(doc, None, &config()).unwrap();
    pager.set_cache(2, page.memory_size() - 1).unwrap();
    assert_eq!(pager.next(None).unwrap_err().status, Status::Argument);
    assert_eq!(pager.get(0, None).unwrap_err().status, Status::Limit);
    assert_eq!(pager.cached_count(), 0);
    pager.set_cache(2, page.memory_size()).unwrap();
    compare(&page, pager.get(0, None).unwrap());
    assert_eq!(pager.cached_bytes(), page.memory_size());
    let at = pager.position();
    compare(&page, pager.get(0, None).unwrap());
    assert_eq!(at, pager.position());
    assert_eq!(pager.get(65536, None).unwrap_err().status, Status::Argument);
    assert_eq!(pager.cached_count(), 1);
    assert_eq!(pager.cache_stats().requests, 4);
    assert_eq!(pager.cache_stats().hits, 1);
    assert_eq!(pager.cache_stats().misses, 3);
}

fn latin_font() -> Arc<exreader_reflow::FontSet> {
    let data = include_bytes!("../../../../tests/fixtures/fonts/latin-hyphen.ttf");
    Arc::new(
        exreader_reflow::FontSet::create(&[exreader_reflow::FontInput::from_vec(data.to_vec(), 0)])
            .unwrap(),
    )
}
#[test]
fn discretionary_hyphens_and_generated_source_ranges() {
    use exreader_reflow::{GLYPH_GENERATED, HyphenCasePolicy, HyphenPatternInput, Hyphenator};
    let font = latin_font();
    let dict = Arc::new(
        Hyphenator::from_patterns(
            &[HyphenPatternInput {
                language: "zz".into(),
                patterns: ".aaaa1aaaa./aa=aaa,4,2".into(),
                left_min: 1,
                right_min: 1,
            }],
            0,
            HyphenCasePolicy::Literal,
        )
        .unwrap(),
    );
    let cfg = LayoutConfig {
        page: LayoutOptions {
            width: 62.,
            height: 200.,
            margin: 10.,
            font_size: 14.,
            line_height: 20. / 14.,
            paragraph_spacing: 0.,
        },
        hyphenator: Some(dict),
        ..Default::default()
    };
    let xml = "<html><body><p lang='zz' style='hyphens:auto'>aaaaaaaa</p></body></html>";
    let publication = Publication::open_memory(Format::Epub, &book(xml, "<html/>", 0)).unwrap();
    let doc = publication.load(0).unwrap();
    let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &cfg, None).unwrap();
    assert_eq!(layout.lines().len(), 2);
    assert_eq!(layout.lines()[0].glyph_count, 6);
    assert_eq!(layout.lines()[1].glyph_count, 6);
    let g = layout.glyphs();
    for i in [3, 4, 5, 6, 7, 8] {
        assert_ne!(g[i].flags & GLYPH_GENERATED, 0);
    }
    assert_eq!((g[3].start, g[3].end, g[4].start, g[4].end), (3, 4, 3, 4));
    assert_eq!((g[6].start, g[8].end), (4, 5));
    assert_eq!(g[5].codepoint, 0x2010);
    let mut pager =
        Pager::create_publication_chapter(&publication, 0, Some(font), &cfg, None).unwrap();
    compare(&layout, &pager.next(None).unwrap().unwrap());
    assert_eq!(doc.text(), "aaaaaaaa");
}

#[test]
fn hyphen_language_and_css_switches() {
    use exreader_reflow::{GLYPH_GENERATED, Hyphenator};
    let font = latin_font();
    for automatic in [true, false] {
        let dict = Arc::new(Hyphenator::builtin_with_defaults(0, 0, automatic).unwrap());
        for (lang, style, enabled) in [
            ("en", "", automatic),
            ("en-US", "", automatic),
            ("en", "hyphens:none", false),
            ("en", "hyphens:manual", false),
            ("en", "hyphens:auto", true),
            ("zh", "hyphens:auto", false),
        ] {
            let cfg = LayoutConfig {
                page: LayoutOptions {
                    width: 90.,
                    height: 200.,
                    margin: 10.,
                    font_size: 14.,
                    line_height: 20. / 14.,
                    paragraph_spacing: 0.,
                },
                hyphenator: Some(Arc::clone(&dict)),
                ..Default::default()
            };
            let xml = format!(
                "<html><body><p lang='{lang}' style='{style}'>extraordinarily internationalization unbelievable characteristically misunderstanding</p></body></html>"
            );
            let publication =
                Publication::open_memory(Format::Epub, &book(&xml, "<html/>", 0)).unwrap();
            let doc = publication.load(0).unwrap();
            let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &cfg, None).unwrap();
            let generated = layout
                .glyphs()
                .iter()
                .filter(|g| g.flags & GLYPH_GENERATED != 0)
                .collect::<Vec<_>>();
            assert_eq!(!generated.is_empty(), enabled, "{lang} {style} {automatic}");
            assert!(
                generated
                    .iter()
                    .all(|g| g.codepoint == 0x2010 && g.start == g.end)
            );
        }
    }
}

#[test]
fn checked_positioned_ranges_reject_overflow_and_dangling_paint() {
    use exreader_reflow::{PaintCmd, PaintKind, PositionedInput, PositionedPage};
    let font = latin_font();
    let doc = parse_txt(b"abc").unwrap();
    let layout = Layout::create_ex(&doc, Some(Arc::clone(&font)), &config(), None).unwrap();
    let data = PositionedInput {
        pages: vec![PositionedPage {
            width: 240.,
            height: 200.,
            content: layout.pages()[0],
            paint_start: 0,
            paint_count: 1,
        }],
        paints: vec![PaintCmd {
            kind: PaintKind::Glyph,
            flags: 0,
            index: 0,
        }],
        glyphs: layout.glyphs().to_vec(),
        lines: layout.lines().to_vec(),
        boxes: layout.boxes().to_vec(),
    };
    for case in 0..6 {
        let mut input = data.clone();
        match case {
            0 => input.pages[0].paint_start = usize::MAX,
            1 => input.pages[0].paint_count = usize::MAX,
            2 => input.pages[0].content.line_count = usize::MAX,
            3 => input.pages[0].content.box_count = usize::MAX,
            4 => input.lines[0].glyph_count = usize::MAX,
            _ => input.paints[0].index = usize::MAX,
        }
        assert_eq!(
            Layout::create_positioned(Some(Arc::clone(&font)), input, &config())
                .unwrap_err()
                .status,
            Status::Argument
        );
    }
}

#[test]
fn large_generated_txt_uses_sparse_checkpoints_and_short_reads() {
    const SIZE: usize = 8 * MIB;
    struct Generated {
        bytes: AtomicUsize,
        calls: AtomicUsize,
    }
    impl ByteSource for Generated {
        fn size(&self) -> u64 {
            SIZE as u64
        }
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
            assert!(offset as usize + buf.len() <= SIZE);
            let n = buf.len().min(127);
            for (i, b) in buf[..n].iter_mut().enumerate() {
                *b = if (i + offset as usize) % 128 == 127 {
                    b'\n'
                } else {
                    b'x'
                };
            }
            self.bytes.fetch_add(n, Ordering::SeqCst);
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(n)
        }
    }
    let source = Arc::new(Generated {
        bytes: AtomicUsize::default(),
        calls: AtomicUsize::default(),
    });
    let publication = Publication::open_format_source(Format::Txt, source.clone(), None).unwrap();
    assert_eq!(source.calls.load(Ordering::SeqCst), 0);
    let mut pager =
        Pager::create_publication_chapter(&publication, 0, None, &config(), None).unwrap();
    drop(publication);
    assert_eq!(source.bytes.load(Ordering::SeqCst), SIZE + 6);
    let stats = pager.chapter_statistics();
    assert_eq!(stats.projection_bytes, SIZE - 1);
    assert!(stats.index_bytes < 16 * 1024);
    assert_eq!(stats.explicit_snapshot_bytes, 0);
    let first = pager.next(None).unwrap().unwrap();
    assert_eq!(first.pages()[0].start, 0);
    assert!(first.pages()[0].end < 1024);
    let mut tail = String::new();
    pager
        .read_text(
            SIZE - 130,
            SIZE - 1,
            |s| {
                tail.push_str(s);
                Ok(())
            },
            None,
        )
        .unwrap();
    assert_eq!(tail, format!("x\n{}", "x".repeat(127)));
    let read = source.bytes.load(Ordering::SeqCst);
    println!(
        "TXT 8 MiB bytes={read} calls={} {:?}",
        source.calls.load(Ordering::SeqCst),
        pager.chapter_statistics()
    );
    assert!(read < SIZE + 128 * 1024);
}

#[test]
fn matching_combining_marks_uses_one_face_for_the_whole_cluster() {
    use exreader_reflow::{FontInput, FontSet};
    let primary = include_bytes!("../../../../tests/fixtures/fonts/primary.ttf");
    let fallback = include_bytes!("../../../../tests/fixtures/fonts/fallback.ttf");
    let mut fonts = vec![FontInput::from_vec(primary.to_vec(), 0); 31];
    fonts.push(FontInput::from_vec(fallback.to_vec(), 0));
    let font = Arc::new(FontSet::create(&fonts).unwrap());
    let doc = parse_txt("a\u{301}".as_bytes()).unwrap();
    let page = Layout::create_ex(&doc, Some(font), &config(), None).unwrap();
    assert_eq!(page.glyphs()[0].font_index, 31);
    assert!(page.glyphs().iter().all(|g| g.font_index == 31));
}

#[test]
fn late_quoted_cfi_uses_a_sparse_route_and_preserves_escaped_assertions() {
    let mut xml = String::from("<html><body>");
    for i in 0..8000 {
        write!(xml, "<p>ordinary row {i} abcdefg/xyz: and some context</p>").unwrap();
    }
    xml.push_str(
        "<p id='a/b:c^'>Target /with: assertion and punctuation [ ] ^ !</p></body></html>",
    );
    let publication = Publication::open_memory(Format::Epub, &book(&xml, "<html/>", 0)).unwrap();
    let doc = publication.load(0).unwrap();
    let point = CfiPoint {
        node: doc.nodes.len() - 1,
        offset: Some(12),
        side: 1,
    };
    let expected = publication.cfi_create(0, &doc, point, 32, None).unwrap();
    let opts = ChapterOptions {
        window_bytes: 4096,
        workspace_budget: 3 * MIB,
    };
    let pager =
        Pager::create_publication_chapter(&publication, 0, None, &config(), Some(opts)).unwrap();
    let actual = pager.cfi_create(point, 32, None).unwrap();
    assert_eq!(actual, expected);
    assert_eq!(pager.cfi_resolve(&actual, None).unwrap(), point);
    assert!(pager.chapter_statistics().peak_parse_workspace_bytes <= opts.workspace_budget);
}

#[test]
fn source_lifetime_extends_through_embedded_fonts_but_ends_before_render() {
    use exreader_reflow::{FontInput, FontSet, render_page};
    let file = include_bytes!("../../../../tests/fixtures/font-book.epub");
    let mut archive = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut padded = ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).unwrap();
        padded.start_file(file.name(), stored).unwrap();
        std::io::copy(&mut file, &mut padded).unwrap();
    }
    padded.start_file("Unused/padding.bin", stored).unwrap();
    let chunk = vec![0u8; 32768];
    for _ in 0..256 {
        padded.write_all(&chunk).unwrap();
    }
    let (input, state) = source(padded.finish().unwrap().into_inner(), 31);
    let len = input.bytes.len();
    let publication = Publication::open_source(input).unwrap();
    assert!(state.bytes.load(Ordering::SeqCst) < len / 4);
    assert_eq!(publication.parts().len(), 2);
    let doc = publication.load(0).unwrap();
    assert_eq!(doc.text(), "A\nA\nA\nA");
    drop(publication);
    assert_eq!(state.drops.load(Ordering::SeqCst), 0);
    let font_idx = doc
        .resources()
        .iter()
        .position(|r| r.path == "OPS/Fonts/regular.ttf")
        .unwrap();
    assert!(doc.resource_bytes(font_idx).unwrap().len() > 100);
    let primary = include_bytes!("../../../../tests/fixtures/fonts/primary.ttf");
    let font = FontSet::create(&[FontInput::from_vec(primary.to_vec(), 0)]).unwrap();
    let layout =
        Layout::create_ex(&doc, Some(Arc::new(font)), &LayoutConfig::default(), None).unwrap();
    assert_eq!(layout.font().unwrap().count(), 4);
    assert!(state.bytes.load(Ordering::SeqCst) < len / 2);
    drop(doc);
    assert_eq!(state.drops.load(Ordering::SeqCst), 1);
    let bitmap = render_page(&layout, None, 0).unwrap();
    assert!(bitmap.pixels.iter().any(|&v| v != 255));
}

#[test]
fn lazy_host_session_copies_options_preserves_lru_and_drops_once() {
    use exreader_core::text::Direction;
    use exreader_reflow::{Part, Session};
    let calls = Arc::new([const { AtomicUsize::new(0) }; 4]);
    let captured = Arc::clone(&calls);
    let parts = (0..4)
        .map(|i| Part {
            id: i.to_string(),
            path: format!("units/{i}.unit"),
            linear: i != 3,
        })
        .collect();
    let publication = Publication::create(
        "Host",
        parts,
        Direction::Auto,
        Arc::new(move |part| {
            captured[part].fetch_add(1, Ordering::SeqCst);
            if part == 2 {
                return Err(Error::format("Unavailable chapter"));
            }
            Ok(Arc::new(parse_txt(format!("text {part}").as_bytes())?))
        }),
        None,
    )
    .unwrap();
    let mut cfg = config();
    cfg.user_css = Some("*{font-size:17px;color:#123456}".into());
    for cap in [0, 65] {
        assert_eq!(
            Session::create(publication.clone(), None, &cfg, cap)
                .unwrap_err()
                .status,
            Status::Argument
        );
    }
    let mut session = Session::create(publication.clone(), None, &cfg, 2).unwrap();
    drop(publication);
    cfg.user_css = None;
    assert!(calls.iter().all(|v| v.load(Ordering::SeqCst) == 0));
    let (doc, layout) = session.get(0, None).unwrap();
    let size = doc.memory_size() + layout.memory_size();
    assert_eq!(layout.glyphs()[0].color, 0x1234_56ff);
    assert_eq!(session.cached_bytes(), size);
    session.get(1, None).unwrap();
    session.get(0, None).unwrap();
    assert_eq!(session.get(2, None).unwrap_err().status, Status::Format);
    assert_eq!(session.cached(), 2);
    session.get(3, None).unwrap();
    session.get(0, None).unwrap();
    session.get(1, None).unwrap();
    assert_eq!(
        calls.each_ref().map(|x| x.load(Ordering::SeqCst)),
        [1, 2, 1, 1]
    );
    session.set_budget(1);
    assert_eq!(session.cached(), 0);
    assert_eq!(session.get(0, None).unwrap_err().status, Status::Limit);
    assert_eq!(Arc::strong_count(&calls), 2);
    drop(session);
    assert_eq!(Arc::strong_count(&calls), 1);
}

#[test]
fn cascading_styles_obey_depth_and_chapter_limits() {
    let nested = format!(
        "{}p {{ color:green }}{}",
        "@media screen {".repeat(64),
        "}".repeat(64)
    );
    let many = format!("{}p {{ color:green }}", "p,".repeat(20_000));
    for css in [nested, many] {
        let body =
            format!("<html><head><style>{css}</style></head><body><p>Text</p></body></html>");
        let (input, _) = source(book(&body, "<html/>", 0), 127);
        let publication = Publication::open_source(input).unwrap();
        let opts = ChapterOptions {
            workspace_budget: 3 * MIB,
            ..ChapterOptions::default()
        };
        assert_eq!(
            Pager::create_publication_chapter(&publication, 0, None, &config(), Some(opts))
                .unwrap_err()
                .status,
            Status::Limit
        );
    }
}

#[test]
fn lazy_stylesheet_load_checks_workspace_before_inflating() {
    let body = "<html><head><link rel='stylesheet' href='book.css'/></head><body><p>Text</p></body></html>";
    let css = "/*".to_owned() + &"x".repeat(4 * MIB) + "*/p {color:green}";
    let (input, _) = source(book_with_styles(body, "<html/>", 0, Some(&css)), 127);
    let publication = Publication::open_source(input).unwrap();
    let opts = ChapterOptions {
        workspace_budget: 3 * MIB,
        ..ChapterOptions::default()
    };
    assert_eq!(
        Pager::create_publication_chapter(&publication, 0, None, &config(), Some(opts))
            .unwrap_err()
            .status,
        Status::Limit
    );
    let cfg = LayoutConfig {
        document_css: false,
        ..config()
    };
    let mut pager =
        Pager::create_publication_chapter(&publication, 0, None, &cfg, Some(opts)).unwrap();
    assert!(pager.next(None).unwrap().is_some());
}
