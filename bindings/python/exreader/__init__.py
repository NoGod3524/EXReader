"""Read and render PDF and EPUB files using the native EXReader SDK."""

from bisect import bisect_right
from contextlib import ExitStack
import ctypes as C
from dataclasses import dataclass, field
from itertools import count
import math
import operator
from pathlib import Path
import struct
from threading import RLock
from weakref import finalize
import zlib

from . import _native as _n

__all__ = ["open", "Document", "Page", "Chapter", "Pixmap", "SearchHit", "TocEntry", "EXReaderError"]
__version__ = _n.version().decode("ascii")

_PDF_KEYS = {
    "http://purl.org/dc/terms/title": "title",
    "http://purl.org/dc/terms/creator": "author",
    "http://purl.org/dc/terms/description": "subject",
    "http://ns.adobe.com/pdf/1.3/Keywords": "keywords",
    "http://ns.adobe.com/xap/1.0/CreatorTool": "creator",
    "http://ns.adobe.com/pdf/1.3/Producer": "producer",
    "http://ns.adobe.com/xap/1.0/CreateDate": "creation_date",
    "http://ns.adobe.com/xap/1.0/ModifyDate": "modification_date",
}


class EXReaderError(RuntimeError):
    """A native operation failed. ``status`` is the SDK's exr_status code."""

    def __init__(self, status, message):
        super().__init__(message)
        self.status = status


def _check(status, error):
    if status:
        raise EXReaderError(status, error.message.decode("utf-8", errors="replace") or f"EXReader status {status}")


def _call(function, *arguments):
    error = _n.Error()
    _check(function(*arguments, C.byref(error)), error)


def _handle(function, *arguments):
    result = _n.Ptr()
    _call(function, *arguments, C.byref(result))
    return result


def _path(path):
    encoded = str(path).encode("utf-8")
    if b"\0" in encoded:
        raise ValueError("A path cannot contain NUL")
    return encoded


def _decode(value):
    return (value or b"").decode("utf-8")


def _chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(data, zlib.crc32(kind)))


@dataclass(frozen=True)
class Pixmap:
    """Packed, independently owned RGBA pixels in top-to-bottom row order."""

    width: int
    height: int
    rgba: bytes

    @property
    def stride(self):
        return self.width * 4

    def png(self):
        """Encode the pixels as a PNG without a third-party package."""
        row = self.stride
        pixels = memoryview(self.rgba)
        raw = bytearray((row + 1) * self.height)
        for y in range(self.height):
            start = y * (row + 1) + 1
            raw[start:start + row] = pixels[y * row:(y + 1) * row]
        header = struct.pack(">2I5B", self.width, self.height, 8, 6, 0, 0, 0)
        return (b"\x89PNG\r\n\x1a\n" + _chunk(b"IHDR", header)
                + _chunk(b"IDAT", zlib.compress(raw, 1)) + _chunk(b"IEND", b""))

    def save(self, path):
        """Write the PNG to a path."""
        Path(path).write_bytes(self.png())


@dataclass(frozen=True)
class SearchHit:
    """A zero-based page and a half-open UTF-8 byte range in that page's text."""

    page: int
    start: int
    end: int


@dataclass(frozen=True)
class TocEntry:
    """One bookmark or TOC entry, with one-based nesting depth."""

    title: str
    level: int
    page: int | None = None
    chapter: int | None = None
    fragment: str | None = None
    offset: int | None = None


@dataclass(frozen=True)
class Page:
    number: int
    _document: "Document" = field(repr=False, compare=False)

    def text(self):
        return self._document._read_page(self.number).decode("utf-8")

    def render(self, *, dpi=None):
        """Render to RGBA. PDF uses 72 dpi by default. EPUB uses the open viewport."""
        return self._document._render(self.number, dpi)


@dataclass(frozen=True)
class Chapter:
    index: int
    title: str
    path: str
    _document: "Document" = field(repr=False, compare=False)

    def text(self):
        return self._document._chapter_text(self.index)


class Document:
    """An open document. Use a context manager or call ``close()``."""

    def __init__(self, path, *, font=None, viewport=None):
        path = Path(path)
        self._path = _path(path.absolute())
        self._format = path.suffix.lower().removeprefix(".")
        self._lock = RLock()
        self._parts = ()
        self._page_ends = []
        if self._format not in ("pdf", "epub"):
            raise ValueError("Expected a .pdf or .epub path")
        if viewport is not None and self._format == "pdf":
            raise ValueError("A viewport applies only to EPUB pages")

        with ExitStack() as cleanup:
            self._font = _handle(_n.font_open, _path(_n.FONT if font is None else Path(font)))
            cleanup.callback(_n.font_free, self._font)
            if self._format == "pdf":
                options = _n.OpenOptions(struct_size=C.sizeof(_n.OpenOptions), fallback_font=self._font)
                self._fixed = _handle(_n.fixed_open, self._path, C.byref(options))
                cleanup.callback(_n.fixed_free, self._fixed)
                pages = _n.Size()
                _n.fixed_pages(self._fixed, C.byref(pages))
                self._fixed_count = pages.value
            else:
                self._publication = _handle(_n.publication_open, self._path)
                cleanup.callback(_n.publication_free, self._publication)
                size = _n.Size()
                parts = _n.publication_parts(self._publication, C.byref(size))
                self._parts = tuple((i, _decode(parts[i].title), _decode(parts[i].path))
                                    for i in range(size.value) if parts[i].in_reading_order)
                config = _n.layout_defaults()
                if viewport is not None:
                    width, height = map(operator.index, viewport)
                    if not (96 < width <= 16384 and 96 < height <= 16384):
                        raise ValueError("Viewport dimensions must exceed the 48-pixel margins and be at most 16384")
                    config.page.width, config.page.height = width, height
                self._session = _handle(_n.session_create, self._publication, self._font, C.byref(config), 1)
                cleanup.callback(_n.session_free, self._session)
            self._cleanup = finalize(self, cleanup.pop_all().close)

    @property
    def format(self):
        return self._format

    @property
    def closed(self):
        return not self._cleanup.alive

    def _require_open(self):
        if self.closed:
            raise ValueError("Document is closed")

    def close(self):
        """Release all native resources. Repeated calls are safe."""
        with self._lock:
            self._cleanup()

    def __enter__(self):
        with self._lock:
            self._require_open()
            return self

    def __exit__(self, exc_type, exc_value, traceback):
        self.close()

    def _part_layout(self, chapter):
        document, layout = _n.Ptr(), _n.Ptr()
        _call(_n.session_get, self._session, self._parts[chapter][0], C.byref(document), C.byref(layout))
        return document, layout

    def _paginate(self, through=None):
        ends = self._page_ends
        total = ends[-1] if ends else 0
        while len(ends) < len(self._parts) and (through is None or total <= through):
            _, layout = self._part_layout(len(ends))
            size = _n.Size()
            _n.layout_pages(layout, C.byref(size))
            total += size.value
            ends.append(total)
        return total

    @property
    def page_count(self):
        with self._lock:
            self._require_open()
            return self._fixed_count if self._format == "pdf" else self._paginate()

    def __len__(self):
        return self.page_count

    def _has_page(self, index):
        return index >= 0 and index < (self._fixed_count if self._format == "pdf" else self._paginate(index))

    def _require_page(self, index):
        self._require_open()
        if not self._has_page(index):
            raise IndexError(f"Page index {index} out of range")

    def __getitem__(self, index):
        index = operator.index(index)
        with self._lock:
            if index < 0:
                index += self.page_count
            self._require_page(index)
            return Page(index, self)

    def _reflow_page(self, index):
        chapter = bisect_right(self._page_ends, index)
        local = index - (self._page_ends[chapter - 1] if chapter else 0)
        document, layout = self._part_layout(chapter)
        return document, layout, local

    def _page_bytes(self, index):
        size = _n.Size()
        if self._format == "pdf":
            text = _handle(_n.fixed_load_text, self._fixed, index, None)
            try:
                data = _n.fixed_text_string(text, C.byref(size))
                return C.string_at(data, size.value) if size.value else b""
            finally:
                _n.fixed_text_free(text)
        document, layout, local = self._reflow_page(index)
        page = _n.layout_pages(layout, None)[local]
        data = _n.document_text(document, C.byref(size))
        if data and page.start < page.end <= size.value:
            return C.string_at(data + page.start, page.end - page.start)
        return b""

    def _read_page(self, index):
        with self._lock:
            self._require_page(index)
            return self._page_bytes(index)

    def _render(self, index, dpi):
        with self._lock:
            self._require_page(index)
            if dpi is not None and (self._format != "pdf" or not math.isfinite(dpi) or dpi <= 0):
                raise ValueError("A positive finite dpi applies only to PDF pages")
            bitmap = _n.Bitmap()
            try:
                if self._format == "pdf":
                    scale = 1 if dpi is None else dpi / 72
                    _call(_n.fixed_render, self._fixed, index, scale, None, C.byref(bitmap))
                else:
                    _, layout, local = self._reflow_page(index)
                    _call(_n.render_page, layout, self._font, local, C.byref(bitmap))
                row = bitmap.width * 4
                if bitmap.stride == row:
                    pixels = C.string_at(bitmap.pixels, row * bitmap.height)
                else:
                    pixels = b"".join(C.string_at(bitmap.pixels + y * bitmap.stride, row) for y in range(bitmap.height))
                return Pixmap(bitmap.width, bitmap.height, pixels)
            finally:
                _n.bitmap_free(C.byref(bitmap))

    def search(self, query, *, limit=1000):
        """Return non-overlapping, case-sensitive matches in page order."""
        needle = query.encode("utf-8")
        if not 0 < len(needle) <= 1024 * 1024:
            raise ValueError("Search query must be 1 to 1 MiB of UTF-8")
        limit = operator.index(limit)
        if limit < 0:
            raise ValueError("Expected a nonnegative search limit")
        hits = []
        with self._lock:
            self._require_open()
            if not limit:
                return hits
            for page in count():
                if not self._has_page(page):
                    break
                text, end = self._page_bytes(page), 0
                while (start := text.find(needle, end)) != -1:
                    end = start + len(needle)
                    hits.append(SearchHit(page, start, end))
                    if len(hits) == limit:
                        return hits
        return hits

    @property
    def chapters(self):
        with self._lock:
            self._require_open()
            return tuple(Chapter(i, title, path, self) for i, (_, title, path) in enumerate(self._parts))

    def _chapter_text(self, index):
        with self._lock:
            self._require_open()
            document = _handle(_n.publication_load, self._publication, self._parts[index][0])
            try:
                size = _n.Size()
                text = _n.document_text(document, C.byref(size))
                return _decode(C.string_at(text, size.value)) if size.value else ""
            finally:
                _n.document_free(document)

    @property
    def metadata(self):
        with self._lock:
            self._require_open()
            if self._format == "epub":
                return {"title": _decode(_n.publication_title(self._publication))}
            entries, count = _n.P(_n.Metadata)(), _n.Size()
            try:
                _call(_n.fixed_load_metadata, self._fixed, None, C.byref(entries), C.byref(count))
                values = {}
                for i in range(count.value):
                    key = _decode(entries[i].key)
                    values.setdefault(_PDF_KEYS.get(key, key), _decode(entries[i].value))
                values.setdefault("title", _decode(_n.fixed_title(self._fixed)))
                return values
            finally:
                _n.metadata_free(entries, count)

    @property
    def toc(self):
        with self._lock:
            self._require_open()
            if self._format == "epub":
                entries, count = _n.P(_n.Toc)(), _n.Size()
                _call(_n.publication_toc, self._publication, C.byref(entries), C.byref(count))
                indexes = {part: i for i, (part, _, _) in enumerate(self._parts)}
                return tuple(TocEntry(_decode(entries[i].title), entries[i].level,
                                      chapter=indexes.get(entries[i].target.part),
                                      fragment=_decode(entries[i].target.fragment) or None,
                                      offset=None if entries[i].target.offset == _n.NONE else entries[i].target.offset)
                             for i in range(count.value))

            bookmarks, errors = [], []

            @_n.OutlineSink
            def collect(title, level, page):
                try:
                    bookmarks.append(TocEntry(_decode(title), level, page=None if page == _n.NONE else page))
                except BaseException as error:
                    errors.append(error)
                    return 0
                return 1

            error = _n.Error()
            status = _n.outline_function()(self._path, collect, C.byref(error))
            if errors:
                raise errors[0]
            _check(status, error)
            return tuple(bookmarks)


def open(path, *, font=None, viewport=None):
    """Open a PDF or EPUB from a path. EPUB viewport defaults to 720 × 1040 pixels."""
    return Document(path, font=font, viewport=viewport)
