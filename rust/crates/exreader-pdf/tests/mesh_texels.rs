// SPDX-License-Identifier: MIT
//! Byte rounding at the quarter-pixel taps of the native mesh path.

use exreader_core::fixed::{FixedDocument, RenderOptions, TileRect};
use exreader_pdf::{PdfDocument, PdfOpenOptions};

type Sample = (u32, u32, [u8; 3]);

fn check_mesh(data: &[u8], samples: &[Sample], tile_samples: &[Sample]) {
    let doc = PdfDocument::open_reader_memory(data, &PdfOpenOptions::default(), None).unwrap();
    let options = RenderOptions::default();
    let page = doc.render(0, 1., &options, None).unwrap();
    for &(x, y, [r, g, b]) in samples {
        assert_eq!(page.pixel_rgba(x, y), Some([r, g, b, 255]), "at ({x}, {y})");
    }
    let area = TileRect {
        x: 23,
        y: 7,
        width: 52,
        height: 66,
    };
    let tile = doc.render_tile(0, 1., area, &options, None).unwrap();
    // The native tile uses its own inverse transform. At exact half-byte
    // ties it can round to the other neighbour than the page. Pin both
    // outputs, including tile coordinates that distinguish the two paths.
    for &(x, y, [r, g, b]) in tile_samples {
        assert_eq!(
            tile.pixel_rgba(x, y),
            Some([r, g, b, 255]),
            "tile at ({x}, {y})"
        );
    }
    for y in 0..area.height {
        for x in 0..area.width {
            let full = page.pixel_rgba(x + area.x, y + area.y).unwrap();
            let part = tile.pixel_rgba(x, y).unwrap();
            assert_eq!(part[3], full[3]);
            let tolerance = u8::from(!tile_samples.is_empty());
            assert!(
                part.into_iter()
                    .zip(full)
                    .all(|(a, b)| a.abs_diff(b) <= tolerance),
                "tile pixel at ({x}, {y}): {part:?}, page {full:?}"
            );
        }
    }
}

#[test]
fn triangle_and_lattice_edges_use_premultiplied_byte_taps() {
    check_mesh(
        include_bytes!("../../../../tests/fixtures/pdf-color/shading-mesh4.pdf"),
        &[(1, 63, [10, 0, 237]), (8, 81, [55, 0, 120])],
        &[],
    );
    check_mesh(
        include_bytes!("../../../../tests/fixtures/render-audit/mesh5.pdf"),
        &[
            (46, 9, [94, 118, 231]),
            (75, 27, [122, 192, 185]),
            (39, 74, [89, 100, 65]),
        ],
        &[(23, 2, [94, 119, 231]), (14, 4, [66, 96, 226])],
    );
}

#[test]
fn coons_and_tensor_patches_keep_the_same_half_byte_ties() {
    for bytes in [
        &include_bytes!("../../../../tests/fixtures/pdf-color/shading-mesh6.pdf")[..],
        &include_bytes!("../../../../tests/fixtures/pdf-color/shading-mesh7.pdf")[..],
    ] {
        check_mesh(
            bytes,
            &[
                (46, 9, [25, 135, 118]),
                (93, 37, [95, 100, 239]),
                (34, 66, [169, 114, 88]),
            ],
            &[(23, 2, [25, 135, 119]), (10, 5, [32, 159, 86])],
        );
    }
    check_mesh(
        include_bytes!("../../../../tests/fixtures/pdf-color/shading-mesh7-bulge.pdf"),
        &[(53, 3, [7, 117, 138]), (96, 9, [24, 30, 246])],
        &[(40, 0, [15, 94, 166]), (39, 4, [23, 98, 165])],
    );
}

#[test]
#[cfg(feature = "icc")]
fn regular_cmyk_tensor_uses_the_display_profile_grid() {
    check_mesh(
        include_bytes!("../../../../tests/fixtures/pdf-color/shading-mesh7-cmyk.pdf"),
        &[
            (3, 0, [0, 149, 222]),
            (79, 35, [99, 97, 155]),
            (0, 58, [150, 103, 97]),
            (55, 78, [191, 131, 135]),
        ],
        &[(5, 14, [33, 119, 166]), (14, 21, [73, 113, 157])],
    );
}
