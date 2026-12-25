// SPDX-License-Identifier: MIT
//! Narrow content-stream recovery cases. Keep independent fills, clips,
//! and the graphics stack intact while rejecting malformed alternatives.
use exreader_core::{
    bitmap::Bitmap,
    error::{Result, Status},
    fixed::{FixedDocument, RenderOptions},
};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use lopdf::{Document, Object, Stream, dictionary};

fn render(ops: &[u8], state: Option<Object>) -> Result<Bitmap> {
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    let mut states = dictionary! {};
    if let Some(value) = state {
        states.set("X", value);
    }
    let stream = pdf.add_object(Stream::new(dictionary! {}, ops.to_vec()));
    let page = pdf.add_object(dictionary! {
        "Type"=>"Page","Parent"=>tree,"MediaBox"=>vec![0.into(),0.into(),20.into(),20.into()],
        "Resources"=>dictionary!{"ExtGState"=>states},
        "Contents"=>stream,
    });
    pdf.objects.insert(
        tree,
        dictionary! {"Type"=>"Pages","Count"=>1,"Kids"=>vec![page.into()]}.into(),
    );
    let catalog = pdf.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None)?.render(
        0,
        1.,
        &RenderOptions::default(),
        None,
    )
}

#[test]
fn missing_state_must_be_immediately_discarded_in_this_scope() {
    let image = render(b"q /X gs \t\r\n Q 1 1 3 3 re f", None).unwrap();
    assert_eq!(image.pixel_rgba(2, 17), Some([0, 0, 0, 255]));
    for invalid in [
        b"/X gs Q".as_slice(),
        b"q /X gs",
        b"q /X gs 1 g Q",
        b"q /X gs %comment\n Q",
        b"q /X gs Q\t",
        b"q /X gs Qq",
        b"q 3 /X gs Q",
        b"q /X gs Q Q",
    ] {
        assert_eq!(render(invalid, None).unwrap_err().status, Status::Format);
    }
    for invalid in [Object::Null, 42.into(), dictionary! {"LW"=>-1}.into()] {
        assert_eq!(
            render(b"q /X gs Q", Some(invalid)).unwrap_err().status,
            Status::Format
        );
    }
}

#[test]
fn zero_linear_part_collapses_the_pen_but_rank_one_is_still_invalid() {
    let image = render(b"q 0 0 0 0 5 6 cm 0 0 m 2 2 l S Q 1 1 3 3 re f", None).unwrap();
    let ordinary = render(b"1 1 3 3 re f", None).unwrap();
    assert_eq!(image.pixels, ordinary.pixels);
    assert_eq!(
        render(b"q 0 0 0 1 5 6 cm 0 0 m 2 2 l S Q", None)
            .unwrap_err()
            .status,
        Status::Argument
    );
}

#[test]
fn zero_pen_keeps_prior_fill_and_clip_geometry() {
    let expected = render(b"0 0 5 5 re f", None).unwrap();
    let both = render(b"q 0 0 5 5 re 0 0 0 0 5 6 cm B Q", None).unwrap();
    assert_eq!(both.pixels, expected.pixels);
    let mixed = render(b"q 0 0 5 5 re 0 0 0 0 5 6 cm 0 0 1 1 re B Q", None).unwrap();
    assert_eq!(mixed.pixels, expected.pixels);
    let empty_clip = render(b"q 0 0 0 0 5 6 cm 0 0 5 5 re W Q S 0 0 20 20 re f", None).unwrap();
    assert!(empty_clip.pixels.iter().all(|&v| v == 255));
    let clipped = render(b"q 0 0 0 0 5 6 cm 0 0 5 5 re W S Q 1 1 3 3 re f", None).unwrap();
    let restored = render(b"1 1 3 3 re f", None).unwrap();
    assert_eq!(clipped.pixels, restored.pixels);
}
