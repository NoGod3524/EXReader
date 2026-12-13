#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check read-only layer, signature and XFA snapshots against both public manifests."""
import argparse
import ctypes as c
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import subprocess

from wild_forms import HERE, ROOT, MANIFESTS, check as check_forms, load_rows, require


def plan():
    return [{k: r[k] for k in ("id", "pages", "sha256")} for path in MANIFESTS for r in load_rows(path)]


def forms():
    data = json.loads((HERE/"wild/forms/irs-forms.json").read_bytes())
    check_forms(data)
    return {r["id"]: r["fields"] for r in data["documents"]}


def digest(rows):
    return sha256(json.dumps(rows, separators=(",", ":")).encode()).hexdigest()


class Decision(c.Structure):
    _fields_ = [("state", c.c_int), ("digest", c.c_uint), ("bits", c.c_uint),
                ("fingerprint", c.c_ubyte*32), ("cert", c.c_int), ("pss", c.c_int)]


class Error(c.Structure):
    _fields_ = [("code", c.c_int), ("message", c.c_char*256)]


class Layer(c.Structure):
    _fields_ = [("number", c.c_uint32), ("parent", c.c_size_t), ("name", c.c_char_p),
                ("intent", c.c_char_p), ("visible", c.c_int), ("locked", c.c_int)]


def layer_digest(pairs):
    ordered = sorted(pairs, key=lambda pair: pair[0])
    return sha256(json.dumps(ordered, ensure_ascii=False, separators=(",", ":")).encode()).hexdigest()


def native(library):
    dll = c.CDLL(str(library.resolve()))
    functions = []
    ptr, size, error = c.c_void_p, c.c_size_t, c.POINTER(Error)
    dll.exr_fixed_open_memory.argtypes = [c.c_int, c.c_char_p, size, ptr, c.POINTER(ptr), error]
    dll.exr_fixed_free.argtypes = [ptr]
    dll.exr_fixed_free.restype = None
    for name in ("ocg", "signatures", "xfa"):
        read = getattr(dll, "exr_pdf_document_"+("ocgs" if name == "ocg" else name))
        read.argtypes = [ptr, ptr, c.POINTER(ptr), c.POINTER(size), error]
        release = dll.exr_metadata_free if name == "xfa" else getattr(dll, "exr_pdf_"+name+"_free")
        release.argtypes = [ptr, size]
        release.restype = None
        functions.append((name, read, release))
    verify = dll.exr_pdf_document_verify_signature
    verify.argtypes = [ptr, size, ptr, c.POINTER(Decision), error]

    def inspect(key, doc):
        row = [key]
        for name, read, release in functions:
            output, n, err = ptr(), size(), Error()
            status = read(doc, None, c.byref(output), c.byref(n), c.byref(err))
            require(not status, f"{key} {name}: {err.message!r}")
            try:
                row.append(n.value)
                if name == "ocg":
                    layers = c.cast(output, c.POINTER(Layer))
                    layer_hash = layer_digest([(layers[i].number, (layers[i].name or b"").decode("utf-8"))
                                               for i in range(n.value)])
                if name == "signatures":
                    for i in range(n.value):
                        result = Decision()
                        require(not verify(doc, i, None, c.byref(result), c.byref(err)) and
                                result.state == 0 and not result.cert, key+" expected unsigned field")
            finally:
                release(output, n)
        return [*row, layer_hash]

    def snapshot(key, data):
        doc, err = ptr(), Error()
        require(not dll.exr_fixed_open_memory(8, data, len(data), None, c.byref(doc), c.byref(err)),
                f"{key} open: {err.message!r}")
        try:
            return inspect(key, doc)
        finally:
            dll.exr_fixed_free(doc)

    return snapshot


def reference(reader, name, xfa):
    catalog = reader.root_object
    layers = catalog["/OCProperties"]["/OCGs"] if "/OCProperties" in catalog else []
    pairs = [(getattr(g, "idnum", 0), str(g.get_object().get("/Name", ""))) for g in layers]
    form = catalog["/AcroForm"] if "/AcroForm" in catalog else {}
    require(("/XFA" in form) == (name in xfa), name+" unexpected XFA selection")
    fields = (reader.get_fields() or {}) if form else {}
    signatures = [f for f in fields.values() if f.get("/FT") == "/Sig"]
    require(not any(f.get("/V") for f in signatures), name+" signed value requires independent validation")
    return [name, len(layers), len(signatures), xfa.get(name, 0), layer_digest(pairs)]


def measure(library, work):
    import pypdf
    inputs, xfa = plan(), forms()
    web = json.loads(subprocess.check_output(["node", HERE/"wild_forms.mjs", work, "--catalog"],
                                              input=json.dumps(inputs).encode()))
    read = native(library)
    desktop, refs, encrypted = [], [], []
    for source, result in zip(inputs, web, strict=True):
        key, expected = source["id"], source["sha256"]
        data = (work/"corpus"/(expected+".pdf")).read_bytes()
        require(sha256(data).hexdigest() == expected, key+" changed input")
        with pypdf.PdfReader(BytesIO(data)) as reader:
            if reader.is_encrypted:
                encrypted.append(key)
            refs.append(reference(reader, key, xfa))
        desktop.append(read(key, data))
        require(desktop[-1] == refs[-1] == result, key+" snapshot mismatch")
    return dict(schema=2, pypdf=pypdf.__version__,
                manifests=[sha256(p.read_bytes()).hexdigest() for p in MANIFESTS],
                native_sha256=sha256(library.read_bytes()).hexdigest(),
                wasm_sha256=sha256((ROOT/"wasm/exreader.wasm").read_bytes()).hexdigest(),
                encrypted=encrypted, layer_labels={r[0]: r[4] for r in refs if r[1]},
                layers={r[0]: r[1] for r in refs if r[1]},
                unsigned={r[0]: r[2] for r in refs if r[2]},
                native=digest(desktop), wasm=digest(web), reference=digest(refs))


def check(data):
    xfa, inputs = forms(), plan()
    names = {r["id"] for r in inputs}
    locked = set(data["encrypted"])
    for key in ("native_sha256", "wasm_sha256"):
        require(len(bytes.fromhex(data[key])) == 32, "Invalid build digest")
    require(data["schema"] in (1, 2) and len(names) == len(inputs) == 1000 and
            data["manifests"] == [sha256(p.read_bytes()).hexdigest() for p in MANIFESTS], "Wrong study")
    require(locked <= names and len(locked) == len(data["encrypted"]) and not locked.intersection(xfa),
            "Wrong encrypted selection")
    skipped = locked if data["schema"] == 1 else set()
    for kind in ("layers", "unsigned"):
        require(data[kind].keys() <= names-skipped and all(type(n) is int and n > 0 for n in data[kind].values()),
                "Unexpected "+kind+" counts")
    rows = [[key, None, None, None] if key in skipped else
            [key, data["layers"].get(key, 0), data["unsigned"].get(key, 0), xfa.get(key, 0)]
            for key in (r["id"] for r in inputs)]
    if data["schema"] == 2:
        previous = json.loads((HERE/"wild/forms/catalog.json").read_bytes())
        require(data["encrypted"] == previous["encrypted"], "Encryption flags changed")
        require(data["layer_labels"].keys() == data["layers"].keys(), "Missing layer identity")
        for row in rows:
            row.append(data["layer_labels"].get(row[0], layer_digest([])))
    require(digest(rows) == data["reference"] == data["wasm"] == data["native"], "Snapshot digest mismatch")
    return dict(inspected=len(names)-len(skipped), encrypted=len(locked), layer_files=len(data["layers"]),
                layers=sum(data["layers"].values()), signature_files=len(data["unsigned"]),
                unsigned=sum(data["unsigned"].values()), leaves=sum(xfa.values()))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", type=Path)
    parser.add_argument("--work", type=Path, default=ROOT/"build/wild")
    parser.add_argument("--out", type=Path, default=ROOT/"build/wild/catalog.json")
    parser.add_argument("--check", type=Path)
    args = parser.parse_args()
    if args.check:
        print(check(json.loads(args.check.read_bytes())))
    elif args.library:
        evidence = measure(args.library, args.work)
        print(check(evidence))
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_bytes((json.dumps(evidence, indent=2)+"\n").encode())
    else:
        parser.error("Pass --library or --check")
