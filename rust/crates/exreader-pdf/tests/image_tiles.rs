// SPDX-License-Identifier: MIT
//! A crop must reproduce the page's existing pixels at texel boundaries.

use exreader_core::fixed::{FixedDocument, RenderOptions, TileRect};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use lopdf::{Document, Stream, dictionary};

fn image_page(transform: &str, form: bool, mask: bool) -> PdfDocument {
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    let pixels: Vec<_> = (0..96)
        .flat_map(|y| (0..128).map(move |x| if (x + y) % 2 == 0 { 35u8 } else { 240 }))
        .collect();
    let mut image = dictionary! {
        "Type" => "XObject", "Subtype" => "Image", "Width" => 128, "Height" => 96,
        "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8
    };
    if mask {
        let alpha = pdf.add_object(Stream::new(image.clone(), pixels.clone()));
        image.set("SMask", alpha);
    }
    let image_id = pdf.add_object(Stream::new(image, pixels));
    let resources = dictionary! {"XObject" => dictionary! {"I" => image_id}};
    let ops = format!("{transform} cm /I Do");
    let (contents, resources) = if form {
        let form = pdf.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form",
                "BBox" => vec![4.into(), 6.into(), 106.into(), 80.into()],
                "Group" => dictionary! {"S" => "Transparency", "I" => true},
                "Resources" => resources
            },
            ops.into_bytes(),
        ));
        (
            b"q .8 0 0 .8 10.2 5.2 cm /F Do Q".to_vec(),
            dictionary! {"XObject" => dictionary! {"F" => form}},
        )
    } else {
        (ops.into_bytes(), resources)
    };
    let content = pdf.add_object(Stream::new(dictionary! {}, contents));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => tree,
        "MediaBox" => vec![0.into(), 0.into(), 128.into(), 96.into()],
        "Resources" => resources, "Contents" => content,
    });
    pdf.objects.insert(
        tree,
        dictionary! {
            "Type" => "Pages", "Count" => 1, "Kids" => vec![page.into()]
        }
        .into(),
    );
    let root = pdf.add_object(dictionary! {"Type" => "Catalog", "Pages" => tree});
    pdf.trailer.set("Root", root);
    let mut data = Vec::new();
    pdf.save_to(&mut data).unwrap();
    PdfDocument::open_reader_memory(&data, &PdfOpenOptions::default(), None).unwrap()
}

fn compare(doc: &PdfDocument, scale: f64) {
    let options = RenderOptions::default();
    let page = doc.render(0, scale, &options, None).unwrap();
    assert!(page.pixels.iter().any(|&v| v < 240));
    let rect = TileRect {
        x: 37,
        y: 29,
        width: page.width - 37,
        height: page.height - 29,
    };
    let tile = doc.render_tile(0, scale, rect, &options, None).unwrap();
    for y in 0..rect.height {
        for x in 0..rect.width {
            assert_eq!(
                tile.pixel_rgba(x, y),
                page.pixel_rgba(x + rect.x, y + rect.y),
                "tile coordinate {x},{y} at scale {scale}"
            );
        }
    }
}

#[test]
fn nearest_samples_are_independent_of_tile_origin() {
    for transform in [
        "96 0 0 72 10 7",
        "-96 0 0 -72 106 79",
        "0 72 -96 0 106 7",
        "96 0 24 72 4 7",
    ] {
        for mask in [false, true] {
            compare(&image_page(transform, false, mask), 1.);
        }
    }
}

#[test]
fn form_with_fractional_translation_keeps_the_page_grid() {
    compare(&image_page("96 0 0 72 10 7", true, false), 1.25);
}
