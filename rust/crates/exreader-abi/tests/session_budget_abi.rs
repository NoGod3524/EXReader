// SPDX-License-Identifier: MIT
use exreader_abi::{raw::*, *};
use std::ptr::{null, null_mut};

#[test]
fn document_budget_is_stable_across_c_view_creation() {
    let attr = exr_attribute {
        name: c"lang".as_ptr(),
        value: c"en".as_ptr(),
    };
    let chapter = exr_chapter_input {
        id: c"one".as_ptr(),
        path: c"book.xhtml".as_ptr(),
        root: 1,
        in_reading_order: 1,
    };
    let measure = |with_attr: bool| {
        let nodes = [
            exr_node_input {
                kind: EXR_NODE_DOCUMENT,
                parent: usize::MAX,
                ..Default::default()
            },
            exr_node_input {
                kind: EXR_NODE_CHAPTER,
                parent: 0,
                ..Default::default()
            },
            exr_node_input {
                kind: EXR_NODE_PARAGRAPH,
                parent: 1,
                attributes: if with_attr { &attr } else { null() },
                attribute_count: usize::from(with_attr),
                ..Default::default()
            },
            exr_node_input {
                kind: EXR_NODE_TEXT,
                parent: 2,
                text: c"body".as_ptr(),
                ..Default::default()
            },
        ];
        let input = exr_document_input {
            title: c"Payload".as_ptr(),
            nodes: nodes.as_ptr(),
            node_count: nodes.len(),
            chapters: &chapter,
            chapter_count: 1,
            ..Default::default()
        };
        let mut doc = null_mut();
        // SAFETY: all strings and arrays live through create, and borrowed views
        // are only accessed while the owning handle remains valid.
        unsafe {
            assert_eq!(exr_document_create(&input, &mut doc, null_mut()), EXR_OK);
            let bytes = exr_document_memory_size(doc);
            assert!(!exr_document_text(doc, null_mut()).is_null());
            assert!(!exr_document_nodes(doc, null_mut()).is_null());
            assert!(!exr_document_blocks(doc, null_mut()).is_null());
            assert!(!exr_document_chapters(doc, null_mut()).is_null());
            assert_eq!(bytes, exr_document_memory_size(doc));
            exr_document_free(doc);
            bytes
        }
    };
    assert_eq!(
        measure(true) - measure(false),
        size_of::<exr_attribute>() + c"lang".to_bytes().len() + c"en".to_bytes().len() + 2
    );
}
