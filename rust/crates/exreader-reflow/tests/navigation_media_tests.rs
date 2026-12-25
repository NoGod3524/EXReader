// SPDX-License-Identifier: MIT

//! EPUB navigation, locator, href, cover-insertion, and media-overlay
//! contracts ported from `tests/test_navigation.c` and
//! `tests/test_media_epub.c`.

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use exreader_core::document::{LinkState, Target};
use exreader_core::error::{Control, Format, Status};
use exreader_core::source::ByteSource;
use exreader_formats::EpubIndex;
use exreader_reflow::Publication;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
}

fn make_epub(members: &[(&str, &[u8])]) -> Vec<u8> {
    const CONTAINER: &str = "<?xml version=\"1.0\"?><container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"><rootfiles><rootfile full-path=\"OPS/book.opf\" media-type=\"application/oebps-package+xml\"/></rootfiles></container>";
    let mut out = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut out);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("mimetype", stored).unwrap();
        zip.write_all(b"application/epub+zip").unwrap();
        zip.start_file("META-INF/container.xml", deflated).unwrap();
        zip.write_all(CONTAINER.as_bytes()).unwrap();
        for &(name, data) in members {
            zip.start_file(name, deflated).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }
    out.into_inner()
}

fn wav() -> Vec<u8> {
    let mut wav = vec![0u8; 44 + 8000];
    wav[..4].copy_from_slice(b"RIFF");
    let wav_len = (wav.len() - 8) as u32;
    wav[4..8].copy_from_slice(&wav_len.to_le_bytes());
    wav[8..16].copy_from_slice(b"WAVEfmt ");
    wav[16..20].copy_from_slice(&16u32.to_le_bytes());
    wav[20..22].copy_from_slice(&1u16.to_le_bytes());
    wav[22..24].copy_from_slice(&1u16.to_le_bytes());
    wav[24..28].copy_from_slice(&8000u32.to_le_bytes());
    wav[28..32].copy_from_slice(&8000u32.to_le_bytes());
    wav[32..34].copy_from_slice(&1u16.to_le_bytes());
    wav[34..36].copy_from_slice(&8u16.to_le_bytes());
    wav[36..40].copy_from_slice(b"data");
    wav[40..44].copy_from_slice(&8000u32.to_le_bytes());
    wav[44..].fill(128);
    wav
}

fn page(body: &str) -> Vec<u8> {
    format!(
        "<?xml version=\"1.0\"?><html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\"><head><title>t</title></head><body>{body}</body></html>"
    )
    .into_bytes()
}

#[test]
fn navigation_fixtures_roles_part_resolution_and_errors() {
    let dir = fixtures();
    for name in [
        "navigation-epub2.epub",
        "navigation-epub3.epub",
        "navigation-repeated.epub",
    ] {
        let publication = Publication::open(dir.join(name)).expect(name);
        let nav = publication.navigation(None).expect(name);
        assert_eq!(nav.len(), 6, "{name}");
        assert_eq!(nav[0].label, "First & chapter");
        assert_eq!(nav[1].label, "子节");
        assert_eq!(nav[0].parent, None);
        assert_eq!(nav[1].parent, Some(0));
        assert_eq!(nav[2].parent, None);
        assert_eq!(nav[3].parent, Some(2));
        if name == "navigation-repeated.epub" {
            assert_eq!(nav[0].part, None);
            assert_eq!(nav[1].part, Some(2));
        } else {
            assert_eq!(nav[0].part, Some(0));
            assert_eq!(nav[1].part, Some(1));
        }
        assert_eq!(nav[2].label, "Group");
        assert_eq!(nav[2].href, "");
        assert_eq!(nav[2].part, None);
        assert_eq!(nav[4].role, "page-list");
        assert_eq!(nav[4].label, "1");
        let expected_role = if name == "navigation-epub2.epub" {
            "nav-list"
        } else {
            "landmarks"
        };
        assert_eq!(nav[5].role, expected_role);
        let expected_label = if name == "navigation-epub2.epub" {
            "Again"
        } else {
            "Outside"
        };
        assert_eq!(nav[3].label, expected_label);
        assert_eq!(
            nav[3].part,
            if name == "navigation-epub2.epub" {
                Some(0)
            } else {
                None
            }
        );
        let expected_base = if name == "navigation-epub2.epub" {
            "OPS/Nav/main.ncx"
        } else {
            "OPS/Nav/nav.xhtml"
        };
        for entry in nav.iter() {
            assert_eq!(entry.base, expected_base, "{name}");
            if let Some(parent) = entry.parent {
                assert!(parent < nav.len());
            }
        }
        let again = publication.navigation(None).unwrap();
        assert!(Arc::ptr_eq(&nav, &again), "{name} cached navigation");
    }
    for name in [
        "navigation-broken.epub",
        "navigation-entity.epub",
        "navigation-missing.epub",
    ] {
        let publication = Publication::open(dir.join(name)).expect(name);
        for _ in 0..2 {
            let err = publication.navigation(None).unwrap_err();
            assert_eq!(err.status, Status::Format, "{name}: {err}");
        }
        let doc = publication.load(0).expect("chapter still loads");
        assert_eq!(doc.text(), "A");
    }
    let publication = Publication::open(dir.join("navigation-empty.epub")).unwrap();
    assert!(publication.navigation(None).unwrap().is_empty());
}

struct HostSource {
    data: Arc<Vec<u8>>,
    chunk: usize,
    reads: Arc<Mutex<usize>>,
    released: Arc<Mutex<bool>>,
    publication: Arc<Mutex<Option<std::sync::Weak<Publication>>>>,
    reentered: Arc<Mutex<usize>>,
}

impl Drop for HostSource {
    fn drop(&mut self) {
        *self.released.lock().unwrap() = true;
    }
}

impl ByteSource for HostSource {
    fn size(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> exreader_core::error::Result<usize> {
        *self.reads.lock().unwrap() += 1;
        if let Some(publication) = self
            .publication
            .lock()
            .unwrap()
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
        {
            let err = publication.navigation(None).unwrap_err();
            assert_eq!(err.status, Status::Argument);
            *self.reentered.lock().unwrap() += 1;
        }
        let at = usize::try_from(offset).unwrap();
        if at > self.data.len() {
            return Ok(0);
        }
        let n = (self.data.len() - at).min(buf.len()).min(self.chunk);
        buf[..n].copy_from_slice(&self.data[at..at + n]);
        Ok(n)
    }
}

#[test]
fn source_backed_navigation_is_lazy_cancellable_and_reentrant_safe() {
    let bytes = Arc::new(std::fs::read(fixtures().join("navigation-epub3.epub")).unwrap());
    let reads = Arc::new(Mutex::new(0));
    let released = Arc::new(Mutex::new(false));
    let publication = Arc::new(Mutex::new(None));
    let reentered = Arc::new(Mutex::new(0));
    let source = HostSource {
        data: Arc::clone(&bytes),
        chunk: 17,
        reads: Arc::clone(&reads),
        released: Arc::clone(&released),
        publication: Arc::clone(&publication),
        reentered: Arc::clone(&reentered),
    };
    let pub_obj = Publication::open_source(Arc::new(source)).expect("open source");
    assert!(*reads.lock().unwrap() > 5);
    assert!(!*released.lock().unwrap());
    assert!(!publication.lock().unwrap().is_some());
    drop(pub_obj);
    assert!(*released.lock().unwrap());

    let reads = Arc::new(Mutex::new(0));
    let released = Arc::new(Mutex::new(false));
    let weak_slot = Arc::new(Mutex::new(None));
    let reentered = Arc::new(Mutex::new(0));
    let source = HostSource {
        data: Arc::clone(&bytes),
        chunk: 17,
        reads: Arc::clone(&reads),
        released: Arc::clone(&released),
        publication: Arc::clone(&weak_slot),
        reentered: Arc::clone(&reentered),
    };
    let publication = Arc::new(Publication::open_source(Arc::new(source)).unwrap());
    *weak_slot.lock().unwrap() = Some(Arc::downgrade(&publication));
    let before = *reads.lock().unwrap();
    let cancel = || true;
    let control = Control::with_cancel(&cancel);
    assert_eq!(
        publication.navigation(Some(&control)).unwrap_err().status,
        Status::Cancelled
    );
    let nav = publication.navigation(None).unwrap();
    assert_eq!(nav.len(), 6);
    assert!(*reads.lock().unwrap() > before);
    assert!(*reentered.lock().unwrap() > 0);
    let same_reads = *reads.lock().unwrap();
    let same = publication.navigation(None).unwrap();
    assert!(Arc::ptr_eq(&nav, &same));
    assert_eq!(*reads.lock().unwrap(), same_reads);
    drop(publication);
    assert!(*released.lock().unwrap());
}

#[test]
fn resolve_href_percent_decodes_fragments_and_falls_back_case_insensitively() {
    let opf = br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><manifest><item id="c1" href="Text/Chapter%201.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="Other/Two.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#;
    let c1 = page("<p id='alpha'>Hello 好</p>");
    let c2 = page("<p id='Beta'>World</p>");
    let epub = make_epub(&[
        ("OPS/book.opf", opf),
        ("OPS/Text/Chapter 1.xhtml", &c1),
        ("OPS/Other/Two.xhtml", &c2),
    ]);
    let mut publication = Publication::open_memory(Format::Epub, &epub).unwrap();
    let target = publication
        .resolve_href("OPS/Nav/nav.xhtml", "../text/chapter%201.xhtml#a%20b")
        .unwrap();
    assert_eq!(target.part, Some(0));
    assert_eq!(target.fragment, "a b");
    let target = publication
        .resolve_href("OPS/Nav/nav.xhtml", "../OTHER/two.xhtml#Beta")
        .unwrap();
    assert_eq!(target.part, Some(1));
    assert_eq!(target.fragment, "Beta");
    assert_eq!(
        publication
            .resolve_href("OPS/nav.xhtml", "https://example.org/a#b")
            .unwrap_err()
            .status,
        Status::Argument
    );
    assert_eq!(
        publication
            .resolve_href("OPS/nav.xhtml", "x.xhtml#%ZZ")
            .unwrap_err()
            .status,
        Status::Argument
    );

    // Locator validates UTF-8 boundaries and delegates anchor/CFI fallback to
    // the document snapshot.
    let text = publication.load(0).unwrap();
    let utf8_offset = text.text().find('好').expect("utf8 char") + 1;
    let err = publication
        .locate(&Target {
            part: Some(0),
            fragment: String::new(),
            offset: Some(utf8_offset),
        })
        .unwrap_err();
    assert_eq!(err.status, Status::Argument);
    let off = publication
        .locate(&Target {
            part: Some(0),
            fragment: String::new(),
            offset: Some(0),
        })
        .unwrap();
    assert_eq!(off, 0);
    let target = publication
        .resolve_href("OPS/Text/Chapter 1.xhtml", "chapter%201.xhtml#%E4%B8%AD")
        .unwrap();
    let loc = publication.locate(&target).unwrap();
    assert_eq!(loc, 0); // missing anchor falls back with distinct state
    assert_eq!(publication.locate_report().missing_anchor, 1);
}

#[test]
fn toc_insert_before_recognizes_cover_names_and_image_only_parts() {
    let opf = br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><manifest><item id="c" href="cover.xhtml" media-type="application/xhtml+xml"/><item id="t" href="title.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/><itemref idref="t"/></spine></package>"#;
    let cover = page("<p>Cover</p>");
    let title = page("<p>Title</p>");
    let epub = make_epub(&[
        ("OPS/book.opf", opf),
        ("OPS/cover.xhtml", &cover),
        ("OPS/title.xhtml", &title),
    ]);
    let publication = Publication::open_memory(Format::Epub, &epub).unwrap();
    assert_eq!(publication.toc_insert_before(), Some(1));
    assert_eq!(publication.try_toc_insert_before(None).unwrap(), Some(1));

    let opf2 = br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><manifest><item id="c" href="first.xhtml" media-type="application/xhtml+xml"/><item id="i" href="pic.png" media-type="image/png"/><item id="t" href="title.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/><itemref idref="t"/></spine></package>"#;
    let first = page("<img src='pic.png' alt=''/>");
    let epub2 = make_epub(&[
        ("OPS/book.opf", opf2),
        ("OPS/first.xhtml", &first),
        ("OPS/pic.png", b"png"),
        ("OPS/title.xhtml", &title),
    ]);
    let publication = Publication::open_memory(Format::Epub, &epub2).unwrap();
    assert_eq!(publication.try_toc_insert_before(None).unwrap(), Some(1));
}

#[test]
fn media_paths_are_part_local_and_overlays_report_declared_errors() {
    let opf = br##"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><meta property="media:duration" refines="#ov1">0:00:09.5</meta><meta property="media:active-class">-epub-media-overlay-active</meta></metadata><manifest><item id="c1" href="a/c1.xhtml" media-type="application/xhtml+xml" media-overlay="ov1"/><item id="c2" href="b/c2.xhtml" media-type="application/xhtml+xml"/><item id="c3" href="c/c3.xhtml" media-type="application/xhtml+xml" media-overlay="ghost"/><item id="c4" href="d/c4.xhtml" media-type="application/xhtml+xml" media-overlay="ov2"/><item id="ov1" href="a/c1.smil" media-type="application/smil+xml"/><item id="ov2" href="d/c4.smil" media-type="application/smil+xml"/><item id="a" href="a/audio.wav" media-type="audio/wav"/><item id="b" href="b/audio.wav" media-type="audio/wav"/></manifest><spine><itemref idref="c1"/><itemref idref="c2"/><itemref idref="c3"/><itemref idref="c4"/></spine></package>"##;
    let smil = br#"<smil xmlns="http://www.w3.org/ns/SMIL" version="3.0"><body><seq id="s" epub:textref="c1.xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><par id="p1"><text src="c1.xhtml#s1"/><audio src="audio.wav" clipBegin="0:00:00.000" clipEnd="0:00:01.500"/></par><par id="p2"><text src="c1.xhtml#s2"/><audio src="audio.wav" clipBegin="1.5s" clipEnd="3000ms"/></par><par id="p3"><text src="c1.xhtml#s3"/><audio src="gone.wav" clipBegin="0:01" clipEnd="0:02"/></par><par id="p4"><text src="c1.xhtml#nope"/><audio src="audio.wav" clipBegin="0:03"/></par></seq></body></smil>"#;
    let c1 = page("<p id=\"s1\">One.</p><p id=\"s2\">Two.</p><p id=\"s3\">Three.</p>");
    let c2 = page("<audio src=\"audio.wav\" controls=\"controls\"/><p>Plain.</p>");
    let c3 = page("<p>Dangling.</p>");
    let c4 = page("<p>Broken.</p>");
    let audio = wav();
    let epub = make_epub(&[
        ("OPS/book.opf", opf),
        ("OPS/a/c1.xhtml", &c1),
        ("OPS/b/c2.xhtml", &c2),
        ("OPS/c/c3.xhtml", &c3),
        ("OPS/d/c4.xhtml", &c4),
        ("OPS/a/c1.smil", smil),
        ("OPS/d/c4.smil", b"<smil><body><par>"),
        ("OPS/a/audio.wav", &audio),
        ("OPS/b/audio.wav", &audio),
    ]);
    let publication = Publication::open_memory(Format::Epub, &epub).unwrap();
    let d0 = publication.load(0).unwrap();
    assert_eq!(d0.media().len(), 0);
    let d1 = publication.load(1).unwrap();
    assert_eq!(d1.media().len(), 1);
    assert_eq!(d1.media()[0].path.as_deref(), Some("OPS/b/audio.wav"));

    let overlay = publication
        .load_media_overlay(0, None)
        .unwrap()
        .expect("overlay");
    assert_eq!(overlay.smil_path, "OPS/a/c1.smil");
    assert_eq!(overlay.duration_ms, 9500);
    assert_eq!(overlay.active_class, "-epub-media-overlay-active");
    assert_eq!(overlay.playback_active_class, "");
    assert_eq!(publication.media_overlay(0), Some(&overlay));
    assert_eq!(overlay.clips.len(), 4);
    assert_eq!(overlay.missing_audio, 1);
    assert_eq!(overlay.unresolved_text, 1);
    let t = d0.text();
    for (i, word) in ["One.", "Two.", "Three."].iter().enumerate() {
        let clip = &overlay.clips[i];
        let s = clip.text_start.unwrap();
        let e = clip.text_end.unwrap();
        assert_eq!(&t[s..e], *word);
        assert_eq!(clip.text_part, Some(0));
    }
    assert_eq!(
        (overlay.clips[0].clip_begin_ms, overlay.clips[0].clip_end_ms),
        (0, 1500)
    );
    assert!(overlay.clips[0].audio_present);
    assert_eq!(
        (overlay.clips[1].clip_begin_ms, overlay.clips[1].clip_end_ms),
        (1500, 3000)
    );
    assert!(!overlay.clips[2].audio_present);
    assert_eq!(
        (overlay.clips[2].clip_begin_ms, overlay.clips[2].clip_end_ms),
        (1000, 2000)
    );
    assert_eq!(overlay.clips[3].par_id, "p4");
    assert!(overlay.clips[3].text_start.is_none());
    assert_eq!(overlay.clips[3].clip_begin_ms, 3000);
    assert_eq!(overlay.clips[3].clip_end_ms, -1);
    assert!(overlay.clips[3].audio_present);

    assert!(publication.load_media_overlay(1, None).unwrap().is_none());
    let err = publication.load_media_overlay(2, None).unwrap_err();
    assert_eq!(err.status, Status::Format);
    assert!(err.message.contains("manifest"));
    let err = publication.load_media_overlay(3, None).unwrap_err();
    assert_eq!(err.status, Status::Format);
    assert!(err.message.contains("SMIL"));
    let broken = publication.load(3).unwrap();
    assert!(broken.text().contains("Broken."));
    assert_eq!(
        publication.load_media_overlay(99, None).unwrap_err().status,
        Status::Argument
    );
    let _ = (
        LinkState::Found,
        EpubIndex::open_memory(&epub, None).unwrap(),
    );
}

#[test]
fn host_navigation_is_validated_without_loading_the_body() {
    use exreader_core::{document::DocNavigation, text::Direction};
    use exreader_reflow::pager::Part;
    let directory = vec![Part {
        id: "unit".into(),
        path: "arbitrary.unit".into(),
        linear: true,
    }];
    let top = DocNavigation {
        parent: None,
        part: None,
        label: "External".into(),
        href: "audio".into(),
        base: "urn:host:base".into(),
        role: "urn:host:audio".into(),
        play_order: None,
    };
    let child = DocNavigation {
        parent: Some(0),
        part: Some(0),
        label: "Nested".into(),
        href: String::new(),
        role: "toc".into(),
        ..top.clone()
    };
    let keeper = Arc::new(());
    let make = |entries| {
        let marker = Arc::clone(&keeper);
        Publication::create_with_navigation(
            "",
            directory.clone(),
            Direction::Auto,
            Arc::new(move |_| {
                let _ = &marker;
                panic!("navigation must not invoke the loader")
            }),
            entries,
        )
    };
    let entries = vec![top.clone(), child.clone()];
    let publication = make(entries.clone()).unwrap();
    assert_eq!(*publication.navigation(None).unwrap(), entries);
    assert_eq!(Arc::strong_count(&keeper), 2);
    drop(publication);
    assert_eq!(Arc::strong_count(&keeper), 1);
    for wrong in [
        DocNavigation {
            parent: Some(0),
            ..top.clone()
        },
        DocNavigation {
            part: Some(1),
            ..top.clone()
        },
    ] {
        assert_eq!(make(vec![wrong]).unwrap_err().status, Status::Argument);
    }
    assert_eq!(make(vec![top; 10_001]).unwrap_err().status, Status::Limit);
    assert_eq!(Arc::strong_count(&keeper), 1);
}
