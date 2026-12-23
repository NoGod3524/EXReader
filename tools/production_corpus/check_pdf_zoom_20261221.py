#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Audit the C++ zoom and center-hit probes, or prepare their inputs offline."""
from argparse import ArgumentParser
from collections import Counter, defaultdict
from hashlib import sha256
import json
from math import isfinite
from pathlib import Path
from statistics import median

from check_whole_2000_20261220 import (
    BASE, GOLDEN_FIELDS, MANIFEST_SHA, REG_FILES, digest, is_number, load_jsonl, require, stat, utc_timestamp,
)

DIRECTORY = BASE / "zoom-20261221"
FINAL_GIT = "9eff37de8ec5bf886987be07d39c461a57b20163"
FINAL_DLL = "369e53c639fdee5145b8fb36be564d971f7a7a026fd66846936296dd20e2de3b"
PREVIOUS_REGRESSION = "dd72176b965825149c98b881711803e97823e5723b7ab96877e3acf15fd18a9e"
FAX_SHA = "25a24e2e40aa20644b4870641e36f8402f5aba09354e39475823fc34780341b6"
PINNED = {
    "zoom.tsv": "b63f377060a2091087a04994fc407cf80fc80c0a150c42f804d9d59bf34f8fc2",
    "hits.tsv": "ff5011c4b37cdf1e56fd9f8c6d989ef29ae1a44c3fd04609854be9422cf3ad46",
    "digits.tsv": "e18f5a74590d62c55fbf62b16b41185f5fd523bdeb86b247ee810a5eef26ba16",
    "native-pair.jsonl": "b48482086f806caa56eee5c20492ea0cdc686d55d64ccaebd93c738b72d08f9d",
    "recheck-1.jsonl": "85c0eb3bff93eaadb9b09196ac50624d27ce87b7e188a03356075826a01b6b8b",
    "recheck-2.jsonl": "8ae8ba3f3c075c7930609b47a998221ab70f4a99a40c82f9d92666cc2db026e0",
    "first-96.jsonl": "1f4b9b9df6b918f95301add1c51264dbe90decf58fbd2490f7d037f97dddf25c",
    "regression.jsonl": "fda9b9ea971c751c160e6bbf2f134f69e2a8014c84aaf08533ff6d913898cfff",
}


def select(docs):
    zoom = [d for d in docs if d["category"] in ("office", "cjk", "large") or d["id"] == "acl24-0223"]
    hits = [d for d in docs if d["category"] == "cjk"]
    require(len(zoom) == 551 and len(hits) == 200 and sum(d["pages"] for d in hits) == 6800,
            "unexpected sample")
    return zoom, hits


def numeric_sample(docs):
    rows = [d for d in docs if d["category"] in ("office", "cjk")]
    require(len(rows) == 400, "unexpected numeric sample")
    return rows


def prepare(docs, corpus, out):
    """Only this optional step needs PyMuPDF and the external PDF corpus."""
    import pymupdf
    zoom, hits = select(docs)
    for d in zoom:
        path = corpus / d["file"]
        require(path.name == d["id"] + ".pdf" and digest(path) == d["sha256"], d["id"])
    with pymupdf.open(corpus / "rieti-0117.pdf") as pdf:
        images = pdf[55].get_images()
        require(len(images) == 1 and images[0][0] == 199 and images[0][2:5] == (9904, 14060, 1),
                "unexpected rotated fax")
        packed = pdf.xref_stream(images[0][0])
        require(len(packed) == 17406280 and sha256(packed).hexdigest() == FAX_SHA, "fax stream mismatch")

    def listing(rows):
        return "".join(f"{r['id']} {r['pages']}\n" for r in rows).encode("ascii")

    out.mkdir(parents=True, exist_ok=True)
    for name, data in (("zoom-input.txt", listing(zoom)), ("hits-input.txt", listing(hits)),
                       ("digits-input.txt", listing(numeric_sample(docs))),
                       ("reference-fax.raw", packed)):
        path = out / name
        if path.exists():
            require(path.read_bytes() == data, f"refusing to replace {path}")
        else:
            with path.open("xb") as f:
                f.write(data)
    print("Verified 551 PDFs. Prepared all three input lists and the packed reference locally.")


def zoom_checks(path, docs):
    lines = path.read_text("ascii").splitlines()
    require(len(lines) == len(docs), "zoom record count")
    total = Counter()
    for line, d in zip(lines, docs):
        key, n = d["id"], d["pages"]
        selection = {1, n // 2 + 1, n}
        if key == "rieti-0020":
            selection.update(range(26, 38))
        if key == "acl24-0223":
            selection.add(3)
        changes = {"rieti-0020": 2158, "acl24-0223": 14}.get(key, 0)
        limits = ["1:961", "1:1280"] if d["source"] == "rieti" else []
        total["vector_limits"] += len(limits)
        if key == "rieti-0117":
            limits.append("56:1280:scan")
            total["image_limits"] += 1
        require(line.split("\t") == [key, str(n), str(len(selection)), str(changes), ",".join(limits) or "-"],
                f"{key}: unexpected zoom record")
        total["pages"] += len(selection)
        total["renders"] += len(selection) * 4
        total["changes"] += changes
    return dict(total)


def hit_checks(path, docs):
    lines = path.read_text("ascii").splitlines()
    require(len(lines) == len(docs), "hit record count")
    groups = defaultdict(Counter)
    langs = {"ssaZh": "zh", "ssaKo": "ko", "rieti": "ja"}
    for line, d in zip(lines, docs):
        key, pages, tests, old, new, coincident, same = line.split("\t")
        require(key == d["id"] and pages == str(d["pages"]), f"{key}: unexpected hit record")
        t, a, b, c, s = map(int, (tests, old, new, coincident, same))
        require(0 <= c <= b <= a <= t and 0 <= s <= b, f"{key}: invalid overlap counts")
        for lang in ("all", "office" if d["category"] == "office" else langs[d["source"]]):
            groups[lang].update(documents=1, pages=int(pages), centers=t, old_overlaps=a,
                                new_overlaps=b, identical_boxes=c, identical_labels=s,
                                documents_with_overlaps=int(b != 0))
    return {key: dict(entry) for key, entry in groups.items()}


def regression_checks(path, docs, *, commit=FINAL_GIT, binary=FINAL_DLL):
    previous = BASE / "whole-20261220/regression-final.jsonl"
    require(digest(previous) == PREVIOUS_REGRESSION, "previous regression changed")
    old = {r["id"]: r for r in load_jsonl(previous)[1]}
    header, rows, footer, _ = load_jsonl(path)
    require(header["all_pages"] is True and header["independent"] is False and
            header["scope"] == "blind-2" and header["git"] == commit and
            header["engine_source"] == binary and
            header["files"] == {**REG_FILES, "libexreader.dll": binary} and
            (header["width"], header["lanes"], header["timeout_s"]) == (640, 3, 30),
            "unexpected native regression inputs")
    require(utc_timestamp(header["start"], "start") < utc_timestamp(footer["end"], "end"),
            "regression timeline")
    expected = {d["id"]: d for d in docs}
    require(len(rows) == len(expected) == len(old) == 2000, "regression size")
    for r in rows:
        key = r["id"]
        require(key in expected, f"unknown or repeated ID {key}")
        d = expected.pop(key)
        require(r["split"] == d["split"] and r["pages"] == d["pages"] == r["draws"] == r["texts"]
                and not r["failed"], f"incomplete {key}")
        for field in GOLDEN_FIELDS:
            require(r[field] == old[key][field], f"{key}: changed {field}")
    return {"documents": len(rows), "pages": sum(r["pages"] for r in rows),
            "unchanged_fields": len(GOLDEN_FIELDS)}


PAIR_BASE = "3a265157b77ed7dfc27abe665b6eca0f11b977081f5310a9285f3ccd1da6fcad"
PAIR_RUNNER = "f90bf8b852bcab266076f7bdb2edfb75afb49b50d388c82aa9fd4015d2d04ef9"
FONT = "LiberationSans-Regular.ttf"


def pair_order(index, rep):
    # ABBA BAAB balances position even within each block of four.
    reverse = (index + (rep in (1, 2, 4, 7))) % 2
    return ("current", "prior") if reverse else ("prior", "current")


def pair_header(start, binaries=(PAIR_BASE, FINAL_DLL)):
    return dict(schema="native-400-v1", start=start, manifest=MANIFEST_SHA,
                prior=binaries[0], current=binaries[1], font=REG_FILES[FONT], runner=PAIR_RUNNER,
                cpu=2, width=640, warmups=1, rounds=8)


def run_pair(docs, work, prior, current, output, *, binaries=(PAIR_BASE, FINAL_DLL)):
    """Diagnostic comparison between native revisions on the same machine."""
    import os
    import sys
    from contextlib import chdir
    from datetime import datetime, timezone

    here = Path(__file__).resolve().parents[1] / "hell_corpus"
    require(digest(here / "repeat_whole.py") == PAIR_RUNNER, "different timing code")
    sys.path.insert(0, str(here))
    from repeat_whole import pin_reader_process, trial
    from run_native import Reader

    work, prior, current, output = (p.resolve() for p in (work, prior, current, output))
    require((digest(prior), digest(current)) == binaries, "wrong DLL")
    require(digest(work / "node/build/pdfjs/standard_fonts" / FONT) == REG_FILES[FONT], "wrong font")
    pin_reader_process(2)
    with chdir(work / "node"), output.open("x", encoding="ascii", newline="\n") as stream:
        def record(row):
            print(json.dumps(row, separators=(",", ":")), file=stream, flush=True)
            os.fsync(stream.fileno())

        readers = {"prior": Reader(prior), "current": Reader(current)}
        for reader in readers.values():
            reader.track_bitmap = True
        record(pair_header(datetime.now(timezone.utc).isoformat(), binaries))
        for i, doc in enumerate(docs):
            data = (work / "corpus" / doc["file"]).read_bytes()
            require(sha256(data).hexdigest() == doc["sha256"], doc["id"])
            samples, hashes, checks = [], set(), set()
            for rep in range(-1, 8):
                row = {}
                for name in pair_order(i, rep):
                    details, check = {}, sha256() if rep < 0 else None
                    elapsed, pixels = trial(readers[name], data, doc["pages"], details, check)
                    hashes.add(pixels)
                    if check is not None:
                        checks.add(check.hexdigest())
                    row[name] = [elapsed, details["bitmap"], details["first"]]
                if rep >= 0:
                    samples.append(row)
            require(len(hashes) == len(checks) == 1, f"{doc['id']}: different pixels")
            pixels, rgba = hashes.pop(), checks.pop()
            record(dict(id=doc["id"], pages=doc["pages"], pixels=pixels, rgba=rgba, samples=samples))
        record({"end": datetime.now(timezone.utc).isoformat()})


def pair_rows(path, docs, *, binaries=(PAIR_BASE, FINAL_DLL)):
    values = [json.loads(line) for line in path.read_bytes().splitlines()]
    require(len(values) == len(docs) + 2, "native pair record count")
    header, *rows, end = values
    start = utc_timestamp(header["start"], "start")
    stop = utc_timestamp(end["end"], "end")
    require(header == pair_header(header["start"], binaries) and set(end) == {"end"} and start < stop, "pair header")
    clocks = BASE / "whole-20261220" / "default.jsonl"
    require(digest(clocks) == "846bfdda89fca2116eb2293e25c04e68bf5e908076390a8ee2253312b87c0562",
            "previous reader record identity")
    _, original, _, _ = load_jsonl(clocks)
    ref = {r["id"]: r for r in original}
    for i, (r, d) in enumerate(zip(rows, docs)):
        key = d["id"]
        require(r["id"] == key and r["pages"] == d["pages"] and len(r["samples"]) == 8 and
                r["pixels"] == ref[key]["hashes"]["native"] and r["rgba"] == ref[key]["regression_rgba"],
                f"{key}: incomplete sample or changed pixels")
        for rep, sample in enumerate(r["samples"]):
            require(tuple(sample) == pair_order(i, rep), f"{key}: pair order")
            for v in sample.values():
                require(len(v) == 3 and all(is_number(t) and isfinite(t) and 0 < t <= v[0] for t in v),
                        f"{key}: invalid timing")
    return start, rows, stop


def check_pair(path, docs, *, binaries=(PAIR_BASE, FINAL_DLL)):
    _, rows, _ = pair_rows(path, docs, binaries=binaries)
    result = {}
    for category in ("office", "cjk"):
        selected = [r for r, d in zip(rows, docs) if d["category"] == category]
        require(len(selected) == 200, "wrong category count")
        for j, metric in enumerate(("rgba", "bitmap", "first")):
            a, b = ([median(s[k][j] for s in r["samples"]) for r in selected]
                    for k in ("prior", "current"))
            result[category+"_"+metric] = {
                "prior": stat(a), "current": stat(b), "wins": sum(x > y for x, y in zip(a, b)),
                "median_paired_ratio": median(y/x for x, y in zip(a, b)),
            }
    return result


def repeat_hotspots(primary, docs, output, binaries, *, repeat=None):
    """Repeat material slowdowns without replacing any primary measurements."""
    _, base_rows, end = pair_rows(primary, docs, binaries=binaries)

    def ratio(samples, metric):
        a, b = (median(v[k][metric] for v in samples) for k in ("prior", "current"))
        return b/a

    selected = [doc for doc, row in zip(docs, base_rows)
                if any(ratio(row["samples"], metric) > 1.05 for metric in (1, 2))]
    require(selected, "empty follow-up panel")
    panel = selected[::-1] + selected + selected + selected[::-1]
    if repeat is not None:
        run_pair(panel, *repeat, output, binaries=binaries)
    start, rows, _ = pair_rows(output, panel, binaries=binaries)
    require(start >= end, "overlapping native measurements")
    checks = {d["id"]: [] for d in selected}
    for row in rows:
        checks[row["id"]].append(row["samples"])
    report = dict(documents=len(selected), pages=sum(d["pages"] for d in selected))
    for j, label in ((1, "bitmap"), (2, "first")):
        ids = [r["id"] for r in base_rows if ratio(r["samples"], j) > 1.05]
        changes = {}
        for key in ids:
            blocks = checks[key]
            all_samples = [s for block in blocks for s in block]
            require(len(blocks) == 4 and len(all_samples) == 32, f"{key}: repeat count")
            changes[key] = dict(ratio=ratio(all_samples, j),
                                slower_blocks=sum(ratio(b, j) > 1.05 for b in blocks))
        report[label] = dict(initial=len(ids), details=changes,
                             repeated=[k for k in ids if changes[k]["ratio"] > 1.05])
    return report


def recheck_losses(primary, docs, output, repeat=None):
    """Keep the full panel immutable and report repeatability on its non-wins."""
    require(digest(primary) == PINNED["native-pair.jsonl"], "wrong selection panel")
    _, original, end = pair_rows(primary, docs)

    def slower_or_tied(row, metric):
        before, after = (median(v[k][metric] for v in row["samples"]) for k in ("prior", "current"))
        return after >= before

    selected = [d for d, row in zip(docs, original) if any(slower_or_tied(row, j) for j in range(3))]
    require(len(selected) == 56 and sum(d["pages"] for d in selected) == 1611, "different recheck panel")
    blocks = []
    for i, group in enumerate((selected[::-1], selected), 1):
        path = output / f"recheck-{i}.jsonl"
        if repeat is not None:
            run_pair(group, *repeat, path)
        start, rows, stop = pair_rows(path, group)
        require(start >= end, "overlapping native runs")
        end = stop
        blocks.append({r["id"]: r for r in rows})
    results = {}
    for category in ("office", "cjk"):
        for j, metric in enumerate(("rgba", "bitmap", "first")):
            ids = [r["id"] for d, r in zip(docs, original)
                   if d["category"] == category and slower_or_tied(r, j)]
            times = {key: sum(slower_or_tied(b[key], j) for b in blocks) for key in ids}
            results[category + "_" + metric] = {
                "initial": len(ids), "one_repeat": list(times.values()).count(1),
                "both_repeats": [key for key, n in times.items() if n == 2],
            }
    # The three IDs are fixed from the published rechecks. A local repeat
    # must keep the same panel even if the earlier counts change on that host.
    keys = {"rieti-0031", "rieti-0107", "ssaZh-0005"}
    if repeat is None:
        require(set(results["cjk_first"]["both_repeats"]) == keys, "first-page selection")
    panel = [d for d in selected if d["id"] in keys] * 12
    path = output / "first-96.jsonl"
    if repeat is not None:
        run_pair(panel, *repeat, path)
    start, more, _ = pair_rows(path, panel)
    require(start >= end, "overlapping first-page follow-up")
    follow_up = {}
    for key in sorted(keys):
        blocks = [r["samples"] for r in more if r["id"] == key]
        require(len(blocks) == 12, f"{key}: incomplete first-page follow-up")
        old, new = ([v[k][2] for block in blocks for v in block] for k in ("prior", "current"))
        follow_up[key] = {
            "prior": stat(old), "current": stat(new),
            "faster_blocks": sum(median(v["current"][2] for v in b) <
                                 median(v["prior"][2] for v in b) for b in blocks),
        }
    results["first_96"] = follow_up
    return results


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--prepare", nargs=2, type=Path, metavar=("CORPUS", "OUT"))
    parser.add_argument("--native-pair", nargs=4, type=Path, metavar=("WORK", "PRIOR", "CURRENT", "OUTPUT"))
    parser.add_argument("--recheck", nargs=4, type=Path, metavar=("WORK", "PRIOR", "CURRENT", "OUT_DIR"))
    parser.add_argument("--folder", type=Path, default=DIRECTORY)
    args = parser.parse_args()
    manifest = BASE / "manifest.json"
    require(digest(manifest) == MANIFEST_SHA, "manifest mismatch")
    docs = json.loads(manifest.read_bytes())["documents"]
    if args.recheck:
        report = recheck_losses(args.folder / "native-pair.jsonl", numeric_sample(docs),
                                args.recheck[-1], args.recheck[:3])
        print(json.dumps(report, indent=2))
        return
    if args.native_pair:
        selected = numeric_sample(docs)
        run_pair(selected, *args.native_pair)
        print(json.dumps(check_pair(args.native_pair[-1], selected), indent=2))
        return
    if args.prepare:
        prepare(docs, *args.prepare)
        return
    folder = args.folder
    zoom, hits = select(docs)
    result = {"zoom": zoom_checks(folder / "zoom.tsv", zoom),
              "hits": hit_checks(folder / "hits.tsv", hits),
              "digits": hit_checks(folder / "digits.tsv", numeric_sample(docs)),
              "paired": check_pair(folder / "native-pair.jsonl", numeric_sample(docs)),
              "recheck": recheck_losses(folder / "native-pair.jsonl", numeric_sample(docs), folder),
              "regression": regression_checks(folder / "regression.jsonl", docs)}
    for name, pin in PINNED.items():
        require(digest(folder / name) == pin, f"{name}: digest mismatch")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
