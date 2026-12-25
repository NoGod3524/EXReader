// SPDX-License-Identifier: MIT
//! Crop intersection, rotation, user units and page-local geometry failures.
use exreader_core::{
    error::Status,
    fixed::{FixedDocument, RenderOptions, TileRect},
    source::MemorySource,
};
use exreader_pdf::{PdfDocument, PdfOpenOptions, PdfSourceDocument, PdfSourceOptions};

#[test]
fn crop_failure_is_local_and_neighbors_remain_drawable() {
    let bytes = include_bytes!("../../../../tests/fixtures/pdf-page-view.pdf");
    let opts = PdfOpenOptions::default();
    let memory = PdfDocument::open_memory(bytes, &opts, None).unwrap();
    let source = MemorySource::copy_from_slice(bytes);
    let sparse = PdfSourceDocument::borrowed(
        &source,
        "",
        &opts,
        PdfSourceOptions {
            chunk_size: 512,
            cache_budget: 1024,
        },
        None,
    )
    .unwrap();
    let options = RenderOptions::default();
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let blue = [0, 0, 255, 255];
    let yellow = [255, 255, 0, 255];
    for doc in [&memory as &dyn FixedDocument, &sparse] {
        assert_eq!(doc.page_count(), 7);
        assert_eq!(
            doc.render(6, 1., &options, None).unwrap_err().status,
            Status::Format
        );
        assert_eq!(doc.page_at(6).unwrap_err().status, Status::Format);
        for (i, colors) in [
            [blue, yellow, red, green],
            [red, blue, green, yellow],
            [green, red, yellow, blue],
            [yellow, green, blue, red],
        ]
        .iter()
        .enumerate()
        {
            let img = doc.render(i, 1., &options, None).unwrap();
            assert_eq!(
                (img.width, img.height),
                if i % 2 == 0 { (8, 4) } else { (4, 8) }
            );
            for (corner, &color) in colors.iter().enumerate() {
                let x = if corner % 2 == 0 { 0 } else { img.width - 1 };
                let y = if corner < 2 { 0 } else { img.height - 1 };
                assert_eq!(
                    img.pixel_rgba(x, y),
                    Some(color),
                    "page {i} corner {corner}"
                );
            }
        }
        let v = doc.viewport(4, 1.).unwrap();
        assert_eq!((v.width, v.height), (4., 3.));
        let img = doc.render(5, 1., &options, None).unwrap();
        assert_eq!((img.width, img.height), (4, 2));
        assert_eq!(img.pixel_rgba(0, 0), Some([0, 0, 0, 255]));
        assert_eq!(img.pixel_rgba(3, 1), Some([191, 191, 191, 255]));
        let tile = doc
            .render_tile(
                5,
                1.,
                TileRect {
                    x: 3,
                    y: 1,
                    width: 1,
                    height: 1,
                },
                &options,
                None,
            )
            .unwrap();
        assert_eq!(tile.pixel_rgba(0, 0), img.pixel_rgba(3, 1));
        assert_eq!(
            doc.render(0, 100_000., &options, None).unwrap_err().status,
            Status::Limit
        );
    }
}
