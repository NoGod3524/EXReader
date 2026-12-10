import ctypes as C
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
import gc
from pathlib import Path
import shutil
import struct
import weakref
import zlib

import exreader
from exreader import _native
import psutil
import pytest


ROOT = Path(__file__).resolve().parents[3]
FIXTURES = ROOT / "tests/fixtures"
PDF = ROOT / "bindings/python/tests/bookmarks.pdf"
TEXT_PDF = FIXTURES / "pdf-public-text.pdf"
EPUB = FIXTURES / "layout.epub"


def decode_png(data):
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    at, compressed = 8, bytearray()
    while at < len(data):
        size, kind = struct.unpack_from(">I4s", data, at)
        payload = data[at + 8:at + 8 + size]
        assert struct.unpack_from(">I", data, at + 8 + size)[0] == zlib.crc32(payload, zlib.crc32(kind))
        at += size + 12
        if kind == b"IHDR":
            width, height, depth, color, compression, filters, interlace = struct.unpack(">2I5B", payload)
            assert (depth, color, compression, filters, interlace) == (8, 6, 0, 0, 0)
        elif kind == b"IDAT":
            compressed.extend(payload)
        elif kind == b"IEND":
            assert at == len(data)
            break
    raw = zlib.decompress(compressed)
    row = width * 4 + 1
    assert len(raw) == row * height and set(raw[::row]) == {0}
    return width, height, b"".join(raw[y + 1:y + row] for y in range(0, len(raw), row))


def test_pdf_metadata_and_outline():
    with exreader.open(PDF) as doc:
        assert doc.format == "pdf"
        assert len(doc) == doc.page_count == 2
        assert doc.chapters == ()
        assert doc.metadata["title"] == "EXReader DX Sample"
        assert doc.metadata["author"] == "EXReader test fixtures"
        assert [(item.title, item.level, item.page) for item in doc.toc] == [
            ("Introduction", 1, 0), ("第二章", 2, 1), ("Named page", 1, 1), ("External", 1, None),
        ]
        assert doc[-1].number == 1
        assert doc[0].text().split() == ["Hello", "DX", "keyword", "keyword"]


def test_pdf_render_and_png_bytes_outlive_document(tmp_path):
    with exreader.open(PDF) as doc:
        page = doc[0]
        img = page.render(dpi=144)
        assert (img.width, img.height, img.stride) == (600, 400, 2400)
        assert len(img.rgba) == 960_000
        assert set(img.rgba[3::4]) == {255}
        assert any(r != b for r, b in zip(img.rgba[::4], img.rgba[2::4]))
    img.save(tmp_path / "页面.png")
    assert decode_png((tmp_path / "页面.png").read_bytes()) == (img.width, img.height, img.rgba)
    assert img.png() == (tmp_path / "页面.png").read_bytes()
    with pytest.raises(ValueError, match="closed"):
        page.render()


def test_pdf_exact_search_and_cjk():
    with exreader.open(PDF) as doc:
        hits = doc.search("keyword")
        assert len(hits) == 2
        assert hits == sorted(hits, key=lambda hit: (hit.page, hit.start))
        assert doc.search("keyword", limit=1) == hits[:1]
        assert doc.search("KEYWORD") == doc.search("keyword", limit=0) == []
        for hit in hits:
            assert doc[hit.page].text().encode()[hit.start:hit.end] == b"keyword"
    with exreader.open(TEXT_PDF) as doc:
        assert doc.toc == ()
        assert "Afi一" in doc[0].text()
        hit, = doc.search("一", limit=1)
        assert doc[hit.page].text().encode()[hit.start:hit.end] == "一".encode()
        with pytest.raises(exreader.EXReaderError, match="content operator"):
            doc.search("missing")


def test_epub_spine_pagination_text_and_png():
    with exreader.open(EPUB, viewport=(320, 400)) as doc:
        assert doc.format == "epub"
        assert doc.metadata == {"title": "Native styled sample"}
        assert [chapter.path for chapter in doc.chapters] == ["main.xhtml", "second.xhtml"]
        assert "中文排版" in doc.chapters[0].text()
        assert "Chapter without book styles" in doc.chapters[1].text()
        assert any(entry.title == "Native C layout" and entry.chapter == 0 for entry in doc.toc)
        assert doc.page_count > len(doc.chapters)
        assert "Chapter without book styles" in doc[-1].text()
        assert "Native C layout" in doc[0].text()
        image = doc[0].render()
        assert (image.width, image.height) == (320, 400)
        assert set(image.rgba[3::4]) == {255}
        assert image.rgba != b"\xff" * len(image.rgba)
        assert decode_png(image.png()) == (320, 400, image.rgba)
        hit, = doc.search("中文排版")
        assert doc[hit.page].text().encode()[hit.start:hit.end].decode() == "中文排版"
    with exreader.open(EPUB) as doc:
        assert doc[0].render().width == 720


def test_epub_unicode_toc_and_custom_font():
    with exreader.open(FIXTURES / "toc-unicodecase.epub", font=FIXTURES / "font_manager/cjk-serif.ttf") as doc:
        assert "第一章 Heading" in doc.chapters[0].text()
        assert "Étage.xhtml" in doc.chapters[0].path
        assert any(entry.fragment == "子章" for entry in doc.toc)
        assert doc[0].render().rgba.count(0) > 0


@pytest.mark.parametrize("ext", ["pdf", "epub"])
def test_corrupt_and_missing_files(tmp_path, ext):
    bad = tmp_path / f"broken.{ext}"
    with pytest.raises(exreader.EXReaderError) as missing:
        exreader.open(bad)
    assert missing.value.status == 3
    bad.write_bytes(b"%PDF-1.7\ntruncated" if ext == "pdf" else b"PK\x03\x04truncated")
    with pytest.raises(exreader.EXReaderError) as invalid:
        exreader.open(bad)
    assert invalid.value.status in (3, 5, 6)
    bad.unlink()


def test_bad_arguments_and_closed_state(tmp_path):
    with pytest.raises(ValueError, match=".pdf or .epub"):
        exreader.open(tmp_path / "document.txt")
    with pytest.raises(ValueError, match="viewport"):
        exreader.open(PDF, viewport=(700, 900))
    with pytest.raises(ValueError, match="Viewport"):
        exreader.open(EPUB, viewport=(1, 50))
    with pytest.raises(ValueError, match="NUL"):
        exreader.open(str(tmp_path / "bad\0.pdf"))
    with pytest.raises(exreader.EXReaderError):
        exreader.open(EPUB, font=tmp_path / "missing.ttf")
    with exreader.open(PDF) as doc:
        for index in (-3, 2, 10**20):
            with pytest.raises(IndexError):
                doc[index]
        with pytest.raises(TypeError):
            doc[0.5]
        for dpi in (0, -1, float("inf"), float("nan")):
            with pytest.raises(ValueError, match="dpi"):
                doc[0].render(dpi=dpi)
        with pytest.raises(ValueError, match="UTF-8"):
            doc.search("")
        with pytest.raises(ValueError, match="nonnegative"):
            doc.search("keyword", limit=-1)
    doc.close()
    assert doc.closed
    for attribute in ("page_count", "chapters", "metadata", "toc"):
        with pytest.raises(ValueError, match="closed"):
            getattr(doc, attribute)
    with pytest.raises(ValueError, match="closed"):
        doc.search("keyword", limit=0)


def test_unicode_paths_shared_document_and_release(tmp_path):
    path = tmp_path / "测试 책 日本語.PDF"
    shutil.copyfile(PDF, path)
    with exreader.open(path) as doc, ThreadPoolExecutor(max_workers=4) as threads:
        outputs = list(threads.map(lambda i: doc[i % 2].render().rgba, range(8)))
        assert outputs[0] == outputs[2] and outputs[0] != outputs[1]
    path.unlink()


def test_finalizer_releases_file(tmp_path):
    path = tmp_path / "temporary.epub"
    shutil.copyfile(EPUB, path)
    doc = exreader.open(path)
    assert doc.chapters[0].text()
    ref = weakref.ref(doc)
    del doc
    gc.collect()
    assert ref() is None
    path.unlink()


def test_200_cycles_release_native_owners_and_os_handles(monkeypatch):
    live, allocations = defaultdict(set), Counter()

    def address(value, kind):
        if kind == "bitmap":
            return C.cast(value, C.POINTER(_native.Bitmap)).contents.pixels
        return C.cast(value, _native.Ptr).value

    for acquire, release, pointer in (
        ("font_open", "font_free", "pointer"),
        ("fixed_open", "fixed_free", "pointer"),
        ("publication_open", "publication_free", "pointer"),
        ("session_create", "session_free", "pointer"),
        ("publication_load", "document_free", "pointer"),
        ("fixed_load_text", "fixed_text_free", "pointer"),
        ("fixed_render", "bitmap_free", "bitmap"),
        ("render_page", "bitmap_free", "bitmap"),
        ("fixed_load_metadata", "metadata_free", "metadata"),
    ):
        original = getattr(_native, acquire)

        def get(*args, original=original, release=release, pointer=pointer):
            status = original(*args)
            if status == 0:
                if pointer == "bitmap":
                    result = address(args[-2], pointer)
                else:
                    result = C.cast(args[-3 if pointer == "metadata" else -2], _native.PPtr).contents.value
                if result:
                    assert result not in live[release]
                    live[release].add(result)
                    allocations[release] += 1
            return status

        monkeypatch.setattr(_native, acquire, get)
        if release not in live:
            live[release] = set()
            original = getattr(_native, release)

            def free(resource, *args, original=original, release=release, pointer=pointer):
                result = address(resource, pointer)
                if result:
                    live[release].remove(result)
                original(resource, *args)

            monkeypatch.setattr(_native, release, free)

    def cycle(i):
        path, options = (EPUB, {"viewport": (240, 340)}) if i % 2 else (PDF, {})
        with exreader.open(path, **options) as doc:
            assert doc[0].text() and doc[0].render().rgba
            assert doc.toc and doc.metadata["title"]
            if doc.chapters:
                assert doc.chapters[0].text()
        assert not any(live.values())

    process = psutil.Process()
    handles = process.num_handles if hasattr(process, "num_handles") else process.num_fds
    for i in range(24):
        cycle(i)
    gc.collect()
    baseline_handles = handles()
    baseline_memory = process.memory_full_info().uss
    allocations.clear()
    memory = []
    for i in range(200):
        cycle(i)
        if (i + 1) % 50 == 0:
            gc.collect()
            assert handles() == baseline_handles
            memory.append(process.memory_full_info().uss - baseline_memory)
    assert allocations["font_free"] == allocations["bitmap_free"] == 200
    assert allocations["fixed_free"] == allocations["publication_free"] == allocations["session_free"] == 100
    assert allocations["document_free"] == allocations["fixed_text_free"] == allocations["metadata_free"] == 100
    assert max(memory) < 8 * 1024 * 1024
    print(f"200 cycles: {sum(allocations.values())} matched native owners, OS handle delta 0, USS deltas {memory} bytes")
