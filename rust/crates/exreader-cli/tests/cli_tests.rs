// SPDX-License-Identifier: MIT

//! End-to-end tests for the `exreader` CLI binary.

use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .canonicalize()
        .expect("repo root")
}

fn exreader_bin() -> &'static str {
    env!("CARGO_BIN_EXE_exreader")
}

#[test]
fn cli_info_text_search_links_hit_and_render() {
    let root = repo_root();
    let shs = root.join("showcase").join("samples").join("shs.pdf");
    let links_pdf = root
        .join("tests")
        .join("fixtures")
        .join("pdf-reader-links.pdf");
    let text_pdf = root
        .join("tests")
        .join("fixtures")
        .join("pdf-public-text.pdf");

    // info --json
    let out = Command::new(exreader_bin())
        .args(["info", shs.to_str().unwrap(), "--json"])
        .output()
        .expect("run info");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).expect("info json");
    assert_eq!(info["page_count"], 36);
    assert_eq!(info["format"], "PDF");

    // text --page 0 --words --json
    let out = Command::new(exreader_bin())
        .args([
            "text",
            shs.to_str().unwrap(),
            "--page",
            "0",
            "--words",
            "--json",
        ])
        .output()
        .expect("run text");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text_json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("text json");
    let regions = text_json[0]["regions"].as_array().unwrap();
    assert_ne!(regions.len(), 0);

    // search --ignore-case --normalize --json
    let out = Command::new(exreader_bin())
        .args([
            "search",
            shs.to_str().unwrap(),
            "fips",
            "--ignore-case",
            "--normalize",
            "--json",
        ])
        .output()
        .expect("run search");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let hits: serde_json::Value = serde_json::from_slice(&out.stdout).expect("search json");
    assert_eq!(hits.as_array().unwrap().len(), 1);

    // links --json
    let out = Command::new(exreader_bin())
        .args(["links", links_pdf.to_str().unwrap(), "--json"])
        .output()
        .expect("run links");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let annots: serde_json::Value = serde_json::from_slice(&out.stdout).expect("links json");
    assert_eq!(annots.as_array().unwrap().len(), 4);
    assert_eq!(annots[0]["link_uri"], "https://example.org/");
    assert_eq!(annots[2]["link_page"], 0);

    // hit --json
    let out = Command::new(exreader_bin())
        .args([
            "hit",
            text_pdf.to_str().unwrap(),
            "0",
            "211",
            "630",
            "--json",
        ])
        .output()
        .expect("run hit");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let hit_json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("hit json");
    assert_eq!(hit_json["found"], true);

    // render PNG + tile PNG
    let tmp = std::env::temp_dir().join("exreader_cli_test");
    std::fs::create_dir_all(&tmp).expect("mkdir");
    let full_png = tmp.join("shs_p0.png");
    let tile_png = tmp.join("shs_p0_tile.png");

    let out = Command::new(exreader_bin())
        .args([
            "render",
            shs.to_str().unwrap(),
            full_png.to_str().unwrap(),
            "--page",
            "0",
            "--width",
            "320",
        ])
        .output()
        .expect("run render");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(&full_png).expect("read png");
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    let out = Command::new(exreader_bin())
        .args([
            "render",
            shs.to_str().unwrap(),
            tile_png.to_str().unwrap(),
            "--page",
            "0",
            "--scale",
            "0.5",
            "--tile",
            "0,0,64,64",
        ])
        .output()
        .expect("run render tile");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let tile_bytes = std::fs::read(&tile_png).expect("read tile png");
    assert!(tile_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    let _ = std::fs::remove_file(&full_png);
    let _ = std::fs::remove_file(&tile_png);
    let _ = std::fs::remove_dir(&tmp);
}

#[test]
fn cli_reflow_info_text_search_links_and_unsupported_pdf_cmds() {
    let fixtures = repo_root().join("tests").join("fixtures");
    for (file, expected_format) in [
        ("sample.epub", "EPUB"),
        ("rich.docx", "DOCX"),
        ("rich.fb2", "FB2"),
        ("sample.html", "HTML"),
        ("sample.txt", "TXT"),
        ("utf16.txt", "TXT"),
        ("sample.rtf", "RTF"),
        ("sample.mobi", "MOBI"),
    ] {
        let path = fixtures.join(file);
        let out = Command::new(exreader_bin())
            .args(["info", path.to_str().unwrap(), "--json"])
            .output()
            .unwrap_or_else(|e| panic!("run info {file}: {e}"));
        assert!(
            out.status.success(),
            "{file}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let info: serde_json::Value = serde_json::from_slice(&out.stdout).expect("info json");
        assert_eq!(info["format"], expected_format, "{file}");
        assert!(info["text_bytes"].as_u64().unwrap() > 0, "{file}");
    }

    // text --json on utf16.txt
    let utf16 = fixtures.join("utf16.txt");
    let out = Command::new(exreader_bin())
        .args(["text", utf16.to_str().unwrap(), "--json"])
        .output()
        .expect("run text utf16");
    assert!(out.status.success());
    let text_json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("text json");
    assert!(
        text_json["text"]
            .as_str()
            .unwrap()
            .contains("Second paragraph")
    );

    // search --all --json on rich.docx
    let docx = fixtures.join("rich.docx");
    let out = Command::new(exreader_bin())
        .args([
            "search",
            docx.to_str().unwrap(),
            "list",
            "-i",
            "--all",
            "--json",
        ])
        .output()
        .expect("run search docx");
    assert!(out.status.success());
    let hits: serde_json::Value = serde_json::from_slice(&out.stdout).expect("search json");
    assert!(hits.as_array().unwrap().len() >= 3);

    // links --json on rich.fb2
    let fb2 = fixtures.join("rich.fb2");
    let out = Command::new(exreader_bin())
        .args(["links", fb2.to_str().unwrap(), "--json"])
        .output()
        .expect("run links fb2");
    assert!(out.status.success());
    let links: serde_json::Value = serde_json::from_slice(&out.stdout).expect("links json");
    assert_eq!(links.as_array().unwrap().len(), 1);
    assert_eq!(links[0]["role"], "doc-noteref");

    // Reflow pages, render (with --width, --height, --font, --theme), and hit tests
    let latin_font = repo_root()
        .join("tests")
        .join("fixtures")
        .join("font_manager")
        .join("latin-serif.ttf");
    let tmp = std::env::temp_dir().join("exreader_cli_reflow_render");
    std::fs::create_dir_all(&tmp).expect("mkdir");
    for file in [
        "sample.epub",
        "rich.fb2",
        "rich.docx",
        "sample.rtf",
        "sample.mobi",
        "sample.html",
        "utf16.txt",
    ] {
        let path = fixtures.join(file);
        let out = Command::new(exreader_bin())
            .args([
                "pages",
                path.to_str().unwrap(),
                "--width",
                "320",
                "--height",
                "480",
                "--font",
                latin_font.to_str().unwrap(),
                "--json",
            ])
            .output()
            .unwrap_or_else(|e| panic!("run pages {file}: {e}"));
        assert!(
            out.status.success(),
            "pages {file}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let pjson: serde_json::Value = serde_json::from_slice(&out.stdout).expect("pages json");
        assert!(pjson["page_count"].as_u64().unwrap() >= 1, "{file}");

        let out_png = tmp.join(format!("{file}.png"));
        let r_out = Command::new(exreader_bin())
            .args([
                "render",
                path.to_str().unwrap(),
                out_png.to_str().unwrap(),
                "--page",
                "0",
                "--width",
                "320",
                "--height",
                "480",
                "--font",
                latin_font.to_str().unwrap(),
                "--theme",
                "sepia",
            ])
            .output()
            .unwrap_or_else(|e| panic!("run render {file}: {e}"));
        assert!(
            r_out.status.success(),
            "render {file}: {}",
            String::from_utf8_lossy(&r_out.stderr)
        );
        let png_bytes = std::fs::read(&out_png).expect("read rendered png");
        assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "{file}");
        let w = u32::from_be_bytes([png_bytes[16], png_bytes[17], png_bytes[18], png_bytes[19]]);
        let h = u32::from_be_bytes([png_bytes[20], png_bytes[21], png_bytes[22], png_bytes[23]]);
        assert_eq!((w, h), (320, 480), "{file}");
        let _ = std::fs::remove_file(&out_png);
    }

    let h_out = Command::new(exreader_bin())
        .args([
            "hit",
            fb2.to_str().unwrap(),
            "0",
            "60",
            "60",
            "--width",
            "320",
            "--height",
            "480",
            "--font",
            latin_font.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("run hit fb2");
    assert!(
        h_out.status.success(),
        "hit fb2: {}",
        String::from_utf8_lossy(&h_out.stderr)
    );
    let hit_json: serde_json::Value = serde_json::from_slice(&h_out.stdout).expect("hit json");
    assert_eq!(hit_json["found"], true);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn cli_fixed_formats_and_sevenz_commands() {
    let root = repo_root();
    let fixtures = root.join("tests").join("fixtures");
    let tmp = std::env::temp_dir().join("exreader_cli_fixed_test");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("mkdir");

    let cases = [
        ("comic.cbz", "CBZ", 4usize),
        ("pptx-shapes/rect.pptx", "PPTX", 1),
        ("ppt-legacy/slides-5.ppt", "PPT", 5),
    ];
    for (rel, format, pages) in cases {
        let path = fixtures.join(rel);
        let path = path.to_str().expect("utf8 path");
        let out = Command::new(exreader_bin())
            .args(["info", path, "--json"])
            .output()
            .expect("fixed info");
        assert!(
            out.status.success(),
            "{rel}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let info: serde_json::Value = serde_json::from_slice(&out.stdout).expect("info json");
        assert_eq!(info["format"], format, "{rel}");
        assert_eq!(info["page_count"], pages, "{rel}");
        assert_eq!(
            info["pages"].as_array().expect("pages").len(),
            pages,
            "{rel}"
        );

        let out = Command::new(exreader_bin())
            .args(["pages", path, "--json"])
            .output()
            .expect("fixed pages");
        assert!(out.status.success(), "{rel} pages");
        let rows: serde_json::Value = serde_json::from_slice(&out.stdout).expect("pages json");
        assert_eq!(rows.as_array().expect("rows").len(), pages, "{rel}");

        let out = Command::new(exreader_bin())
            .args(["text", path, "--json"])
            .output()
            .expect("fixed text");
        assert!(out.status.success(), "{rel} text");
        let text: serde_json::Value = serde_json::from_slice(&out.stdout).expect("text json");
        assert_eq!(text.as_array().expect("text rows").len(), pages, "{rel}");

        let out = Command::new(exreader_bin())
            .args(["links", path, "--json"])
            .output()
            .expect("fixed links");
        assert!(out.status.success(), "{rel} links");
        let links: serde_json::Value = serde_json::from_slice(&out.stdout).expect("links json");
        assert!(links.as_array().expect("links rows").is_empty(), "{rel}");

        let out = Command::new(exreader_bin())
            .args(["search", path, "x", "--json"])
            .output()
            .expect("fixed search");
        assert!(out.status.success(), "{rel} search");
        let hits: serde_json::Value = serde_json::from_slice(&out.stdout).expect("search json");
        assert!(hits.as_array().expect("hits").is_empty(), "{rel}");

        let out = Command::new(exreader_bin())
            .args(["hit", path, "0", "10", "10", "--json"])
            .output()
            .expect("fixed hit");
        assert!(out.status.success(), "{rel} hit");
        let hit: serde_json::Value = serde_json::from_slice(&out.stdout).expect("hit json");
        assert_eq!(hit["found"], false, "{rel}");

        let png = tmp.join(format!("{}.png", format.to_lowercase()));
        let out = Command::new(exreader_bin())
            .args([
                "render",
                path,
                png.to_str().unwrap(),
                "--page",
                "0",
                "--scale",
                "0.25",
            ])
            .output()
            .expect("fixed render");
        assert!(
            out.status.success(),
            "{rel} render: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let bytes = std::fs::read(&png).expect("read png");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "{rel}");
    }

    // Tile + grayscale BMP rendering through the fixed path.
    let cbz = fixtures.join("comic.cbz");
    let bmp = tmp.join("tile.bmp");
    let out = Command::new(exreader_bin())
        .args([
            "render",
            cbz.to_str().unwrap(),
            bmp.to_str().unwrap(),
            "--scale",
            "1",
            "--tile",
            "0,0,2,2",
            "--gray",
        ])
        .output()
        .expect("fixed tile");
    assert!(
        out.status.success(),
        "fixed tile: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(std::fs::read(&bmp).expect("bmp").starts_with(b"BM"));

    // 7z listing and extraction.
    let archive = fixtures.join("sevenz").join("properties.7z");
    let out = Command::new(exreader_bin())
        .args(["sevenz", "list", archive.to_str().unwrap(), "--json"])
        .output()
        .expect("sevenz list");
    assert!(
        out.status.success(),
        "sevenz list: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let entries: serde_json::Value = serde_json::from_slice(&out.stdout).expect("7z json");
    let entries = entries.as_array().expect("7z entries");
    assert!(!entries.is_empty(), "7z archive should contain entries");
    let (index, entry) = entries
        .iter()
        .enumerate()
        .find(|(_, entry)| entry["is_directory"] == false)
        .expect("file entry");
    let extracted = tmp.join("extracted.bin");
    let out = Command::new(exreader_bin())
        .args([
            "sevenz",
            "extract",
            archive.to_str().unwrap(),
            &index.to_string(),
            extracted.to_str().unwrap(),
        ])
        .output()
        .expect("sevenz extract");
    assert!(
        out.status.success(),
        "sevenz extract: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::metadata(&extracted).expect("metadata").len(),
        entry["size"].as_u64().expect("size")
    );

    let bad = fixtures.join("sevenz").join("traversal.7z");
    let out = Command::new(exreader_bin())
        .args(["sevenz", "list", bad.to_str().unwrap()])
        .output()
        .expect("sevenz bad");
    assert!(!out.status.success());
    let out = Command::new(exreader_bin())
        .args([
            "sevenz",
            "extract",
            archive.to_str().unwrap(),
            &index.to_string(),
            extracted.to_str().unwrap(),
            "--max-unpack",
            "1",
        ])
        .output()
        .expect("sevenz limit");
    assert!(!out.status.success());

    let _ = std::fs::remove_dir_all(&tmp);
}

fn decode_png_rgba(path: &Path) -> (u32, u32, Vec<u8>) {
    let file = std::fs::File::open(path).expect("open png");
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().expect("read png info");
    let buf_len = reader.output_buffer_size().expect("png buf size");
    let mut buf = vec![0u8; buf_len];
    let info = reader.next_frame(&mut buf).expect("decode png frame");
    let raw = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => raw
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => raw
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        png::ColorType::Grayscale => raw.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        other @ png::ColorType::Indexed => panic!("unexpected PNG color type: {other:?}"),
    };
    (info.width, info.height, rgba)
}

fn count_ink_pixels(rgba: &[u8], w: u32, y_start: u32, y_end: u32, bg: [u8; 3]) -> usize {
    let mut ink = 0usize;
    for y in y_start..y_end {
        let row = (y as usize) * (w as usize) * 4;
        for x in 0..w as usize {
            let px = &rgba[row + x * 4..row + x * 4 + 4];
            let delta = px[0]
                .abs_diff(bg[0])
                .max(px[1].abs_diff(bg[1]))
                .max(px[2].abs_diff(bg[2]));
            if delta >= 24 {
                ink += 1;
            }
        }
    }
    ink
}

#[test]
fn cli_reflow_no_font_renders_visible_ink_for_all_themes() {
    let fixtures = repo_root().join("tests").join("fixtures");
    let tmp = std::env::temp_dir().join("exreader_cli_no_font_ink");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("mkdir");

    let sample_epub = fixtures.join("sample.epub");
    let sample_txt = fixtures.join("sample.txt");

    // Exact coordinator repro: sample.epub without --font in dark mode.
    let epub_png = tmp.join("epub_dark.png");
    let out = Command::new(exreader_bin())
        .args([
            "render",
            sample_epub.to_str().unwrap(),
            epub_png.to_str().unwrap(),
            "--width",
            "530",
            "--height",
            "250",
            "--theme",
            "dark",
        ])
        .output()
        .expect("render sample.epub dark without --font");
    assert!(
        out.status.success(),
        "epub dark: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (w, h, rgba) = decode_png_rgba(&epub_png);
    assert_eq!((w, h), (530, 250));
    let dark_bg = [0x18, 0x1a, 0x1f];
    assert_eq!([rgba[0], rgba[1], rgba[2]], dark_bg);
    let epub_ink = count_ink_pixels(&rgba, w, 0, h, dark_bg);
    assert!(
        epub_ink > 100,
        "expected visible ink in sample.epub dark render, got {epub_ink}"
    );

    // sample.txt (Latin + CJK) without --font across default, light, sepia, dark.
    for (name, theme_arg, expected_bg) in [
        ("default", None, [0xff, 0xff, 0xff]),
        ("light", Some("light"), [0xff, 0xff, 0xff]),
        ("sepia", Some("sepia"), [0xf4, 0xec, 0xd8]),
        ("dark", Some("dark"), [0x18, 0x1a, 0x1f]),
    ] {
        let out_png = tmp.join(format!("txt_{name}.png"));
        let mut cmd = Command::new(exreader_bin());
        cmd.args([
            "render",
            sample_txt.to_str().unwrap(),
            out_png.to_str().unwrap(),
            "--width",
            "530",
            "--height",
            "250",
        ]);
        if let Some(theme) = theme_arg {
            cmd.args(["--theme", theme]);
        }
        let out = cmd.output().expect("render sample.txt without --font");
        assert!(
            out.status.success(),
            "sample.txt {name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let (w, h, rgba) = decode_png_rgba(&out_png);
        assert_eq!((w, h), (530, 250));
        assert_eq!([rgba[0], rgba[1], rgba[2]], expected_bg, "bg {name}");
        let ink = count_ink_pixels(&rgba, w, 0, h, expected_bg);
        assert!(
            ink > 200,
            "expected visible ink in sample.txt {name} render, got {ink}"
        );
    }

    // Two-line Latin + CJK sample verifies both script lines paint visible ink.
    let mixed_txt = tmp.join("mixed_latin_cjk.txt");
    std::fs::write(&mixed_txt, "Hello EXReader\n中文测试阅读\n").expect("write mixed");
    let mixed_png = tmp.join("mixed_light.png");
    let out = Command::new(exreader_bin())
        .args([
            "render",
            mixed_txt.to_str().unwrap(),
            mixed_png.to_str().unwrap(),
            "--width",
            "530",
            "--height",
            "200",
            "--theme",
            "light",
        ])
        .output()
        .expect("render mixed latin+cjk");
    assert!(
        out.status.success(),
        "mixed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (w, h, rgba) = decode_png_rgba(&mixed_png);
    let white = [0xff, 0xff, 0xff];
    let top_ink = count_ink_pixels(&rgba, w, 40, 92, white);
    let bottom_ink = count_ink_pixels(&rgba, w, 86, h, white);
    assert!(top_ink > 100, "expected Latin line ink, got {top_ink}");
    assert!(bottom_ink > 100, "expected CJK line ink, got {bottom_ink}");

    // Ensure pages and hit succeed consistently without --font.
    for file in [&sample_epub, &sample_txt] {
        let p_out = Command::new(exreader_bin())
            .args([
                "pages",
                file.to_str().unwrap(),
                "--width",
                "530",
                "--height",
                "250",
                "--json",
            ])
            .output()
            .expect("pages without --font");
        assert!(
            p_out.status.success(),
            "pages {}: {}",
            file.display(),
            String::from_utf8_lossy(&p_out.stderr)
        );
        let pjson: serde_json::Value = serde_json::from_slice(&p_out.stdout).expect("pages json");
        assert!(pjson["page_count"].as_u64().unwrap() >= 1);

        let h_out = Command::new(exreader_bin())
            .args([
                "hit",
                file.to_str().unwrap(),
                "0",
                "60",
                "60",
                "--width",
                "530",
                "--height",
                "250",
                "--json",
            ])
            .output()
            .expect("hit without --font");
        assert!(
            h_out.status.success(),
            "hit {}: {}",
            file.display(),
            String::from_utf8_lossy(&h_out.stderr)
        );
        let hjson: serde_json::Value = serde_json::from_slice(&h_out.stdout).expect("hit json");
        assert_eq!(hjson["found"], true, "hit {}", file.display());
    }

    // Explicit TTC font choice continues to work cleanly.
    #[cfg(target_os = "windows")]
    {
        let msyh = Path::new("C:/Windows/Fonts/msyh.ttc");
        if msyh.is_file() {
            let ttc_png = tmp.join("explicit_msyh.png");
            let out = Command::new(exreader_bin())
                .args([
                    "render",
                    sample_txt.to_str().unwrap(),
                    ttc_png.to_str().unwrap(),
                    "--width",
                    "530",
                    "--height",
                    "250",
                    "--font",
                    msyh.to_str().unwrap(),
                    "--theme",
                    "dark",
                ])
                .output()
                .expect("render with explicit msyh.ttc");
            assert!(
                out.status.success(),
                "explicit msyh.ttc: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let (w, h, rgba) = decode_png_rgba(&ttc_png);
            assert!(count_ink_pixels(&rgba, w, 0, h, [0x18, 0x1a, 0x1f]) > 200);
        }
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[cfg(target_os = "windows")]
#[test]
fn cli_reflow_fontless_env_returns_exr_font() {
    let fixtures = repo_root().join("tests").join("fixtures");
    let tmp = std::env::temp_dir().join("exreader_cli_fontless_env");
    let empty_dir = tmp.join("empty_fonts");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&empty_dir).expect("mkdir empty fonts");

    for file in ["sample.txt", "sample.epub"] {
        let path = fixtures.join(file);
        let out_png = tmp.join(format!("{file}.png"));
        for args in [
            vec![
                "render",
                path.to_str().unwrap(),
                out_png.to_str().unwrap(),
                "--width",
                "530",
                "--height",
                "250",
                "--theme",
                "dark",
            ],
            vec![
                "pages",
                path.to_str().unwrap(),
                "--width",
                "530",
                "--height",
                "250",
                "--json",
            ],
            vec![
                "hit",
                path.to_str().unwrap(),
                "0",
                "60",
                "60",
                "--width",
                "530",
                "--height",
                "250",
                "--json",
            ],
        ] {
            let out = Command::new(exreader_bin())
                .args(&args)
                .env("WINDIR", &empty_dir)
                .env("LOCALAPPDATA", &empty_dir)
                .output()
                .expect("run fontless cli");
            assert!(!out.status.success(), "{file} {:?} should fail", args[0]);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("EXR_FONT") && stderr.contains("--font"),
                "{file} {:?} stderr: {stderr}",
                args[0]
            );
        }
        assert!(!out_png.exists(), "{file} should not write blank PNG");
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
