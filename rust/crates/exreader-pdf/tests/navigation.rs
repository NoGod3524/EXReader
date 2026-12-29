// SPDX-License-Identifier: MIT
//! Synthetic two-page PDFs for label trees, destinations and tagged navigation.

use exreader_core::error::{Limits, Status};
use exreader_core::fixed::{FixedDocument, LINK_PAGE};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use std::fmt::Write;

// Pages are objects 3 and 4. The supplied objects start at 5.
fn document(catalog: &str, annots: &str, objects: &[&str]) -> PdfDocument {
    let catalog = format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>");
    let page = format!("<< /Type /Page /Parent 2 0 R /Annots [{annots}] >>");
    let header = [
        catalog.as_str(),
        "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] /MediaBox [0 0 100 100] >>",
        page.as_str(),
        "<< /Type /Page /Parent 2 0 R >>",
    ];
    let mut pdf = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for body in header.into_iter().chain(objects.iter().copied()) {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj\n{body}\nendobj", offsets.len()).unwrap();
    }
    let xref = pdf.len();
    let size = offsets.len() + 1;
    writeln!(pdf, "xref\n0 {size}\n0000000000 65535 f ").unwrap();
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    writeln!(
        pdf,
        "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    )
    .unwrap();
    PdfDocument::open_memory(
        pdf.as_bytes(),
        &PdfOpenOptions::default().host_fonts_only(),
        None,
    )
    .unwrap()
}

fn labels(objects: &[&str]) -> Vec<String> {
    document("/PageLabels 5 0 R", "", objects)
        .pages()
        .unwrap()
        .into_iter()
        .map(|page| page.label)
        .collect()
}

fn streamed_pages(doc: &PdfDocument) -> Vec<Option<usize>> {
    let mut pages = Vec::new();
    doc.visit_bookmarks(|_, _, page| {
        pages.push(page);
        true
    })
    .unwrap();
    pages
}

#[test]
fn inline_page_label_nodes_are_distinct() {
    let pages = labels(&[
        "<< /Limits [0 1] /Kids [<< /Limits [0 0] /Nums [0 << /S /r >>] >> 6 0 R] >>",
        "<< /Limits [1 1] /Kids [<< /Limits [1 1] /Nums [1 << /P (Sec-) /S /A /St 27 >>] >>] >>",
    ]);
    assert_eq!(pages, ["i", "Sec-AA"]);
}

#[test]
fn null_page_label_fields_are_absent() {
    let pages = labels(&[
        "<< /Kids null /Limits 6 0 R /Nums [0 << /Type 6 0 R /S /D /St null /P (p-) >>] >>",
        "null",
    ]);
    assert_eq!(pages, ["p-1", "p-2"]);
}

#[test]
fn decimal_labels_keep_large_integer_starts_exact() {
    let pages = labels(&["<< /Nums [0 << /S /D /St 9007199254740993 >>] >>"]);
    assert_eq!(pages, ["9007199254740993", "9007199254740994"]);
    let pages = labels(&["<< /Nums [0 << /S /D /St 9223372036854775807 >>] >>"]);
    assert_eq!(pages, ["9223372036854775807", "9223372036854775808"]);
}

#[test]
fn invalid_page_label_trees_discard_every_range() {
    for tree in [
        "<< /Nums [0.0 << /S /D >>] >>",
        "<< /Nums [0 << /S /D >> 1 << /S /D /St 1.0 >>] >>",
        "<< /Nums [0 << /S /D /St 9007199254740992.0 >>] >>",
        "<< /Nums [0 << /S /D /St 9223372036854775808.0 >>] >>",
        "<< /Nums [0 << /S /D >>] /Limits [0 0.0] >>",
        "<< /Nums [0 << /S /D >>] /Limits [0 0 7 0 R] >>",
        "<< /Nums [0 << /S /D >>] /Limits [0 1] >>",
        "<< /Nums [0 << /S /D >>] /Kids [6 0 R] >>",
        "<< /Kids [6 0 R 5 0 R] >>",
        "<< /Nums [0 << /S /D >> 1 << /S /R /St 2147483647 >>] >>",
    ] {
        assert_eq!(
            labels(&[tree, "<< /Nums [0 << /S /D >>] >>"]),
            ["", ""],
            "{tree}"
        );
    }
}

#[test]
fn names_and_strings_resolve_for_outlines_and_links() {
    let doc = document(
        "/Outlines << /First 5 0 R >> /Names << /Dests 8 0 R >> /Dests << /legacy [3 0 R /Fit] >>",
        "<< /Subtype /Link /Rect [0 0 8 8] /Dest /post#20face >>
         << /Subtype /Link /Rect [8 0 16 8] /A << /S /GoTo /D (start) >> >>
         << /Subtype /Link /Rect [16 0 24 8] /Dest /missing >>",
        &[
            "<< /Title (End) /Dest (post face) /Next 6 0 R >>",
            "<< /Title (Start) /A << /S /GoTo /D /start >> /Next 7 0 R >>",
            "<< /Title (Legacy) /Dest (legacy) >>",
            "<< /Kids [9 0 R] >>",
            "<< /Names [/post#20face 10 0 R (start) [3 0 R /Fit] (legacy) [4 0 R /Fit]] >>",
            "<< /D [4 0 R /Fit] >>",
        ],
    );
    let outlines = doc.outlines(None).unwrap();
    assert_eq!(doc.navigation(None).unwrap().0, outlines);
    let pages: Vec<_> = outlines.iter().map(|item| item.page).collect();
    assert_eq!(pages, [Some(1), Some(0), Some(0)]);
    let links = doc.load_annotations(0, None).unwrap();
    assert_eq!(links.len(), 3);
    for (link, page) in links.iter().zip(["1", "0"]) {
        assert_eq!(link.properties.len(), 1);
        assert_eq!(link.properties[0].key, LINK_PAGE);
        assert_eq!(link.properties[0].value, page);
    }
    assert_eq!(links[2].properties.len(), 0);

    // Public lookup checks /Dests first. Streaming keeps distinct namespaces.
    assert_eq!(streamed_pages(&doc), [Some(1), None, Some(1)]);
}

#[test]
fn broken_name_tree_entries_preserve_later_pairs() {
    let doc = document(
        "/Outlines << /First 5 0 R >> /Names << /Dests 7 0 R >>",
        "",
        &[
            "<< /Title (Missing) /Dest (orphan) /Next 6 0 R >>",
            "<< /Title (Valid) /Dest (target) >>",
            "<< /Kids [null 42 0 R 8 0 R 9 0 R] >>",
            "<< /Names [(orphan)] >>",
            "<< /Names [42 0 R [3 0 R /Fit] 7 [3 0 R /Fit] (bad) 42 0 R (target) [4 0 R /Fit]] >>",
        ],
    );
    let outlines = doc.outlines(None).unwrap();
    assert_eq!(outlines[0].page, None);
    assert_eq!(outlines[1].page, Some(1));
    assert_eq!(streamed_pages(&doc), [None, Some(1)]);
}

#[test]
fn name_tree_depth_is_bounded_in_both_profiles() {
    let catalog = "/Outlines << /First 5 0 R >> /Names << /Dests 6 0 R >>";
    let item = "<< /Title (Target) /Dest (target) >>";
    let mut tree = "<< /Names [(target) [4 0 R /Fit]] >>".to_owned();
    for _ in 1..32 {
        tree = format!("<< /Kids [{tree}] >>");
    }
    let doc = document(catalog, "", &[item, &tree]);
    assert_eq!(doc.outlines(None).unwrap()[0].page, Some(1));
    assert_eq!(streamed_pages(&doc), [Some(1)]);

    tree = format!("<< /Kids [{tree}] >>");
    let doc = document(catalog, "", &[item, &tree]);
    assert_eq!(doc.outlines(None).unwrap_err().status, Status::Limit);
    assert_eq!(
        doc.visit_bookmarks(|_, _, _| true).unwrap_err().status,
        Status::Limit
    );
}

#[test]
fn cycles_in_public_outlines_and_name_trees_hit_limits() {
    for node in [
        "<< /Title (Cycle) /First 5 0 R >>",
        "<< /Title (Cycle) /Next 5 0 R >>",
    ] {
        let doc = document("/Outlines << /First 5 0 R >>", "", &[node]);
        assert_eq!(doc.outlines(None).unwrap_err().status, Status::Limit);
        assert_eq!(doc.navigation(None).unwrap_err().status, Status::Limit);
    }
    let doc = document(
        "/Outlines << /First 5 0 R >> /Names << /Dests 6 0 R >>",
        "<< /Subtype /Link /Rect [0 0 8 8] /Dest (missing) >>",
        &[
            "<< /Title (Missing) /Dest (missing) >>",
            "<< /Kids [6 0 R] >>",
        ],
    );
    assert_eq!(doc.outlines(None).unwrap_err().status, Status::Limit);
    assert_eq!(
        doc.load_annotations(0, None).unwrap_err().status,
        Status::Limit
    );
    assert_eq!(
        doc.visit_bookmarks(|_, _, _| true).unwrap_err().status,
        Status::Limit
    );
}

#[test]
fn tagged_titles_and_content_references_keep_their_scope() {
    let doc = document(
        "/StructTreeRoot 5 0 R",
        "",
        &[
            "<< /Type /StructTreeRoot /K 6 0 R >>",
            "<< /Type /StructElem /S /Sect /Pg 3 0 R /T 7 0 R /Alt (Summary) /K [
               << /Type /MCR /MCID 1 /Pg 4 0 R >>
               << /Type /StructElem /S /P /Pg 8 0 R /T (Body) /K 2 >>
               << /Type /MCR /MCID 3 /Pg null /Stm 9 0 R >>
               << /Type /MCR /MCID 4 /Stm 8 0 R >>
               << /Type /MCR /MCID 5 /Stm 3 0 R >>
               << /Type /MCR /MCID 6 /Stm /bad >>
               << /Type /MCR /MCID 7 /Stm 42 0 R >>
               << /Type /MCR /MCID 8 /Pg /bad >>
               9 ] >>",
            "<FEFF7AE0>",
            "null",
            "<< /Length 1 >>\nstream\nq\nendstream",
        ],
    );
    let (items, refs) = doc.navigation(None).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].title.as_deref(), Some("章"));
    assert_eq!(items[0].alt.as_deref(), Some("Summary"));
    assert_eq!(items[1].parent, Some(0));
    assert_eq!(items[1].title.as_deref(), Some("Body"));
    assert_eq!(items[1].page, Some(0));
    let refs: Vec<_> = refs
        .iter()
        .map(|r| (r.item, r.page, r.mcid, r.stream))
        .collect();
    assert_eq!(
        refs,
        [
            (0, Some(1), 1, 0),
            (1, Some(0), 2, 0),
            (0, Some(0), 3, 9),
            (0, Some(0), 4, 0),
            (0, None, 8, 0),
            (0, Some(0), 9, 0),
        ]
    );
}

#[test]
fn repeated_tagged_titles_charge_the_navigation_budget() {
    let count = Limits::MAX_METADATA_BYTES / Limits::MAX_METADATA_VALUE_BYTES;
    let children = "<< /S /P /T 6 0 R >> ".repeat(count);
    let root = format!("<< /Type /StructTreeRoot /K [{children}] >>");
    let title = format!("({})", "x".repeat(Limits::MAX_METADATA_VALUE_BYTES));
    let doc = document("/StructTreeRoot 5 0 R", "", &[&root, &title]);
    assert_eq!(doc.navigation(None).unwrap_err().status, Status::Limit);
}
