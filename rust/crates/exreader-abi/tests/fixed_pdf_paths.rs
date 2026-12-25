// SPDX-License-Identifier: MIT
//! Filename routing and bounded random access through the public path API.
use exreader_abi::{raw::*, *};
use exreader_core::error::Limits;
use std::{
    ffi::{CStr, CString, c_void},
    fs::File,
    io::{Seek, SeekFrom, Write},
    path::PathBuf,
    ptr::{dangling_mut, null},
};

struct Fixture(PathBuf);

impl Fixture {
    fn create(suffix: &str) -> (Self, File) {
        let path =
            std::env::temp_dir().join(format!("exreader-fixed-{}-{suffix}", std::process::id()));
        let file = File::create_new(&path).unwrap();
        (Self(path), file)
    }

    fn name(&self) -> CString {
        CString::new(self.0.to_str().unwrap()).unwrap()
    }

    fn pdf(suffix: &str, large: bool) -> Self {
        let (path, mut file) = Self::create(suffix);
        let paint = "1 0 0 rg 5 5 32 25 re f\n";
        let mut offsets = Vec::new();
        writeln!(file, "%PDF-1.4").unwrap();
        for (index, body) in [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 44 36] /Resources << >> /Contents 4 0 R >>",
            &format!("<< /Length {} >>\nstream\n{paint}endstream", paint.len()),
        ].iter().enumerate() {
            offsets.push(file.stream_position().unwrap());
            writeln!(file, "{} 0 obj\n{body}\nendobj", index+1).unwrap();
        }
        if large {
            // A valid unreferenced stream between the page and its xref.
            // The test never allocates a full-size input buffer.
            offsets.push(file.stream_position().unwrap());
            writeln!(file, "5 0 obj\n<< /Length {} >>\nstream", Limits::MAX_INPUT).unwrap();
            file.seek(SeekFrom::Current(i64::try_from(Limits::MAX_INPUT).unwrap()))
                .unwrap();
            writeln!(file, "\nendstream\nendobj").unwrap();
        }
        let xref = file.stream_position().unwrap();
        let count = offsets.len() + 1;
        writeln!(file, "xref\n0 {count}\n0000000000 65535 f ").unwrap();
        for offset in offsets {
            writeln!(file, "{offset:010} 00000 n ").unwrap();
        }
        writeln!(
            file,
            "trailer\n<< /Root 1 0 R /Size {count} >>\nstartxref\n{xref}\n%%EOF"
        )
        .unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn path_open_preserves_pdf_title_page_pixels_and_memory_bound() {
    for (suffix, large) in [
        ("plain", false),
        ("valid.bin", false),
        ("valid.PDFX", false),
        ("valid.PdF", false),
        ("large.pdf", true),
    ] {
        let file = Fixture::pdf(suffix, large);
        let path = file.name();
        let mut doc = dangling_mut();
        let mut error = exr_error::default();
        let mut security = exr_pdf_security_info {
            struct_size: size_of::<exr_pdf_security_info>(),
            encrypted: 1,
            ..Default::default()
        };
        let opts = exr_fixed_open_options {
            struct_size: size_of::<exr_fixed_open_options>(),
            pdf_security: &mut security,
            ..Default::default()
        };
        // SAFETY: the path, security record and outputs live through open.
        // The document and bitmap are owned until their respective frees.
        unsafe {
            assert_eq!(
                exr_fixed_open(path.as_ptr(), &opts, &mut doc, &mut error),
                EXR_OK,
                "{suffix}"
            );
            assert!(!doc.is_null());
            assert_eq!(security.encrypted, 0);
            assert_eq!(exr_fixed_page_count(doc), 1);
            let title = CStr::from_ptr(exr_fixed_title(doc)).to_str().unwrap();
            assert_eq!(title, file.0.file_name().unwrap().to_str().unwrap());
            let mut image = exr_bitmap::default();
            assert_eq!(
                exr_fixed_render(doc, 0, 1., null(), &mut image, &mut error),
                EXR_OK,
                "{suffix}"
            );
            assert!(exr_fixed_memory_size(doc) < 2 * Limits::DEFAULT_SOURCE_CACHE_BUDGET);
            exr_fixed_free(doc);
            assert_eq!((image.width, image.height, image.channels), (44, 36, 4));
            assert!(!image.pixels.is_null());
            let pixel = image.pixels.add(18 * image.stride as usize + 22 * 4);
            assert_eq!(std::slice::from_raw_parts(pixel, 4), &[255, 0, 0, 255]);
            exr_bitmap_free(&mut image);
        }
    }
}

unsafe extern "C" fn cancelled(_: *mut c_void) -> i32 {
    1
}

#[test]
fn cancellation_precedes_probing_and_reserved_extensions_keep_their_reader() {
    let mut error = exr_error::default();
    let opts = exr_fixed_open_options {
        struct_size: size_of::<exr_fixed_open_options>(),
        control: exr_control {
            cancelled: Some(cancelled),
            ..Default::default()
        },
        ..Default::default()
    };
    for suffix in ["invalid.CbZ", "invalid.PpT", "invalid.PpTx"] {
        let file = Fixture::pdf(suffix, false);
        let path = file.name();
        let mut doc = dangling_mut();
        // SAFETY: options, callback, path, error and output slots are live
        // throughout both calls. Both failures must clear the document.
        unsafe {
            assert_eq!(
                exr_fixed_open(path.as_ptr(), &opts, &mut doc, &mut error),
                EXR_CANCELLED
            );
            assert!(doc.is_null());
            doc = dangling_mut();
            assert_ne!(
                exr_fixed_open(path.as_ptr(), null(), &mut doc, &mut error),
                EXR_OK
            );
            assert!(doc.is_null());
        }
    }
}

#[test]
fn filename_and_magic_route_the_supported_archive_and_ole_formats() {
    for (original, suffix, pages) in [
        ("ppt-fills/gradient.ppt", "ole.blob", 1),
        ("pptx-text/size12.pptx", "slides.bin", 1),
        ("pptx-text/size12.pptx", "slides.pdf", 1),
        ("comic.cbz", "pages.CbZ", 4),
        ("comic.cbz", "pages.zip", 0),
    ] {
        let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures")
            .join(original);
        let (fixture, mut out) = Fixture::create(suffix);
        std::io::copy(&mut File::open(src).unwrap(), &mut out).unwrap();
        drop(out);
        let path = fixture.name();
        let mut doc = dangling_mut();
        let mut error = exr_error::default();
        // SAFETY: path and outputs are live, and successful documents are
        // queried and freed while their backing test file still exists.
        unsafe {
            let status = exr_fixed_open(path.as_ptr(), null(), &mut doc, &mut error);
            if pages == 0 {
                assert_eq!(status, EXR_FORMAT);
                assert!(doc.is_null());
            } else {
                assert_eq!(status, EXR_OK, "{suffix}");
                assert_eq!(exr_fixed_page_count(doc), pages);
                exr_fixed_free(doc);
            }
        }
    }
}
