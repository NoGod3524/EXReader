#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Paired diagnostic PDFs for the public sample. Never part of the blind score."""
import argparse
from hashlib import sha256
import io
import json
from pathlib import Path
import re
import tempfile
import zlib

from pdf_writer import PDF, FONTS, ROOT
from wild_fetch import load_rows, write_json


def examples():
    # Keep a visible rectangle under a hidden OCR layer in both text pairs.
    mark = "0.2 g 16 16 90 50 re f "
    for variant in (False, True):
        pdf = PDF()
        widths = "" if variant else "/FirstChar 65 /LastChar 65 /Widths [722]"
        resources = ("/Font << /F << /Type /Font /Subtype /TrueType /BaseFont /TimesNewRoman "
                     f"/Encoding /WinAnsiEncoding {widths} >> >>")
        pdf.page(mark + "BT /F 12 Tf 3 Tr 30 30 Td (A) Tj ET", resources)
        yield "ocr-widths", variant, pdf.finish()

        pdf = PDF()
        end = "0 0 0 RG" + ("" if variant else " ")
        parts = [pdf.stream(mark + end), pdf.stream("BT /F 12 Tf 3 Tr 30 30 Td (A) Tj ET")]
        pdf.page("", FONTS, stream=f"[{' '.join(parts)}]")
        yield "stream-join", variant, pdf.finish()

        pdf = PDF()
        samples = bytes([0x55, 0xaa]) * 4 + (bytes(16) if variant else b"")
        image = pdf.stream(zlib.compress(samples), "/Type /XObject /Subtype /Image /Width 8 /Height 8 "
                           "/Filter /FlateDecode /BitsPerComponent 1 /ColorSpace /DeviceGray")
        pdf.page("q 120 0 0 120 10 10 cm /I Do Q", f"/XObject << /I {image} >>")
        yield "image-padding", variant, pdf.finish()


def inspect_sample(work):
    """Check whether the public pages exhibit the structures isolated by the pairs."""
    from pypdf import PdfReader
    manifest = Path(__file__).with_name("wild") / "manifest.json"
    archive = {}
    for row in load_rows(manifest):
        if row["category"] != "acl-archive" and row["id"] != "court/594us1r53_0pm1":
            continue
        data = (work / "corpus" / row["path"]).read_bytes()
        if sha256(data).hexdigest() != row["sha256"]:
            raise ValueError(f"stale file for {row['id']}")
        reader = PdfReader(io.BytesIO(data))
        if row["category"] == "court":
            obj = reader.pages[0]["/Resources"]["/XObject"]["/Im0"]
            assert obj["/ColorSpace"] == "/DeviceGray" and obj["/BitsPerComponent"] == 1
            expected = ((obj["/Width"] + 7) // 8) * obj["/Height"]
            payload = obj.get_data()
            padding = dict(id=row["id"], page=1, width=obj["/Width"], height=obj["/Height"],
                           expected=expected, actual=len(payload), zero_tail=not any(payload[expected:]))
            continue
        marks = archive[row["id"]] = {}
        for i in row["indices"]:
            page = reader.pages[i]
            fonts = page["/Resources"]["/Font"]
            images = page["/Resources"]["/XObject"]
            streams = page["/Contents"]
            chunks = [s.get_object().get_data() for s in (streams if isinstance(streams, list) else [streams])]
            marks[str(i+1)] = dict(
                ccitt=any(x.get_object().get("/Filter") == "/CCITTFaxDecode" for x in images.values()),
                invisible_text=any(re.search(rb"\b3\s+Tr\b", c) for c in chunks),
                no_widths=any(f.get_object().get("/Subtype") == "/TrueType" and
                              "/Widths" not in f.get_object() for f in fonts.values()),
                rg_bt=any(a.endswith(b"RG") and b.startswith(b"BT") for a, b in zip(chunks, chunks[1:])))
    return dict(archive=archive, padding=padding)


def measure(args):
    import run_benchmark as bench
    # Use the PDF.js bundle already expanded during measurement, outside the evidence tree.
    node = bench.node_command(args.work / "node", args.node)
    args.rounds, args.timeout = 1, 60
    records = {}
    with tempfile.TemporaryDirectory(dir=args.work / "corpus") as temp:
        folder = Path(temp)
        for key, variant, blob in examples():
            name = "variant" if variant else "control"
            path = folder / (key + "-" + name + ".pdf")
            path.write_bytes(blob)
            row = dict(id=path.stem, path=path.relative_to(args.work / "corpus").as_posix(),
                       sha256=sha256(blob).hexdigest(), pages=1, tile=None, width=640)
            result = records.setdefault(key, {}).setdefault(name, {"sha256": row["sha256"]})
            for engine in bench.ENGINES:
                item, _, _ = bench.run_worker(args, node, row, engine, folder / (path.stem + "-" + engine))
                if (not item["opened"] or item.get("white_targets") or
                        (item["rendered"] and "timings" not in item)):
                    raise ValueError(f"inconclusive {key} {name} {engine}")
                if not variant and not (item["rendered"] and item["text_ok"]):
                    raise ValueError(f"failed control {key} {engine}")
                result[engine] = {k: item[k] for k in ("rendered", "text_ok", "rgba_sha256",
                                                       "text_sha256", "errors") if k in item}
                if variant:
                    control = records[key]["control"][engine]
                    for field in ("rgba_sha256", "text_sha256"):
                        if field in item and control[field] != item[field]:
                            raise ValueError(f"changed {field} in {key} {engine}")
    results = dict(native_sha256=bench.digest(args.library), wasm_sha256=bench.digest(ROOT / "wasm/exreader.wasm"),
                   pdfjs_zip_sha256=bench.digest(bench.ZIP), probes=records)
    if not args.verify_fixes:
        results["observed"] = inspect_sample(args.work)
        return results

    for key, pair in records.items():
        for engine in bench.ENGINES:
            if pair["variant"][engine] != pair["control"][engine]:
                raise ValueError(f"unresolved {key} for {engine}")
    # Full paper, separately from the fixed first/middle page plan. No speed claim.
    manifest = Path(__file__).with_name("wild") / "manifest.json"
    row = next(r for r in load_rows(manifest) if r["id"] == "acl-archive/P88-1001")
    row["indices"] = list(range(row["pages"]))
    args.idle_percent = 100
    paper = bench.run_document(args, node, row, 0)
    paper.pop("cpu_pct")
    for engine in bench.ENGINES:
        item = paper[engine]
        if not item["text_ok"] or item.get("white_targets") or not item.pop("timings", None):
            raise ValueError(f"incomplete paper for {engine}")
        item.pop("peak_mib")
    if paper["native"] != paper["wasm"]:
        raise ValueError("full paper differs between Native and WASM")
    results["paper"] = paper
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, default=ROOT / "build/wild")
    parser.add_argument("--library", type=Path, required=True)
    parser.add_argument("--node", type=Path)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--verify-fixes", action="store_true",
                        help="require matching controls and check every page of P88-1001")
    args = parser.parse_args()
    args.work = args.work.resolve()
    args.library = args.library.resolve(strict=True)
    results = measure(args)
    write_json(args.out or args.work / "probes.json", results)
    for key, record in results["probes"].items():
        print(key, json.dumps({name: record["variant"][name]["rendered"] for name in ("native", "wasm", "pdfjs")}))


if __name__ == "__main__":
    main()
