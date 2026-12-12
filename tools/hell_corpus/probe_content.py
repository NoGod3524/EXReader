#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Probe glyph shapes and isolate the pixels painted by synthetic annotations."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import tempfile

import numpy as np

from pdf_writer import ROOT
import report
import run_benchmark as bench


def without_annotations(pdf):
    """Blank just the page array. This preserves all object offsets and stream lengths."""
    control, count = re.subn(rb"/Annots \[(?:\d+ 0 R ?)+\]", lambda m: b" " * len(m[0]), pdf)
    if count != 1 or len(control) != len(pdf):
        raise ValueError("expected one direct /Annots array")
    return control


def dingbats(pixels):
    """The two rows have separated black symbols on white. Detect hollow rectangle outlines."""
    def spans(occupied):
        return np.flatnonzero(np.diff(np.r_[False, occupied, False])).reshape(-1, 2)

    ink = (pixels[:, :, :3] < 128).all(axis=2)
    regions = boxes = 0
    for y0, y1 in spans(ink.any(axis=1)):
        band = ink[y0:y1]
        for x0, x1 in spans(band.any(axis=0)):
            mark = band[:, x0:x1]
            mark = mark[mark.any(axis=1)]
            h, w = mark.shape
            regions += 1
            if (min(h, w) >= 8 and all(s.all() for s in (mark[0], mark[-1], mark[:, 0], mark[:, -1]))
                    and not mark[h//4:3*h//4, w//4:3*w//4].any()):
                boxes += 1
    return dict(regions=regions, boxes=boxes)


def capture(args, node, row, engine, folder):
    record, _, frames = bench.run_worker(args, node, row, engine, folder)
    if "timings" not in record or record["targets"] != 1:
        raise ValueError(f"incomplete control render for {row['id']} {engine}: {record.get('errors')}")
    frame = frames[0]
    image = np.fromfile(folder / "0.rgba", np.uint8).reshape(frame["height"], frame["width"], 4)
    return record["rgba_sha256"], image


def probe(args, node, row):
    corpus = args.work / "corpus"
    result = dict(id=row["id"])
    with tempfile.TemporaryDirectory(dir=corpus) as temp:
        root = Path(temp)
        if row["id"] != report.DINGBATS:
            control = without_annotations((corpus / row["path"]).read_bytes())
            path = root / "control.pdf"
            path.write_bytes(control)
            result["sha256"] = sha256(control).hexdigest()
            other = dict(row, sha256=result["sha256"], path=path.relative_to(corpus).as_posix())
        for engine in bench.ENGINES:
            digest, pixels = capture(args, node, row, engine, root / engine)
            if digest != row[engine]["rgba_sha256"]:
                raise ValueError(f"unable to reproduce {row['id']} {engine}")
            if row["id"] == report.DINGBATS:
                result[engine] = dingbats(pixels)
                continue
            digest, test = capture(args, node, other, engine, root / (engine + "-control"))
            if pixels.shape != test.shape:
                raise ValueError("control changed the page dimensions")
            delta = int(np.count_nonzero((pixels != test).any(axis=2)))
            result[engine] = dict(rgba_sha256=digest, pixels=test.shape[0]*test.shape[1], changed=delta)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    parser.add_argument("--work", type=Path, default=ROOT / "build/f5")
    parser.add_argument("--library", type=Path)
    parser.add_argument("--node", type=Path)
    args = parser.parse_args()
    args.work = args.work.resolve()
    args.library = (args.library or args.work / "libexreader.dll").resolve(strict=True)
    raw = args.results.read_bytes()
    data = json.loads(raw)
    report.validate(data)
    # One repeat verifies stability. No trial here contributes a performance observation.
    args.rounds, args.only, args.idle_percent, args.timeout = 1, [], 100, data["run"]["timeout_s"]
    _, runtime, node = bench.prepare(args)
    for key in ("native_sha256", "wasm_sha256", "pdfjs_zip_sha256", "manifest_sha256", "runner_sha256",
                "node_sha256", "canvas"):
        if runtime[key] != data["run"][key]:
            raise ValueError(f"changed {key}, rerun the benchmark before probing")
    rows = report.control_cases(data["documents"])
    checks = []
    for index, row in enumerate(rows, 1):
        result = probe(args, node, row)
        checks.append(result)
        field = "boxes" if row["id"] == report.DINGBATS else "changed"
        print(f"{index}/{len(rows)} {row['id']} {field}", *(f"{k}={result[k][field]}" for k in bench.ENGINES),
              flush=True)
    controls = dict(schema=1, results_sha256=sha256(raw).hexdigest(),
                    probe_sha256=bench.digest(Path(__file__)), documents=checks)
    report.check_controls(data, controls["results_sha256"], controls)
    output = args.results.with_suffix(".controls.json")
    output.write_text(json.dumps(controls, indent=2) + "\n", encoding="utf-8", newline="\n")
    print(f"Wrote {output} ({bench.digest(output)})")


if __name__ == "__main__":
    main()
