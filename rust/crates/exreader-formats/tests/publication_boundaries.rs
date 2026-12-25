// SPDX-License-Identifier: MIT
//! Lazy publication boundaries differ from full document reconstruction.
use exreader_core::{
    error::{Control, Format, Status},
    source::MemorySource,
};
use exreader_formats::{EpubIndex, kf8::Kf8Index, open_memory};
use std::{fs, path::Path, sync::Arc};

fn bytes(name: &str) -> Vec<u8> {
    fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures")
            .join(name),
    )
    .unwrap()
}

#[test]
fn authored_navigation_survives_an_unreadable_continuation_candidate() {
    for name in ["structure-broken.epub", "structure-entity.epub"] {
        let index = EpubIndex::open_memory(&bytes(name), None).unwrap();
        let nav = index.navigation(None).unwrap();
        assert_eq!(nav.len(), 2);
        let cancelled = Control {
            cancelled: Some(&|| true),
            progress: None,
        };
        assert_eq!(
            index.toc(Some(&cancelled)).unwrap_err().status,
            Status::Cancelled
        );
        assert_eq!(index.toc(None).unwrap_err().status, Status::Format);
        assert_eq!(index.load_part(0, None).unwrap_err().status, Status::Format);
        assert!(index.load_part(1, None).is_ok());
        assert_eq!(index.navigation(None).unwrap(), nav);
        // The infallible convenience API still provides an authored fallback.
        assert_eq!(index.document().toc_with_navigation(&nav).len(), 2);
        assert_eq!(index.toc(None).unwrap_err().status, Status::Format);
    }
}

#[test]
fn fragmentless_links_do_not_read_their_chapter() {
    let index = EpubIndex::open_memory(&bytes("structure-broken.epub"), None).unwrap();
    let mut nav = index.navigation(None).unwrap();
    for item in &mut nav {
        if let Some(at) = item.href.find('#') {
            item.href.truncate(at);
        }
    }
    let toc = index
        .document()
        .toc_with_navigation_controlled(&nav, None)
        .unwrap();
    assert_eq!(toc.len(), 2);
    assert!(toc.iter().all(|e| e.target.fragment.is_empty()));
}

#[test]
fn full_guide_budget_is_available_only_without_synthetic_chapters() {
    let data = bytes("kf8-limit-guide.azw3");
    assert_eq!(
        open_memory(Format::Mobi, &data).unwrap_err().status,
        Status::Limit
    );
    let source = Arc::new(MemorySource::from_vec(data));
    let book = Kf8Index::open(source, None).unwrap().unwrap();
    let nav = book.publication_navigation();
    assert_eq!(nav.len(), 10_000);
    assert!(
        nav.iter()
            .all(|n| n.role == "landmarks" && n.base.is_empty() && n.play_order.is_none())
    );
    assert_eq!(book.document().authored_toc(&nav).0, []);
    assert_eq!(book.document().chapters().len(), 2);
    for part in 0..2 {
        assert_ne!(book.load_part(part, None).unwrap().text(), "");
    }
}
