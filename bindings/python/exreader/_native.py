"""ctypes declarations for the public SDK and the wheel's bookmark reader."""

import ctypes as C
from functools import lru_cache
from pathlib import Path
import sys

DIRECTORY = Path(__file__).with_name("_native")
FONT = DIRECTORY / "NotoSans-Regular.ttf"
NONE = C.c_size_t(-1).value
Ptr = C.c_void_p
Size = C.c_size_t
Str = C.c_char_p
Int = C.c_int


class Error(C.Structure):
    _fields_ = [("code", Int), ("message", C.c_char * 256)]


class Control(C.Structure):
    _fields_ = [("cancelled", Ptr), ("progress", Ptr), ("context", Ptr)]


class OpenOptions(C.Structure):
    _fields_ = [
        ("struct_size", Size), ("fallback_font", Ptr), ("control", Control),
        ("pdf_password", Ptr), ("pdf_password_size", Size), ("pdf_security", Ptr),
    ]


class PageOptions(C.Structure):
    _fields_ = [(name, C.c_float) for name in (
        "width", "height", "margin", "font_size", "line_height", "paragraph_spacing",
    )]


class LayoutConfig(C.Structure):
    _fields_ = [
        ("page", PageOptions), ("user_css", Str), ("document_css", Int),
        ("decode_image", Ptr), ("release_image", Ptr), ("image_context", Ptr),
        ("direction", Int), ("embedded_fonts", Int), ("control", Control),
    ]


class Bitmap(C.Structure):
    _fields_ = [
        ("width", C.c_uint32), ("height", C.c_uint32), ("stride", C.c_uint32),
        ("pixels", Ptr), ("channels", C.c_uint32),
    ]


class Metadata(C.Structure):
    _fields_ = [("key", Str), ("value", Str)]


class Part(C.Structure):
    _fields_ = [("id", Str), ("path", Str), ("title", Str), ("in_reading_order", Int)]


class Target(C.Structure):
    _fields_ = [("part", Size), ("fragment", Str), ("offset", Size)]


class Toc(C.Structure):
    _fields_ = [("title", Str), ("level", Size), ("target", Target), ("source", Int), ("play_order", Size)]


class PageRange(C.Structure):
    _fields_ = [(name, Size) for name in ("start", "end", "line_start", "line_count", "box_start", "box_count")]


def _load(stem):
    if sys.platform == "win32":
        names = (f"{stem}.dll", f"lib{stem}.dll")
    elif sys.platform == "darwin":
        names = (f"lib{stem}.dylib",)
    else:
        names = (f"lib{stem}.so",)
    for name in names:
        path = DIRECTORY / name
        if path.is_file():
            return C.CDLL(str(path))
    raise ImportError(f"Missing native {stem} library. Install the EXReader wheel for this platform.")


def _bind(library, name, result, *arguments):
    function = getattr(library, name)
    function.restype = result
    function.argtypes = arguments
    return function


_sdk = _load("exreader")
if _bind(_sdk, "exr_abi_version", C.c_uint32)() != 1:
    raise ImportError("This package requires EXReader native ABI 1")


def _function(name, result, *arguments):
    return _bind(_sdk, f"exr_{name}", result, *arguments)


P = C.POINTER
PSize, PPtr, PError = P(Size), P(Ptr), P(Error)
version = _function("version", Str)
font_open = _function("font_open", Int, Str, PPtr, PError)
font_free = _function("font_free", None, Ptr)

fixed_open = _function("fixed_open", Int, Str, P(OpenOptions), PPtr, PError)
fixed_free = _function("fixed_free", None, Ptr)
fixed_title = _function("fixed_title", Str, Ptr)
fixed_pages = _function("fixed_pages", Ptr, Ptr, PSize)
fixed_load_metadata = _function("fixed_load_metadata", Int, Ptr, Ptr, P(P(Metadata)), PSize, PError)
metadata_free = _function("metadata_free", None, P(Metadata), Size)
fixed_load_text = _function("fixed_load_text", Int, Ptr, Size, Ptr, PPtr, PError)
fixed_text_free = _function("fixed_text_free", None, Ptr)
fixed_text_string = _function("fixed_text_string", Ptr, Ptr, PSize)
fixed_render = _function("fixed_render_ex", Int, Ptr, Size, C.c_double, Ptr, P(Bitmap), PError)
bitmap_free = _function("bitmap_free", None, P(Bitmap))

publication_open = _function("publication_open", Int, Str, PPtr, PError)
publication_free = _function("publication_free", None, Ptr)
publication_parts = _function("publication_parts", P(Part), Ptr, PSize)
publication_title = _function("publication_title", Str, Ptr)
publication_toc = _function("publication_toc", Int, Ptr, P(P(Toc)), PSize, PError)
publication_load = _function("publication_load", Int, Ptr, Size, PPtr, PError)
document_free = _function("document_free", None, Ptr)
document_text = _function("document_text", Ptr, Ptr, PSize)
session_create = _function("session_create", Int, Ptr, Ptr, P(LayoutConfig), Size, PPtr, PError)
session_free = _function("session_free", None, Ptr)
session_get = _function("session_get", Int, Ptr, Size, PPtr, PPtr, PError)
layout_defaults = _function("layout_config_defaults", LayoutConfig)
layout_pages = _function("layout_pages", P(PageRange), Ptr, PSize)
render_page = _function("render_page_color", Int, Ptr, Ptr, Size, P(Bitmap), PError)

OutlineSink = C.CFUNCTYPE(Int, Str, Size, Size)


@lru_cache(maxsize=1)
def outline_function():
    return _bind(_load("exreader-outline"), "exreader_read_outline", Int, Str, OutlineSink, PError)
