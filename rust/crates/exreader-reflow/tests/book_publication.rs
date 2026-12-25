// SPDX-License-Identifier: MIT
//! Native and reader-facing book publication contracts.
use exreader_core::error::{Format, Status};
use exreader_reflow::Publication;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures")
        .join(name)
}

#[test]
fn nested_fb2_sections_resume_and_keep_targets() {
    let xml = r##"<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">
    <body><section id="start"><title><p>Часть</p><p>一</p></title><p>First</p>
        <section><title><p>Nested</p></title><p><a href="#start">Back</a></p></section>
        <p>Resume</p></section><section><title><p>End</p></title></section></body>
    </FictionBook>"##;
    let doc = exreader_formats::parse_fb2(xml.as_bytes()).expect("eager");
    assert_eq!(doc.chapters().len(), 1);
    let book = Publication::open_memory(Format::Fb2, xml.as_bytes()).expect("publication");
    assert_eq!(book.parts().len(), 4);
    let nav = book.navigation(None).expect("directory");
    assert_eq!(nav.len(), 3);
    assert_eq!(nav[0].label, "Часть\n一");
    assert_eq!(nav[1].parent, Some(0));
    assert_eq!(nav[2].part, Some(3));
    assert_eq!(nav[2].parent, None);
    assert_eq!(book.load(2).expect("resume").text(), "Resume");
    let child = book.load(1).expect("child");
    assert_eq!(child.format(), Format::Fb2);
    assert_eq!(child.links()[0].href, "part0000.xhtml#start");
    for n in nav.iter() {
        assert_eq!(book.resolve_href(&n.base, &n.href).unwrap().part, n.part);
    }
}

#[test]
fn fb2_resources_follow_chapter_slices() {
    let book = Publication::open(fixture("rich.fb2")).expect("book");
    let doc = book.load(0).unwrap();
    let notes = book.load(1).unwrap();
    drop(book);
    assert!(notes.text().contains("Footnote text."));
    let image = doc
        .resources()
        .iter()
        .position(|r| r.media_type == "image/png")
        .expect("image");
    assert!(doc.resource_bytes(image).unwrap().starts_with(b"\x89PNG"));
}

#[test]
fn kf8_asset_export_and_reader_modes_are_independent() {
    for file in ["kf8-svg.azw3", "kf8-hybrid-svg.azw3"] {
        let export = Publication::open(fixture(file)).expect("directory");
        let reader = export.clone().require_renderable_images();
        let err = reader.load(0).expect_err("nested image unsupported");
        assert_eq!(err.status, Status::Unsupported);
        assert!(err.message.contains("KF8_SVG_BITMAP"));
        let doc = export.load(0).expect("preserve original flow");
        assert!(
            doc.resources()
                .iter()
                .any(|r| r.media_type == "image/svg+xml")
        );
    }
    let empty = Publication::open(fixture("kf8-zero-fragments.azw3")).unwrap();
    let err = empty.load(0).expect_err("empty chapter");
    assert_eq!(err.status, Status::Format);
    assert!(err.message.contains("KF8_EMPTY_SECTION"));
}

#[test]
fn classic_mobi_heading_navigation_preserves_anchor() {
    let html = b"<h1>First</h1><mbp:pagebreak/><h2 id='named'>Second</h2>";
    let mut bytes = vec![0; 94 + 244];
    bytes[60..68].copy_from_slice(b"BOOKMOBI");
    bytes[76..78].copy_from_slice(&2u16.to_be_bytes());
    bytes[78..82].copy_from_slice(&94u32.to_be_bytes());
    bytes[86..90].copy_from_slice(&338u32.to_be_bytes());
    let header = &mut bytes[94..];
    header[16..20].copy_from_slice(b"MOBI");
    for (at, n) in [(0, 1u16), (8, 1), (10, 4096)] {
        header[at..at + 2].copy_from_slice(&n.to_be_bytes());
    }
    for (at, n) in [
        (4, html.len() as u32),
        (20, 228),
        (28, 65001),
        (36, 6),
        (104, 6),
        (108, 2),
    ] {
        header[at..at + 4].copy_from_slice(&n.to_be_bytes());
    }
    bytes.extend_from_slice(html);
    let book = Publication::open_memory(Format::Mobi, &bytes).expect("mobi");
    let entries = book.navigation(None).expect("navigation");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].label, "First");
    assert_eq!(entries[1].href, "part0001.xhtml#named");
    assert_eq!(book.load(1).unwrap().text(), "Second");
    bytes[94 + 13] = 2;
    let err = Publication::open_memory(Format::Mobi, &bytes).expect_err("protected");
    assert_eq!(err.status, Status::Unsupported);
    assert!(err.message.contains("MOBI_DRM"));
}

#[test]
fn authored_lists_and_effective_epub_toc_are_independent() {
    for name in ["toc-license-nav.epub", "toc-pages-only.epub"] {
        let book = Publication::open(fixture(name)).unwrap();
        let navigation = book.navigation(None).unwrap();
        assert_eq!(navigation[0].base, "OPS/Nav/nav.xhtml");
        let toc = book.try_toc(None).unwrap();
        assert_eq!(toc[0].title, "NCX first");
        assert_eq!(toc[0].source, exreader_core::document::TocSource::Ncx);
        assert_eq!(book.navigation(None).unwrap(), navigation);
    }
}

#[test]
fn publication_toc_uses_only_authored_book_entries() {
    let guide = Publication::open(fixture("kf8-guide-only.azw3")).unwrap();
    let entries = guide.navigation(None).unwrap();
    assert_eq!(entries.len(), 3);
    assert!(
        entries
            .iter()
            .all(|e| e.base.is_empty() && e.role == "landmarks")
    );
    assert_eq!(guide.try_toc(None).unwrap(), Vec::new());

    let nav = Publication::open(fixture("kf8-navigation.azw3")).unwrap();
    let toc = nav.try_toc(None).unwrap();
    assert_eq!(toc[0].source, exreader_core::document::TocSource::Host);
    assert_eq!(toc[0].play_order, None);
    assert_eq!(toc[1].level, 2);
    assert_eq!(toc[0].target.part, Some(0));

    let svg = Publication::open(fixture("kf8-svg.azw3"))
        .unwrap()
        .require_renderable_images();
    assert_eq!(svg.try_toc(None).unwrap(), Vec::new());
    assert_eq!(svg.load(0).unwrap_err().status, Status::Unsupported);
}

#[test]
fn native_publication_also_reads_document_formats() {
    for name in ["sample.txt", "sample.html", "sample.docx"] {
        let book = Publication::open(fixture(name)).unwrap();
        assert_ne!(book.load(0).unwrap().text(), "");
    }
}
