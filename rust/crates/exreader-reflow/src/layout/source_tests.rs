// SPDX-License-Identifier: MIT
use super::{
    Arc, BorrowedFlowSource, Control, Cow, Document, DocumentFlowSource, Error, FlowBuilder,
    FlowSource, Format, LayoutConfig, Limits, NodeKind, StyleSheet, check_document_items,
};
use crate::Pager;

#[test]
fn document_item_limits_apply_to_each_array_independently() {
    let max = Limits::MAX_ITEMS;
    let exceeded = Err(Error::limit("Whole-document layout exceeds item limits"));
    assert_eq!(check_document_items([max - 1; 4], [1; 4], max), Ok(()));
    for index in 0..4 {
        let mut extra = [0; 4];
        extra[index] = 1;
        assert_eq!(check_document_items([max; 4], extra, max), exceeded);
        extra[index] = usize::MAX;
        assert_eq!(check_document_items([1; 4], extra, max), exceeded);
    }
}

#[test]
fn document_collection_checks_the_first_page_and_preserves_independent_paging() {
    let html = b"<html><body><p>AB</p><p>CD</p><p>E</p></body></html>";
    let doc = Arc::new(exreader_formats::open_memory(Format::Html, html).unwrap());
    let cfg = LayoutConfig {
        user_css: Some("p{margin:0;page-break-after:always}".into()),
        ..LayoutConfig::default()
    };
    // Exercise the real collector with small limits, without allocating
    // millions of glyphs. The first page has two and the document has five.
    let flow = || FlowBuilder::from_document_stream(doc.clone(), None, &cfg, None).unwrap();
    let exceeded = Error::limit("Whole-document layout exceeds item limits");
    assert_eq!(flow().run(None, Some(1)).unwrap_err(), exceeded);
    assert_eq!(flow().run(None, Some(4)).unwrap_err(), exceeded);
    let all = flow().run(None, Some(5)).unwrap();
    assert_eq!(all.glyphs().len(), 5);
    let stop = Control::with_cancel(&|| true);
    assert_eq!(
        flow().run(Some(&stop), Some(1)).unwrap_err(),
        Error::cancelled()
    );
    let mut pager = Pager::create(doc, None, &cfg).unwrap();
    for count in [2, 2, 1] {
        assert_eq!(pager.next(None).unwrap().unwrap().glyphs().len(), count);
    }
    assert!(pager.next(None).unwrap().is_none());
}

#[test]
fn cancelled_ruby_collection_can_retry_without_a_partial_annotation() {
    let html = format!(
        "<p><ruby>A<rt>B</rt>{}</ruby></p>",
        "<rp>(</rp>".repeat(512)
    );
    let doc = Arc::new(exreader_formats::open_memory(Format::Html, html.as_bytes()).unwrap());
    let flow =
        FlowBuilder::from_document_stream(doc, None, &LayoutConfig::default(), None).unwrap();
    let node = (0..flow.source.node_count())
        .find(|&n| flow.is_ruby(n))
        .unwrap();
    let mut atoms = Vec::new();
    let calls = std::cell::Cell::new(0);
    let stop = || {
        calls.set(calls.get() + 1);
        calls.get() == 2
    };
    assert_eq!(
        flow.collect_inline_node(node, &mut atoms, Some(&Control::with_cancel(&stop))),
        Err(Error::cancelled())
    );
    assert!(atoms.is_empty());
    flow.collect_inline_node(node, &mut atoms, None).unwrap();
    assert_eq!(atoms.len(), 1);
}

#[test]
fn definite_checks_respect_width_cancellation_and_page_workspace() {
    let html = b"<div style='width:100px'><p style='padding:20px'>A</p></div>";
    let doc = Arc::new(exreader_formats::open_memory(Format::Html, html).unwrap());
    let mut flow =
        FlowBuilder::from_document_stream(doc, None, &LayoutConfig::default(), None).unwrap();
    let node = (0..flow.source.node_count())
        .find(|&n| {
            flow.source
                .name(n)
                .is_some_and(|tag| super::local_name(&tag) == "div")
        })
        .unwrap();
    let style = flow.source.style(node);
    let initial = flow.continuation_bytes();
    flow.measure_definite(node, 100., style, None).unwrap();
    let retained = flow.definite_checks.bytes();
    assert!(retained > 0 && retained < 1024);
    assert_eq!(flow.continuation_bytes(), initial + retained);
    let stop = Control::with_cancel(&|| true);
    assert_eq!(
        flow.measure_definite(node, 100., style, Some(&stop)),
        Err(Error::cancelled())
    );
    for _ in 0..2 {
        assert_eq!(
            flow.measure_definite(node, 30., style, None),
            Err(Error::argument("CSS leaves no content width"))
        );
    }
    flow.next_stream_page(None).unwrap().unwrap();
    assert_eq!(flow.definite_checks.bytes(), 0);
}

#[test]
fn raw_line_buffers_charge_retained_capacity_until_replay() {
    use super::{InlineRun, LineScan, PendingLines, RawLines, SourceBreak, style_heap};

    let doc = Arc::new(exreader_formats::open_memory(Format::Html, b"<p>A</p>").unwrap());
    let mut flow =
        FlowBuilder::from_document_stream(doc, None, &LayoutConfig::default(), None).unwrap();
    let checkpoint = flow.checkpoint();
    let initial = flow.continuation_bytes();
    let input = PendingLines {
        raw: String::with_capacity(8192),
        run: InlineRun {
            text: String::with_capacity(4096),
            node: 0,
            source_start: 0,
            source_end: 0,
            style: flow.source.style(0).clone(),
        },
        scan: LineScan::default(),
        more: true,
    };
    let breaks = Vec::with_capacity(256);
    let retained = size_of::<RawLines>()
        + breaks.capacity() * size_of::<SourceBreak>()
        + size_of::<PendingLines>()
        + input.raw.capacity()
        + input.run.text.capacity()
        + style_heap(&input.run.style);
    flow.raw_lines = Some(Box::new(RawLines {
        node: 0,
        breaks,
        han: false,
        ascii_prose: false,
        pending: Some(Box::new(input)),
    }));
    assert_eq!(flow.continuation_bytes(), initial + retained);
    flow.restore_checkpoint(checkpoint);
    assert_eq!(flow.continuation_bytes(), initial);
}

#[test]
fn resident_source_borrows_raw_text_unless_html_needs_line_folding() {
    for (format, text) in [
        (Format::Epub, "First\r\nSecond"),
        (Format::Mobi, "First\nSecond"),
        (Format::Html, "First Second"),
        (Format::Html, "First\r\nSecond"),
    ] {
        let mut doc = Document::new_empty(format);
        let node = doc
            .push_node(None, None, NodeKind::Text, None, Some(text.to_owned()))
            .unwrap();
        let styles = StyleSheet {
            styles: Vec::new(),
            font_rules: Vec::new(),
        };
        let source = DocumentFlowSource::borrowed(&doc, styles);
        let nested = BorrowedFlowSource(&source);
        let raw = nested.raw_text(node).unwrap();
        if format == Format::Html && text.contains('\n') {
            assert_eq!(raw, "First  Second");
            assert!(matches!(raw, Cow::Owned(_)));
        } else {
            assert!(matches!(raw, Cow::Borrowed(_)));
            assert!(std::ptr::eq(
                raw.as_ref(),
                doc.nodes()[node].text.as_deref().unwrap()
            ));
        }
    }
}
