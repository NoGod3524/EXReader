// SPDX-License-Identifier: MIT

//! Streaming chapter index/window contracts derived from
//! `tests/test_chapter_window.c` and `tests/test_chapter_bounds.c`.

use exreader_core::document::{Document, DocumentInput, NodeKind};
use exreader_core::error::{Control, Format, Status};
use exreader_formats::chapter::{
    ChapterIndex, ChapterSource, ChapterTextReader, SliceChapterSource,
};
use exreader_formats::xml::parse_xml_chapter;

fn snapshot(xml: &str) -> Document {
    let mut doc = Document::new_empty(Format::Epub);
    doc.resources.push(exreader_core::document::Resource {
        id: "ch".to_owned(),
        path: "OPS/ch.xhtml".to_owned(),
        media_type: "application/xhtml+xml".to_owned(),
        properties: String::new(),
        data: None,
    });
    parse_xml_chapter(&mut doc, xml.as_bytes(), 0, true, true, "html", None).unwrap();
    doc.finish_projection().unwrap();
    doc
}

fn index_xml(xml: &str, chunk: usize) -> ChapterIndex {
    let mut source = SliceChapterSource::new(xml.as_bytes().to_vec(), chunk);
    ChapterIndex::parse(&mut source, 32 * 1024 * 1024, None).unwrap()
}

fn find_id(doc: &Document, id: &str) -> usize {
    doc.nodes()
        .iter()
        .position(|n| n.attribute("id") == Some(id))
        .unwrap()
}

fn subtree_end_index(index: &ChapterIndex, node: usize) -> usize {
    let mut current = node;
    while current < index.node_count() {
        if let Some(next) = index.next_sibling(current) {
            return next;
        }
        match index.parent(current) {
            Some(parent) => current = parent,
            None => break,
        }
    }
    index.node_count()
}

#[test]
fn long_projection_reuses_the_decoded_node_until_the_workspace_shrinks() {
    let raw = "甲乙  abc ".repeat(16000);
    let xml = format!("<html><body><p>Prefix</p><p>{raw}</p><p>End</p></body></html>");
    let index = index_xml(&xml, 1024);
    let node = index.text_node_at(1024).unwrap();
    let (start, end) = index.projected_range(node).unwrap();
    let open = || -> exreader_core::error::Result<Box<dyn ChapterSource>> {
        Ok(Box::new(SliceChapterSource::new(xml.as_bytes(), 1024)))
    };
    let mut reader = ChapterTextReader::new(1024, 1024 * 1024).unwrap();
    let first = reader
        .projected_slice(&index, node, start..start + 6, open, None)
        .unwrap();
    assert_eq!(first, "甲乙");
    let stats = reader.stats();
    // Only the projection remains in the reader. The caller owns the source,
    // chapter index and returned slice separately.
    assert_eq!(stats.retained, end - start);
    // Plain UTF-8 projects directly from the source window without copying
    // another complete decoded node.
    assert_eq!(stats.peak, raw.len() + stats.retained);

    // Enough for the cached result and a slice, too little to decode it again.
    reader.set_workspace(stats.retained + 16).unwrap();
    for (range, expected) in [
        (end - 3..end, "abc"),
        (start..start + 5, "甲"),
        (start + 1..start + 6, ""),
        (start + 6..start + 10, " abc"),
    ] {
        let part = reader
            .projected_slice(&index, node, range, open, None)
            .unwrap();
        assert_eq!(part, expected);
    }
    let stop = Control::with_cancel(&|| true);
    let err = reader
        .projected_slice(&index, node, start..start + 6, open, Some(&stop))
        .unwrap_err();
    assert_eq!(err.status, Status::Cancelled);
    let err = reader
        .projected_slice(&index, node, start - 1..end, open, None)
        .unwrap_err();
    assert_eq!(err.status, Status::Argument);
    reader.set_workspace(8192).unwrap();
    assert_eq!(reader.stats().retained, 0);
    let next = index.text_node_at(index.text_size() - 1).unwrap();
    let no_reopen = || -> exreader_core::error::Result<Box<dyn ChapterSource>> {
        panic!("The next node should use the same decoder")
    };
    let last = reader.text(&index, next, true, no_reopen, None).unwrap();
    assert_eq!(last, "End");
    let err = reader
        .projected_slice(&index, node, start..start + 6, open, None)
        .unwrap_err();
    assert_eq!(err.status, Status::Limit);
    reader.set_workspace(1024 * 1024).unwrap();
    let replay = reader
        .projected_slice(&index, node, start..start + 6, open, None)
        .unwrap();
    assert_eq!(replay, first);
}

#[test]
fn long_projection_preserves_prefetched_xml_and_releases_its_prefix() {
    let body = "ab  cd ".repeat(32768);
    let xml = format!("<html><body><p>First</p><p>{body}</p><p>Last</p></body></html>");
    let index = index_xml(&xml, 4096);
    let first = index.text_node_at(0).unwrap();
    let middle = index.text_node_at(100).unwrap();
    let last = index.text_node_at(index.text_size() - 1).unwrap();
    let open = || -> exreader_core::error::Result<Box<dyn ChapterSource>> {
        Ok(Box::new(SliceChapterSource::new(xml.as_bytes(), 4096)))
    };
    let mut reader = ChapterTextReader::new(4 * 1024 * 1024, 8 * 1024 * 1024).unwrap();
    let part = reader
        .projected_slice(&index, first, 0..2, open, None)
        .unwrap();
    assert_eq!(part, "Fi");
    // A short run keeps its large read-ahead buffer in place.
    let window = xml.len() - index.source_range(first).unwrap().0;
    assert_eq!(reader.stats().retained, window + "First".len());

    let (start, end) = index.projected_range(middle).unwrap();
    let part = reader
        .projected_slice(&index, middle, start..start + 5, open, None)
        .unwrap();
    assert_eq!(part, "ab cd");
    let tail = xml.len() - index.source_range(middle).unwrap().1;
    let stats = reader.stats();
    assert_eq!(stats.retained, end - start + tail);
    assert_eq!(stats.peak, window + stats.retained);
    assert_eq!(reader.text(&index, last, true, open, None).unwrap(), "Last");
    assert_eq!(reader.stats().loaded, 1);
    assert_eq!(
        reader.text(&index, middle, false, open, None).unwrap(),
        body
    );
    assert_eq!(reader.stats().loaded, 2);
}

#[test]
fn tightened_budget_keeps_a_node_that_straddles_the_prefetched_tail() {
    const KIB: usize = 1024;
    let first = "A".repeat(48 * KIB);
    let next = "B".repeat(2 * KIB);
    // Place the next node 1 KiB before the end of a 64 KiB window.
    let gap = "x".repeat(15 * KIB - "</p><!----><p>".len());
    let rest = "C".repeat(70 * KIB);
    let xml =
        format!("<html><body><p>{first}</p><!--{gap}--><p>{next}</p><p>{rest}</p></body></html>");
    let index = index_xml(&xml, 4096);
    let a = index.text_node_at(0).unwrap();
    let b = index.text_node_at(first.len() + 1).unwrap();
    let open = || -> exreader_core::error::Result<Box<dyn ChapterSource>> {
        Ok(Box::new(SliceChapterSource::new(xml.as_bytes(), 4096)))
    };
    let mut reader = ChapterTextReader::new(64 * KIB, 256 * KIB).unwrap();
    let part = reader.projected_slice(&index, a, 0..2, open, None).unwrap();
    assert_eq!(part, "AA");
    assert_eq!(reader.stats().retained, 64 * KIB);
    // With 16 KiB still prefetched, at most 56 KiB can be allocated while
    // copying the overlap. The 2 KiB text node must still be read in full.
    reader.set_workspace(72 * KIB).unwrap();
    assert_eq!(reader.text(&index, b, true, open, None).unwrap(), next);
    assert_eq!(reader.stats().retained, 56 * KIB);
    assert_eq!(reader.stats().loaded, 2);
}

#[test]
fn index_matches_snapshot_projection_and_attributes() {
    let xml = "<html xmlns='http://www.w3.org/1999/xhtml' xmlns:e='http://www.idpf.org/2007/ops'><head><style>p{color:red}</style><link rel='stylesheet' href='book.css'/></head><body xml:lang='zh' class='outer'><p id='before'>not\u{3000}retained&#160;here</p><section class='inner'><p id='selected'>\u{3000}&#160;中 \u{3000}<!--join-->&#160; 文 <em> A\u{3000}&#160; &amp; B </em> tail</p><p id='next' e:type='footnote'>second<br/>line</p></section><p id='after'>not retained either</p><style>body .inner p{font-size:20px}</style></body></html>";
    let doc = snapshot(xml);
    for chunk in [1, 3, 17, 32768] {
        let index = index_xml(xml, chunk);
        assert_eq!(
            index.node_count(),
            doc.nodes().len(),
            "chunk={chunk} node count: index={:?} snapshot={:?}",
            (0..index.node_count())
                .map(|i| (
                    index.kind(i),
                    index.name(i).map(str::to_owned),
                    index.parent(i)
                ))
                .collect::<Vec<_>>(),
            doc.nodes().iter().map(|n| n.kind).collect::<Vec<_>>()
        );
        assert_eq!(index.text_size(), doc.text().len());
        for i in 0..index.node_count() {
            let n = &doc.nodes()[i];
            assert_eq!(index.kind(i), Some(n.kind), "node {i} kind");
            assert_eq!(index.name(i), n.name.as_deref(), "node {i} name");
            assert_eq!(index.parent(i), n.parent, "node {i} parent");
            assert_eq!(
                index.projected_range(i),
                n.start.zip(n.end),
                "node {i} range"
            );
            assert_eq!(
                index.attributes(i),
                n.attributes.as_slice(),
                "node {i} attrs"
            );
        }
        // CSS declaration text remains available to style cascades.
        let style_nodes: Vec<usize> = (0..index.node_count())
            .filter(|&i| index.name(i).is_some_and(|n| n.ends_with("style")))
            .collect();
        assert_eq!(style_nodes.len(), 2);
        let first_style_text: String = (0..index.node_count())
            .filter(|&i| index.parent(i).is_some_and(|p| p == style_nodes[0]))
            .filter_map(|i| index.style_text(i))
            .collect();
        assert!(first_style_text.contains("p{color:red}"));
    }
}

#[test]
fn window_selection_matches_global_text_and_limits() {
    let xml = "<html xmlns='http://www.w3.org/1999/xhtml' xmlns:e='http://www.idpf.org/2007/ops'><head><style>p{color:red}</style><link rel='stylesheet' href='book.css'/></head><body xml:lang='zh' class='outer'><p id='before'>not\u{3000}retained&#160;here</p><section class='inner'><p id='selected'>\u{3000}&#160;中 \u{3000}<!--join-->&#160; 文 <em> A\u{3000}&#160; &amp; B </em> tail</p><p id='next' e:type='footnote'>second<br/>line</p></section><p id='after'>not retained either</p><style>body .inner p{font-size:20px}</style></body></html>";
    let doc = snapshot(xml);
    let index = index_xml(xml, 32768);
    let first = find_id(&doc, "selected");
    let last = subtree_end_index(&index, first);
    let metadata = Document::create(&DocumentInput::default()).unwrap_or_else(|_| {
        let mut m = Document::new_empty(Format::Epub);
        m.resources.clone_from(&doc.resources);
        m.chapters.clone_from(&doc.chapters);
        m
    });
    for chunk in [1, 3, 17, 32768] {
        let mut source = SliceChapterSource::new(xml.as_bytes().to_vec(), chunk);
        let window = index
            .load_window(
                &metadata,
                first,
                last,
                true,
                &mut source,
                8 * 1024 * 1024,
                None,
            )
            .unwrap();
        assert_eq!(source.delivered(), xml.len());
        assert_eq!(window.global_nodes.len(), window.document.nodes().len());
        assert!(window.memory_bytes <= 8 * 1024 * 1024);
        assert_eq!(
            window.document.text(),
            &doc.text()[window.text_base..window.text_base + window.document.text().len()]
        );
        assert_eq!(
            window.document.text().len(),
            doc.nodes()[first].end.unwrap() - doc.nodes()[first].start.unwrap()
        );
        for (local, &global) in window.global_nodes.iter().enumerate() {
            assert!(global < index.node_count());
            assert_eq!(
                window.document.nodes()[local].kind,
                doc.nodes()[global].kind
            );
            if global >= first && global < last && doc.nodes()[global].kind == NodeKind::Text {
                assert_eq!(
                    window.document.nodes()[local]
                        .start
                        .map(|v| v + window.text_base),
                    doc.nodes()[global].start
                );
                assert_eq!(
                    window.document.nodes()[local]
                        .end
                        .map(|v| v + window.text_base),
                    doc.nodes()[global].end
                );
            }
        }
    }
    let mut source = SliceChapterSource::new(xml.as_bytes().to_vec(), 7);
    assert_eq!(
        index
            .load_window(&metadata, first, last, true, &mut source, 1, None)
            .unwrap_err()
            .status,
        Status::Limit
    );
    let mut source = SliceChapterSource::new(xml.as_bytes().to_vec(), 7);
    let cancelled = Control::with_cancel(&|| true);
    assert_eq!(
        index
            .load_window(
                &metadata,
                first,
                last,
                true,
                &mut source,
                8 * 1024 * 1024,
                Some(&cancelled)
            )
            .unwrap_err()
            .status,
        Status::Cancelled
    );
}

#[test]
fn large_text_window_and_style_only_reject_or_stream() {
    let size = 1024 * 1024;
    let xml = format!(
        "<html><body><p>{}</p><p>next</p></body></html>",
        "x".repeat(size)
    );
    let mut source = SliceChapterSource::new(xml.into_bytes(), 32768);
    let index = ChapterIndex::parse(&mut source, 32 * 1024 * 1024, None).unwrap();
    let p = index
        .first_child(3)
        .expect("html/body should have paragraph children");
    let text = index.first_child(p).expect("paragraph text node");
    let last = subtree_end_index(&index, p);
    let mut metadata = Document::new_empty(Format::Epub);
    metadata.resources.push(exreader_core::document::Resource {
        id: "ch".to_owned(),
        path: "OPS/ch.xhtml".to_owned(),
        media_type: "application/xhtml+xml".to_owned(),
        properties: String::new(),
        data: None,
    });
    metadata.chapters.push(exreader_core::document::Chapter {
        id: "ch".to_owned(),
        path: "OPS/ch.xhtml".to_owned(),
        root: 1,
        resource: Some(0),
        in_spine: true,
        linear: true,
    });
    let xml_bytes = {
        format!(
            "<html><body><p>{}</p><p>next</p></body></html>",
            "x".repeat(size)
        )
        .into_bytes()
    };
    let mut source = SliceChapterSource::new(xml_bytes.clone(), 32768);
    assert_eq!(
        index
            .load_window(&metadata, p, last, true, &mut source, 512 * 1024, None)
            .unwrap_err()
            .status,
        Status::Limit
    );
    let mut source = SliceChapterSource::new(xml_bytes.clone(), 32768);
    let window = index
        .load_window(&metadata, p, last, false, &mut source, 512 * 1024, None)
        .unwrap();
    assert!(window.document.nodes()[text].text.is_none());
    assert!(window.memory_bytes < 512 * 1024);
    let next_p = index.next_sibling(p).unwrap();
    let next_last = subtree_end_index(&index, next_p);
    let mut source = SliceChapterSource::new(xml_bytes, 32768);
    let window = index
        .load_window(
            &metadata,
            next_p,
            next_last,
            true,
            &mut source,
            512 * 1024,
            None,
        )
        .unwrap();
    assert_eq!(window.document.text(), "next");
    assert_eq!(window.text_base, size + 1);
    assert!(window.memory_bytes < 512 * 1024);
}

#[test]
fn source_fail_cancel_and_malformed_xml() {
    let xml = "<html><body><p id='p'>text &amp; more</p></body></html>";
    let mut source = SliceChapterSource::new(xml.as_bytes().to_vec(), 66);
    let index = ChapterIndex::parse(&mut source, 1024 * 1024, None).unwrap();
    let p = (0..index.node_count())
        .find(|&i| index.attribute(i, "id") == Some("p"))
        .unwrap();
    let last = subtree_end_index(&index, p);
    let metadata = Document::new_empty(Format::Epub);
    let mut source = SliceChapterSource::new(xml.as_bytes().to_vec(), 7).with_fail_after(Some(1));
    assert_eq!(
        index
            .load_window(&metadata, p, last, true, &mut source, 1024 * 1024, None)
            .unwrap_err()
            .status,
        Status::Io
    );
    for bad in [
        "<html><body><p>text</body></html>",
        "<!DOCTYPE html [<!ENTITY local 'text'>]><html><body><p>&local;</p></body></html>",
    ] {
        let mut source = SliceChapterSource::new(bad.as_bytes().to_vec(), 7);
        assert_eq!(
            ChapterIndex::parse(&mut source, 1024 * 1024, None)
                .unwrap_err()
                .status,
            Status::Format,
            "{bad}"
        );
    }
    let calls = std::cell::Cell::new(0usize);
    let cancel = || {
        calls.set(calls.get() + 1);
        calls.get() > 1
    };
    let control = Control::with_cancel(&cancel);
    let mut source = SliceChapterSource::new(xml.as_bytes().to_vec(), 1);
    assert_eq!(
        ChapterIndex::parse(&mut source, 4 * 1024 * 1024, Some(&control))
            .unwrap_err()
            .status,
        Status::Cancelled
    );
}

struct Generated {
    len: usize,
    pos: usize,
    reads: usize,
}
impl Generated {
    const HEAD: &'static [u8] = b"<html><body><p>";
    const TAIL: &'static [u8] = b"</p><p>tail</p></body></html>";
    fn new(len: usize) -> Self {
        Self {
            len,
            pos: 0,
            reads: 0,
        }
    }
    fn total(&self) -> usize {
        Self::HEAD.len() + self.len + Self::TAIL.len()
    }
}
impl ChapterSource for Generated {
    fn read_chunk(
        &mut self,
        buf: &mut [u8],
        _: Option<&Control<'_>>,
    ) -> exreader_core::error::Result<usize> {
        assert!(buf.len() <= 32768);
        self.reads += 1;
        let done = self.pos;
        if self.pos < Self::HEAD.len() {
            let n = buf.len().min(Self::HEAD.len() - self.pos);
            buf[..n].copy_from_slice(&Self::HEAD[self.pos..self.pos + n]);
            self.pos += n;
        } else if self.pos < Self::HEAD.len() + self.len {
            let n = buf.len().min(Self::HEAD.len() + self.len - self.pos);
            buf[..n].fill(b'x');
            self.pos += n;
        } else {
            let at = self.pos - Self::HEAD.len() - self.len;
            let n = buf.len().min(Self::TAIL.len() - at);
            buf[..n].copy_from_slice(&Self::TAIL[at..at + n]);
            self.pos += n;
        }
        Ok(self.pos - done)
    }
}

#[test]
fn generated_large_streams_never_buffer_unselected_text() {
    let metadata = Document::new_empty(Format::Epub);
    for mib in [50, 100] {
        let len = mib * 1024 * 1024;
        let mut source = Generated::new(len);
        let budget = 256 * 1024;
        let index = ChapterIndex::parse(&mut source, budget, None).unwrap();
        assert_eq!(source.pos, source.total());
        assert_eq!(index.node_count(), 8);
        assert_eq!(index.text_size(), len + 5);
        assert!(index.peak_bytes() <= budget);
        let peak = index.peak_bytes();
        let mut retry = Generated::new(len);
        assert_eq!(
            ChapterIndex::parse(&mut retry, peak - 1, None)
                .unwrap_err()
                .status,
            Status::Limit
        );
        for (first, project) in [(4, false), (6, true)] {
            let mut replay = Generated::new(len);
            let view = index
                .load_window(
                    &metadata,
                    first,
                    first + 2,
                    project,
                    &mut replay,
                    budget,
                    None,
                )
                .unwrap();
            assert_eq!(replay.pos, replay.total());
            if project {
                assert_eq!(view.text_base, len + 1);
                assert_eq!(view.document.text(), "tail");
            } else {
                assert!(view.document.nodes[5].text.is_none());
            }
            assert!(view.peak_bytes <= budget);
            println!(
                "XML {mib} MiB reads={} bytes={} index={} peak={} view={} view_peak={}",
                source.reads,
                source.pos,
                index.memory_bytes(),
                peak,
                view.memory_bytes,
                view.peak_bytes
            );
        }
    }
}

#[test]
fn chunked_projection_utf8_and_rejected_callbacks() {
    let xml = format!(
        "<html><body><p>{}😀 é&amp;字</p><p>Second</p></body></html>",
        "x".repeat(8187)
    );
    let doc = snapshot(&xml);
    let index = index_xml(&xml, 1);
    let mut result = String::new();
    let mut source = SliceChapterSource::new(xml.as_bytes(), 3);
    index
        .read_projected_text(
            &doc,
            0,
            doc.text().len(),
            true,
            &mut source,
            256 * 1024,
            |s| {
                result.push_str(s);
                Ok(())
            },
            None,
        )
        .unwrap();
    assert_eq!(result, doc.text());
    let mut bad = SliceChapterSource::new(xml.as_bytes(), 7);
    assert_eq!(
        index
            .read_projected_text(
                &doc,
                8188,
                8190,
                true,
                &mut bad,
                256 * 1024,
                |_| Ok(()),
                None
            )
            .unwrap_err()
            .status,
        Status::Argument
    );
    let mut source = SliceChapterSource::new(xml.as_bytes(), 7);
    assert_eq!(
        index
            .read_projected_text(
                &doc,
                0,
                10,
                true,
                &mut source,
                256 * 1024,
                |_| Err(exreader_core::error::Error::io("sink")),
                None
            )
            .unwrap_err()
            .status,
        Status::Io
    );
}

#[test]
fn visiting_small_batches_replays_only_twice_and_retains_late_styles() {
    use std::fmt::Write as _;
    let mut xml = String::from(
        "<html xmlns='http://www.w3.org/1999/xhtml'><head><style>p{color:red}</style><link rel='stylesheet' href='book.css'/></head><body xml:lang='en'><section class='outer'>",
    );
    for i in 0..60 {
        write!(xml, "<p id='p{i}'>word <em>text</em> tail</p>").unwrap();
    }
    xml.push_str("</section><aside class='late'><section lang='fr'><style>body .outer p{font-size:20px}</style></section></aside></body></html>");
    let doc = snapshot(&xml);
    let index = index_xml(&xml, 7);
    let budget = 256 * 1024;
    for batch in [1, 32] {
        let (mut reads, mut calls) = (0, 0);
        let mut seen = vec![false; doc.nodes.len()];
        index
            .visit_windows(
                &doc,
                batch,
                || {
                    reads += 1;
                    Ok(SliceChapterSource::new(xml.as_bytes().to_vec(), 7))
                },
                budget,
                None,
                |w| {
                    calls += 1;
                    assert!(w.memory_bytes <= budget && w.peak_bytes <= budget);
                    assert!(w.global_nodes.windows(2).all(|w| w[0] < w[1]));
                    let mut declarations = 0;
                    for (i, &global) in w.global_nodes.iter().enumerate() {
                        seen[global] = true;
                        let a = &w.document.nodes[i];
                        let b = &doc.nodes[global];
                        assert_eq!(
                            (a.kind, &a.name, &a.attributes),
                            (b.kind, &b.name, &b.attributes)
                        );
                        assert_eq!(a.parent.map(|j| w.global_nodes[j]), b.parent);
                        if let Some(t) = &a.text {
                            assert_eq!(Some(t), b.text.as_ref());
                            declarations += 1;
                        }
                    }
                    assert_eq!(declarations, 2);
                    Ok(())
                },
            )
            .unwrap();
        assert!(seen.into_iter().all(|x| x));
        assert_eq!(reads, 2);
        assert!(calls > 1);
    }
    for fail_reader in [false, true] {
        let (mut reads, mut calls) = (0, 0);
        let err = index
            .visit_windows(
                &doc,
                1,
                || {
                    reads += 1;
                    Ok(SliceChapterSource::new(xml.as_bytes().to_vec(), 7)
                        .with_fail_after((fail_reader && reads == 2).then_some(xml.len() / 14)))
                },
                budget,
                None,
                |_| {
                    calls += 1;
                    if !fail_reader && calls == 2 {
                        return Err(exreader_core::error::Error::io("sink failure"));
                    }
                    Ok(())
                },
            )
            .unwrap_err();
        assert_eq!(err.status, Status::Io);
        assert_eq!(reads, 2);
        assert!(calls >= 2);
    }
}

#[test]
fn chunk_boundary_preserves_scalars_and_crlf_and_rejects_malformed_input() {
    for suffix in ["😀😀", "\r\n", "\r\r", "\r字"] {
        let xml = format!(
            "<html><body><p>{}{suffix}tail</p></body></html>",
            "A".repeat(8187)
        );
        let doc = snapshot(&xml);
        for chunk in [1, 7, 8192] {
            let index = index_xml(&xml, chunk);
            assert_eq!(index.text_size(), doc.text().len());
        }
    }
    let mut invalid = vec![b'a'; 9000];
    invalid[..6].copy_from_slice(b"<html>");
    invalid[8000] = 0xff;
    assert_eq!(
        ChapterIndex::parse(&mut SliceChapterSource::new(invalid, 7), 256 * 1024, None)
            .unwrap_err()
            .status,
        Status::Encoding
    );
}

#[test]
fn compact_tree_preserves_all_fields_and_expands_once_across_threads() {
    use std::sync::{Arc, Barrier};
    let xml = format!(
        "<html xmlns='http://www.w3.org/1999/xhtml'><head><title>book</title></head><body>{}</body></html>",
        "<p xml:lang='zh' title='context'> Test <em>字😀</em> and end. </p>\n".repeat(500)
    );
    let mut doc = snapshot(&xml);
    let nodes = doc.nodes().to_vec();
    let text = doc.text().to_owned();
    let before = doc.memory_size();
    assert!(doc.nodes.compact());
    let compact = doc.memory_size();
    assert!(compact < before);
    let mut copy = doc.nodes.clone();
    assert!(doc.nodes.is_compact() && copy.is_compact());
    assert_eq!(doc.nodes.len(), nodes.len());
    assert_eq!(doc.text(), text);
    assert_eq!(doc.memory_size(), compact);
    assert_eq!(copy.as_slice(), nodes);
    copy[1].start = Some(usize::MAX);
    assert!(!copy.compact());
    assert_eq!(copy[1].start, Some(usize::MAX));
    assert!(doc.nodes.is_compact());
    let doc = Arc::new(doc);
    let barrier = Barrier::new(8);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                barrier.wait();
                assert_eq!(doc.nodes(), nodes);
                assert_eq!(doc.text(), text);
                assert!(doc.memory_size() > compact);
            });
        }
    });
    assert!(!doc.nodes.is_compact());
    assert_eq!(doc.nodes(), nodes);
}

#[test]
fn replay_depth_and_unselected_attribute_boundaries() {
    use std::fmt::Write as _;
    let metadata = Document::new_empty(Format::Epub);
    let replay = |index: &ChapterIndex, xml: &str| {
        index.load_window(
            &metadata,
            0,
            0,
            false,
            &mut SliceChapterSource::new(xml.as_bytes().to_vec(), 13),
            2 * 1024 * 1024,
            None,
        )
    };
    let xml = |n| format!("<html>{}{}</html>", "<g>".repeat(n), "</g>".repeat(n));
    let index = index_xml(&xml(255), 17);
    replay(&index, &xml(255)).unwrap();
    assert_eq!(replay(&index, &xml(256)).unwrap_err().status, Status::Limit);
    let index = index_xml("<html/>", 7);
    let mut xml = "<html".to_owned();
    for i in 0..256 {
        write!(xml, " a{i}='x'").unwrap();
    }
    replay(&index, &format!("{xml}/>")).unwrap();
    assert_eq!(
        replay(&index, &format!("{xml} a256='x'/>"))
            .unwrap_err()
            .status,
        Status::Limit
    );
}
