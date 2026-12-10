# EXReader for Python

Install the wheel for your OS and architecture with `python -m pip install /path/to/exreader-…whl`.
The wheel bundles the native reader and font. It has no runtime dependencies.

```python
import exreader
with exreader.open("book.pdf") as doc:
    doc[0].render(dpi=150).save("page.png")
```

`doc.page_count`, `doc.metadata`, `doc.toc`, `doc[0].text()` and
`doc.search("keyword")` work on PDF and EPUB. Search returns non-overlapping,
case-sensitive matches with page-local UTF-8 byte offsets, up to `limit=1000`
by default. Page and chapter numbers are zero-based. `Pixmap.rgba` is packed
RGBA and `Pixmap.png()` returns PNG bytes.

For EPUB, set `viewport=(720, 1040)` at open time to control pagination. Use
`doc.chapters[i].text()` for the complete chapter text. EPUB metadata exposes
the title and its TOC entries address chapters. PDF renders at 72 dpi unless
you specify `dpi`. An optional `font` path overrides the bundled Noto Sans
fallback for either format. Use a font with the required glyph coverage for
CJK books without embedded fonts.

To build a wheel from the repository, install the `build` and `setuptools>=77`
Python packages and run `python bindings/python/build_wheel.py`. Source builds
use a native C compiler and CMake 3.24 or later. The result goes to `dist/`.
