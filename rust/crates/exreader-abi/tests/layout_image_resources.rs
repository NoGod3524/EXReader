// SPDX-License-Identifier: MIT
use exreader_abi::{raw::*, *};
use std::{
    ffi::{CStr, CString, c_void},
    ptr::{null, null_mut},
};

#[derive(Default)]
struct Host {
    seen: Vec<[Vec<u8>; 5]>,
    releases: usize,
    status: exr_status,
    pixel: [u8; 4],
}

unsafe extern "C" fn decode(
    ctx: *mut c_void,
    info: *const exr_resource,
    bytes: *const c_void,
    size: usize,
    out: *mut exr_bitmap,
    _: *mut exr_error,
) -> exr_status {
    // SAFETY: the caller owns the context and all callback inputs through return.
    unsafe {
        let host = &mut *ctx.cast::<Host>();
        let res = &*info;
        host.seen.push([
            CStr::from_ptr(res.id).to_bytes().to_vec(),
            CStr::from_ptr(res.path).to_bytes().to_vec(),
            CStr::from_ptr(res.media_type).to_bytes().to_vec(),
            CStr::from_ptr(res.properties).to_bytes().to_vec(),
            std::slice::from_raw_parts(bytes.cast::<u8>(), size).to_vec(),
        ]);
        host.pixel = [7, 16, 231, 255];
        *out = exr_bitmap {
            width: 1,
            height: 1,
            stride: 4,
            channels: 4,
            pixels: host.pixel.as_mut_ptr(),
        };
        host.status
    }
}

unsafe extern "C" fn release(ctx: *mut c_void, _: *mut exr_bitmap) {
    // SAFETY: each synchronous call uses a live Host.
    unsafe {
        let host = &mut *ctx.cast::<Host>();
        host.pixel.fill(0);
        host.releases += 1;
    }
}

#[test]
fn resource_and_payload_survive_cancel_retry_positioned_and_pager() {
    let src = exr_attribute {
        name: c"src".as_ptr(),
        value: c"art/icon.bin".as_ptr(),
    };
    let nodes = [
        exr_node_input {
            kind: EXR_NODE_DOCUMENT,
            parent: usize::MAX,
            name: c"document".as_ptr(),
            ..Default::default()
        },
        exr_node_input {
            kind: EXR_NODE_CHAPTER,
            parent: 0,
            name: c"chapter".as_ptr(),
            ..Default::default()
        },
        exr_node_input {
            kind: EXR_NODE_IMAGE,
            parent: 1,
            name: c"img".as_ptr(),
            attributes: &src,
            attribute_count: 1,
            ..Default::default()
        },
    ];
    let chapter = exr_chapter_input {
        id: c"main".as_ptr(),
        path: c"OPS/book.xhtml".as_ptr(),
        root: 1,
        in_reading_order: 1,
    };
    let data = [5u8, 0, 3, 4];
    let resource = exr_resource_input {
        info: exr_resource {
            id: c"cover-1".as_ptr(),
            path: c"OPS/art/icon.bin".as_ptr(),
            media_type: c"image/custom".as_ptr(),
            properties: c"cover-image".as_ptr(),
        },
        data: data.as_ptr().cast(),
        size: data.len(),
    };
    let input = exr_document_input {
        nodes: nodes.as_ptr(),
        node_count: nodes.len(),
        chapters: &chapter,
        chapter_count: 1,
        resources: &resource,
        resource_count: 1,
        ..Default::default()
    };
    let mut host = Host {
        status: EXR_CANCELLED,
        ..Default::default()
    };
    let (mut doc, mut layout, mut font, mut pager) =
        (null_mut(), null_mut(), null_mut(), null_mut());
    let font_path = CString::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tests/fixtures/fonts/primary.ttf"
    ))
    .unwrap();
    // SAFETY: callback storage, document, font and output slots outlive all SDK calls.
    unsafe {
        assert_eq!(exr_document_create(&input, &mut doc, null_mut()), EXR_OK);
        let mut cfg = exr_layout_config_defaults();
        cfg.decode_image = Some(decode);
        cfg.release_image = Some(release);
        cfg.image_context = (&raw mut host).cast();
        assert_eq!(
            exr_layout_create_ex(doc, null_mut(), &cfg, &mut layout, null_mut()),
            EXR_CANCELLED
        );
        assert!(layout.is_null());
        assert_eq!(host.releases, 1);
        host.status = EXR_OK;
        assert_eq!(
            exr_layout_create_ex(doc, null_mut(), &cfg, &mut layout, null_mut()),
            EXR_OK
        );
        let image = exr_layout_image(layout, 0);
        assert!(!image.is_null());
        assert_eq!(*(*image).pixels, 7);
        exr_layout_free(layout);
        let item = exr_box {
            kind: EXR_BOX_IMAGE,
            node: usize::MAX,
            width: 2.,
            height: 2.,
            ..Default::default()
        };
        let paint = exr_paint {
            kind: EXR_PAINT_BOX,
            ..Default::default()
        };
        let page = exr_positioned_page {
            width: 20.,
            height: 20.,
            content: exr_page {
                box_count: 1,
                ..Default::default()
            },
            paint_count: 1,
            ..Default::default()
        };
        let positioned = exr_positioned_input {
            struct_size: size_of::<exr_positioned_input>(),
            pages: &page,
            page_count: 1,
            boxes: &item,
            box_count: 1,
            paints: &paint,
            paint_count: 1,
            ..Default::default()
        };
        assert_eq!(
            exr_layout_create_positioned(
                doc,
                null_mut(),
                &positioned,
                &cfg,
                &mut layout,
                null_mut()
            ),
            EXR_OK
        );
        exr_layout_free(layout);
        assert_eq!(host.seen.len(), 3);
        assert_eq!(
            exr_font_open(font_path.as_ptr(), &mut font, null_mut()),
            EXR_OK
        );
        assert_eq!(
            exr_pager_create(doc, font, &cfg, &mut pager, null_mut()),
            EXR_OK
        );
        exr_document_free(doc);
        let mut view = null();
        host.status = EXR_CANCELLED;
        assert_eq!(
            exr_pager_get(pager, 0, &mut view, null_mut()),
            EXR_CANCELLED
        );
        assert!(view.is_null());
        assert_eq!(host.releases, host.seen.len());
        host.status = EXR_OK;
        assert_eq!(exr_pager_get(pager, 0, &mut view, null_mut()), EXR_OK);
        assert!(!exr_layout_image(view, 0).is_null());
        exr_pager_free(pager);
        exr_font_free(font);
    }
    assert!(host.seen.len() >= 5);
    assert_eq!(host.releases, host.seen.len());
    for entry in host.seen {
        assert_eq!(
            entry,
            [
                b"cover-1".to_vec(),
                b"OPS/art/icon.bin".to_vec(),
                b"image/custom".to_vec(),
                b"cover-image".to_vec(),
                data.to_vec()
            ]
        );
    }
}
