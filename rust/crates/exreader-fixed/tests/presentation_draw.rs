// SPDX-License-Identifier: MIT
//! Structured PowerPoint output and host scope unwinding.
use exreader_core::error::{Error, Result};
use exreader_fixed::{PptDocument, PptxDocument, PresentationSink};
use exreader_reflow::graphics::{DrawStyle, ImageLayer, PathSegment};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures")
        .join(name)
}

#[derive(Default)]
struct Record {
    events: Vec<&'static str>,
    fail: Option<&'static str>,
    images: Vec<[f64; 6]>,
}

impl Record {
    fn event(&mut self, event: &'static str) -> Result<()> {
        self.events.push(event);
        if self.fail == Some(event) {
            return Err(Error::io(event));
        }
        Ok(())
    }
}

impl PresentationSink for Record {
    fn save(&mut self) -> Result<()> {
        self.event("save")
    }
    fn restore(&mut self) -> Result<()> {
        self.event("restore")
    }
    fn clip(&mut self, path: &[PathSegment], _: [f64; 6]) -> Result<()> {
        assert_ne!(path, []);
        self.event("clip")
    }
    fn draw_path(&mut self, path: &[PathSegment], _: [f64; 6], _: &DrawStyle) -> Result<()> {
        assert_ne!(path, []);
        self.event("path")
    }
    fn image(&mut self, layer: &ImageLayer, matrix: [f64; 6], _: f64) -> Result<()> {
        assert_eq!((layer.bitmap.width, layer.bitmap.height), (100, 50));
        self.images.push(matrix);
        self.event("image")
    }
}

const VIEW: [f64; 6] = [2., 0., 0., 3., 11., 13.];

#[test]
fn both_slide_formats_emit_vectors() {
    let mut record = Record::default();
    let ppt = PptDocument::open_path(fixture("ppt-shapes/red-rect.ppt")).expect("legacy slide");
    ppt.draw(0, VIEW, &mut record, None)
        .expect("paint legacy slide");
    assert!(record.events.contains(&"path"));
    assert_eq!(record.images, [] as [[f64; 6]; 0]);
    record.events.clear();
    let group = PptxDocument::open_path(fixture("pptx-shapes/group.pptx")).expect("group");
    group.draw(0, VIEW, &mut record, None).expect("paint group");
    assert_eq!(record.events, ["path", "path", "path"]);
}

#[test]
fn image_uses_unit_square_and_balances_scope_on_failure() {
    let doc = PptxDocument::open_path(fixture("pptx-fills/stretch.pptx")).expect("stretch");
    let mut record = Record::default();
    doc.draw(0, VIEW, &mut record, None).expect("draw image");
    assert_eq!(record.events, ["save", "clip", "image", "restore"]);
    assert_eq!(record.images, [[800., 0., 0., 150., 91., 133.]]);
    for fail in ["save", "clip", "image", "restore"] {
        record.events.clear();
        record.fail = Some(fail);
        let err = doc
            .draw(0, VIEW, &mut record, None)
            .expect_err("propagate host error");
        assert_eq!(err.message, fail);
        assert_eq!(record.events.contains(&"restore"), fail != "save");
        if fail == "clip" {
            assert!(!record.events.contains(&"image"));
        }
    }
}
