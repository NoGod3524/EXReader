# SPDX-License-Identifier: MIT
"""Compare linear EPUB text to a separate XML walk for large regression books."""
import argparse
from ctypes import CDLL, POINTER, byref, c_char_p, c_int, c_size_t, c_void_p, create_string_buffer, string_at
from hashlib import sha256
import json
from pathlib import Path
import posixpath
from urllib.parse import unquote
from xml.etree import ElementTree as ET
from zipfile import ZipFile

BASE = Path(__file__).resolve().parents[2] / "docs/validation/books"


def visible(node):
    tag = node.tag.rsplit("}", 1)[-1]
    if tag in {"head", "style", "script", "template", "object"} or "hidden" in node.attrib:
        return
    yield node.text or ""
    for child in node:
        yield from visible(child)
        yield child.tail or ""


def reference(book):
    with ZipFile(book) as z:
        package = ET.fromstring(z.read("META-INF/container.xml")).find(".//{*}rootfile").get("full-path")
        root = ET.fromstring(z.read(package))
        paths = {it.get("id"): it.get("href") for it in root.findall(".//{*}manifest/{*}item")}
        for ref in root.findall(".//{*}spine/{*}itemref"):
            if ref.get("linear") != "no":
                name = posixpath.normpath(posixpath.join(posixpath.dirname(package), unquote(paths[ref.get("idref")])))
                yield "".join(visible(ET.fromstring(z.read(name))))


def extract(lib, book, fmt):
    doc, n, error = c_void_p(), c_size_t(), create_string_buffer(260)
    status = lib.exr_document_open_memory(fmt, book, len(book), byref(doc), error)
    if status:
        raise ValueError((status, error.raw[4:].split(b"\0")[0]))
    try:
        text = lib.exr_document_text(doc, byref(n))
        return string_at(text, n.value).decode("utf8")
    finally:
        lib.exr_document_free(doc)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("library", type=Path)
    parser.add_argument("corpus", type=Path)
    args = parser.parse_args()
    lib = CDLL(str(args.library.resolve()))
    lib.exr_document_open_memory.argtypes = [c_int, c_char_p, c_size_t, POINTER(c_void_p), c_void_p]
    lib.exr_document_text.argtypes = [c_void_p, POINTER(c_size_t)]
    lib.exr_document_text.restype = c_void_p
    lib.exr_document_free.argtypes = [c_void_p]
    lib.exr_document_free.restype = None
    hashes = {r["file"]: r["sha256"] for name in ("manifest", "supplement")
              for r in json.loads((BASE / (name + ".json")).read_bytes())["documents"]}
    for name in ("world-0208.epub", "buddhist-0366.epub", "idpf-0381.epub"):
        path = args.corpus / name
        data = path.read_bytes()
        if sha256(data).hexdigest() != hashes[name]:
            raise ValueError(name)
        parts = list(reference(path))
        expected = "".join("".join(parts).split())
        actual = "".join(extract(lib, data, 12).split())
        if not expected or expected != actual:
            raise ValueError((name, len(expected), len(actual)))
        print(json.dumps(dict(file=name, spine=len(parts), nonspace=len(actual),
                              sha256=sha256(actual.encode()).hexdigest())))


if __name__ == "__main__":
    main()
