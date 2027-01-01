// SPDX-License-Identifier: MIT

//! Independent regression tests for PDF shading geometry, affine `/BBox`
//! clipping, Type 1 function-based shading grids, Type 4/6/7 mesh shadings,
//! tile consistency, resource budgets, and cancellation.

use std::cell::Cell;

use exreader_core::error::{Control, Status};
use exreader_core::fixed::{FixedDocument, RenderOptions, TileRect};
use exreader_pdf::{PdfDocument, PdfOpenOptions};
use lopdf::{Document, Object, Stream, dictionary};

fn build_pdf(
    width: f64,
    height: f64,
    shading: Object,
    ops: &[u8],
    pattern: Option<Object>,
) -> Vec<u8> {
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    let sh_id = pdf.add_object(shading);
    let contents = pdf.add_object(Stream::new(dictionary! {}, ops.to_vec()));
    let mut resources = dictionary! {
        "Shading" => dictionary! { "Sh" => sh_id },
    };
    if let Some(pat) = pattern {
        let pat_id = pdf.add_object(pat);
        resources.set("Pattern", dictionary! { "P1" => pat_id });
    }
    let page = pdf.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => tree,
        "MediaBox" => vec![0.into(), 0.into(), width.into(), height.into()],
        "Contents" => contents,
        "Resources" => resources,
    });
    pdf.objects.insert(
        tree,
        dictionary! {
            "Type" => "Pages",
            "Count" => 1i64,
            "Kids" => vec![page.into()],
        }
        .into(),
    );
    let root = pdf.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => tree,
    });
    pdf.trailer.set("Root", root);
    let mut data = Vec::new();
    pdf.save_to(&mut data).unwrap();
    data
}

fn axial_dict(coords: [f64; 4], bbox: Option<[f64; 4]>, background: Option<Vec<Object>>) -> Object {
    let mut d = dictionary! {
        "ShadingType" => 2i64,
        "ColorSpace" => "DeviceGray",
        "Coords" => coords.into_iter().map(Object::from).collect::<Vec<_>>(),
        "Function" => dictionary! {
            "FunctionType" => 2i64,
            "Domain" => vec![0.into(), 1.into()],
            "C0" => vec![0.into()],
            "C1" => vec![1.into()],
            "N" => 1i64,
        },
    };
    if let Some(b) = bbox {
        d.set(
            "BBox",
            b.into_iter().map(Object::from).collect::<Vec<Object>>(),
        );
    }
    if let Some(bg) = background {
        d.set("Background", bg);
    }
    d.into()
}

fn render_pdf(bytes: &[u8]) -> exreader_core::bitmap::Bitmap {
    let doc = PdfDocument::open_memory(bytes, &PdfOpenOptions::default(), None).unwrap();
    doc.render(0, 1.0, &RenderOptions::default(), None).unwrap()
}

/// Analytical 4-scanline coverage of a convex quadrilateral at device pixel `(px, py)`.
fn reference_quad_coverage(corners: [(f64, f64); 4], px: u32, py: u32) -> u8 {
    let px = f64::from(px);
    let py = f64::from(py);
    let mut cov = 0.0f32;
    for sub in 0..4u32 {
        let sy = py + 0.125 + 0.25 * f64::from(sub);
        let mut xs = Vec::new();
        for i in 0..4 {
            let p = corners[i];
            let q = corners[(i + 1) % 4];
            let (a, b) = if p.1 <= q.1 { (p, q) } else { (q, p) };
            if a.1 <= sy && sy < b.1 {
                let cx = a.0 + (sy - a.1) / (b.1 - a.1) * (b.0 - a.0);
                xs.push(cx);
            }
        }
        if xs.len() >= 2 {
            xs.sort_by(f64::total_cmp);
            let l = xs[0].clamp(px, px + 1.0);
            let r = xs[xs.len() - 1].clamp(px, px + 1.0);
            if r > l {
                cov += (r - l) as f32;
            }
        }
    }
    if cov >= 4.0 {
        255
    } else {
        (f64::from(cov) * 255.0 / 4.0 + 0.5).floor() as u8
    }
}

#[test]
fn sheared_affine_bbox_uses_antialiased_geometric_clip_coverage() {
    // Flip page Y to device Y-down, then apply shear [1, 0.25, 0.5, 1, 0, 0].
    let bytes = build_pdf(
        16.0,
        16.0,
        axial_dict([0.0, 0.0, 16.0, 0.0], Some([4.0, 4.0, 12.0, 12.0]), None),
        b"1 0 0 -1 0 16 cm 1 0.25 0.5 1 0 0 cm /Sh sh",
        None,
    );
    let bmp = render_pdf(&bytes);
    assert_eq!((bmp.width, bmp.height), (16, 16));

    // Transformed BBox corners under M = [1, 0.25, 0.5, 1, 0, 0]:
    let apply = |x: f64, y: f64| (x + 0.5 * y, 0.25 * x + y);
    let corners = [
        apply(4.0, 4.0),
        apply(12.0, 4.0),
        apply(12.0, 12.0),
        apply(4.0, 12.0),
    ];
    let det = 1.0 - 0.5 * 0.25;
    let inv = |dx: f64, dy: f64| ((dx - 0.5 * dy) / det, (-0.25 * dx + dy) / det);

    let mut partial_pixels = 0usize;
    let mut non_quarter_coverage_pixels = 0usize;
    for y in 0..16u32 {
        for x in 0..16u32 {
            let cov = reference_quad_coverage(corners, x, y);
            let mut sum = 0.0;
            for (dx, dy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                let (u, _) = inv(f64::from(x) + dx, f64::from(y) + dy);
                sum += (u / 16.0).clamp(0.0, 1.0) * 0.25;
            }
            let src_byte = (sum * 255.0 + 0.5).floor();
            let a = f64::from(cov) / 255.0;
            let expected = ((src_byte / 255.0) * a + 1.0 - a) * 255.0;
            let want = (expected + 0.5).floor() as u8;
            let got = bmp.pixel_rgba(x, y).unwrap();
            assert_eq!(
                got,
                [want, want, want, 255],
                "pixel ({x}, {y}) cov={cov}: got {got:?}, want {want}"
            );
            if cov > 0 && cov < 255 {
                partial_pixels += 1;
                if ![64, 128, 191].contains(&cov) {
                    non_quarter_coverage_pixels += 1;
                }
            }
        }
    }
    assert!(
        partial_pixels >= 20,
        "expected sheared BBox boundary pixels"
    );
    assert!(
        non_quarter_coverage_pixels >= 10,
        "expected fine antialiased coverage levels beyond 2x2 quarters"
    );
}

#[test]
fn axis_aligned_fractional_reversed_and_degenerate_bboxes() {
    // Fractional axis-aligned BBox produces exact area coverage on borders.
    let fractional = build_pdf(
        16.0,
        16.0,
        axial_dict([0.0, 0.0, 16.0, 0.0], Some([2.25, 2.5, 13.75, 13.25]), None),
        b"1 0 0 -1 0 16 cm /Sh sh",
        None,
    );
    let bmp = render_pdf(&fractional);
    // Exterior stays untouched white.
    assert_eq!(bmp.pixel_rgba(0, 0), Some([255, 255, 255, 255]));
    assert_eq!(bmp.pixel_rgba(15, 15), Some([255, 255, 255, 255]));
    // Corner pixel (2, 2) has area 0.75 * 0.5 = 0.375 -> cov 96, distinct from 0 or 255.
    let corner = bmp.pixel_rgba(2, 2).unwrap();
    assert!(
        corner[0] > 150 && corner[0] < 200,
        "unexpected corner {corner:?}"
    );

    // Reversed BBox coordinates match normalized order exactly.
    let normal = build_pdf(
        16.0,
        16.0,
        axial_dict([0.0, 0.0, 16.0, 0.0], Some([4.0, 4.0, 12.0, 12.0]), None),
        b"1 0 0 -1 0 16 cm /Sh sh",
        None,
    );
    let reversed = build_pdf(
        16.0,
        16.0,
        axial_dict([0.0, 0.0, 16.0, 0.0], Some([12.0, 12.0, 4.0, 4.0]), None),
        b"1 0 0 -1 0 16 cm /Sh sh",
        None,
    );
    assert_eq!(render_pdf(&normal), render_pdf(&reversed));

    // Zero-width BBox paints nothing.
    let empty = build_pdf(
        16.0,
        16.0,
        axial_dict([0.0, 0.0, 16.0, 0.0], Some([4.0, 4.0, 4.0, 12.0]), None),
        b"1 0 0 -1 0 16 cm /Sh sh",
        None,
    );
    let empty_bmp = render_pdf(&empty);
    assert!(empty_bmp.pixels.iter().all(|&b| b == 255));

    // BBox clip must not leak into subsequent drawing operations.
    let follow = build_pdf(
        16.0,
        16.0,
        axial_dict([0.0, 0.0, 16.0, 0.0], Some([4.0, 4.0, 12.0, 12.0]), None),
        b"1 0 0 -1 0 16 cm /Sh sh 0 g 0 0 16 16 re f",
        None,
    );
    let follow_bmp = render_pdf(&follow);
    assert_eq!(follow_bmp.pixel_rgba(0, 0), Some([0, 0, 0, 255]));
    assert_eq!(follow_bmp.pixel_rgba(15, 15), Some([0, 0, 0, 255]));
}

#[test]
fn shading_pattern_clips_background_to_affine_bbox() {
    let sh = axial_dict(
        [0.0, 0.0, 4.0, 0.0],
        Some([4.0, 4.0, 12.0, 12.0]),
        Some(vec![0.into()]),
    );
    let pat = dictionary! {
        "Type" => "Pattern",
        "PatternType" => 2i64,
        "Shading" => sh.clone(),
        "Matrix" => vec![
            1.into(),
            0.25.into(),
            0.5.into(),
            1.into(),
            0.into(),
            0.into(),
        ],
    };
    let bytes = build_pdf(
        16.0,
        16.0,
        sh,
        b"/Pattern cs /P1 scn 0 0 16 16 re f",
        Some(pat.into()),
    );
    let bmp = render_pdf(&bytes);
    // Exterior of transformed BBox remains white despite /Background [0].
    assert_eq!(bmp.pixel_rgba(0, 0), Some([255, 255, 255, 255]));
    assert_eq!(bmp.pixel_rgba(1, 14), Some([255, 255, 255, 255]));
    // Interior of transformed BBox outside axial [0..4] gets /Background [0] (black).
    assert_eq!(bmp.pixel_rgba(10, 8), Some([0, 0, 0, 255]));
    // Partial boundary pixel (PDF y=13..14 -> device y=2) has antialiased gray between 0 and 255.
    let edge = bmp.pixel_rgba(10, 2).unwrap();
    assert!(
        edge[0] > 0 && edge[0] < 255,
        "expected AA edge, got {edge:?}"
    );
    let aa_pixels = bmp
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > 0 && p[0] < 255)
        .count();
    assert!(
        aa_pixels >= 12,
        "expected antialiased boundary pixels around sheared pattern BBox, got {aa_pixels}"
    );
}

#[test]
fn type1_function_shading_sheared_matrix_and_tile_consistency() {
    let func = Stream::new(
        dictionary! {
            "FunctionType" => 4i64,
            "Domain" => vec![0.into(), 1.into(), 0.into(), 1.into()],
            "Range" => vec![0.into(), 1.into(), 0.into(), 1.into(), 0.into(), 1.into()],
        },
        b"{ 0 }".to_vec(),
    );
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    let func_id = pdf.add_object(func);
    let sh_id = pdf.add_object(dictionary! {
        "ShadingType" => 1i64,
        "ColorSpace" => "DeviceRGB",
        "Matrix" => vec![16.into(), 4.into(), 8.into(), 16.into(), 0.into(), 0.into()],
        "Function" => func_id,
    });
    let contents = pdf.add_object(Stream::new(
        dictionary! {},
        b"1 0 0 -1 0 16 cm /Sh sh".to_vec(),
    ));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => tree,
        "MediaBox" => vec![0.into(), 0.into(), 16.into(), 16.into()],
        "Contents" => contents,
        "Resources" => dictionary! { "Shading" => dictionary! { "Sh" => sh_id } },
    });
    pdf.objects.insert(
        tree,
        dictionary! { "Type" => "Pages", "Count" => 1i64, "Kids" => vec![page.into()] }.into(),
    );
    let root = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();

    let doc = PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();
    let full = doc.render(0, 1.0, &RenderOptions::default(), None).unwrap();
    // Exact separable 512x512 bilinear midpoint tie-breaking.
    assert_eq!(full.pixel_rgba(10, 10), Some([96, 144, 0, 255]));
    assert_eq!(full.pixel_rgba(15, 13), Some([160, 176, 0, 255]));
    // Region outside sheared domain stays white.
    assert_eq!(full.pixel_rgba(0, 15), Some([255, 255, 255, 255]));

    // Tiled rendering matches full-page crop pixel-for-pixel.
    let tile = TileRect {
        x: 6,
        y: 6,
        width: 10,
        height: 10,
    };
    let sub = doc
        .render_tile(0, 1.0, tile, &RenderOptions::default(), None)
        .unwrap();
    for ty in 0..tile.height {
        for tx in 0..tile.width {
            assert_eq!(
                sub.pixel_rgba(tx, ty),
                full.pixel_rgba(tile.x + tx, tile.y + ty),
                "tile mismatch at ({tx}, {ty})"
            );
        }
    }
}

#[test]
fn mesh_shading_sheared_bbox_and_coons_tensor_equivalence() {
    // Type 6 planar Coons patch with saddle-twisted green channel.
    let coons_bytes: Vec<u8> = vec![
        0, 0, 0, 0, 85, 0, 170, 0, 255, 85, 255, 170, 255, 255, 255, 255, 170, 255, 85, 255, 0,
        170, 0, 85, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255,
    ];
    let mut tensor_bytes = coons_bytes[..25].to_vec();
    tensor_bytes.extend_from_slice(&[85, 85, 85, 170, 170, 170, 170, 85]);
    tensor_bytes.extend_from_slice(&coons_bytes[25..]);

    let make_patch = |stype: i64, data: Vec<u8>, bbox: Option<[f64; 4]>, ops: &[u8]| {
        let mut dict = dictionary! {
            "ShadingType" => stype,
            "ColorSpace" => "DeviceRGB",
            "BitsPerCoordinate" => 8i64,
            "BitsPerComponent" => 8i64,
            "BitsPerFlag" => 8i64,
            "Decode" => vec![
                0.into(), 1.into(), 0.into(), 1.into(),
                0.into(), 1.into(), 0.into(), 1.into(), 0.into(), 1.into(),
            ],
        };
        if let Some(b) = bbox {
            dict.set(
                "BBox",
                b.into_iter().map(Object::from).collect::<Vec<Object>>(),
            );
        }
        build_pdf(64.0, 64.0, Stream::new(dict, data).into(), ops, None)
    };

    let coons_bmp = render_pdf(&make_patch(
        6,
        coons_bytes.clone(),
        None,
        b"64 0 0 64 0 0 cm /Sh sh",
    ));
    let tensor_bmp = render_pdf(&make_patch(
        7,
        tensor_bytes,
        None,
        b"64 0 0 64 0 0 cm /Sh sh",
    ));
    assert_eq!(coons_bmp, tensor_bmp);
    // Center of planar patch with corners (1,0,0),(0,1,0),(0,0,1),(1,1,1) is (0.5,0.5,0.5).
    let center = coons_bmp.pixel_rgba(32, 32).unwrap();
    for ch in 0..3 {
        assert!(
            center[ch].abs_diff(127) <= 3,
            "center channel {ch}: {center:?}"
        );
    }

    // Sheared BBox over mesh retains smooth antialiased boundary coverage.
    let clipped_bmp = render_pdf(&make_patch(
        6,
        coons_bytes,
        Some([0.2, 0.2, 0.7, 0.7]),
        b"1 0 0 -1 0 64 cm 64 16 32 64 0 0 cm /Sh sh",
    ));
    assert_eq!(clipped_bmp.pixel_rgba(0, 0), Some([255, 255, 255, 255]));
    let non_white = clipped_bmp
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| **p != [255, 255, 255, 255])
        .count();
    assert!(non_white > 200, "expected sheared clipped mesh interior");
}

#[test]
fn shading_respects_cancellation_work_budget_and_invalid_bbox() {
    let bytes = build_pdf(
        32.0,
        32.0,
        axial_dict([0.0, 0.0, 32.0, 0.0], Some([4.0, 4.0, 28.0, 28.0]), None),
        b"1 0 0 -1 0 32 cm 1 0.25 0.5 1 0 0 cm /Sh sh",
        None,
    );
    let doc = PdfDocument::open_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();

    // Cancellation aborts cleanly.
    let calls = Cell::new(0);
    let cancel = || {
        calls.set(calls.get() + 1);
        calls.get() > 2
    };
    assert_eq!(
        doc.render(
            0,
            1.0,
            &RenderOptions::default(),
            Some(&Control::with_cancel(&cancel))
        )
        .unwrap_err()
        .status,
        Status::Cancelled
    );

    // Work budget enforces resource limit cleanly.
    let tight = RenderOptions {
        work_budget: 200,
        ..Default::default()
    };
    assert_eq!(
        doc.render(0, 1.0, &tight, None).unwrap_err().status,
        Status::Limit
    );

    // Invalid BBox array arity returns Format error.
    let bad_sh: Object = dictionary! {
        "ShadingType" => 2i64,
        "ColorSpace" => "DeviceGray",
        "Coords" => vec![0.into(), 0.into(), 16.into(), 0.into()],
        "BBox" => vec![0.into(), 0.into(), 4.into()],
        "Function" => dictionary! {
            "FunctionType" => 2i64,
            "Domain" => vec![0.into(), 1.into()],
            "C0" => vec![0.into()],
            "C1" => vec![1.into()],
            "N" => 1i64,
        },
    }
    .into();
    let bad_bytes = build_pdf(16.0, 16.0, bad_sh, b"/Sh sh", None);
    let bad_doc = PdfDocument::open_memory(&bad_bytes, &PdfOpenOptions::default(), None).unwrap();
    assert_eq!(
        bad_doc
            .render(0, 1.0, &RenderOptions::default(), None)
            .unwrap_err()
            .status,
        Status::Format
    );

    // Singular CTM paints nothing without error or panic.
    let singular = build_pdf(
        16.0,
        16.0,
        axial_dict([0.0, 0.0, 16.0, 0.0], Some([4.0, 4.0, 12.0, 12.0]), None),
        b"0 0 0 0 0 0 cm /Sh sh",
        None,
    );
    let singular_bmp = render_pdf(&singular);
    assert!(singular_bmp.pixels.iter().all(|&b| b == 255));
}

#[test]
fn repeated_gradients_reuse_samples_without_crossing_form_color_spaces() {
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    let mut ramp = axial_dict([0., 0., 4., 0.], None, None);
    ramp.as_dict_mut().unwrap().set("ColorSpace", "Ink");
    let sh = pdf.add_object(ramp);
    let mut form = |rgb: [i64; 3], uses: usize| {
        let color = rgb.map(Object::from).to_vec();
        let ink = vec![
            Object::from("Separation"),
            Object::from("Spot"),
            Object::from("DeviceRGB"),
            Object::Dictionary(dictionary! {
                "FunctionType" => 2i64, "Domain" => vec![0.into(), 1.into()],
                "C0" => color.clone(), "C1" => color, "N" => 1i64,
            }),
        ];
        pdf.add_object(Stream::new(
            dictionary! {
                "Type"=>"XObject", "Subtype"=>"Form",
                "BBox"=>vec![0.into(),0.into(),4.into(),4.into()],
                "Resources"=>dictionary!{
                    "Shading"=>dictionary!{"S"=>sh},
                    "ColorSpace"=>dictionary!{"Ink"=>ink},
                },
            },
            b"/S sh\n".repeat(uses),
        ))
    };
    // Re-evaluating two functions per entry on every pass exceeds the
    // million-step page limit. The second form uses the same indirect ramp.
    let red = form([1, 0, 0], 1000);
    let blue = form([0, 0, 1], 1);
    let content = pdf.add_object(Stream::new(
        dictionary! {},
        b"/A Do 1 0 0 1 4 0 cm /B Do".to_vec(),
    ));
    let page = pdf.add_object(dictionary! {
        "Type"=>"Page", "Parent"=>tree, "MediaBox"=>vec![0.into(),0.into(),8.into(),4.into()],
        "Resources"=>dictionary!{"XObject"=>dictionary!{"A"=>red, "B"=>blue}},
        "Contents"=>content,
    });
    pdf.objects.insert(
        tree,
        dictionary! {
            "Type"=>"Pages","Count"=>1i64,"Kids"=>vec![page.into()]
        }
        .into(),
    );
    let root = pdf.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    let doc = PdfDocument::open_reader_memory(&bytes, &PdfOpenOptions::default(), None).unwrap();
    let paint = doc.render(0, 1., &RenderOptions::default(), None).unwrap();
    assert_eq!(paint.pixel_rgba(2, 2), Some([255, 0, 0, 255]));
    assert_eq!(paint.pixel_rgba(6, 2), Some([0, 0, 255, 255]));
}

#[test]
fn native_radial_table_bounds_function_work_and_preserves_tile_phase() {
    // A six-level function evaluated independently at every covered pixel
    // would consume over one million steps even before antialiasing.
    let mut ramp = dictionary! {
        "FunctionType" => 2i64, "Domain" => vec![0.into(), 1.into()],
        "C0" => vec![0.into()], "C1" => vec![1.into()], "N" => 2i64,
    };
    for _ in 0..5 {
        ramp = dictionary! {
            "FunctionType" => 3i64, "Domain" => vec![0.into(),1.into()],
            "Functions" => vec![Object::Dictionary(ramp)],
            "Bounds" => Object::Array(Vec::new()), "Encode" => vec![0.into(),1.into()],
        };
    }
    let sh = dictionary! {
        "ShadingType" => 3i64, "ColorSpace" => "DeviceGray",
        "Coords" => vec![0.into(),0.into(),0.into(),0.into(),0.into(),420.into()],
        "Extend" => vec![true.into(),true.into()], "Function" => ramp,
    };
    let pdf = build_pdf(420., 420., sh.into(), b"/Sh sh", None);
    let doc = PdfDocument::open_reader_memory(&pdf, &PdfOpenOptions::default(), None).unwrap();
    let options = RenderOptions::default();
    let full = doc.render(0, 1., &options, None).unwrap();
    assert!(full.pixel_rgba(0, 419).unwrap()[0] <= 1);
    assert!(full.pixel_rgba(209, 419).unwrap()[0].abs_diff(64) <= 1);
    assert_eq!(full.pixel_rgba(419, 0).unwrap()[0], 255);
    let rect = TileRect {
        x: 240,
        y: 98,
        width: 45,
        height: 32,
    };
    let tile = doc.render_tile(0, 1., rect, &options, None).unwrap();
    for y in 0..rect.height {
        for x in 0..rect.width {
            assert_eq!(
                tile.pixel_rgba(x, y),
                full.pixel_rgba(x + rect.x, y + rect.y)
            );
        }
    }
}

#[test]
fn mask_shading_respects_parent_bounds_without_squaring_clip_coverage() {
    use exreader_pdf::renderer::{PdfCanvas, PdfCanvasConfig};
    let mut pdf = Document::with_version("1.7");
    let tree = pdf.new_object_id();
    let shading = pdf.add_object(axial_dict([0., 0., 1., 0.], None, None));
    pdf.get_object_mut(shading)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Extend", vec![true.into(), true.into()]);
    let form = pdf.add_object(Stream::new(
        dictionary! {
            "Type"=>"XObject", "Subtype"=>"Form",
            "BBox"=>vec![0.into(),0.into(),64.into(),64.into()],
            "Group"=>dictionary!{"S"=>"Transparency","CS"=>"DeviceGray","I"=>true},
            "Resources"=>dictionary!{"Shading"=>dictionary!{"S"=>shading}},
        },
        b"/S sh".to_vec(),
    ));
    let contents = pdf.add_object(Stream::new(
        dictionary! {},
        b"q 10.5 10 8 9 re W n /GS gs 0 g 10 10 9 9 re f Q 1 0 0 rg 34 16 4 4 re f".to_vec(),
    ));
    let mask = dictionary! {"S"=>"Luminosity","G"=>form};
    let page = pdf.add_object(dictionary! {
        "Type"=>"Page","Parent"=>tree,"MediaBox"=>vec![0.into(),0.into(),64.into(),64.into()],
        "Resources"=>dictionary!{"ExtGState"=>dictionary!{"GS"=>dictionary!{"SMask"=>mask}}},
        "Contents"=>contents,
    });
    pdf.objects.insert(
        tree,
        dictionary! {"Type"=>"Pages","Count"=>1i64,"Kids"=>vec![page.into()]}.into(),
    );
    let root = pdf.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
    pdf.trailer.set("Root", root);
    let mut data = Vec::new();
    pdf.save_to(&mut data).unwrap();
    let doc = PdfDocument::open_reader_memory(&data, &PdfOpenOptions::default(), None).unwrap();
    // A whole-page shader would require at least 64*64*48 work units.
    let config = PdfCanvasConfig {
        width: 64,
        height: 64,
        channels: 4,
        background: 0xffff_ffff,
        mask_budget: 0,
        layer_budget: 0,
        work_budget: 30_000,
    };
    let mut canvas = PdfCanvas::create(&config, None).unwrap();
    doc.draw(0, [1., 0., 0., -1., 0., 64.], &mut canvas, None)
        .unwrap();
    let image = canvas.take().unwrap();
    assert!(image.pixel_rgba(10, 50).unwrap()[0].abs_diff(128) <= 1);
    assert_eq!(image.pixel_rgba(12, 50).unwrap(), [0, 0, 0, 255]);
    assert_eq!(image.pixel_rgba(19, 50).unwrap(), [255; 4]);
    assert_eq!(image.pixel_rgba(35, 46).unwrap(), [255, 0, 0, 255]);
}

#[test]
fn radial_shading_rejects_outside_tangent_cone_and_zero_radii() {
    let ramp = |c0: f64, c1: f64| {
        dictionary! {
            "FunctionType" => 2i64,
            "Domain" => vec![0.into(), 1.into()],
            "C0" => vec![c0.into()],
            "C1" => vec![c1.into()],
            "N" => 1i64,
        }
    };
    // Both circles have radius 0: ISO 32000-1 / native C paints nothing.
    let zero_sh = dictionary! {
        "ShadingType" => 3i64,
        "ColorSpace" => "DeviceGray",
        "Coords" => vec![4.into(), 8.into(), 0.into(), 20.into(), 8.into(), 0.into()],
        "Extend" => vec![true.into(), true.into()],
        "Function" => ramp(0.0, 0.0),
    };
    // Align the line of centres with the renderer's quarter-pixel samples.
    // Treating the double root as coverage would leave a grey stripe.
    let zero_pdf = build_pdf(32.0, 16.0, zero_sh.into(), b"1 0 0 1 0 .25 cm /Sh sh", None);
    let zero_doc =
        PdfDocument::open_reader_memory(&zero_pdf, &PdfOpenOptions::default(), None).unwrap();
    let zero_bmp = zero_doc
        .render(0, 1.0, &RenderOptions::default(), None)
        .unwrap();
    assert!(zero_bmp.pixels.iter().all(|&b| b == 255));

    // Cone tangent line: c0=(10,16,r=1), c1=(20,16,r=2) => at x=10, |y-16| ≈ 1.00504.
    let cone_sh = dictionary! {
        "ShadingType" => 3i64,
        "ColorSpace" => "DeviceGray",
        "Coords" => vec![
            10.into(), 16.into(), 1.into(),
            20.into(), 16.into(), 2.into(),
        ],
        "Extend" => vec![true.into(), true.into()],
        "Function" => ramp(0.0, 0.0),
    };
    // Shift so pixel (10, 14) sits cleanly outside the tangent cone while (10, 15) hits.
    let cone_pdf = build_pdf(
        32.0,
        32.0,
        cone_sh.into(),
        b"1 0 0 1 0 -0.0051 cm /Sh sh",
        None,
    );
    let cone_doc =
        PdfDocument::open_reader_memory(&cone_pdf, &PdfOpenOptions::default(), None).unwrap();
    let cone_bmp = cone_doc
        .render(0, 1.0, &RenderOptions::default(), None)
        .unwrap();
    assert_eq!(cone_bmp.pixel_rgba(10, 14).unwrap(), [255; 4]);
    assert_eq!(cone_bmp.pixel_rgba(10, 15).unwrap(), [0, 0, 0, 255]);
}
