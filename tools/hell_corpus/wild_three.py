#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Full-page Rust / native / PDF.js replay of both locked wild cohorts."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
import os
from pathlib import Path
from statistics import mean, median
from types import SimpleNamespace
import tempfile
from zipfile import ZipFile

import numpy as np

from metrics import visual
from run_benchmark import HERE, ROOT, ZIP, ZIP_HASH, digest, node_command, run_worker
from wild_fetch import load_rows, restore, write_json

try:
    from rapidfuzz.distance.Levenshtein import distance  # same code-point edit distance
except ImportError:
    from metrics import distance

ENGINES = ("native", "rust", "pdfjs")
PAIRS = (("rust", "native"), ("native", "pdfjs"), ("rust", "pdfjs"))
MANIFESTS = (HERE / "wild/manifest.json", HERE / "wild/holdout/manifest.json")


def full_rows():
    rows = [dict(row, cohort=group) for group, path in enumerate(MANIFESTS, 1)
            for row in load_rows(path)]
    if (len(rows) != 1000 or len({r["sha256"] for r in rows}) != len(rows)
            or len({r["id"] for r in rows}) != len(rows)
            or sum(r["pages"] for r in rows) != 13550):
        raise ValueError("Expected the two disjoint locked cohorts (1,000 PDFs / 13,550 pages)")
    for row in rows:
        del row["indices"]  # the original discovery run only sampled a few pages
    return rows


def select_pages(rows, focus, width, region=None):
    """Resolve a one-based page map without changing the expected document geometry."""
    if not 1 <= width <= (16384 if region else 4096):
        raise ValueError("invalid page width")
    if region is not None:
        x, y, w, h = region
        if (not focus or x < 0 or y < 0 or x + w > width or y + h > 65536
                or not 1 <= w <= 4096 or not 1 <= h <= 4096):
            raise ValueError("provide --focus and a valid crop inside the scaled page")
    if focus is not None and (not isinstance(focus, dict) or not focus
                              or set(focus) - {r["id"] for r in rows}):
        raise ValueError("expected a nonempty map of known document ids to page numbers")
    out = []
    for source in rows:
        row = dict(source, width=width)
        if region is not None:
            row["region"] = dict(x=x, y=y, w=w, h=h)
        if focus is not None:
            if row["id"] not in focus:
                continue
            pages = focus[row["id"]]
            if (not isinstance(pages, list) or not pages
                    or any(type(p) is not int or not 1 <= p <= row["pages"] for p in pages)
                    or len(set(pages)) != len(pages)):
                raise ValueError(f"invalid page selection for {row['id']}")
            row["indices"] = [page - 1 for page in sorted(pages)]
        out.append(row)
    return out


def raster(directory, surface):
    data = np.fromfile(directory / f"{surface['slot']}.rgba", np.uint8)
    return data.reshape(surface["height"], surface["width"], 4)


def pair(a, b, left, right, indices=None):
    """Compare every common page without hiding failed or differently sized pages."""
    def label(slot):
        return 1 + (indices[slot] if indices is not None else slot)

    _, text_a, frames_a = a
    _, text_b, frames_b = b
    result = {}
    if text_a is not None and text_b is not None:
        edits = chars = 0
        changed_text, spacing_only = [], []
        for i, (x, y) in enumerate(zip(text_a, text_b, strict=True)):
            page = label(i)
            chars += max(len(x), len(y))
            if x != y:
                changed_text.append(page)
                if "".join(x.split()) == "".join(y.split()):
                    spacing_only.append(page)
                edits += distance(x, y)
        result.update(edits=edits, chars=chars, similarity=1-edits/chars if chars else 1.0,
                      text_diffs=changed_text, spacing_only=spacing_only)

    scores, sizes, diff = [], [], []
    for slot in sorted(frames_a.keys() & frames_b.keys()):
        f, g = frames_a[slot], frames_b[slot]
        dims = [[s["width"], s["height"]] for s in (f, g)]
        if dims[0] != dims[1]:
            sizes.append([label(slot), *dims])
            continue
        if f["hash"] == g["hash"]:
            score = dict(ssim=1., mae=0., changed=0, pixels=f["width"]*f["height"])
        else:
            diff.append(label(slot))
            score = visual(raster(left, f), raster(right, g))
        scores.append((label(slot), score))
    result.update(paired=len(scores), size_diffs=sizes, pixel_diffs=diff)
    if scores:
        page, low = min(scores, key=lambda s: s[1]["ssim"])
        result.update(worst_page=page, worst_ssim=low["ssim"])
        for key in ("ssim", "mae"):
            result[key] = mean(s[key] for _, s in scores)
        for key in ("changed", "pixels"):
            result[key] = sum(s[key] for _, s in scores)
    return result


def compare_raw(result, indices):
    for x, y in PAIRS:
        if "utf8" not in result[x] or "utf8" not in result[y]:
            continue
        keys = zip(result[x]["utf8"], result[y]["utf8"], strict=True)
        result[f"{x}_vs_{y}"]["raw_diffs"] = [
            1 + (indices[i] if indices is not None else i)
            for i, (a, b) in enumerate(keys) if a != b
        ]
    for engine in ENGINES:
        result[engine].pop("utf8", None)


def measure(args, node, row, number):
    order = ENGINES[number % 3:] + ENGINES[:number % 3]
    if number // 3 % 2:
        order = order[::-1]
    result = {k: row[k] for k in ("id", "sha256", "pages", "cohort")}
    result["order"] = order
    indices = row.get("indices")
    if indices is not None:
        result["selected"] = [i + 1 for i in indices]
    outputs = {}
    with tempfile.TemporaryDirectory(prefix="compare-", dir=args.work) as folder:
        folder = Path(folder)
        for name in order:
            config = SimpleNamespace(work=args.work, rounds=0, timeout=args.timeout,
                                     library=args.rust if name == "rust" else args.native)
            outputs[name] = run_worker(config, node, row, "native" if name == "rust" else name,
                                       folder / name, runtime=args.runtime, profile=True)
            result[name] = outputs[name][0]
            result[name].pop("timings", None)
            if indices is not None:
                result[name]["page_sha256"] = {str(indices[slot] + 1): frame["hash"]
                                                for slot, frame in outputs[name][2].items()}
            if indices is not None and result[name].get("white_targets"):
                result[name]["white_targets"] = [indices[n-1] + 1 for n in result[name]["white_targets"]]
        for x, y in PAIRS:
            key = f"{x}_vs_{y}"
            # Reuse only after comparing complete normalized strings AND verified page hashes.
            if (x, y) == ("rust", "pdfjs") and outputs["rust"][1:] == outputs["native"][1:]:
                result[key] = result["native_vs_pdfjs"].copy()
            else:
                result[key] = pair(outputs[x], outputs[y], folder / x, folder / y, indices)
        compare_raw(result, indices)
    return result


def summary(rows):
    def count(row):
        return len(row["selected"]) if "selected" in row else row["pages"]

    report = dict(documents=len(rows), pages=sum(map(count, rows)))
    for name in ENGINES:
        records = [row[name] for row in rows]
        data = {k: sum(r[k] for r in records)
                for k in ("opened", "rendered", "targets", "text_ok", "text_pages")}
        data["white_pages"] = sum(len(r.get("white_targets", [])) for r in records)
        data["text_chars"] = sum(r.get("text_chars", 0) for r in records)
        if any("replacements" in r for r in records):
            for k in ("replacements", "replacement_pages", "nulls"):
                data[k] = sum(r.get(k, 0) for r in records)
            data["replacement_docs"] = sum(bool(r.get("replacements")) for r in records)
        data["page_count_matches"] = sum(r[name]["pages"] == r["pages"] for r in rows)
        data["errors"] = sum(bool(r.get("errors")) for r in records)
        data["warnings"] = sum(bool(r.get("warnings")) for r in records)
        for index, field in enumerate(("open_ms", "first_ms", "render_ms")):
            times = [r["trials"][0][index] for r in records if r["rendered"] and r["trials"]]
            if times:
                data[field] = round(median(times), 4)
        peaks = [r["peak_mib"] for r in records if r["rendered"] and "peak_mib" in r]
        if peaks:
            data.update(peak_mib_median=median(peaks), peak_mib_max=max(peaks))
        report[name] = data
    for x, y in PAIRS:
        key = f"{x}_vs_{y}"
        pairs = [r[key] for r in rows]
        full = [r[key] for r in rows if r[key]["paired"] == count(r)]
        text = [p for p in pairs if "similarity" in p]
        data = dict(paired_pages=sum(p["paired"] for p in pairs),
                    size_diffs=sum(len(p["size_diffs"]) for p in pairs),
                    pixel_diffs=sum(len(p["pixel_diffs"]) for p in pairs),
                    paired_docs=len(full), pixel_exact_docs=sum(not p["pixel_diffs"] for p in full),
                    text_docs=len(text), text_exact_docs=sum(not p["text_diffs"] for p in text),
                    nonempty_text_docs=sum(p["chars"] > 0 for p in text),
                    exact_nonempty_text_docs=sum(p["chars"] > 0 and not p["text_diffs"] for p in text),
                    text_diff_pages=sum(len(p["text_diffs"]) for p in text),
                    spacing_only=sum(len(p["spacing_only"]) for p in text))
        data.update(
            exact_pages=data["paired_pages"] - data["pixel_diffs"],
            changed_pixels=sum(p.get("changed", 0) for p in pairs),
            pixels=sum(p.get("pixels", 0) for p in pairs),
            chars=sum(p["chars"] for p in text), edits=sum(p["edits"] for p in text),
            white_diffs=sum(len(set(r[x].get("white_targets", [])) ^ set(r[y].get("white_targets", [])))
                            for r in rows),
        )
        raw = [p["raw_diffs"] for p in pairs if "raw_diffs" in p]
        if raw:
            data.update(raw_docs=len(raw), raw_exact_docs=raw.count([]),
                        raw_diff_pages=sum(map(len, raw)))
        if data["paired_pages"]:
            data["page_ssim"] = sum(p.get("ssim", 0) * p["paired"] for p in pairs) / data["paired_pages"]
            data["page_mae"] = sum(p.get("mae", 0) * p["paired"] for p in pairs) / data["paired_pages"]
            data["min_ssim"] = min(p["worst_ssim"] for p in pairs if p["paired"])
        if full:
            data.update(ssim=mean(p["ssim"] for p in full), mae=mean(p["mae"] for p in full))
        if text:
            data["similarity"] = mean(p["similarity"] for p in text)
            if data["chars"]:
                data["character_similarity"] = 1.0 - data["edits"] / data["chars"]
        report[key] = data
    return report


def prepare(args, rows):
    if digest(ZIP) != ZIP_HASH:
        raise ValueError("unexpected PDF.js distribution")
    canvas = args.runtime / "node_modules/@napi-rs/canvas/package.json"
    if not canvas.is_file() or json.loads(canvas.read_bytes()).get("version") != "1.0.13":
        raise ValueError(f"install @napi-rs/canvas@1.0.13 under {args.runtime}")
    with ZipFile(ZIP) as archive:
        archive.extractall(args.runtime / "build/pdfjs")
    node = node_command(args.runtime, args.node)
    (args.work / "corpus").mkdir(exist_ok=True)
    for row in rows:
        if not args.fetch and not (args.work / "corpus" / row["path"]).is_file():
            raise FileNotFoundError(f"missing original input {row['id']}, see --fetch")
        restore(args.work, row)
    scripts = [HERE / f for f in ("wild_three.py", "wild_fetch.py", "metrics.py", "run_benchmark.py",
                                   "run_native.py", "run_pdfjs.mjs")]
    scripts += [ROOT / f for f in ("tools/pdfjs_node.mjs", "showcase/native.py")]
    info = dict(native=digest(args.native), rust=digest(args.rust), pdfjs=ZIP_HASH,
                node=digest(Path(node[0])), canvas="1.0.13", width=args.width, jobs=args.jobs, timeout=args.timeout,
                scripts={f.name: digest(f) for f in scripts}, manifests=[digest(f) for f in MANIFESTS])
    if args.region:
        info["region"] = args.region
    if args.only:
        info["only"] = [r["id"] for r in rows]
    if args.focus:
        info["focus_sha256"] = sha256(json.dumps(
            {r["id"]: r["indices"] for r in rows}, sort_keys=True).encode()).hexdigest()
    return node, info


def replay(args):
    rows = full_rows()
    if args.only:
        keep = set(args.only)
        rows = [r for r in rows if r["id"] in keep]
        if {r["id"] for r in rows} != keep:
            raise ValueError("unknown document id")
    focus = json.loads(args.focus.read_bytes()) if args.focus else None
    rows = select_pages(rows, focus, args.width, args.region)
    if args.native.samefile(args.rust) or digest(args.native) == digest(args.rust):
        raise ValueError("expected separate native and Rust SDKs")
    node, info = prepare(args, rows)
    key = sha256(json.dumps(info, sort_keys=True).encode()).hexdigest()
    checkpoint = args.work / ("three-" + key[:20])
    checkpoint.mkdir(exist_ok=True)

    def run(job):
        index, row = job
        path = checkpoint / (row["sha256"] + ".json")
        if args.resume and path.exists():
            saved = json.loads(path.read_bytes())
            if saved["key"] != key or saved["row"]["sha256"] != row["sha256"]:
                raise ValueError("stale checkpoint")
            return saved["row"]
        result = measure(args, node, row, index)
        part = path.with_suffix(".part")
        part.write_text(json.dumps(dict(key=key, row=result)), encoding="utf-8")
        part.replace(path)
        return result

    results = []
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        for row in pool.map(run, enumerate(rows)):
            results.append(row)
            if any(row[n].get("errors") for n in ENGINES):
                print(row["id"], {n: row[n].get("errors", [])[:2] for n in ENGINES}, flush=True)
            # The two EXReader engines share one text contract, so name every exception.
            differs = row["rust_vs_native"].get("text_diffs")
            if differs:
                print(row["id"], "text pages", differs, "edits", row["rust_vs_native"]["edits"],
                      "unknown", [row[n].get("replacements", 0) for n in ENGINES[:2]], flush=True)
            if len(results) % 10 == 0:
                print(len(results), "/", len(rows), "documents,", sum(len(r["selected"]) if "selected" in r else r["pages"] for r in results),
                      "pages", flush=True)
    report = summary(results)
    categories = sorted({r["id"].split("/")[0] for r in results})
    by_group = {g: summary([r for r in results if r["id"].startswith(g + "/")]) for g in categories}
    cohorts = {str(i): summary([r for r in results if r["cohort"] == i])
               for i in sorted({r["cohort"] for r in results})}
    receipt = dict(config=info, summary=report, categories=by_group, cohorts=cohorts)
    write_json(args.output, dict(receipt, documents=results))
    if args.receipt:
        write_json(args.receipt, receipt)
    print(json.dumps(report), flush=True)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", required=True, type=Path, help="QA folder with corpus/<sha256>.pdf")
    parser.add_argument("--native", required=True, type=Path)
    parser.add_argument("--rust", required=True, type=Path)
    parser.add_argument("--runtime", required=True, type=Path, help="Node working folder with @napi-rs/canvas")
    parser.add_argument("--node", type=Path)
    parser.add_argument("--timeout", type=int, default=300)
    parser.add_argument("--jobs", type=int, choices=(1, 2, 3), default=1)
    parser.add_argument("--only", nargs="+", help="specific manifest ids for reproducing a difference")
    parser.add_argument("--width", type=int, default=640, help="target page width in pixels")
    parser.add_argument("--region", nargs=4, type=int, metavar=("X", "Y", "W", "H"),
                        help="crop selected pages in pixels after scaling to --width")
    parser.add_argument("--focus", type=Path, help="JSON map of document id to one-based page numbers")
    parser.add_argument("--fetch", action="store_true", help="download missing originals and verify SHA-256")
    parser.add_argument("--resume", action="store_true", help="reuse verified checkpoints in this QA run")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--receipt", type=Path, help="keep a small JSON summary without document-level data")
    args = parser.parse_args()
    for name in ("work", "runtime", "native", "rust", "output"):
        setattr(args, name, getattr(args, name).resolve())
    qa = os.environ.get("EXR_QA_DIR")
    if qa and not all(p.is_relative_to(Path(qa).resolve()) for p in (args.work, args.runtime, args.output)):
        parser.error("keep all generated files inside EXR_QA_DIR")
    if args.receipt:
        args.receipt = args.receipt.resolve()
        reports = os.environ.get("EXR_REPORT_DIR")
        if qa and (not reports or args.receipt.parent != Path(reports).resolve()):
            parser.error("place the receipt directly under EXR_REPORT_DIR")
        if args.receipt == args.output or args.receipt.suffix != ".json":
            parser.error("provide a separate .json receipt file")
    args.work.mkdir(exist_ok=True, parents=True)
    args.runtime.mkdir(exist_ok=True, parents=True)
    args.output.parent.mkdir(exist_ok=True, parents=True)
    report = replay(args)
    if any(report[e]["errors"] or report[e]["rendered"] != report["documents"]
           or report[e]["text_ok"] != report["documents"] for e in ENGINES):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
