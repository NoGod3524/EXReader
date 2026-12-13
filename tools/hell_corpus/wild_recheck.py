#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Replay the locked sample for correctness. Never replace the original timings."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
from pathlib import Path

from pdf_writer import ROOT
from report import ENGINES, outcome_digest
from wild_fetch import write_json
from wild_report import PUBLISHED, group_stats, issues, validate


def content(item):
    return {k: v for k, v in item.items() if k not in ("peak_mib", "timings", "warnings")}


def differences(before, after):
    """Never give credit for changed reference output or a lost successful page set."""
    delta = {}
    for old, new in zip(before, after, strict=True):
        if old["id"] != new["id"] or old["sha256"] != new["sha256"] or old["indices"] != new["indices"]:
            raise ValueError("input mismatch")
        for engine in ENGINES:
            a, b = old[engine], new[engine]
            if engine == "pdfjs" and content(a) != content(b):
                raise ValueError(f"reference drift: {new['id']}")
            for flag, digest in (("rendered", "rgba_sha256"), ("text_ok", "text_sha256")):
                if a[flag] and (not b[flag] or b[digest] != a[digest]):
                    raise ValueError(f"changed {engine} {digest} for {new['id']}")
            if b["targets"] < a["targets"]:
                raise ValueError(f"lost a target: {new['id']}")
        native, wasm = (content(new[e]) for e in ("native", "wasm"))
        if any(native.get(k) != wasm.get(k) for k in ("opened", "rendered", "text_ok", "rgba_sha256",
                                                       "text_sha256", "vs_pdfjs")):
            raise ValueError(f"Native and WASM differ: {new['id']}")
        if any(content(old[e]) != content(new[e]) for e in ("native", "wasm")):
            # A single copy suffices for identical Native and WASM captures.
            if native != wasm:
                raise ValueError(f"cannot compact different captures: {new['id']}")
            delta[new["id"]] = native
    return delta


def score(rows):
    stats = group_stats(rows)["native"]
    return {key: stats[key] for key in ("documents", "opened", "rendered", "captured_pages", "text_ok",
                                      "visual_pairs", "ssim", "mae", "text_nonempty", "text_nonempty_exact",
                                      "similarity", "exits", "timeouts")}


def replay(baseline, evidence, previous=None):
    """Reconstruct all three engines from the original outputs plus shared changes."""
    if evidence["baseline_sha256"] != sha256(baseline).hexdigest():
        raise ValueError("wrong baseline")
    data = json.loads(baseline)
    validate(data, PUBLISHED / "manifest.json")
    if previous is not None:
        if evidence.get("previous_sha256") != sha256(previous).hexdigest():
            raise ValueError("wrong preceding recheck")
        data["documents"] = replay(baseline, json.loads(previous))
    elif "previous_sha256" in evidence:
        raise ValueError("missing preceding recheck")
    delta = evidence["changed"]
    rows = []
    for row in data["documents"]:
        if row["id"] in delta:
            item = delta[row["id"]]
            rows.append(dict(row, native=item, wasm=item))
        else:
            rows.append(row)
    if differences(data["documents"], rows) != delta:
        raise ValueError("unmatched delta")
    if outcome_digest({"documents": rows}) != evidence["outcomes_sha256"]:
        raise ValueError("outcome digest mismatch")
    if score(rows) != evidence["after"] or score(data["documents"]) != evidence["before"]:
        raise ValueError("summary mismatch")
    return rows


def main():
    import run_benchmark as bench
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", type=Path, required=True)
    parser.add_argument("--work", type=Path, default=ROOT / "build/wild")
    parser.add_argument("--node", type=Path)
    parser.add_argument("--jobs", type=int, default=3)
    parser.add_argument("--previous", type=Path, help="also protect successes from an earlier recheck")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    if args.jobs < 1:
        parser.error("--jobs must be positive")
    args.work = args.work.resolve()
    args.library = args.library.resolve(strict=True)
    args.wild_manifest = PUBLISHED / "manifest.json"
    args.only, args.rounds, args.idle_percent, args.timeout = [], 0, 100, 90
    baseline = (PUBLISHED / "results.json").read_bytes()
    old = json.loads(baseline)
    validate(old, args.wild_manifest)
    previous = args.previous.read_bytes() if args.previous else None
    if previous is not None:
        old["documents"] = replay(baseline, json.loads(previous))
    inputs, run, node = bench.prepare(args)
    if run["pdfjs_zip_sha256"] != old["run"]["pdfjs_zip_sha256"]:
        raise ValueError("different PDF.js reference")

    def capture(i):
        row = bench.run_document(args, node, inputs[i], i)
        for engine in ENGINES:
            row[engine].pop("timings", None)
        return row

    rows = []
    with ThreadPoolExecutor(max_workers=args.jobs) as workers, (args.work/"recheck.jsonl").open(
            "w", encoding="utf-8", newline="\n") as progress:
        progress.write(json.dumps(run) + "\n")
        for row in workers.map(capture, range(len(inputs))):
            rows.append(row)
            progress.write(json.dumps(row, allow_nan=False) + "\n")
            if len(rows) % 25 == 0:
                progress.flush()
                print(f"{len(rows)}/{len(inputs)} files, {sum(r['native']['rendered'] for r in rows)} complete",
                      flush=True)
    data = dict(schema=1, run=run, documents=rows)
    validate(data, args.wild_manifest)
    evidence = dict(schema=1, baseline_sha256=sha256(baseline).hexdigest(),
                    source_sha256={name: bench.digest(ROOT / "src" / name)
                                   for name in ("dash.c", "pdf_cmap.c", "pdf_content.c", "pdf_font.c",
                                                "pdf_image.c", "pdf_internal.h", "pdf_objects.c", "pdf_paint.c")},
                    native_sha256=run["native_sha256"], wasm_sha256=run["wasm_sha256"],
                    runner_sha256=run["runner_sha256"], recheck_sha256=bench.digest(Path(__file__)),
                    before=score(old["documents"]), after=score(rows), outcomes_sha256=outcome_digest(data),
                    changed=differences(old["documents"], rows))
    if previous is not None:
        evidence["previous_sha256"] = sha256(previous).hexdigest()
    replay(baseline, evidence, previous)
    write_json(args.out or args.work / "recheck.json", evidence)
    print(evidence["after"])
    print("Remaining diagnostics", {k: len(v.get("native", [])) for k, v in issues(rows).items()})


if __name__ == "__main__":
    main()
