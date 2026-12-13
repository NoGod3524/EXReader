#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Audit and replay a blind sample. Requires no PDFs, readers or network."""
import argparse
from collections import defaultdict
from hashlib import sha256
import json
from pathlib import Path
import re
from statistics import median

from pdf_writer import ROOT
from report import (ENGINES, LABELS, common_timings, fmt, fraction, outcome_digest,
                    pair, pct, speed, summarize, table, validate_measurements)
from wild_fetch import SEED, SOURCES, allowed, load_rows, rank, write_json

PUBLISHED = Path(__file__).resolve().parent / "wild"
NAMES = {"All": "All", "acl-archive": "ACL 1988–95", "acl-modern": "ACL 2023",
         "boj": "Bank of Japan", "court": "US Supreme Court", "irs": "IRS forms"}


def audit_selection(manifest):
    """Reconstruct each ranked prefix, including all pre-measurement exclusions."""
    plan = json.loads(manifest.read_bytes())
    rows = load_rows(manifest)
    raw = manifest.with_name("candidates.json").read_bytes()
    if sha256(raw).hexdigest() != plan["candidates_sha256"]:
        raise ValueError("candidate inventory hash mismatch")
    catalog = json.loads(raw)
    rejected = {url for url, _ in plan["skipped"]}
    if len(rejected) != len(plan["skipped"]) or set(catalog) != set(SOURCES):
        raise ValueError("invalid sampling ledger")
    for group, urls in catalog.items():
        if urls != sorted(set(urls), key=rank) or not all(allowed(group, u) for u in urls):
            raise ValueError(f"invalid candidate order for {group}")
        picked = {row["url"] for row in rows if row["category"] == group}
        prefix = set()
        for url in urls:
            if url in rejected:
                rejected.remove(url)
            else:
                prefix.add(url)
            if len(prefix) == plan["per_group"]:
                break
        if picked != prefix:
            raise ValueError(f"sample differs from ranked prefix for {group}")
    if rejected:
        raise ValueError("unexpected exclusions")
    return rows


def validate(data, manifest):
    run, rows = data["run"], data["documents"]
    if (data["schema"] != 1 or run.get("sampling") != SEED or not rows or
            run["manifest_sha256"] != sha256(manifest.read_bytes()).hexdigest()):
        raise ValueError("wrong manifest or sample protocol")
    inputs = audit_selection(manifest)
    only = set(run["selection"])
    if only:
        if only - {r[k] for r in inputs for k in ("id", "category")}:
            raise ValueError("unknown selection")
        inputs = [r for r in inputs if {r["id"], r["category"]} & only]
    if len(rows) != len(inputs):
        raise ValueError("incomplete results")
    for i, (r, expected) in enumerate(zip(rows, inputs)):
        if any(r.get(k) != v for k, v in expected.items()):
            raise ValueError(f"changed sample or target at {i}")
        order = ENGINES[i % 3:] + ENGINES[:i % 3]
        if r["order"] != list(order[::-1] if (i // 3) % 2 else order):
            raise ValueError(f"incorrect rotation for {r['id']}")
        for engine in ENGINES:
            item = r[engine]
            sizes = item.get("sizes", [])
            if len(sizes) != item["targets"] or any(w <= 0 or h <= 0 for w, h in sizes):
                raise ValueError(f"incorrect target count for {r['id']}")
            if engine == "pdfjs":
                continue
            m = item["vs_pdfjs"]
            if "ssim" in m and (sizes != r["pdfjs"]["sizes"] or
                                m["pixels"] != sum(w*h for w, h in sizes)):
                raise ValueError(f"unpaired dimensions for {r['id']}")
            if "geometry_mismatch" in m and sizes == r["pdfjs"]["sizes"]:
                raise ValueError(f"spurious geometry mismatch for {r['id']}")
    validate_measurements(rows, run, sampled=True)


def issues(rows):
    """Count a document once per distinct error. Preserve per-page details in results."""
    errors = defaultdict(lambda: defaultdict(list))
    for row in rows:
        for engine in ENGINES:
            for error in row[engine].get("errors", []):
                label = re.sub(r"^(?:render p\d+|text p\d+|open) / (?:Error: )?", "", error)
                ids = errors[label][engine]
                if not ids or ids[-1] != row["id"]:
                    ids.append(row["id"])
    return dict(sorted(errors.items(), key=lambda kv: (-sum(map(len, kv[1].values())), kv[0])))


def group_stats(rows):
    info = summarize(rows)
    info["sampled_pages"] = sum(len(r["indices"]) for r in rows)
    info["unknown_page_counts"] = sum(r["pages"] is None for r in rows)
    for engine in ENGINES:
        items = [r[engine] for r in rows]
        info[engine].update(
            captured_pages=sum(item["targets"] for item in items),
            warnings=sum(bool(item.get("warnings")) for item in items),
            exits=sum(any(s.startswith("process exit ") for s in item.get("errors", [])) for item in items),
            timeouts=sum(any(s.startswith("timeout after ") for s in item.get("errors", [])) for item in items),
            no_timing=sum(item["rendered"] and "timings" not in item for item in items))
    for name, ok, key in (("pixels", "rendered", "rgba_sha256"), ("text", "text_ok", "text_sha256")):
        both = [r for r in rows if r["native"][ok] and r["wasm"][ok]]
        info[name + "_agreement"] = [sum(r["native"][key] == r["wasm"][key] for r in both), len(both)]
    return info


def summary(data):
    rows = data["documents"]
    groups = {"All": group_stats(rows)}
    for key in SOURCES:
        part = [r for r in rows if r["category"] == key]
        if part:
            groups[key] = group_stats(part)
    return dict(groups=groups, issues=issues(rows), outcomes_sha256=outcome_digest(data))


def compare_repeat(original, repeat):
    """Allow a selected rerun against the full snapshot, ignoring timings and RSS."""
    expected = {r["id"]: r for r in original["documents"]}
    changed = [r["id"] for r in repeat["documents"] if r["id"] not in expected or
               outcome_digest({"documents": [r]}) != outcome_digest({"documents": [expected[r["id"]]]})]
    if changed:
        raise ValueError(f"{len(changed)} outcomes changed: " + ", ".join(changed))


def example(row, slot):
    return f"[`{row['id']}`]({row['url']}) p. {row['indices'][slot-1]+1}"


def render(data, result_hash, manifest):
    validate(data, manifest)
    stats = summary(data)
    groups = stats["groups"]
    total = groups["All"]
    rows, run = data["documents"], data["run"]
    n, w, p = (total[e] for e in ENGINES)
    common = common_timings(rows)
    lines = [
        f"# EXReader and PDF.js {run['pdfjs']} on {len(rows)} public PDFs", "",
        "[Latest compatibility results and all-page checks](../../tools/hell_corpus/wild/README.md#final-compatibility-recheck)", "",
        "## Initial blind run", "",
        f"**{total['sampled_pages']:,} pages sampled from {total['pages']:,} counted pages.** "
        f"Native completed {n['rendered']} files, WASM {w['rendered']} and PDF.js {p['rendered']}. "
        f"Completion means every sampled page produced a bitmap and the page count agreed with the independent "
        f"count where available. {len(common)} documents qualified for three-way timings.", "",
        "[Sampling and replay](../../tools/hell_corpus/wild/README.md) · "
        "[Frozen URLs and page indices](../../tools/hell_corpus/wild/manifest.json) · "
        "[Per-file evidence](../../tools/hell_corpus/wild/results.json) · "
        "[Error groups and affected IDs](../../tools/hell_corpus/wild/summary.json)", "",
    ]
    if not run["selection"]:
        missing = len(rows) - n["rendered"]
        archive = groups["acl-archive"]
        missed_archive = archive["documents"] - archive["native"]["rendered"]
        if missing:
            lines += [f"**The early ACL papers account for {missed_archive} of {missing} "
                      f"incomplete Native renders.** Across the other four sources Native completed "
                      f"{fraction(n['rendered'] - archive['native']['rendered'], len(rows) - archive['documents'])}. "
                      "This concentration affects which files contribute to the speed and fidelity tables.", ""]
    lines += ["## Coverage", ""]
    table(lines, ["Source", "PDFs", "Sampled pages", "Native", "WASM", "PDF.js", "PDF.js only¹", "Native only¹"],
          [[NAMES[k], s["documents"], s["sampled_pages"], *(s[e]["rendered"] for e in ENGINES),
            s["native"]["only_pdfjs"], s["native"]["only_exr"]] for k, s in groups.items()])
    lines += ["¹ Pairwise completion against Native. A successful call can still omit content. "
              "These five equally weighted groups share document templates within each source. "
              "The combined rate describes this sample.", ""]
    table(lines, ["Engine", "Opened", "Pages captured", "Text complete", "Process exits²", "Timeouts",
                  "Warnings³", "White pages", "Complete without timing"],
          [[LABELS[e], fraction(total[e]["opened"], len(rows)),
            fraction(total[e]["captured_pages"], total["sampled_pages"]),
            total[e]["text_ok"], total[e]["exits"], total[e]["timeouts"], total[e]["warnings"],
            total[e]["white_targets"], total[e]["no_timing"]] for e in ENGINES])
    lines += ["² Abnormal worker exits are separate from handled errors and timeouts. "
              "³ Files with recorded warnings. Only the PDF.js adapter collects console warnings.", "",
              f"Native and WASM agreed on {fraction(*total['pixels_agreement'])} complete raster sets and "
              f"{fraction(*total['text_agreement'])} normalized text sets.", "",
              "## Errors by document", "",
              "A document can appear in multiple rows. Repeated errors across pages, rendering and text count once. "
              "Use the example ID with `--only`. The summary lists every affected ID. "
              "[Small paired examples](../../tools/hell_corpus/wild/README.md#diagnostic-pairs) "
              "isolate three differences outside the scored sample.", ""]
    idmap = {r["id"]: r for r in rows}
    records = []
    for label, engines in stats["issues"].items():
        doc = idmap[next(iter(engines.values()))[0]]
        records.append([label.replace("|", "\\|"), *(len(engines.get(e, [])) for e in ENGINES),
                        f"[`{doc['id']}`]({doc['url']})"])
    table(lines, ["Diagnostic", "Native", "WASM", "PDF.js", "Example"], records)
    lines += ["## Visual and text agreement", "",
              "PDF.js supplies the comparison output. Visual scores require complete, equally sized rasters. "
              "Text scoring is independent and excludes pairs with empty text on both sides. "
              "Cells with two values show Native / WASM.", ""]

    def fidelity(name, group):
        a, b = group["native"], group["wasm"]

        def both(key, fn=str):
            return pair(fn(a[key]), fn(b[key]))

        return [name, both("visual_pairs"), both("geometry_gaps"), both("ssim", lambda v: fmt(v, 4)),
                both("mae", fmt), both("text_nonempty"), both("text_nonempty_exact"),
                both("similarity", lambda v: pct(100*v if v is not None else None))]

    table(lines, ["Source", "Visual pairs", "Size gaps", "Mean SSIM", "RGB MAE", "Nonempty pairs",
                  "Exact text", "Mean similarity"], [fidelity(NAMES[k], s) for k, s in groups.items()])
    lines += ["## Speed and memory", "",
              "Milliseconds per file for open plus the sampled pages. Each row uses the same files for all "
              "three engines. Failed, differently sized and unstable renders have no speed vote.", ""]
    table(lines, ["Source", "Timed", "Native ms", "WASM ms", "PDF.js ms", "Native MiB", "WASM MiB", "PDF.js MiB"],
          [[NAMES[k], s["native"]["common"]["documents"],
            *(fmt(s[e]["common"][metric]) for metric in ("median_combined_ms", "median_peak_mib") for e in ENGINES)]
           for k, s in groups.items()])
    table(lines, ["Engine", "Open ms", "Render ms", "Combined p95 ms", "Relative MAD", "Summed s", "Max RSS MiB"],
          [[LABELS[e], fmt(c["median_open_ms"]), fmt(c["median_render_ms"]), fmt(c["p95_combined_ms"]),
            pct(c["median_relative_mad_pct"]), fmt(c["sum_combined_ms"]/1000), fmt(c["max_peak_mib"])]
           for e in ENGINES for c in [total[e]["common"]]])
    table(lines, ["Compared with PDF.js", "Timed pairs", "Faster", "Within 1.10×", "Slower",
                  "RSS pairs", "Lower RSS", "Within 1.10×", "Higher RSS"],
          [[LABELS[e], *(total[e][k] for k in ("timed", "wins", "ties", "gaps", "rss_pairs",
                                                "rss_wins", "rss_ties", "rss_gaps"))] for e in ("native", "wasm")])
    lines += ["The last table compares each engine separately with PDF.js. "
              "RSS is peak process memory including Python or Node, input and RGBA readback. "
              "These are headless CPU measurements. Browser GPU performance and full-document latency remain unmeasured.", "",
              "## Files to inspect", "",
              "Each example is the lowest scoring sampled page or slowest relative file in its source group. "
              "Text examples include only documents with a nonempty comparison.", ""]
    examples = []
    for group in list(groups)[1:]:
        part = [r for r in rows if r["category"] == group]
        cells = [NAMES[group]]
        for key in ("ssim", "text"):
            values = []
            for r in part:
                m = r["native"]["vs_pdfjs"]
                field = "ssim" if key == "ssim" else "similarity"
                if field in m and (key == "ssim" or m["chars_compared"]):
                    for slot, score in enumerate(m.get(key + "_by_target", [m[field]]), 1):
                        values.append((score, example(r, slot)))
            cells.append("{:.4f} · {}".format(*min(values)) if values else "—")
        costs = [(speed(r["native"])/speed(r["pdfjs"]), r["id"]) for r in common if r["category"] == group]
        cells.append("{:.2f}× · `{}`".format(*max(costs)) if costs else "—")
        examples.append(cells)
    table(lines, ["Source", "Native SSIM", "Native text similarity", "Largest Native / PDF.js time"], examples,
          numeric=False)
    lines += ["## Run identity", "",
              f"Engine revision `{run['revision']}`, EXReader {run['version']}, {run['host']}, {run['cpu']}. "
              f"Node {run['node']}, canvas {run['canvas']}, Python {run['python']}, NumPy {run['numpy']}. "
              f"Each worker had {run['timeout_s']} seconds for capture and {run['rounds']} timed reopens. "
              f"CPU threshold at entry was {run['idle_percent']:g}%. "
              f"Median system CPU use during the triplets was {median(r['cpu_pct'] for r in rows):.1f}%. "
              f"System load exceeded 50% on {sum(r['cpu_pct'] > 50 for r in rows)} triplets.", "",
              f"UTC {data['start_utc']} to {data['end_utc']}.", "", "```text",
              "Manifest   " + run["manifest_sha256"], "Results    " + result_hash,
              "Outcomes   " + stats["outcomes_sha256"], "Runner     " + run["runner_sha256"], "```", ""]
    return "\n".join(lines), stats


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    parser.add_argument("--manifest", type=Path, default=PUBLISHED / "manifest.json")
    parser.add_argument("--out", type=Path, default=ROOT / "build/wild/scorecard.md")
    parser.add_argument("--summary", type=Path)
    parser.add_argument("--check-repeat", type=Path)
    args = parser.parse_args()
    raw = args.results.read_bytes()
    data = json.loads(raw)
    markdown, stats = render(data, sha256(raw).hexdigest(), args.manifest)
    if args.check_repeat:
        repeat = json.loads(args.check_repeat.read_bytes())
        validate(repeat, args.manifest)
        compare_repeat(data, repeat)
        print("Matched", len(repeat["documents"]), "repeat outcomes")
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(markdown, encoding="utf-8", newline="\n")
    if args.summary:
        args.summary.parent.mkdir(parents=True, exist_ok=True)
        write_json(args.summary, stats)
    print(f"{len(data['documents'])} documents, wrote {args.out}")


if __name__ == "__main__":
    main()
