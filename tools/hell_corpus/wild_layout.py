#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare native and Web XFA layout with XML, AcroForm widgets and PDF.js."""
import argparse
from collections import Counter
import ctypes as c
from hashlib import sha256
from io import BytesIO
import json
import math
from pathlib import Path
import re
import subprocess
from xml.etree import ElementTree as ET

from wild_forms import HERE, ROOT, NS, documents, leaves, native as read_datasets, require


class Field(c.Structure):
    _fields_ = ([(key, c.c_char_p) for key in ("name", "path", "value", "caption", "on", "off")]
                + [("page", c.c_size_t), ("limit", c.c_size_t), ("bounds", c.c_double*4),
                   ("kind", c.c_int), ("calculation", c.c_int), ("flags", c.c_uint), ("som", c.c_char_p)])


def native(library):
    lib = c.CDLL(str(library))
    pointer = c.POINTER(Field)
    inspect = lib.exr_pdf_xfa_layout_read
    inspect.argtypes = [c.c_char_p, c.c_size_t, c.c_void_p, c.POINTER(pointer), c.POINTER(c.c_size_t), c.c_void_p]
    release = lib.exr_pdf_xfa_layout_free
    release.argtypes = [pointer, c.c_size_t]
    release.restype = None

    def read(data, name):
        fields, count = pointer(), c.c_size_t()
        require(inspect(data, len(data), None, c.byref(fields), c.byref(count), None) == 0, name+" layout failed")
        try:
            return [[s.decode() if s is not None else None for s in (f.name, f.som, f.path, f.value, f.caption, f.on, f.off)]
                    + [f.page, f.limit, f.kind, f.calculation, f.flags, [math.floor(x*1000+.5) for x in f.bounds]]
                    for f in fields[:count.value]]
        finally:
            release(fields, count)

    return read


def reference(data):
    import pypdf
    doc = pypdf.PdfReader(BytesIO(data))
    packet = doc.root_object["/AcroForm"]["/XFA"]
    packets = {str(k): v.get_object() for k, v in zip(packet[::2], packet[1::2], strict=True)}
    template = ET.fromstring(packets["template"].get_data())
    fields = Counter(f.get("name", "") for f in template.iter() if f.tag.endswith("}field"))
    selectors = {}
    for field in template.findall(".//{*}field"):
        script = field.find("./{*}calculate/{*}script")
        if script is not None:
            names = set(re.findall(r"""namedItem\(\s*["'](\w+)["']\s*\)""", script.text or ""))
            if names:
                selectors[field.get("name")] = names
    table = ET.fromstring(packets["datasets"].get_data()).find(NS+"data") if "datasets" in packets else None
    values = dict(leaves(table)) if table is not None else {}
    widgets = {}
    for page, obj in enumerate(doc.pages):
        require(not obj.rotation and obj.user_unit == 1, "This reference expects unrotated 1:1 pages")
        left, top = float(obj.cropbox.left), float(obj.cropbox.top)
        for raw in obj.get("/Annots", []):
            entry = raw.get_object()
            if entry.get("/Subtype") != "/Widget":
                continue
            x0, y0, x1, y1 = map(float, entry["/Rect"])
            parts = []
            for _ in range(64):
                if "/T" in entry:
                    parts.insert(0, str(entry["/T"]))
                if "/Parent" not in entry:
                    break
                entry = entry["/Parent"]
            key = ".".join(parts)
            require(key and key not in widgets, "Expected unique widget paths")
            widgets[key] = [page, [x0-left, top-y1, x1-x0, y1-y0]]
    dynamic = bool(doc.root_object.get("/NeedsRendering", False))
    return fields, values, widgets, dynamic, selectors


def inspect(row, fields, data):
    name = row["id"]
    names, values, widgets, dynamic, selectors = reference(data)
    require(not (names-Counter(x[0] for x in fields)), name+" missing template declarations")
    require(len(widgets) == sum(bool(f[11] & 32) for f in fields), name+" widget count")
    require(dynamic == (not widgets), name+" unexpected page mode")
    used, bound = set(), set()
    for local, som, path, value, _, _, _, page, _, _, calculation, flags, box in fields:
        require(som and (dynamic or page < row["pages"]), name+" page index")
        if calculation == 3:
            # Check the independent XML, not just the engine's reason code.
            keys = selectors.get(local, set())
            require(path and len(keys) == 2 and not any(
                path.rpartition(".")[0]+"."+key+"[0]" in values for key in keys), name+" absent input")
        if flags & 32:
            require(som in widgets and som not in used, name+" ambiguous widget")
            expected_page, expected = widgets[som]
            require(expected_page == page and max(abs(a-1000*b) for a, b in zip(box, expected)) <= 1, name+" geometry")
            used.add(som)
        if path is not None:
            require(path in values, name+" unknown data path")
            if calculation != 1:
                require(values[path] == value, name+" wrong bound value")
            bound.add(path)
    require(used == set(widgets), name+" missing widget")
    encoded = json.dumps(fields, ensure_ascii=False, separators=(",", ":")).encode()
    row.update(dynamic=dynamic, declared=sum(names.values()), instances=len(fields), widgets=len(widgets),
               bound=sum(x[2] is not None for x in fields), unique_paths=len(bound), leaves=len(values),
               missing_sources=sum(x[10] == 3 for x in fields),
               calculations=[sum(x[10] == k for x in fields) for k in range(5)],
               last_field_page=1+max(x[7] for x in fields), native=sha256(encoded).hexdigest())
    if dynamic:
        # PDF.js does not expose signature boxes or the master-page
        # counters as editable HTML controls. Retain blank trailing pages.
        counts = [0]*row["last_field_page"]
        for x in fields:
            if "#pageSet" not in x[1] and x[9] != 6 and not x[11] & 4:
                counts[x[7]] += 1
        row["body_controls"] = counts


def audit(work, library, web_sdk=None, runtime=None, reference_library=None):
    import pypdf
    rows, read = documents(), native(library)
    web_sdk = (web_sdk or ROOT / "wasm").resolve()
    runtime_arg = [runtime.resolve()] if runtime else []
    wasm = web_sdk / "pkg/exreader_bg.wasm"
    if not wasm.is_file():
        wasm = web_sdk / "exreader.wasm"
    if reference_library:
        other = native(reference_library)
        datasets, comparison = read_datasets(library), read_datasets(reference_library)
    for row in rows:
        data = (work/"corpus"/(row["sha256"]+".pdf")).read_bytes()
        require(sha256(data).hexdigest() == row["sha256"], row["id"])
        name = row["id"]
        fields = read(data, name)
        if reference_library:
            require(fields == other(data, name), name+" native field snapshot mismatch")
            require(datasets(data, name) == comparison(data, name), name+" native XFA data mismatch")
        inspect(row, fields, data)
    run = json.loads(subprocess.check_output(["node", HERE/"wild_layout.mjs", work, web_sdk, *runtime_arg],
                                             input=json.dumps(rows).encode(), timeout=300))
    for row, result in zip(rows, run["output"], strict=True):
        require(row["id"] == result["id"], "Web order")
        row["web"] = result["sha256"]
        if row["dynamic"]:
            row["pdfjs_controls"] = result["controls"]
    report = dict(schema=1, chrome=run["chrome"], pdfjs=run["pdfjs"], pypdf=pypdf.__version__,
                  native_sha256=sha256(library.read_bytes()).hexdigest(),
                  wasm_sha256=sha256(wasm.read_bytes()).hexdigest(), documents=rows)
    if reference_library:
        report["reference_sha256"] = sha256(reference_library.read_bytes()).hexdigest()
    return report


def check(report):
    require(report["schema"] == 1 and report["pdfjs"] == "6.5.438", "Unexpected layout study")
    for key in ("native_sha256", "wasm_sha256"):
        require(len(bytes.fromhex(report[key])) == 32, "Invalid build hash")
    if "reference_sha256" in report:
        require(len(bytes.fromhex(report["reference_sha256"])) == 32, "Invalid reference digest")
    total = Counter()
    for row, original in zip(report["documents"], documents(), strict=True):
        name = original["id"]
        require(all(row[k] == v for k, v in original.items()), name+" identity mismatch")
        require(len(bytes.fromhex(row["native"])) == 32 and row["native"] == row["web"], name+" Web parity")
        require(0 < row["declared"] <= row["instances"] <= 4096, name+" template count")
        require(0 <= row["unique_paths"] <= row["leaves"] and
                row["unique_paths"] <= row["bound"] <= row["instances"], name+" bindings")
        require(len(row["calculations"]) == 5 and min(row["calculations"]) >= 0 and
                sum(row["calculations"]) == row["instances"], name+" calculation distribution")
        require(row["missing_sources"] == row["calculations"][3], name+" missing sources")
        require(row["dynamic"] == (not row["widgets"]) and 0 <= row["widgets"] <= row["instances"],
                name+" widget mode")
        if row["dynamic"]:
            require(row["last_field_page"] == len(row["body_controls"]) > 0, name+" dynamic page count")
            require(row["body_controls"] == row["pdfjs_controls"] and
                    all(isinstance(n, int) and n >= 0 for n in row["body_controls"]), name+" dynamic controls")
            total["dynamic_pages"] += row["last_field_page"]
            total["controls"] += sum(row["body_controls"])
        else:
            require(0 < row["last_field_page"] <= row["pages"], name+" static page count")
        total.update({k: row[k] for k in ("declared", "instances", "widgets", "bound", "unique_paths", "leaves", "dynamic")})
        total.update(dict(zip(("plain", "computed", "unsupported", "unresolved", "invalid"), row["calculations"])))
        total["files"] += 1
    return dict(total)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", type=Path)
    parser.add_argument("--work", type=Path, default=ROOT/"build/wild")
    parser.add_argument("--library", type=Path)
    parser.add_argument("--reference", type=Path, help="also compare native XFA data and field snapshots")
    parser.add_argument("--web-sdk", type=Path, help="directory containing pdf.mjs and the built WebAssembly SDK")
    parser.add_argument("--runtime", type=Path, help="Node folder containing build/pdfjs and playwright-core")
    parser.add_argument("--out", type=Path, default=ROOT/"build/wild/layout.json")
    args = parser.parse_args()
    if args.check:
        print(check(json.loads(args.check.read_bytes())))
    elif args.library:
        evidence = audit(args.work.resolve(), args.library.resolve(), args.web_sdk, args.runtime,
                         args.reference.resolve() if args.reference else None)
        print(check(evidence))
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_bytes((json.dumps(evidence, indent=2)+"\n").encode())
    else:
        parser.error("Pass --check or --library")
