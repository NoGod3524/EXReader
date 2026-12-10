"""Print the page count using only ctypes and the bundled Windows DLL."""
import ctypes as c
from pathlib import Path
import sys

sample = Path(__file__).resolve().parents[1]
library = Path(sys.argv[2]) if len(sys.argv) > 2 else sample / "runtime/windows-x64/exreader.dll"
pdf = Path(sys.argv[1]) if len(sys.argv) > 1 else sample / "samples/shs.pdf"
lib = c.CDLL(str(library.resolve()))
doc, count = c.c_void_p(), c.c_size_t()
lib.exr_fixed_open.argtypes = [c.c_char_p, c.c_void_p, c.POINTER(c.c_void_p), c.c_void_p]
lib.exr_fixed_pages.argtypes = [c.c_void_p, c.POINTER(c.c_size_t)]
lib.exr_fixed_pages.restype = c.c_void_p
lib.exr_fixed_free.argtypes = [c.c_void_p]
lib.exr_fixed_free.restype = None
status = lib.exr_fixed_open(str(pdf.resolve()).encode("utf-8"), None, c.byref(doc), None)
if status:
    sys.exit(f"Could not open {pdf} (EXReader status {status})")
try:
    lib.exr_fixed_pages(doc, c.byref(count))
    print(f"{count.value} pages")
finally:
    lib.exr_fixed_free(doc)
