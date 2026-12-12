#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build the offline differential corpus. All paths in the manifest are relative to it."""
import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import re

import documents
import graphics
import images
import interactive
from pdf_writer import CATEGORIES, Case, ROOT
import typography

DEFAULT = ROOT / "build/f5/corpus"
SHOWCASE = {"atlas": 16, "shs": 36, "stream": 1, "interactive/field-notes": 2}


def color_names():
    # Positive inventory at 3866600fb. In particular, shading-freeform uses
    # ShadingType 99, and native-image-budget is an intentional limit test.
    names = """
        ccitt-g3 ccitt-g4 ccitt-g4-norows cmyk-fill
        group-k-default group-k-false group-k-null group-k-true
        groupcmyk-blend groupcmyk groupgray grouprgb
        image-intent-default image-intent-perceptual image-intent-saturation intent-intents
        matte-cmyk matte-gray matte-rgb
        mixed-rgb-appearance-direct mixed-rgb-appearance mixed-rgb-form mixed-rgb-gray-parent
        mixed-rgb-inherit mixed-rgb-nested mixed-rgb-nonisolated mixed-rgb-page
        native-image-16 native-image-appearance native-image-decode native-image-jpeg
        native-image-key native-image-mask native-image-matte native-image-page
        shading-axial-noextend shading-axial shading-function-inks shading-mesh4 shading-mesh6
        shading-mesh7-bulge shading-mesh7-cmyk shading-mesh7 shading-radial
    """.split()
    for kind in ("axial", "image", "mesh4", "mesh5", "mesh6", "mesh7", "radial"):
        for i in range(3):
            names.extend(f"native-{kind}-{i}-{m}" for m in ("multiply", "normal", "screen"))
    for series, count in (("domain", 9), ("extent", 40), ("function", 58), ("geometry", 19)):
        names.extend(f"shading-{series}-{i}" for i in range(count))
    return sorted(names)


def samples():
    for name, pages in SHOWCASE.items():
        path = f"showcase/samples/{name}.pdf"
        yield Case(Path(name).name, (ROOT / path).read_bytes(), pages, ("showcase",), source=path)
    oracle = ROOT / "tests/fixtures/pdf-color/shading-function-manifest.json"
    rejected = {r["file"]: r for r in json.loads(oracle.read_bytes())["rejected"]}
    for name in color_names():
        path = f"tests/fixtures/pdf-color/{name}.pdf"
        data = (ROOT / path).read_bytes()
        tags = ("pdf-color", name.split("-")[0])
        if expected := rejected.get(name + ".pdf"):
            if sha256(data).hexdigest() != expected["sha256"]:
                raise ValueError(f"stale rejection oracle for {name}")
            tags += ("oracle-rejection", {5: "EXR_FORMAT", 6: "EXR_LIMIT"}[expected["status"]])
        elif name == "mixed-rgb-nonisolated":
            # tests/test_pdf_groupcs.c::rejected_groups expects EXR_FORMAT.
            tags += ("oracle-rejection", "EXR_FORMAT")
        yield Case(name, data, 1, tags, width=320, source=path)


BUILDERS = (typography.layouts, images.cases, graphics.colors, graphics.vectors, typography.fonts,
            interactive.forms, interactive.annotations, documents.recovery, documents.stress, samples)


def generate(folder):
    """Return the manifest and materialize only its entries. Never sweep an output folder."""
    rows, seen, ids = [], set(), set()
    for category, build in zip(CATEGORIES, BUILDERS, strict=True):
        (folder / category).mkdir(parents=True, exist_ok=True)
        for case in build():
            key = category + "/" + case.name
            digest = sha256(case.data).hexdigest()
            if key in ids or digest in seen or not re.fullmatch("[a-z0-9-]+", case.name):
                raise ValueError(f"invalid or duplicate case {key}")
            seen.add(digest)
            ids.add(key)
            path = key + ".pdf"
            (folder / path).write_bytes(case.data)
            rows.append(dict(id=key, path=path, category=category, tags=list(case.tags),
                             source=case.source, sha256=digest, bytes=len(case.data), pages=case.pages,
                             width=case.width, tile=case.tile))
    counts = Counter(row["category"] for row in rows)
    manifest = dict(schema=1, categories=dict(counts), documents=rows)
    (folder / "manifest.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n",
                                         encoding="utf-8", newline="\n")
    return manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=DEFAULT)
    args = parser.parse_args()
    manifest = generate(args.out)
    rows = manifest["documents"]
    print(f"{len(rows)} distinct PDFs, {sum(r['pages'] for r in rows)} pages")
    print(json.dumps(manifest["categories"]))
    print("manifest SHA-256", sha256((args.out / "manifest.json").read_bytes()).hexdigest())


if __name__ == "__main__":
    main()
