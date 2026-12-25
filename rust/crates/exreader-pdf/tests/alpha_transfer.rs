// SPDX-License-Identifier: MIT
//! Alpha transfer is evaluated lazily, but each pixel still costs vector work.
use exreader_core::error::Status;
use exreader_pdf::renderer::{PdfCanvas, PdfCanvasConfig};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use lopdf::{Document, Stream, dictionary};

fn mask(program: Option<&str>, paint: bool) -> PdfDocument {
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    let rect = b"0 0 16 16 re f";
    let group=pdf.add_object(Stream::new(dictionary!{"Type"=>"XObject","Subtype"=>"Form","BBox"=>vec![0.into(),0.into(),16.into(),16.into()],"Group"=>dictionary!{"S"=>"Transparency","CS"=>"DeviceRGB","I"=>true}},if paint{rect.to_vec()}else{Vec::new()}));
    let mut sm = dictionary! {"S"=>"Alpha","G"=>group};
    if let Some(program) = program {
        let func=pdf.add_object(Stream::new(dictionary!{"FunctionType"=>4,"Domain"=>vec![0.into(),1.into()],"Range"=>vec![0.into(),1.into()]},program.as_bytes().to_vec()));
        sm.set("TR", func);
    }
    let gs = pdf.add_object(dictionary! {"Type"=>"ExtGState","SMask"=>sm});
    let contents = pdf.add_object(Stream::new(
        dictionary! {},
        b"/M gs 0 0 16 16 re f".to_vec(),
    ));
    let page=pdf.add_object(dictionary!{"Type"=>"Page","Parent"=>tree,"MediaBox"=>vec![0.into(),0.into(),16.into(),16.into()],"Resources"=>dictionary!{"ExtGState"=>dictionary!{"M"=>gs}},"Contents"=>contents});
    pdf.objects.insert(
        tree,
        dictionary! {"Type"=>"Pages","Count"=>1,"Kids"=>vec![page.into()]}.into(),
    );
    let root = pdf.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap()
}

fn draw(doc: &PdfDocument, size: u32, work_budget: usize) -> Result<[u8; 4], Status> {
    let mut canvas = PdfCanvas::create(
        &PdfCanvasConfig {
            width: size,
            height: size,
            channels: 4,
            background: u32::MAX,
            work_budget,
            mask_budget: 0,
            layer_budget: 0,
        },
        None,
    )
    .unwrap();
    let side = f64::from(size);
    doc.draw(
        0,
        [side / 16., 0., 0., -side / 16., 0., side],
        &mut canvas,
        None,
    )
    .map_err(|e| e.status)?;
    Ok(canvas.take().unwrap().pixel_rgba(1, 1).unwrap())
}

#[test]
fn unused_alpha_cannot_trigger_a_domain_error() {
    let inverse = Some("{ 1 exch div }");
    assert_eq!(draw(&mask(inverse, true), 16, 0), Ok([0, 0, 0, 255]));
    assert_eq!(draw(&mask(inverse, false), 16, 0), Err(Status::Format));
}

#[test]
fn repeated_alpha_evaluates_once_but_charges_the_entire_grid() {
    let doc = mask(Some("{ dup mul dup mul }"), true);
    assert_eq!(draw(&doc, 512, 0), Ok([0, 0, 0, 255]));
    let plain = mask(None, true);
    let (mut lo, mut hi) = (1usize, 65536usize);
    while lo < hi {
        let mid = lo.midpoint(hi);
        match draw(&plain, 16, mid) {
            Ok(_) => hi = mid,
            Err(Status::Limit) => lo = mid + 1,
            Err(e) => panic!("unexpected {e:?}"),
        }
    }
    // Four calculator instructions plus two units per input and output.
    let exact = lo + 16 * 16 * 8;
    assert_eq!(draw(&doc, 16, exact), Ok([0, 0, 0, 255]));
    assert_eq!(draw(&doc, 16, exact - 1), Err(Status::Limit));
}
