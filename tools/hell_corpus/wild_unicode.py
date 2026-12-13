#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Audit raw text by page, independently of the full-page visual comparison."""
import argparse
import ctypes as c
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess

from pdf_writer import ROOT
from run_native import Reader, FontInput
from wild_fetch import load_rows
from wild_report import PUBLISHED


def replacement_counts(text):
    return text.count("\ufffd"), text.count("\0")


def sample(reader, work, row):
    raw = (work / "corpus" / row["path"]).read_bytes()
    if sha256(raw).hexdigest() != row["sha256"]:
        raise ValueError(f"changed PDF {row['id']}")
    count = reader.open(raw)
    records, digest, characters = [], sha256(), 0
    try:
        if count != row["pages"]:
            raise ValueError(f"incorrect page count {row['id']}")
        for i in range(count):
            text = reader.text(i)
            data = text.encode()
            digest.update(len(data).to_bytes(4, "little"))
            digest.update(data)
            characters += len(text)
            bad, nul = replacement_counts(text)
            if bad or nul:
                records.append([i + 1, bad, nul])
    finally:
        reader.close()
    return dict(id=row["id"], pages=count, sha256=row["sha256"], text_sha256=digest.hexdigest(),
                characters=characters, problems=records)


def stats(rows):
    counts = [p for r in rows for p in r["problems"]]
    return dict(files=len(rows), pages=sum(r["pages"] for r in rows),
                files_with_replacements=sum(any(p[1] for p in r["problems"]) for r in rows),
                pages_with_replacements=sum(bool(p[1]) for p in counts),
                replacements=sum(p[1] for p in counts), nul=sum(p[2] for p in counts))


def audit(work, library, manifest, fonts=()):
    rows, original = load_rows(manifest), Path.cwd()
    try:
        os.chdir(work / "node")
        reader = Reader(library)
        try:
            if fonts:
                inputs = (FontInput * len(fonts))()
                for i, (path, index) in enumerate(fonts):
                    data = path.read_bytes()
                    inputs[i] = FontInput(data, len(data), index)
                handle = c.c_void_p()
                reader.check(reader.lib.exr_font_create(inputs, len(inputs), c.byref(handle), reader.err))
                reader.lib.exr_font_free(reader.font)
                reader.font = reader.options.font = handle
            measured = [sample(reader, work, row) for row in rows]
        finally:
            reader.destroy()
    finally:
        os.chdir(original)
    return dict(native_sha256=sha256(library.read_bytes()).hexdigest(),
                manifest_sha256=sha256(manifest.read_bytes()).hexdigest(),
                supplied_faces=[dict(sha256=sha256(p.read_bytes()).hexdigest(), index=i) for p, i in fonts],
                documents=measured, summary=stats(measured))


def validate(data, manifest):
    if data["manifest_sha256"] != sha256(manifest.read_bytes()).hexdigest():
        raise ValueError("manifest mismatch")
    for row, source in zip(data["documents"], load_rows(manifest), strict=True):
        if any(row[k] != source[k] for k in ("id", "pages", "sha256")):
            raise ValueError("different document")
        if len(bytes.fromhex(row["text_sha256"])) != 32:
            raise ValueError("invalid text digest")
        last = 0
        for page, bad, nul in row["problems"]:
            if not last < page <= row["pages"] or min(bad, nul) < 0 or not bad + nul:
                raise ValueError("invalid character counts")
            last = page
    if stats(data["documents"]) != data["summary"]:
        raise ValueError("incorrect text summary")


def check_pair(first, second):
    """Check the two manifests, paired builds and the ordered WASM digests."""
    for dataset, source in ((first, PUBLISHED), (second, PUBLISHED / "holdout")):
        validate(dataset, source / "manifest.json")
        hashes = "".join(r["text_sha256"] for r in dataset["documents"])
        if sha256(hashes.encode()).hexdigest() != dataset.get("wasm_text_sha256"):
            raise ValueError("raw text parity digest changed")
    for key in ("native_sha256", "wasm_sha256", "supplied_faces"):
        if first[key] != second[key]:
            raise ValueError("cohorts measured with different readers or fonts")
    rows = first["documents"] + second["documents"]
    if len({r["sha256"] for r in rows}) != 1000:
        raise ValueError("duplicate input")
    return rows


def report(folder):
    def load(batch, run):
        return json.loads((folder / f"{batch}-{run}.json").read_bytes())

    stages = {}
    for name in ("original", "repaired", "fonts", "variants"):
        batches = load("first", name), load("second", name)
        if bool(batches[0]["supplied_faces"]) != (name in ("fonts", "variants")):
            raise ValueError("incorrect face selection")
        stages[name] = check_pair(*batches)
    if load("first", "fonts")["supplied_faces"] != load("first", "variants")["supplied_faces"]:
        raise ValueError("different reference fonts")
    original, repaired, supplied, variants = stages.values()
    for before, after, faces, final in zip(original, repaired, supplied, variants, strict=True):
        for a, b in ((before, after), (after, faces), (faces, final)):
            problems = {page: (bad, nul) for page, bad, nul in a["problems"]}
            for page, bad, nul in b["problems"]:
                old_bad, old_nul = problems.get(page, (0, 0))
                if bad > old_bad or nul > old_nul:
                    raise ValueError(f"new unresolved text on {b['id']} page {page}")
    lines = ["# Unicode extraction on the 1,000 public PDFs", "",
             "Native and WASM read all 13,550 pages. Each document records a SHA-256 of raw UTF-8, "
             "prefixing each page with its four-byte little-endian length. The two readers had to "
             "produce the same digest for every document before each file was written.", "",
             "| Run | Files with U+FFFD | Affected pages | U+FFFD | U+0000 |",
             "|:---|---:|---:|---:|---:|"]
    for stage, title in (("original", "Before"), ("repaired", "After"), ("fonts", "With reference fonts"),
                         ("variants", "With reference fonts and glyph variants")):
        for label, subset in (("first", stages[stage][:500]), ("second", stages[stage][500:]),
                              ("both", stages[stage])):
            info = stats(subset)
            name = f"[{title}, {label}]({label}-{stage}.json)" if label != "both" else f"**{title}, both**"
            lines.append(f"| {name} | {info['files_with_replacements']:,} | {info['pages_with_replacements']:,} "
                         f"| {info['replacements']:,} | {info['nul']:,} |")
    lines.extend(["", "The first two runs use the same Liberation Sans fallback. The third run also supplies "
                  "SimHei, Calibri Light, Cambria Math (face 1 of its collection) and Calibri. The JSON files "
                  "record hashes and face indices. Reference font files are supplied locally and are not distributed.",
                  "", "The reader uses explicit glyph names when a simple font has a gap in ToUnicode. "
                  "It recognizes selected TeX operator and Dingbats names and checks for Type 3 writers "
                  "that encoded glyph indices in place of Unicode. A matching host font can supply a missing "
                  "character when its name, design units and outline agree exactly and the mapping is unique. "
                  "Ambiguous mappings remain unresolved. Lower counts alone cannot establish the intended "
                  "reading order or the correctness of every valid Unicode character.",
                  "", "The final run uses exactly the same five supplied faces. It follows one validated "
                  "[OpenType script-style lookup](https://learn.microsoft.com/en-us/typography/opentype/spec/features_pt#tag-ssty) "
                  "from a math alternate back to its encoded base. If multiple characters share a shape, it also "
                  "compares complete simple TrueType [glyph records](https://learn.microsoft.com/en-us/typography/opentype/spec/glyf) "
                  "through the [location table](https://learn.microsoft.com/en-us/typography/opentype/spec/loca). "
                  "The subset must preserve the hint instructions and identify just one Unicode value. "
                  "Short and long offsets, changed instructions and indistinguishable candidates are exercised "
                  "in the [synthetic tests](../../../../tests/test_pdf_content_reads.py).",
                  "", "Of the 285 additional recoveries, 150 came from the script lookup and 135 from record "
                  "comparison. Only previously unresolved positions changed in the paired check over 13 affected "
                  "pages in ten documents. The ordinary fallback produced the same raw digests as before. "
                  "The 84 unresolved entries in ACL 2023 paper 36 use the "
                  "[ArabTeX xnsh14 font](https://ftp.up.pt/pub/CTAN/language/arabic/arabtex/doc/pdf/arabdoc.pdf#page=18), "
                  "which assembles Arabic letters from fragments.", "",
                  "## Remaining characters", "",
                  "A separate diagnostic build counted the 244 UTF-8 regions below in "
                  "[collect_text](../../../../src/pdf_document.c) after reference-font lookup. "
                  "It grouped U+FFFD and NUL by font kind and base name without the six-letter subset tag. "
                  "The 242 U+FFFD regions lack an explicit Unicode mapping. Both NULs come from an explicit "
                  "ToUnicode entry for CID 166 in the source PDF.", "",
                  "| Font or program | U+FFFD | U+0000 |",
                  "|:---|---:|---:|",
                  "| ArabTeX xnsh14 | 84 | 0 |",
                  "| Mangal | 52 | 0 |",
                  "| Unnamed Type 3 fonts (a49, a82, a69, a175) | 35 | 0 |",
                  "| FontAwesome5Free-Solid | 33 | 0 |",
                  "| LINE10 | 21 | 0 |",
                  "| Cambria Math | 12 | 0 |",
                  "| SimSun and its Chinese name with GBK-EUC-H | 4 | 0 |",
                  "| Calibri | 1 | 0 |",
                  "| Roboto Regular | 0 | 2 |",
                  "| **Total** | **242** | **2** |", "",
                  "The remaining rows use one-based page numbers. Each entry in `problems` lists the page, "
                  "replacement count and NUL count.", "",
                  "| Remaining document with reference fonts | U+FFFD | U+0000 |",
                  "|:---|---:|---:|"])
    for row in sorted(variants, key=lambda r: r["id"]):
        if row["problems"]:
            counts = stats([row])
            lines.append(f"| {row['id']} | {counts['replacements']} | {counts['nul']} |")
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, default=ROOT / "build/wild")
    parser.add_argument("--library", type=Path)
    parser.add_argument("--report", type=Path, help="Check the eight audits and write their README")
    parser.add_argument("--manifest", type=Path, default=PUBLISHED / "manifest.json")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--face", nargs=2, action="append", metavar=("FONT", "INDEX"))
    parser.add_argument("--check-wasm", action="store_true")
    args = parser.parse_args()
    if args.report:
        (args.report / "README.md").write_bytes(report(args.report).encode())
        return
    if not args.out or not args.library:
        parser.error("Measuring requires --library and --out")
    work, manifest = args.work.resolve(), args.manifest.resolve()
    fonts = [(Path(p).resolve(strict=True), int(i)) for p, i in args.face or ()]
    data = audit(work, args.library.resolve(), manifest, fonts)
    validate(data, manifest)
    if args.check_wasm:
        native = [r["text_sha256"] for r in data["documents"]]
        script = Path(__file__).with_suffix(".mjs")
        face_args = json.dumps([[str(path), index] for path, index in fonts])
        hashes = json.loads(subprocess.check_output(["node", script, manifest, work, face_args]))
        different = [r["id"] for r, a, b in zip(data["documents"], native, hashes, strict=True) if a != b]
        if different:
            raise ValueError(f"Native and WASM raw UTF-8 differ in {different}")
        data["wasm_sha256"] = sha256((ROOT / "wasm/exreader.wasm").read_bytes()).hexdigest()
        data["wasm_text_sha256"] = sha256("".join(hashes).encode()).hexdigest()
    args.out.parent.mkdir(parents=True, exist_ok=True)
    header = {k: v for k, v in data.items() if k != "documents"}
    lines = [json.dumps(row, separators=(",", ":")) for row in data["documents"]]
    body = json.dumps(header, indent=2)[:-2] + ',\n  "documents": [\n    ' + ",\n    ".join(lines) + "\n  ]\n}\n"
    args.out.write_bytes(body.encode())
    print(data["summary"])


if __name__ == "__main__":
    main()
