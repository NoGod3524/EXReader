#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Cross-check every IRS file, including forms without an XFA packet."""
import argparse
from collections import Counter
import ctypes as c
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import subprocess
from xml.etree import ElementTree as ET

from pdf_writer import ROOT
from wild_fetch import load_rows

HERE = Path(__file__).resolve().parent
MANIFESTS = [HERE/"wild/manifest.json", HERE/"wild/holdout/manifest.json"]
NS = "{http://www.xfa.org/schema/xfa-data/1.0/}"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def documents():
    rows = [dict(id=r["id"], pages=r["pages"], sha256=r["sha256"], cohort=i)
            for i, manifest in enumerate(MANIFESTS, 1)
            for r in load_rows(manifest) if r["category"] == "irs"]
    require(len(rows) == len({r["sha256"] for r in rows}) == 200, "Expected 200 distinct IRS inputs")
    return rows


def digest(values):
    h = sha256()
    for pair in values:
        for text in pair:
            raw = text.encode()
            h.update(len(raw).to_bytes(4, "little"))
            h.update(raw)
    return h.hexdigest()


def leaves(node, path=""):
    seen = Counter()
    for child in node:
        tag = child.tag.rsplit("}", 1)[-1]
        index = seen[tag]
        seen[tag] += 1
        key = path + tag.replace(".", "\\.") + f"[{index}]"
        if child.get(NS+"contentType", "text/plain") != "text/plain":
            continue
        if len(child):
            yield from leaves(child, key+".")
        elif child.get(NS+"dataNode") != "dataGroup":
            yield key, child.text or ""


def reference(data):
    import pypdf
    catalog = pypdf.PdfReader(BytesIO(data)).root_object
    form = catalog["/AcroForm"] if "/AcroForm" in catalog else {}
    flags = dict(form=bool(form), permissions="/Perms" in catalog, signature_flags=int(form.get("/SigFlags", 0)),
                 calculation_order=len(form["/CO"]) if "/CO" in form else 0)
    if "/XFA" not in form:
        return "absent", flags, []
    packet = form["/XFA"]
    kind = "stream"
    if isinstance(packet, pypdf.generic.ArrayObject):
        kind = "array"
        packets = [v.get_object() for v in packet]
        names = [str(k) for k in packets[::2]]
        if "datasets" not in names:
            return "no-datasets", flags, []
        require(names.count("datasets") == 1, "Duplicate datasets packet")
        packet = packets[2*names.index("datasets")+1]
    xml = packet.get_data()
    require(len(xml) <= 8*1024*1024 and b"<!DOCTYPE" not in xml and b"\x00" not in xml, "Unexpected XML")
    element = ET.fromstring(xml)
    packets = list(element.iter(NS+"datasets"))
    require(len(packets) == 1, "Expected one datasets element")
    table = packets[0].find(NS+"data")
    return kind, flags, list(leaves(table)) if table is not None else []


class Entry(c.Structure):
    _fields_ = [("key", c.c_char_p), ("value", c.c_char_p)]


def native(library):
    dll = c.CDLL(str(library))
    ptr, size = c.POINTER(Entry), c.c_size_t
    dll.exr_pdf_xfa_read.argtypes = [c.c_char_p, size, c.c_void_p, c.POINTER(ptr), c.POINTER(size), c.c_void_p]
    dll.exr_metadata_free.argtypes = [ptr, size]
    dll.exr_metadata_free.restype = None

    def read(data, name):
        values, n = ptr(), size()
        status = dll.exr_pdf_xfa_read(data, len(data), None, c.byref(values), c.byref(n), None)
        require(not status, f"{name} XFA status {status}")
        try:
            return [(values[i].key.decode(), values[i].value.decode()) for i in range(n.value)]
        finally:
            dll.exr_metadata_free(values, n)

    return read


def summary(rows):
    return dict(files=len(rows), pages=sum(r["pages"] for r in rows), acroforms=sum(r["form"] for r in rows),
                with_permissions=sum(r["permissions"] for r in rows), packet_types=dict(Counter(r["packet"] for r in rows)),
                with_order=sum(r["calculation_order"] > 0 for r in rows), nonempty_snapshots=sum(r["fields"] > 0 for r in rows),
                fields=sum(r["fields"] for r in rows), populated=sum(r["populated"] for r in rows))


def audit(work, library):
    import pypdf
    rows = documents()
    read = native(library)
    wasm = json.loads(subprocess.check_output(
        ["node", HERE/"wild_forms.mjs", work], input=json.dumps(rows).encode()))
    for row, web in zip(rows, wasm, strict=True):
        data = (work/"corpus"/(row["sha256"]+".pdf")).read_bytes()
        name = row["id"]
        require(sha256(data).hexdigest() == row["sha256"], name)
        kind, flags, expected = reference(data)
        values = read(data, name)
        require(values == expected, f"{name} native vs independent XML mismatch ({len(values)} vs {len(expected)})")
        require(len(values) == len({k for k, _ in values}), name+" duplicate keys")
        h = digest(values)
        require(web == dict(id=name, count=len(values), sha256=h), name+" WASM mismatch")
        row.update(flags, packet=kind, fields=len(values), populated=sum(bool(v) for _, v in values),
                   native=h, wasm=web["sha256"], reference=digest(expected))
    return dict(schema=1, pypdf=pypdf.__version__, library=sha256(library.read_bytes()).hexdigest(),
                wasm=sha256((ROOT/"wasm/exreader.wasm").read_bytes()).hexdigest(),
                documents=rows, summary=summary(rows))


def check(data):
    require(data["schema"] == 1, "Unknown XFA audit schema")
    rows = data["documents"]
    for key in ("library", "wasm"):
        require(len(bytes.fromhex(data[key])) == 32, "Invalid build digest")
    for row, expected in zip(rows, documents(), strict=True):
        name = row["id"]
        require(all(row[k] == v for k, v in expected.items()), name+" changed input")
        require(row["native"] == row["wasm"] == row["reference"] and
                len(bytes.fromhex(row["reference"])) == 32, name+" digest mismatch")
        require(0 <= row["populated"] <= row["fields"] <= 4096, name+" count")
        require(row["packet"] in ("array", "stream", "absent", "no-datasets"), name+" packet kind")
        require(bool(row["fields"]) == (row["native"] != digest([])), name+" inconsistent empty digest")
        if row["packet"] in ("absent", "no-datasets"):
            require(not row["fields"], name+" missing packet")
    require(summary(rows) == data["summary"], "Summary changed")
    return data["summary"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", type=Path)
    parser.add_argument("--work", type=Path, default=ROOT/"build/wild")
    parser.add_argument("--out", type=Path, default=ROOT/"build/wild/irs-forms.json")
    parser.add_argument("--check", type=Path)
    args = parser.parse_args()
    if args.check:
        print(check(json.loads(args.check.read_bytes())))
    elif args.library:
        run = audit(args.work.resolve(), args.library.resolve())
        print(check(run))
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_bytes((json.dumps(run, indent=2)+"\n").encode())
    else:
        parser.error("Pass --library or --check")
