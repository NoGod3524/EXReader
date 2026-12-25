// SPDX-License-Identifier: MIT
use super::{Error, ImageDecodeFn, Resource, decode_resource, resource_image_decoder};
use exreader_core::error::Status;
use std::sync::Arc;

fn resource(id: &str) -> Resource {
    Resource {
        id: id.into(),
        path: format!("icons/{id}"),
        media_type: "image/custom".into(),
        properties: "cover-image".into(),
        data: Some(vec![7]),
    }
}

#[test]
fn nested_decoder_errors_restore_the_outer_manifest() {
    let inner = resource_image_decoder(|bytes, info| {
        assert_eq!(info.id, "inner");
        assert_eq!(bytes, [9]);
        Err(Error::new(Status::Cancelled, "nested cancel"))
    });
    let outer = resource_image_decoder(|bytes, info| {
        assert_eq!(info.id, "outer");
        assert_eq!(info.path, "icons/outer");
        assert_eq!(info.properties, "cover-image");
        assert!(info.data.is_none());
        assert_eq!(bytes, [7]);
        Err(Error::format("outer decode"))
    });
    let adapter = outer.clone();
    let legacy: ImageDecodeFn = Arc::new(move |bytes, mime| {
        assert_eq!(mime, "image/custom");
        let err = decode_resource(&[9], &resource("inner"), Some(&inner)).unwrap_err();
        assert_eq!(err.status, Status::Cancelled);
        adapter(bytes, mime)
    });
    for _ in 0..2 {
        let err = decode_resource(&[7], &resource("outer"), Some(&legacy)).unwrap_err();
        assert_eq!(err.status, Status::Format);
        assert_eq!(
            outer(&[7], "image/custom").unwrap_err().status,
            Status::Argument
        );
    }
}
