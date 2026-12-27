// SPDX-License-Identifier: MIT

//! Importer contracts exercised by the C SDK clients `test_epub_strict.c`,
//! `test_kf8.c`, `test_lazy.c`, `test_metadata.c` and `test_source.c`.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use exreader_core::document::{
    Document, LinkState, MAX_RESOURCE_BYTES, NodeKind, TocEntry, TocSource,
};
use exreader_core::error::{Control, Error, Format, Result, Stage, Status};
use exreader_core::source::{ByteSource, MemorySource};
use exreader_formats::{
    EpubIndex, document_navigation, export_epub, export_html_bundle, open, open_memory, parse_epub,
    parse_mobi, read_xmp, validate_epub_memory,
};

const CONTAINER: &str =
    "<container><rootfiles><rootfile full-path=\"OPS/book.opf\"/></rootfiles></container>";
const PACKAGE: &str = "<package><manifest><item id=\"main\" href=\"main.xhtml\" media-type=\"application/xhtml+xml\"/></manifest><spine><itemref idref=\"main\"/></spine></package>";
const CHAPTER: &str = "<html><body><p>Readable text</p></body></html>";
const MIMETYPE: &str = "application/epub+zip";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures")
        .join(name)
}

fn fixture_doc(name: &str) -> Document {
    open(fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Minimal stored-only ZIP writer whose directory offsets are easy to corrupt.
fn stored_zip(members: &[(&str, &[u8])], first_extra: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (i, (name, body)) in members.iter().enumerate() {
        let extra = if i == 0 { first_extra } else { &[] };
        let offset = out.len() as u32;
        let size = body.len() as u32;
        let mut common = Vec::new();
        common.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0]);
        common.extend_from_slice(&crc32fast::hash(body).to_le_bytes());
        common.extend_from_slice(&size.to_le_bytes());
        common.extend_from_slice(&size.to_le_bytes());
        common.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&common);
        out.extend_from_slice(&(extra.len() as u16).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(extra);
        out.extend_from_slice(body);
        directory.extend_from_slice(b"PK\x01\x02\x14\x00");
        directory.extend_from_slice(&common);
        directory.extend_from_slice(&[0; 12]);
        directory.extend_from_slice(&offset.to_le_bytes());
        directory.extend_from_slice(name.as_bytes());
    }
    let start = out.len() as u32;
    out.extend_from_slice(&directory);
    out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
    out.extend_from_slice(&(members.len() as u16).to_le_bytes());
    out.extend_from_slice(&(members.len() as u16).to_le_bytes());
    out.extend_from_slice(&(directory.len() as u32).to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

fn strict_book(mimetype: Option<&str>, late: bool, container: bool) -> Vec<u8> {
    let mut members: Vec<(&str, &[u8])> = Vec::new();
    if late {
        members.push(("before", b"first"));
    }
    if let Some(value) = mimetype {
        members.push(("mimetype", value.as_bytes()));
    }
    if container {
        members.push(("META-INF/container.xml", CONTAINER.as_bytes()));
    }
    members.extend_from_slice(&[
        ("OPS/book.opf", PACKAGE.as_bytes()),
        ("OPS/main.xhtml", CHAPTER.as_bytes()),
        (
            "OPS/evil.xhtml",
            b"<html><body><p>Replaced text</p></body></html>",
        ),
        ("empty", b""),
    ]);
    stored_zip(&members, &[])
}

fn directory_entry(data: &[u8], name: &str) -> usize {
    (0..data.len() - 46 - name.len())
        .find(|&i| {
            &data[i..i + 4] == b"PK\x01\x02"
                && usize::from(data[i + 28]) == name.len()
                && &data[i + 46..i + 46 + name.len()] == name.as_bytes()
        })
        .expect("directory entry")
}

fn local_offset(data: &[u8], entry: usize) -> usize {
    u32::from_le_bytes(data[entry + 42..entry + 46].try_into().unwrap()) as usize
}

fn rejected(data: &[u8], member: &str) {
    let err = validate_epub_memory(data).expect_err(member);
    assert_eq!(err.status, Status::Format, "{member}: {err}");
    for part in [member, "expected", "found"] {
        assert!(err.message.contains(part), "missing {part:?} in {err}");
    }
}

#[test]
fn strict_epub_diagnostics_name_member_expectation_and_finding() {
    let good = strict_book(Some(MIMETYPE), false, true);
    parse_epub(&good).expect("tolerant open");
    validate_epub_memory(&good).expect("strict book");

    for value in [
        Some("application/not-epub"),
        Some("application/epub+zip\n"),
        Some(""),
        None,
    ] {
        let data = strict_book(value, false, true);
        parse_epub(&data).expect("tolerant open");
        rejected(&data, "mimetype");
    }
    rejected(&strict_book(Some(MIMETYPE), true, true), "mimetype");
    let extra = stored_zip(
        &[
            ("mimetype", MIMETYPE.as_bytes()),
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OPS/book.opf", PACKAGE.as_bytes()),
            ("OPS/main.xhtml", CHAPTER.as_bytes()),
        ],
        &[0x34, 0x12, 0, 0],
    );
    parse_epub(&extra).expect("tolerant open");
    rejected(&extra, "mimetype");

    for field in [42, 20, 24] {
        let mut data = good.clone();
        let at = directory_entry(&data, "mimetype");
        data[at + field] += 1;
        parse_epub(&data).unwrap_or_else(|e| panic!("directory field {field}: {e}"));
        rejected(&data, "mimetype");
    }

    // The directory can name one member and point at another; the local name tells.
    let mut data = good.clone();
    let at = directory_entry(&data, "OPS/main.xhtml");
    let other = directory_entry(&data, "OPS/evil.xhtml");
    data.copy_within(other + 16..other + 28, at + 16);
    data.copy_within(other + 42..other + 46, at + 42);
    assert_eq!(
        parse_epub(&data).expect("redirected").text(),
        "Replaced text"
    );
    rejected(&data, "OPS/main.xhtml");

    let mut data = good.clone();
    let at = directory_entry(&data, "OPS/main.xhtml");
    let local = local_offset(&data, at);
    data[local + 30] = b'X';
    parse_epub(&data).expect("tolerant open");
    rejected(&data, "OPS/main.xhtml");

    let mut data = good.clone();
    let at = directory_entry(&data, "OPS/main.xhtml");
    data[at + 16] ^= 1;
    rejected(&data, "OPS/main.xhtml");
    assert_eq!(parse_epub(&data).unwrap_err().status, Status::Format);

    rejected(&good[..good.len() - 1], "(archive)");

    // A matching but nonzero CRC on an empty member.
    let mut data = good;
    let at = directory_entry(&data, "empty");
    let local = local_offset(&data, at);
    data[at + 16] = 1;
    data[local + 14] = 1;
    parse_epub(&data).expect("tolerant open");
    rejected(&data, "empty");

    let missing = strict_book(Some(MIMETYPE), false, false);
    rejected(&missing, "META-INF/container.xml");
    let err = parse_epub(&missing).unwrap_err();
    assert_eq!(err.status, Status::Format);
    assert!(err.message.contains("META-INF/container.xml"), "{err}");
    assert_eq!(
        validate_epub_memory(b"").unwrap_err().status,
        Status::Argument
    );
}

fn manifest_alias_book(items: &str) -> Vec<u8> {
    let package = PACKAGE.replace("</manifest>", &format!("{items}</manifest>"));
    stored_zip(
        &[
            ("mimetype", MIMETYPE.as_bytes()),
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OPS/book.opf", package.as_bytes()),
            ("OPS/main.xhtml", CHAPTER.as_bytes()),
            ("OPS/extra.xhtml", CHAPTER.as_bytes()),
            ("OPS/css/main.css", b"p{color:red}"),
            ("OPS/image.png", b"synthetic image bytes"),
        ],
        &[],
    )
}

#[test]
fn epub_manifest_aliases_preserve_ids_and_export_each_member_once() {
    let data = manifest_alias_book(
        r#"
        <item id="main-css" href="css/main.css" media-type="text/css"/>
        <item id="css" href="css/main.css" media-type="text/css"/>
        <item id="image-a" href="./image.png" media-type="image/png" properties="svg"/>
        <item id="image-b" href="%69mage.png" media-type="image/png" properties="cover-image"/>
    "#,
    );
    let err = validate_epub_memory(&data).unwrap_err();
    assert_eq!(err.status, Status::Format);
    assert_eq!(err.message, "Duplicate EPUB manifest resource");
    let source = Arc::new(MemorySource::copy_from_slice(&data));
    let index = EpubIndex::open_source(source, None).unwrap();
    assert_eq!(index.part_count(), 1);
    let part = index.load_part(0, None).unwrap();
    let mut book = parse_epub(&data).unwrap();
    assert_eq!(part.resources(), book.resources());
    assert_eq!(part.text(), "Readable text");
    let resources: Vec<_> = part
        .resources()
        .iter()
        .map(|r| (r.id.as_str(), r.path.as_str()))
        .collect();
    assert_eq!(
        resources,
        [
            ("main", "OPS/main.xhtml"),
            ("main-css", "OPS/css/main.css"),
            ("css", "OPS/css/main.css"),
            ("image-a", "OPS/image.png"),
            ("image-b", "OPS/image.png"),
        ]
    );
    assert_eq!(part.resolve(0, "css/main.css").unwrap(), (Some(1), None));
    for i in [1, 2] {
        assert_eq!(part.resource_bytes(i).unwrap(), b"p{color:red}".as_slice());
    }
    for i in [3, 4] {
        assert_eq!(
            part.resource_bytes(i).unwrap(),
            b"synthetic image bytes".as_slice()
        );
    }
    for doc in [&part, &book] {
        let exported = export_epub(doc, None).unwrap();
        validate_epub_memory(&exported).unwrap();
        let copy = parse_epub(&exported).unwrap();
        let (bundle, _) = export_html_bundle(doc, None).unwrap();
        let zip = zip::ZipArchive::new(std::io::Cursor::new(bundle)).unwrap();
        for path in ["OPS/css/main.css", "OPS/image.png"] {
            assert_eq!(
                copy.resources().iter().filter(|r| r.path == path).count(),
                1
            );
            assert_eq!(
                (0..zip.len())
                    .filter(|&i| zip.name_for_index(i) == Some(path))
                    .count(),
                1
            );
        }
        let cover = copy.resolve(0, "image.png").unwrap().0.unwrap();
        assert_eq!(copy.resources()[cover].properties, "cover-image");
    }

    book.resources[4].media_type = "image/jpeg".to_owned();
    assert_eq!(export_epub(&book, None).unwrap_err().status, Status::Format);
    book.resources[4].media_type = "image/png".to_owned();
    book.resources[4].data = Some(b"conflicting inline bytes".to_vec());
    assert_eq!(export_epub(&book, None).unwrap_err().status, Status::Format);
}

#[test]
fn epub_manifest_aliases_reject_duplicate_ids_and_conflicting_paths() {
    let css = "<item id='a' href='css/main.css' media-type='text/css'/>";
    let alias = "<item id='b' href='css/main.css' media-type='text/css'/>";
    let image = "<item id='a' href='image.png' media-type='image/png'/>";
    let extra = "<item id='a' href='extra.xhtml' media-type='application/xhtml+xml'/>";
    for (first, second) in [
        (css, image),
        (css, css),
        (
            alias,
            "<item id='b' href='image.png' media-type='image/png'/>",
        ),
        (
            css,
            "<item id='b' href='css/main.css' media-type='text/plain'/>",
        ),
        (css, "<item id='b' href='css/main.css'/>"),
        (
            image,
            "<item id='b' href='image.png' media-type='image/jpeg'/>",
        ),
        (
            extra,
            "<item id='b' href='extra.xhtml' media-type='application/xhtml+xml'/>",
        ),
        (
            "",
            "<item id='a' href='main.xhtml' media-type='application/xhtml+xml'/>",
        ),
        (
            "",
            "<item id='a' href='main.xhtml' media-type='image/png'/>",
        ),
    ] {
        let data = manifest_alias_book(&format!("{first}{second}"));
        for err in [
            parse_epub(&data).unwrap_err(),
            EpubIndex::open_memory(&data, None).unwrap_err(),
        ] {
            assert_eq!(err.status, Status::Format);
            assert_eq!(err.message, "Duplicate EPUB manifest resource");
        }
    }
    let data = manifest_alias_book(&format!(
        "{css}{alias}<item id='b' href='image.png' media-type='image/png'/>"
    ));
    assert_eq!(
        parse_epub(&data).unwrap_err().message,
        "Duplicate EPUB manifest resource"
    );
    let unsafe_path = manifest_alias_book(&format!(
        "{css}<item id='b' href='../../main.css' media-type='text/css'/>"
    ));
    assert_eq!(
        parse_epub(&unsafe_path).unwrap_err().message,
        "Invalid EPUB manifest resource"
    );
}

#[test]
fn epub_recovers_local_images_in_first_use_order_per_snapshot() {
    let package = br#"<package version="2.0"><manifest>
        <item id="first" href="text/first.xhtml" media-type="application/xhtml+xml"/>
        <item id="second" href="second.xhtml" media-type="application/xhtml+xml"/>
        <item id="cover" href="img/cover.png" media-type="image/png" properties="cover-image"/>
        </manifest><spine><itemref idref="first"/><itemref idref="second"/></spine></package>"#;
    let first = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
        <div style="text-align:center"><img src="../img/plate%201.JPG"/></div>
        <div style="text-align:center"><img src="../img/plate2.png"/></div>
        <img src="../img/./plate%201.JPG#again"/><img src="../img/cover.png"/>
        </body></html>"#;
    let second = br#"<html><body><svg xmlns="http://www.w3.org/2000/svg"
        xmlns:xlink="http://www.w3.org/1999/xlink">
        <image xlink:href="img/plate2.png"/><image href="img/plate3.png"/>
        </svg></body></html>"#;
    let mut jpeg = std::io::Cursor::new(Vec::new());
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 1)
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    image::DynamicImage::new_rgb8(1, 2)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let data = stored_zip(
        &[
            ("mimetype", MIMETYPE.as_bytes()),
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OPS/book.opf", package),
            ("OPS/text/first.xhtml", first),
            ("OPS/second.xhtml", second),
            ("OPS/img/cover.png", png.get_ref()),
            ("OPS/img/unused.png", png.get_ref()),
            ("OPS/img/plate3.png", png.get_ref()),
            ("OPS/img/plate2.png", png.get_ref()),
            ("OPS/img/plate 1.JPG", jpeg.get_ref()),
        ],
        &[],
    );
    validate_epub_memory(&data).unwrap();
    let source = Arc::new(MemorySource::copy_from_slice(&data));
    let index = EpubIndex::open_source(source, None).unwrap();
    let first = index.load_part(0, None).unwrap();
    let second = index.load_part(1, None).unwrap();
    let book = parse_epub(&data).unwrap();
    let declared = index.document().resources();
    assert_eq!(declared.len(), 3);
    assert_eq!(index.part_metadata(0).unwrap().resources(), declared);
    assert_eq!(
        open_memory(Format::EpubText, &data).unwrap().resources(),
        declared
    );
    for doc in [&first, &second, &book] {
        assert_eq!(&doc.resources()[..declared.len()], declared);
        for image in &doc.resources()[declared.len()..] {
            assert!(image.id.is_empty() && image.properties.is_empty() && image.data.is_none());
        }
    }
    assert_eq!(first.resources().len(), 5);
    assert_eq!(second.resources().len(), 5);
    assert_eq!(book.resources().len(), 6);
    assert_eq!(first.resources()[3].path, "OPS/img/plate 1.JPG");
    assert_eq!(first.resources()[3].media_type, "image/jpeg");
    assert_eq!(first.resources()[4].path, "OPS/img/plate2.png");
    assert_eq!(first.resources()[4].media_type, "image/png");
    assert_eq!(second.resources()[3..], book.resources()[4..]);
    assert_eq!(book.resources()[5].path, "OPS/img/plate3.png");
    assert_eq!(
        first.resolve(0, "../img/plate%201.JPG").unwrap(),
        (Some(3), None)
    );
    drop(index);
    assert_eq!(first.resource_bytes(3).unwrap(), jpeg.into_inner());
    assert_eq!(second.resource_bytes(4).unwrap(), png.into_inner());
}

#[test]
fn epub_recovers_images_in_decoder_attribute_order() {
    let chapter = br#"<html xmlns:xlink="http://www.w3.org/1999/xlink"><body>
        <img href="plain.png"/>
        <img xlink:href="linked.png" href="unused.png"/>
        <image src="source.png" xlink:href="unused.png"/>
        <img src="missing.png" href="unused.png"/>
        </body></html>"#;
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(1, 1)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let data = stored_zip(
        &[
            ("mimetype", MIMETYPE.as_bytes()),
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OPS/book.opf", PACKAGE.as_bytes()),
            ("OPS/main.xhtml", chapter),
            ("OPS/unused.png", png.get_ref()),
            ("OPS/plain.png", png.get_ref()),
            ("OPS/linked.png", png.get_ref()),
            ("OPS/source.png", png.get_ref()),
        ],
        &[],
    );
    let index = EpubIndex::open_memory(&data, None).unwrap();
    assert_eq!(index.document().resources().len(), 1);
    for doc in [
        parse_epub(&data).unwrap(),
        index.load_part(0, None).unwrap(),
    ] {
        let paths: Vec<_> = doc.resources()[1..]
            .iter()
            .map(|r| r.path.as_str())
            .collect();
        assert_eq!(paths, ["OPS/plain.png", "OPS/linked.png", "OPS/source.png"]);
        for resource in 1..doc.resources().len() {
            assert_eq!(doc.resource_bytes(resource).unwrap(), *png.get_ref());
        }
    }
}

#[test]
fn epub_skips_unsafe_and_unusable_unlisted_images() {
    let chapter = br#"<html><body>
        <img src="https://example.org/image.png"/><img src="//example.org/image.png"/>
        <img src="/image.png"/><img src="..%2f..%2fimage.png"/>
        <img src="C:%5cimage.png"/><img src="image.png?x=1"/>
        <img src="IMAGE.PNG"/><img src="empty.png"/><img src="large.png"/>
        <img src="locked.png"/><img src="vector.svg"/><img src="missing.png"/>
        <a href="image.png">Link</a>
        </body></html>"#;
    let mut data = stored_zip(
        &[
            ("mimetype", MIMETYPE.as_bytes()),
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OPS/book.opf", PACKAGE.as_bytes()),
            ("OPS/main.xhtml", chapter),
            ("image.png", b"outside"),
            ("OPS/image.png", b"unused"),
            ("OPS/empty.png", b""),
            ("OPS/large.png", b"oversized"),
            ("OPS/locked.png", b"encrypted"),
            ("OPS/vector.svg", b"<svg/>"),
        ],
        &[],
    );
    let large = directory_entry(&data, "OPS/large.png");
    data[large + 24..large + 28].copy_from_slice(&(MAX_RESOURCE_BYTES as u32 + 1).to_le_bytes());
    let locked = directory_entry(&data, "OPS/locked.png");
    let local = local_offset(&data, locked);
    data[locked + 8] |= 1;
    data[local + 6] |= 1;
    let index = EpubIndex::open_memory(&data, None).unwrap();
    assert_eq!(index.load_part(0, None).unwrap().resources().len(), 1);
    assert_eq!(parse_epub(&data).unwrap().resources().len(), 1);
    assert_eq!(
        validate_epub_memory(&data).unwrap_err().status,
        Status::Format
    );
}

fn preview_book(encoding: &str, href: &str, member: &str, body: &str) -> Vec<u8> {
    let opf = format!(
        "<?xml version='1.0' encoding='{encoding}' standalone='yes'?><package><manifest><item id='main' href='{href}' media-type='application/xhtml+xml'/></manifest><spine><itemref idref='main'/></spine></package>"
    );
    stored_zip(
        &[
            ("mimetype", MIMETYPE.as_bytes()),
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OPS/book.opf", opf.as_bytes()),
            (member, body.as_bytes()),
        ],
        &[],
    )
}

#[test]
fn epub_text_preview_accepts_utf8_alias_and_rejects_unknown_encodings() {
    let body = "<?xml version='1.0' encoding='utf8'?><html><head><title>Title</title></head><body><p>One\n<b>two</b><span hidden='hidden'>gone</span></p><p>Three</p></body></html>";
    let data = preview_book("UTF8", "m%0Aain", "OPS/m\nain", body);
    for format in [Format::EpubText, Format::Epub] {
        let doc = open_memory(format, &data).unwrap_or_else(|e| panic!("{format:?}: {e}"));
        assert_eq!(doc.text(), "One two\nThree");
    }
    assert_eq!(
        validate_epub_memory(&data).unwrap_err().status,
        Status::Format
    );

    for (encoding, href, member, body) in [
        ("UTF-8", "m%0Aain", "OPS/main", body),
        ("UTF-8", "m%0Dain", "OPS/m\rain", body),
        ("UTF-8", "../../m%0Aain", "m\nain", body),
        ("UTF-8", "main", "OPS/main", "<html><p></html>"),
        (
            "UTF-8",
            "main",
            "OPS/main",
            "<!DOCTYPE html [<!ENTITY x 'x'>]><html/>",
        ),
        ("UTF8x", "main", "OPS/main", body),
        ("windows-1252", "main", "OPS/main", body),
        ("UTF-16", "main", "OPS/main", body),
    ] {
        let data = preview_book(encoding, href, member, body);
        let err = open_memory(Format::EpubText, &data).expect_err(encoding);
        assert_eq!(err.status, Status::Format, "{encoding} {href}: {err}");
    }

    // Declared single-byte encodings decode byte by byte even when the bytes
    // happen to form valid UTF-8.
    let mut latin = b"<?xml version='1.0' encoding='iso-8859-1'?><html><body><p>".to_vec();
    latin.extend_from_slice(b"\xc3\xa9");
    latin.extend_from_slice(b"</p></body></html>");
    let data = stored_zip(
        &[
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OPS/book.opf", PACKAGE.as_bytes()),
            ("OPS/main.xhtml", &latin),
        ],
        &[],
    );
    assert_eq!(parse_epub(&data).expect("latin-1").text(), "\u{c3}\u{a9}");
}

const TITLE: &str = "http://purl.org/dc/terms/title";
const CREATOR: &str = "http://purl.org/dc/terms/creator";

fn xmp(attributes: &str, body: &str) -> String {
    format!(
        "<x:xmpmeta xmlns:x='adobe:ns:meta/'><r:RDF xmlns:r='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><r:Description r:about='' xmlns:dc='http://purl.org/dc/elements/1.1/' xmlns:v='urn:custom:' {attributes}>{body}</r:Description></r:RDF></x:xmpmeta>"
    )
}

fn xmp_status(packet: &str) -> Status {
    read_xmp(packet.as_bytes(), None).unwrap_err().status
}

#[test]
fn xmp_literals_containers_and_structured_values() {
    let packet = xmp(
        "v:attribute='Attribute &amp; value'",
        "<dc:title><r:Alt><r:li xml:lang='fr'>French title</r:li><r:li xml:lang='x-default'>Default title</r:li><r:li xml:lang='en'>English title</r:li></r:Alt></dc:title>\
         <dc:creator><r:Seq><r:li>Alice</r:li><r:li>Bob</r:li></r:Seq></dc:creator>\
         <dc:subject><r:Bag><r:li>One</r:li><r:li>One</r:li></r:Bag></dc:subject>\
         <dc:rights><r:Alt><r:li xml:lang='en'>First rights</r:li><r:li xml:lang='fr'>Other rights</r:li></r:Alt></dc:rights>\
         <v:empty/><v:literal>Literal &#x4e2d;</v:literal>\
         <v:structured><r:Seq><r:li>Must be discarded</r:li><r:li r:parseType='Resource'><v:field>nested</v:field></r:li></r:Seq></v:structured>",
    );
    let check = |data: &[u8]| {
        let entries = read_xmp(data, None).expect("packet");
        let values = |key: &str| {
            entries
                .iter()
                .filter(|e| e.key == key)
                .map(|e| e.value.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(entries.len(), 9, "{entries:?}");
        assert_eq!(values(TITLE), ["Default title"]);
        assert_eq!(values(CREATOR), ["Alice", "Bob"]);
        assert_eq!(values("http://purl.org/dc/terms/subject"), ["One", "One"]);
        assert_eq!(values("http://purl.org/dc/terms/rights"), ["First rights"]);
        assert_eq!(values("urn:custom:attribute"), ["Attribute & value"]);
        assert_eq!(values("urn:custom:empty"), [""]);
        assert_eq!(values("urn:custom:literal"), ["Literal \u{4e2d}"]);
        assert_eq!(values("urn:custom:structured"), [""; 0]);
    };
    check(packet.as_bytes());
    for little in [true, false] {
        let encode = |u: u16| {
            if little {
                u.to_le_bytes()
            } else {
                u.to_be_bytes()
            }
        };
        let wide: Vec<u8> = std::iter::once(0xfeff)
            .chain(packet.encode_utf16())
            .flat_map(encode)
            .collect();
        check(&wide);
    }

    // Any structured sibling withdraws the whole property.
    for structured in [
        "<r:li>a</r:li><r:li><v:field/></r:li>",
        "<r:li>a</r:li><v:other/>",
        "<r:li>a</r:li><r:li r:resource='urn:x'/>",
    ] {
        let packet = xmp("", &format!("<v:p><r:Bag>{structured}</r:Bag></v:p>"));
        assert_eq!(read_xmp(packet.as_bytes(), None).expect("structured"), []);
    }
    let empty = "<r:RDF xmlns:r='http://www.w3.org/1999/02/22-rdf-syntax-ns#'/>";
    assert_eq!(read_xmp(empty.as_bytes(), None).expect("empty"), []);
}

#[test]
fn xmp_rejects_malformed_packets_limits_and_cancellation() {
    for bad in [
        "<bad/>".to_owned(),
        "<x:xmpmeta xmlns:x='adobe:ns:meta/'/>".to_owned(),
        xmp("", "<dc:title>broken"),
        format!(
            "<!DOCTYPE x [<!ENTITY boom 'expanded'>]>{}",
            xmp("", "<dc:title>&boom;</dc:title>")
        ),
        xmp(
            "",
            "<dc:title><r:Alt><r:li xml:lang='x-default'>One</r:li><r:li xml:lang='x-default'>Two</r:li></r:Alt></dc:title>",
        ),
        xmp("", "<dc:title><r:Seq><r:li>One</r:li>mixed</r:Seq></dc:title>"),
        "<r:RDF xmlns:r='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><r:Description r:about='urn:other'/></r:RDF>".to_owned(),
    ] {
        assert_eq!(xmp_status(&bad), Status::Format, "{bad}");
    }
    assert_eq!(
        read_xmp(b"<a>\xff</a>", None).unwrap_err().status,
        Status::Format
    );

    let long = |n: usize| "A".repeat(n);
    let nested = format!("{}{}", "<v:a>".repeat(65), "</v:a>".repeat(65));
    let keys = format!(
        "<r:RDF xmlns:r='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><r:Description xmlns:v='urn:{}:'>{}</r:Description></r:RDF>",
        long(3980),
        "<v:a/>".repeat(2200)
    );
    for (name, packet) in [
        ("size", long(1024 * 1024 + 1)),
        (
            "literal",
            xmp("", &format!("<dc:title>{}</dc:title>", long(65_537))),
        ),
        ("count", xmp("", &"<v:a/>".repeat(4097))),
        ("depth", xmp("", &nested)),
        ("bytes", keys),
        (
            "nodes",
            xmp("", &format!("<v:p>{}</v:p>", "<v:a/>".repeat(70_000))),
        ),
    ] {
        match read_xmp(packet.as_bytes(), None) {
            Err(e) if name != "nodes" => assert_eq!(e.status, Status::Limit, "{name}: {e}"),
            Err(e) => panic!("{name}: {e}"),
            Ok(v) => assert!(name == "nodes" && v.is_empty(), "{name} accepted"),
        }
    }

    let packet = xmp("", "<dc:title>T</dc:title>");
    let stopped = Cell::new(false);
    let cancelled = || stopped.get();
    let progress = |_: Stage, done: u64, total: u64| {
        if done != 0 && done == total {
            stopped.set(true);
        }
    };
    let control = Control {
        cancelled: Some(&cancelled),
        progress: Some(&progress),
    };
    for _ in 0..2 {
        let err = read_xmp(packet.as_bytes(), Some(&control)).unwrap_err();
        assert_eq!(err.status, Status::Cancelled);
    }
}

fn kf8_roundtrip(doc: &Document) -> Document {
    let bytes = export_epub(doc, None).expect("export");
    parse_epub(&bytes).expect("reopen export")
}

fn node_id(doc: &Document, node: usize) -> Option<&str> {
    let node = &doc.nodes()[node];
    node.attribute("id")
        .or_else(|| node.attribute("http://www.w3.org/XML/1998/namespace|id"))
}

#[test]
fn kf8_valid_books_expose_parts_text_and_resources() {
    let two = "Chapter one\nA bold passage.\nChapter two\nSecond passage.";
    for (name, expected, parts) in [
        ("kf8-skel-repeats.azw3", two, 2),
        ("kf8-ordt-basic.azw3", two, 2),
        ("kf8-hybrid.azw3", two, 2),
        ("kf8-basic.azw3", two, 2),
        ("kf8-multirecord.azw3", two, 2),
        ("kf8-multicontrol.azw3", two, 2),
        ("kf8-flows.azw3", two, 2),
        ("kf8-unsplit.azw3", "Chapter one\nA bold passage.", 1),
        ("kf8-two-inserts.azw3", "One.\nTwo.", 1),
        ("kf8-zero-fragments.azw3", "", 1),
        ("kf8-legacy-exth.azw3", "Legacy fallback.", 1),
    ] {
        let doc = fixture_doc(name);
        assert_eq!(doc.text(), expected, "{name}");
        if name != "kf8-legacy-exth.azw3" {
            assert_eq!(doc.chapters().len(), parts, "{name}");
            for part in doc.chapters() {
                let bytes = doc
                    .resource_bytes(part.resource.expect("resource"))
                    .expect(name);
                assert!(bytes.starts_with(b"<html"), "{name}");
                assert!(part.in_spine && part.linear, "{name}");
            }
            let bold = doc
                .nodes()
                .iter()
                .filter(|n| n.name.as_deref().is_some_and(|v| v.ends_with("|b")))
                .count();
            assert_eq!(bold, usize::from(expected.contains("bold")), "{name}");
        }
        assert_eq!(kf8_roundtrip(&doc).text(), expected, "{name}");
    }
    let flows = fixture_doc("kf8-flows.azw3");
    assert_eq!(flows.resources().len(), 3);
    assert_eq!(flows.resources()[0].path, "flow0001.bin");
    assert_eq!(flows.resource_bytes(0).unwrap(), b"p { color: #123456; }");
}

#[test]
fn kf8_malformed_books_report_format_errors() {
    let mut checked = 0;
    for entry in fs::read_dir(fixture("")).expect("fixtures") {
        let name = entry
            .expect("entry")
            .file_name()
            .into_string()
            .expect("name");
        if name.starts_with("kf8-bad-") {
            let err = open(fixture(&name)).expect_err(&name);
            assert_eq!(err.status, Status::Format, "{name}: {err}");
            assert!(!err.message.is_empty(), "{name}");
            checked += 1;
        }
    }
    assert!(checked >= 100, "{checked}");

    // An FDST whose last extent is empty, then one that runs backwards.
    let mut book = vec![0u8; 78 + 24 + 264 + 28];
    let mut put = |at: usize, bytes: &[u8]| book[at..at + bytes.len()].copy_from_slice(bytes);
    let (h, f) = (102, 102 + 264);
    put(60, b"BOOKMOBI");
    put(76, &3u16.to_be_bytes());
    put(78, &102u32.to_be_bytes());
    put(86, &366u32.to_be_bytes());
    put(94, &366u32.to_be_bytes());
    put(h, &2u16.to_be_bytes());
    put(h + 4, &10u32.to_be_bytes());
    put(h + 8, &1u16.to_be_bytes());
    put(h + 10, &4096u16.to_be_bytes());
    put(h + 16, b"MOBI");
    for (at, value) in [(20, 248u32), (28, 65001), (36, 8), (192, 2), (196, 2)] {
        put(h + at, &value.to_be_bytes());
    }
    put(f, b"FDST");
    for (at, value) in [(4, 12u32), (8, 2), (12, 0), (16, 10), (20, 0), (24, 0)] {
        put(f + at, &value.to_be_bytes());
    }
    assert_eq!(parse_mobi(&book).unwrap_err().status, Status::Format);
    book[f + 20..f + 24].copy_from_slice(&5u32.to_be_bytes());
    book[f + 24..f + 28].copy_from_slice(&10u32.to_be_bytes());
    assert_eq!(parse_mobi(&book).unwrap_err().status, Status::Format);
}

#[test]
fn kf8_metadata_titles_and_covers_survive_export() {
    for (name, title, cover) in [
        ("kf8-metadata.azw3", "Book & \u{7532}", Some("image/png")),
        (
            "kf8-metadata-unreferenced.azw3",
            "Unreferenced cover",
            Some("image/png"),
        ),
        ("kf8-metadata-legacy.azw3", "Caf\u{e9}", Some("image/png")),
        (
            "kf8-metadata-hybrid-fallback.azw3",
            "Old Caf\u{e9}",
            Some("image/png"),
        ),
        (
            "kf8-metadata-hybrid-override.azw3",
            "Modern \u{7532}",
            Some("image/jpeg"),
        ),
        ("kf8-metadata-hybrid-no-cover.azw3", "Old Caf\u{e9}", None),
        ("kf8-metadata-last-title.azw3", "Last", Some("image/png")),
        ("kf8-metadata-empty-title.azw3", "Fallback", None),
    ] {
        let doc = fixture_doc(name);
        let copy = kf8_roundtrip(&doc);
        assert_eq!(doc.text(), copy.text(), "{name}");
        for d in [&doc, &copy] {
            assert_eq!(d.title(), title, "{name}");
            let covers: Vec<_> = d
                .resources()
                .iter()
                .enumerate()
                .filter(|(_, r)| r.properties == "cover-image")
                .collect();
            assert_eq!(covers.len(), usize::from(cover.is_some()), "{name}");
            for (i, r) in covers {
                assert_eq!(Some(r.media_type.as_str()), cover, "{name}");
                assert_ne!(d.resource_bytes(i).expect(name), [0u8; 0]);
            }
        }
    }
}

#[test]
fn kf8_navigation_guides_and_positions_resolve_to_nodes() {
    let labels = [
        "Alpha",
        "Child",
        "Deep",
        "Sibling",
        "Beta \u{4e8c} & \"quotes\"",
    ];
    let ids = ["chapter-a", "child-a", "deep-a", "child-b", "chapter-b"];
    let parents = [None, Some(0), Some(1), Some(0), None];
    for name in [
        "kf8-ordt-navigation.azw3",
        "kf8-navigation.azw3",
        "kf8-navigation-derived.azw3",
        "kf8-hybrid-navigation.azw3",
    ] {
        let doc = fixture_doc(name);
        assert!(!doc.text().contains("quotes"), "{name}");
        for d in [&doc, &kf8_roundtrip(&doc)] {
            let nav = d.try_navigation().expect(name);
            assert_eq!(nav.len(), 5, "{name}");
            for (i, entry) in nav.iter().enumerate() {
                assert_eq!(
                    (entry.label.as_str(), entry.parent),
                    (labels[i], parents[i])
                );
                assert_eq!(entry.part, Some(usize::from(i == 4)), "{name}");
                assert_eq!(entry.role, "toc", "{name}");
                let (_, node) = d.resolve(0, &entry.href).expect(name);
                assert_eq!(node_id(d, node.expect("target")), Some(ids[i]), "{name}");
            }
        }
    }

    for (name, authored, offset) in [
        ("kf8-ordt-guide.azw3", true, false),
        ("kf8-ordt-local.azw3", true, false),
        ("kf8-ordt-utf8-header.azw3", true, false),
        ("kf8-hybrid-ordt.azw3", true, false),
        ("kf8-guide.azw3", true, false),
        ("kf8-guide-only.azw3", false, false),
        ("kf8-guide-offset.azw3", true, true),
        ("kf8-hybrid-guide.azw3", true, false),
    ] {
        let doc = fixture_doc(name);
        let ncx: Vec<_> = (0..doc.resources().len())
            .filter(|&i| doc.resources()[i].media_type == "application/x-dtbncx+xml")
            .collect();
        assert_eq!(ncx.len(), 1, "{name}");
        let xml = String::from_utf8(doc.resource_bytes(ncx[0]).expect(name)).expect("ncx utf-8");
        for class in ["cover", "text", "other:preface"] {
            assert!(
                xml.contains(&format!("class=\"{class}\"")),
                "{name}: {class}"
            );
        }
        assert!(!xml.contains("thumbimagestandard"), "{name}");
        for d in [&doc, &kf8_roundtrip(&doc)] {
            let nav = d.try_navigation().expect(name);
            assert_eq!(nav.len(), if authored { 8 } else { 5 }, "{name}");
            let marks: Vec<_> = nav.iter().filter(|v| v.role != "toc").collect();
            assert_eq!(marks.len(), 3, "{name}");
            for (i, mark) in marks.into_iter().enumerate() {
                assert_eq!(mark.role, "landmarks", "{name}");
                assert_eq!(mark.label, ["Cover", "Read from here", "Other & custom"][i]);
                assert_eq!((mark.parent, mark.part), (None, Some(usize::from(i == 1))));
                let (_, node) = d.resolve(0, &mark.href).expect(name);
                let node = node.expect("landmark target");
                if authored {
                    let id = match i {
                        1 => "chapter-b",
                        2 if offset => "deep-a",
                        _ => "chapter-a",
                    };
                    assert_eq!(node_id(d, node), Some(id), "{name}");
                } else {
                    assert_eq!(d.nodes()[node].kind, NodeKind::Chapter, "{name}");
                }
            }
        }
    }
    let budget = fixture_doc("kf8-guide-budget.azw3");
    assert_eq!(budget.try_navigation().expect("budget").len(), 10_000);

    let doc = fixture_doc("kf8-positions.azw3");
    for d in [&doc, &kf8_roundtrip(&doc)] {
        let mut links = 0;
        for node in d.nodes() {
            let Some(key) = node.attribute("data-test") else {
                continue;
            };
            let href = node.attribute("href").expect("href");
            assert!(!href.contains("kindle:"), "{href}");
            let (resource, target) = d.resolve(node.chapter.unwrap(), href).expect("position");
            assert!(resource.is_some());
            let target = target.expect("position node");
            assert_eq!(d.nodes()[target].chapter, Some(usize::from(key != "back")));
            match key {
                "top" => assert_eq!(target, d.chapters()[1].root),
                "forward" | "inside" => {
                    for escape in ["%25", "%23", "%E7%94%B2"] {
                        assert!(href.contains(escape), "{href}");
                    }
                    assert_eq!(node_id(d, target), Some("target % # \u{7532}"));
                }
                "legacy" => assert_eq!(node_id(d, target), Some("legacy")),
                "xml" => assert_eq!(node_id(d, target), Some("xml-target")),
                _ => assert_eq!(node_id(d, target), Some("shared")),
            }
            links += 1;
        }
        assert_eq!(links, 7);
    }
}

#[test]
fn kf8_assets_rewrite_embedded_references_and_restore_fonts() {
    let font = fs::read(fixture("fonts/fallback.ttf")).expect("font");
    for name in [
        "kf8-hybrid-assets.azw3",
        "kf8-hybrid-all-shared.azw3",
        "kf8-hybrid-local-assets.azw3",
        "kf8-hybrid-huff.azw3",
        "kf8-assets.azw3",
        "kf8-assets-font0.azw3",
        "kf8-assets-font1.azw3",
        "kf8-assets-font2.azw3",
    ] {
        let doc = fixture_doc(name);
        assert!(doc.text().contains("Literal kindle:embed:ZZZZ"), "{name}");
        assert_eq!(doc.resources().len(), 6, "{name}");
        for (i, resource) in doc.resources().iter().enumerate() {
            let bytes = doc.resource_bytes(i).expect(name);
            if resource.media_type == "font/ttf" {
                assert_eq!(bytes, font, "{name}");
            } else if resource.media_type == "text/css" {
                let css = String::from_utf8(bytes).expect("css");
                assert!(!css.contains("background:url(kindle:") && !css.contains("URL(\"kindle:"));
                if css.contains("font-face") {
                    for part in [
                        "embed00003.bin",
                        "flow0002.bin",
                        "content:\"kindle:embed:FFFF\"",
                        "/* url(kindle:embed:ZZZZ) */",
                    ] {
                        assert!(css.contains(part), "{name}: {part}");
                    }
                }
            }
        }
        let images: Vec<_> = doc
            .nodes()
            .iter()
            .filter(|n| n.kind == NodeKind::Image)
            .collect();
        assert_eq!(images.len(), 3, "{name}");
        for image in images {
            let src = image.attribute("src").expect("src");
            assert!(src.starts_with("embed"), "{name}: {src}");
            assert!(doc.resolve(0, src).expect(name).0.is_some(), "{name}");
        }
        assert_eq!(kf8_roundtrip(&doc).text(), doc.text(), "{name}");
    }
    for name in ["kf8-svg.azw3", "kf8-hybrid-svg.azw3"] {
        let doc = fixture_doc(name);
        assert_eq!(doc.resources().len(), 7, "{name}");
        let svg: Vec<String> = (0..7)
            .filter(|&i| doc.resources()[i].media_type == "image/svg+xml")
            .map(|i| String::from_utf8(doc.resource_bytes(i).expect(name)).expect("svg"))
            .collect();
        assert_eq!(svg.len(), 2, "{name}");
        assert!(svg.iter().any(|s| s.contains("embed00001.bin")
            && s.contains("flow0003.bin#symbol%20%25")
            && s.contains("url(kindle:embed:FFFF)")));
        assert!(svg.iter().any(|s| s.contains("flow0002.bin")));
    }
}

#[derive(Default)]
struct HostSource {
    bytes: Vec<u8>,
    chunk: AtomicUsize,
    reads: AtomicUsize,
    total: AtomicUsize,
    fail: AtomicBool,
    oversized: AtomicBool,
}

impl ByteSource for HostSource {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        if self.fail.load(Ordering::Relaxed) {
            return Err(Error::io("Invalid source read length"));
        }
        let at = offset as usize;
        let count = buf
            .len()
            .min(self.chunk.load(Ordering::Relaxed))
            .min(self.bytes.len() - at);
        buf[..count].copy_from_slice(&self.bytes[at..at + count]);
        self.total.fetch_add(count, Ordering::Relaxed);
        Ok(if self.oversized.load(Ordering::Relaxed) {
            buf.len() + 1
        } else {
            count
        })
    }
}

#[test]
fn seekable_sources_index_lazily_and_keep_io_errors() {
    let mut book = zip::ZipArchive::new(std::io::Cursor::new(
        fs::read(fixture("font-book.epub")).expect("font book"),
    ))
    .expect("zip");
    let mut members: Vec<(String, Vec<u8>)> = (0..book.len())
        .map(|i| {
            let mut entry = book.by_index(i).expect("member");
            let mut body = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut body).expect("body");
            (entry.name().to_owned(), body)
        })
        .collect();
    members.push(("Unused/padding.bin".to_owned(), vec![0; 8 * 1024 * 1024]));
    let members: Vec<(&str, &[u8])> = members
        .iter()
        .map(|(name, body)| (name.as_str(), body.as_slice()))
        .collect();
    let source = Arc::new(HostSource {
        bytes: stored_zip(&members, &[]),
        chunk: AtomicUsize::new(usize::MAX),
        ..HostSource::default()
    });
    let size = source.bytes.len();
    let index = EpubIndex::open_source(source.clone(), None).expect("index");
    let total = source.total.load(Ordering::Relaxed);
    let reads = source.reads.load(Ordering::Relaxed);
    println!("index: {reads} reads, {total} of {size} bytes");
    assert!(total < size / 4, "index read {total} of {size}");
    assert_eq!(index.part_count(), 2);
    let doc = index.load_part(0, None).expect("part");
    assert_eq!(doc.text(), "A\nA\nA\nA");
    drop(index);
    let font = doc
        .resources()
        .iter()
        .position(|r| r.path == "OPS/Fonts/regular.ttf")
        .expect("font");
    assert!(doc.resource_bytes(font).expect("font bytes").len() > 100);
    assert!(source.total.load(Ordering::Relaxed) < size / 2);
    assert!(Arc::strong_count(&source) > 1);
    drop(doc);
    assert_eq!(
        Arc::strong_count(&source),
        1,
        "part must own the last lease"
    );

    for flag in [&source.fail, &source.oversized] {
        flag.store(true, Ordering::Relaxed);
        let err = EpubIndex::open_source(source.clone(), None).unwrap_err();
        assert_eq!(err.status, Status::Io, "{err}");
        flag.store(false, Ordering::Relaxed);
    }
    source.chunk.store(31, Ordering::Relaxed);
    source.reads.store(0, Ordering::Relaxed);
    let index = EpubIndex::open_source(source.clone(), None).expect("short reads");
    assert!(source.reads.load(Ordering::Relaxed) > 100);
    source.fail.store(true, Ordering::Relaxed);
    assert_eq!(index.load_part(0, None).unwrap_err().status, Status::Io);
    source.fail.store(false, Ordering::Relaxed);
    index.load_part(0, None).expect("retry after host failure");

    let broken = HostSource {
        bytes: b"not a ZIP".to_vec(),
        chunk: AtomicUsize::new(usize::MAX),
        ..HostSource::default()
    };
    let err = EpubIndex::open_source(Arc::new(broken), None).unwrap_err();
    assert_eq!(err.status, Status::Format, "{err}");
}

fn index_of(name: &str) -> EpubIndex {
    let data = fs::read(fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    EpubIndex::open_memory(&data, None).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn text_at<'a>(doc: &'a Document, entry: &TocEntry) -> &'a str {
    let at = entry
        .target
        .offset
        .or_else(|| doc.locate(&entry.target.fragment).unwrap().offset);
    &doc.text()[at.expect("offset")..]
}

#[test]
fn authored_toc_keeps_ncx_order_split_anchors_and_license_fallback() {
    let index = index_of("toc-ncx.epub");
    let toc = index.toc(None).expect("ncx");
    assert_eq!(toc.len(), 4);
    assert!(toc.iter().all(|e| e.source == TocSource::Ncx));
    let levels: Vec<_> = toc.iter().map(|e| e.level).take(3).collect();
    assert_eq!(levels, [1, 2, 1]);
    let orders: Vec<_> = toc.iter().map(|e| e.play_order).collect();
    assert_eq!(orders, [Some(8), Some(2), Some(0), None]);
    assert_eq!(toc[0].title, "NCX first");
    assert_eq!(toc[1].target.fragment, "\u{5b50}\u{7ae0}");
    let doc = index.load_part(0, None).expect("part");
    assert!(text_at(&doc, &toc[0]).starts_with("\u{7b2c}\u{4e00}\u{7ae0}"));
    assert!(text_at(&doc, &toc[1]).starts_with("\u{7b2c}\u{4e8c}\u{7ae0}"));

    let toc = index_of("toc-nav.epub").toc(None).expect("nav");
    assert_eq!(toc.len(), 4);
    assert_eq!(toc[0].source, TocSource::Nav);
    assert_eq!((toc[2].target.part, toc[3].level), (None, 2));

    for name in ["toc-pages-only.epub", "toc-license-nav.epub"] {
        let toc = index_of(name).toc(None).expect(name);
        assert_eq!((toc.len(), toc[0].source), (4, TocSource::Ncx), "{name}");
    }

    // An image-only part repeats its anchor where the chapter title follows.
    let index = index_of("toc-split.epub");
    let toc = index.toc(None).expect("split");
    assert_eq!(toc.len(), 4);
    assert_eq!((toc[0].target.part, toc[1].target.part), (Some(1), Some(0)));
    let next = index.load_part(1, None).expect("next part");
    let found = next.locate(&toc[0].target.fragment).expect("anchor");
    assert_eq!(found.state, LinkState::Found);
}

#[test]
fn recovered_toc_scans_titles_across_parts_before_headings() {
    let first = "\u{7b2c}\u{4e00}\u{56de} Recovered heading";
    for name in ["toc-recovery.epub", "toc-no-navigation.epub"] {
        let index = index_of(name);
        let toc = index.toc(None).expect(name);
        assert_eq!(toc.len(), 3, "{name}");
        let doc = index.load_part(0, None).expect(name);
        for (i, entry) in toc.iter().enumerate() {
            assert_eq!((entry.source, entry.level), (TocSource::Recovered, 1));
            assert_eq!(entry.target.part, Some(0), "{name}");
            let expected = if i == 0 { first } else { "\u{7b2c}" };
            assert!(text_at(&doc, entry).starts_with(expected), "{name} {i}");
        }
    }
    let index = index_of("toc-semantic.epub");
    let toc = index.toc(None).expect("semantic");
    let doc = index.load_part(0, None).expect("semantic part");
    let found: Vec<_> = toc
        .iter()
        .map(|e| (e.level, text_at(&doc, e).lines().next().unwrap()))
        .collect();
    assert_eq!(found.len(), 2);
    assert!(found[0].0 == 1 && found[0].1.starts_with("Heading"));
    assert!(found[1].0 == 2 && found[1].1.starts_with("Child"));

    let toc = index_of("toc-recovery-repeated.epub")
        .toc(None)
        .expect("repeated");
    assert_eq!(toc.len(), 4);
    assert_eq!(toc[0].title, toc[3].title);
    assert!(toc[3].target.offset > toc[0].target.offset);
    let toc = index_of("toc-recovery-boundary.epub")
        .toc(None)
        .expect("boundary");
    assert_eq!((toc.len(), toc[0].target.part), (2, Some(1)));

    // One chapter-title line anywhere suppresses headings of every other part.
    let opf = "<package><manifest><item id='a' href='a.xhtml' media-type='application/xhtml+xml'/><item id='b' href='b.xhtml' media-type='application/xhtml+xml'/></manifest><spine><itemref idref='a'/><itemref idref='b'/></spine></package>";
    let data = stored_zip(
        &[
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OPS/book.opf", opf.as_bytes()),
            ("OPS/a.xhtml", b"<html><body><h1>Preface</h1></body></html>"),
            (
                "OPS/b.xhtml",
                "<html><body><p>\u{7b2c}\u{4e00}\u{7ae0} mention\n\u{7b2c}\u{4e00}\u{7ae0}\nBody</p></body></html>".as_bytes(),
            ),
        ],
        &[],
    );
    let index = EpubIndex::open_memory(&data, None).expect("mixed");
    let toc = index.toc(None).expect("mixed toc");
    let titles: Vec<_> = toc.iter().map(|e| e.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "\u{7b2c}\u{4e00}\u{7ae0} mention",
            "\u{7b2c}\u{4e00}\u{7ae0}"
        ]
    );
    assert!(toc[1].target.offset > toc[0].target.offset);

    let cancelled = || true;
    let control = Control::with_cancel(&cancelled);
    assert_eq!(
        index.toc(Some(&control)).unwrap_err().status,
        Status::Cancelled
    );
}

#[test]
fn document_navigation_reports_lists_the_toc_ignores() {
    let nav = "<html xmlns:e='http://www.idpf.org/2007/ops'><body><nav e:type='toc'><ol><li><a href='main.xhtml'>License</a></li></ol></nav><nav e:type='page-list'><ol><li><a href='main.xhtml#p1'>1</a></li></ol></nav></body></html>";
    let opf = "<package><manifest><item id='main' href='main.xhtml' media-type='application/xhtml+xml'/><item id='nav' href='nav.xhtml' media-type='application/xhtml+xml' properties='nav'/></manifest><spine><itemref idref='main'/></spine></package>";
    let data = stored_zip(
        &[
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OPS/book.opf", opf.as_bytes()),
            ("OPS/main.xhtml", CHAPTER.as_bytes()),
            ("OPS/nav.xhtml", nav.as_bytes()),
        ],
        &[],
    );
    let doc = parse_epub(&data).expect("license book");
    let entries = document_navigation(&doc, None).expect("navigation");
    let roles: Vec<_> = entries.iter().map(|e| e.role.as_str()).collect();
    assert_eq!(roles, ["toc", "page-list"]);
    assert_eq!(doc.navigation(), []);
    let missing = parse_epub(&stored_zip(
        &[
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            (
                "OPS/book.opf",
                PACKAGE.replace("<spine>", "<spine toc='gone'>").as_bytes(),
            ),
            ("OPS/main.xhtml", CHAPTER.as_bytes()),
        ],
        &[],
    ))
    .expect("missing ncx");
    let err = document_navigation(&missing, None).unwrap_err();
    assert_eq!(err.status, Status::Format);
    let text = open_memory(Format::Txt, b"Plain").expect("text");
    assert_eq!(document_navigation(&text, None).expect("text"), []);
}

#[test]
fn lazy_epub_parts_are_independent_of_broken_siblings() {
    let data = fs::read(fixture("structure.epub")).expect("structure");
    let index = EpubIndex::open_memory(&data, None).expect("index");
    let parts = index.document().chapters();
    let ids: Vec<_> = parts.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["second", "first", "notes", "nav"]);
    let order: Vec<_> = parts.iter().map(|c| c.in_spine && c.linear).collect();
    assert_eq!(order, [true, true, false, false]);
    assert_eq!(parts[1].path, "OPS Book/text/100%-first.xhtml");
    let doc = index.load_part(0, None).expect("part 0");
    assert_eq!(doc.chapters().len(), 1);
    assert_eq!(doc.chapters()[0].path, parts[0].path);
    for text in ["Second in manifest", "Alpha bold"] {
        assert!(doc.text().contains(text), "{text}");
    }
    for text in [
        "First in manifest",
        "Auxiliary note.",
        "SECRET_HIDDEN",
        "SECRET_SCRIPT",
    ] {
        assert!(!doc.text().contains(text), "{text}");
    }
    assert!(
        index
            .load_part(2, None)
            .unwrap()
            .text()
            .contains("Auxiliary note.")
    );
    assert!(
        index
            .load_part(3, None)
            .unwrap()
            .text()
            .contains("Chapter two")
    );
    drop(index);
    let (image, node) = doc.resolve(0, "../images/pic.png").expect("image");
    assert_eq!(node, None);
    let bytes = doc.resource_bytes(image.expect("image resource")).unwrap();
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    let data = fs::read(fixture("structure-broken.epub")).expect("structure-broken");
    let index = EpubIndex::open_memory(&data, None).expect("lazy index");
    assert_eq!(index.load_part(0, None).unwrap_err().status, Status::Format);
    let first = index.load_part(1, None).expect("intact sibling");
    assert!(first.text().contains("First in manifest"));
}

#[test]
fn indexed_document_toc_uses_part_loader_for_continuations_and_recovery() {
    let split = index_of("toc-split.epub");
    let split_nav = split.navigation(None).expect("split nav");
    let split_toc = split.document().toc_with_navigation(&split_nav);
    assert_eq!(split_toc.len(), 4);
    assert_eq!(
        (split_toc[0].target.part, split_toc[1].target.part),
        (Some(1), Some(0))
    );

    let boundary = index_of("toc-recovery-boundary.epub");
    let boundary_nav = boundary.navigation(None).expect("boundary nav");
    let boundary_toc = boundary.document().toc_with_navigation(&boundary_nav);
    assert_eq!(boundary_toc.len(), 2);
    assert_eq!(boundary_toc[0].source, TocSource::Recovered);
    assert_eq!(boundary_toc[0].target.part, Some(1));

    // Broken sibling parts must not break authored TOC continuation checks.
    let broken = index_of("structure-broken.epub");
    let broken_nav = broken.navigation(None).expect("broken nav");
    let broken_toc = broken.document().toc_with_navigation(&broken_nav);
    assert_ne!(broken_toc.len(), 0);
    assert_eq!(broken_toc[0].source, TocSource::Nav);
}
