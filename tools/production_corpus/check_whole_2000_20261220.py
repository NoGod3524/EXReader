#!/usr/bin/env python3
"""Validate the item-17b 2,000-document comparison and final text regression.

The script checks the frozen blind-2 manifest and golden regression file, both
four-reader eight-round schedules under docs/validation/blind-2/whole-20261220,
the published final-DLL regression record, focus summaries, persistent losses
and all category statistics. It reproduces summary.json and audit.txt.
"""
from argparse import ArgumentParser
from collections import Counter, defaultdict
from datetime import datetime, timezone
from hashlib import sha256
from math import ceil, isfinite
import json
from pathlib import Path
from statistics import median

ROOT = Path(__file__).resolve().parents[2]
BASE = ROOT / "docs/validation/blind-2"
DEFAULT_EVIDENCE = BASE / "whole-20261220"

MANIFEST_SHA = "dcf2ff1bbd2f0e886a162c9c8d7c4073dd56378c4de37b3739630bb906da6e2b"
GOLDEN_SHA = "cfb85312133f61622bda72e5d37177e53a33f26da427c638dff5d80631e47b6c"
BEFORE_GIT = "e4cc6880c01cde709aba8a72b1aa373cf624003d"
AFTER_GIT = "ad756ba4828aaf22f5b29a02c002e1446857af69"
BEFORE_SHA = "60f65cd53455b13b97ee2cd9c4e9743bbd4c0ecad3d7afae37c4b79dda50b057"
AFTER_SHA = "e049ba4780104839abca139be2d94c45fd8b9b74ee39da05fd42c6b59832cd3e"
VERSIONS = {"pypdfium2": "5.15.2", "pymupdf": "1.28.2", "numpy": "2.5.2", "Pillow": "12.3.0"}
FILES = {
    "base-e4cc688.dll": [11430400, BEFORE_SHA],
    "final-ad756ba.dll": [11472896, AFTER_SHA],
    "python.exe": [106208, "4942b86a6597e5aee0128daa00050ed79bc21f6e709a78eb19cbfeb0c2f39ac9"],
    "pdfium.dll": [7835648, "42d87f68957d745ce9377dfb1d8d63691e19082a7ec29ff421d22779d3142b29"],
    "mupdfcpp64.dll": [26295808, "998184dce298f24a4c2b080a9173594c96c6f78796732bdd8e95ca0e557557cb"],
    "libscipy_openblas64_-327b2e0bcffce2882e0dc04cdeb4eaa6.dll":
        [20495360, "327b2e0bcffce2882e0dc04cdeb4eaa6382ed4dba29871b6176fa157782f484a"],
    "msvcp140-a4c2229bdc2a2a630acdc095b4d86008.dll":
        [575056, "a4c2229bdc2a2a630acdc095b4d86008e5c3e3bc7773174354f3da4f5beb9cde"],
}
REG_FILES = {
    "libexreader.dll": AFTER_SHA,
    "LiberationSans-Regular.ttf": "f8ace1f892b2bd9dc1792ba7f097fa7588f84fed48321480e04de5390828221f",
    "manifest.json": MANIFEST_SHA,
    "python.exe": "4942b86a6597e5aee0128daa00050ed79bc21f6e709a78eb19cbfeb0c2f39ac9",
    "native_first.py": "b7d2462e23a81c686a3025fca7e1990fdb2ac28ea20fc7e3e9f9280fed17eacb",
    "run_native.py": "d9336ab78a3f59825d8dea8fb053ec9a403e99ddf2945a586611ef915f8e2751",
}
EXPECTED_START = {
    "default": "2026-12-20T01:19:15+00:00",
    "fixed": "2026-12-20T05:00:46+00:00",
}
EXPECTED_END = {
    "default": "2026-12-20T05:00:46+00:00",
    "fixed": "2026-12-20T09:06:29+00:00",
}
EXPECTED_DURATION = {"default": 13291.0, "fixed": 14743.0}
EXPECTED_TEXT_DIFFS = {
    "rieti-0020": (
        "6d56186c022f41223a823411ec1f75cb1c9243a5818fb1296160cb895883129c",
        "38ccaaf4ed386ddfde9aa48f9457b2ac13c5590673ff0ae349b70c6655c7e612",
    ),
    "acl24-0223": (
        "326f5f14df8ca001e8a867db717bd80a3a64dddca34200bc1d5a38bb2e5a9a42",
        "33928e908866fcbfd95f0764b71112709954702847132bbbd8270786de20ce25",
    ),
}
EXPECTED_WHITE = {
    "alg-0001": [18],
    "alg-0007": [26],
    "alg-0022": [22, 26],
    "alg-0024": [50],
    "ostep-0014": [2],
    "ostep-0049": [2],
}
EXPECTED_REPLACEMENT = {"acl24-0185": 1}
GOLDEN_FIELDS = ("count_match", "draws", "failed", "opened", "pages", "rendered",
                 "replacement", "rgba", "text", "texts", "white_pages")
READERS = ("baseline", "native", "pdfium", "mupdf")
METRICS = ("rgba", "bitmap", "first")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def is_hex_digest(value):
    return isinstance(value, str) and len(value) == 64 and all(
        c in "0123456789abcdef" for c in value)


def is_number(value):
    return isinstance(value, (int, float)) and not isinstance(value, bool)


def utc_timestamp(value, label):
    require(isinstance(value, str), label + ": timestamp is not a string")
    stamp = datetime.fromisoformat(value)
    require(stamp.tzinfo is not None and stamp.utcoffset() == timezone.utc.utcoffset(stamp),
            label + ": timestamp is not UTC")
    return stamp


def pct(values, fraction):
    values = sorted(values)
    return values[max(0, ceil(fraction * len(values)) - 1)]


def stat(values):
    return dict(min=min(values), p50=median(values), p75=pct(values, .75),
                p90=pct(values, .90), p95=pct(values, .95), p99=pct(values, .99),
                max=max(values), sum=sum(values))


def load_jsonl(path):
    raw = path.read_bytes()
    require(raw.endswith(b"\n"), f"{path}: missing trailing newline")
    lines = raw.splitlines()
    require(len(lines) == 2002, f"{path}: expected 2002 lines, got {len(lines)}")
    require(lines[-1] != b"", f"{path}: trailing blank line")
    header = json.loads(lines[0])
    rows = [json.loads(line) for line in lines[1:-1]]
    footer = json.loads(lines[-1])
    require(set(footer) == {"end"}, f"{path}: no end marker")
    return header, rows, footer, raw


def validate_schedule(evidence, schedule, docs, expected):
    path = evidence / (schedule + ".jsonl")
    header, rows, footer, raw = load_jsonl(path)
    expected_keys = {
        "schema", "start", "schedule", "git", "after_git", "before_git", "manifest",
        "documents", "pages", "rounds", "width", "breakdown", "versions", "files",
        "baseline_sha256", "native_sha256",
    }
    if schedule == "fixed":
        expected_keys.add("cpu")
    require(set(header) == expected_keys, schedule + ": header keys")
    require(header["schema"] == "whole-2000-v1", schedule + ": schema")
    require(header["manifest"] == MANIFEST_SHA, schedule + ": manifest")
    require(header["documents"] == 2000 and header["pages"] == 40280,
            schedule + ": manifest shape")
    require(header["rounds"] == 8 and header["width"] == 640 and header["breakdown"] is True,
            schedule + ": protocol")
    require(header["schedule"] == schedule, schedule + ": schedule")
    require(header.get("cpu") == (6 if schedule == "fixed" else None), schedule + ": cpu")
    require(header["git"] == AFTER_GIT and header["after_git"] == AFTER_GIT,
            schedule + ": header git")
    require(header["before_git"] == BEFORE_GIT, schedule + ": before git")
    require(header["baseline_sha256"] == BEFORE_SHA and header["native_sha256"] == AFTER_SHA,
            schedule + ": dll hashes")
    require(header["versions"] == VERSIONS, schedule + ": versions")
    require(header["files"] == FILES, schedule + ": files")
    require(header["start"] == EXPECTED_START[schedule], schedule + ": start timestamp")
    require(footer["end"] == EXPECTED_END[schedule], schedule + ": end timestamp")
    start = utc_timestamp(header["start"], schedule + ": start")
    end = utc_timestamp(footer["end"], schedule + ": end")
    duration = (end - start).total_seconds()
    require(duration == EXPECTED_DURATION[schedule], schedule + ": duration")
    require(len(rows) == 2000, schedule + ": document count")
    require(len({r["id"] for r in rows}) == 2000, schedule + ": duplicate ids")
    require([r["id"] for r in rows] == [d["id"] for d in docs],
            schedule + ": document coverage/order")
    require(sum(r["pages"] for r in rows) == 40280, schedule + ": pages")
    hashes = {}
    timing_count = 0
    for row, doc in zip(rows, docs):
        require(set(row) == {"id", "pages", "hashes", "runs", "details", "regression_rgba"},
                f"{schedule}:{row['id']}: record keys")
        require(row["id"] == doc["id"] and row["pages"] == doc["pages"],
                f"{schedule}:{row['id']}: manifest row")
        require(len(row["runs"]) == 8 and len(row["details"]) == 8,
                f"{schedule}:{row['id']}: rounds")
        for run, detail in zip(row["runs"], row["details"]):
            require(set(run) == set(READERS), f"{schedule}:{row['id']}: run readers")
            require(set(detail) == set(READERS), f"{schedule}:{row['id']}: detail readers")
            for name in READERS:
                require(is_number(run[name]) and isfinite(run[name]) and run[name] > 0,
                        f"{schedule}:{row['id']}:{name}: rgba time")
                timing_count += 1
                require(set(detail[name]) == {"first", "bitmap"},
                        f"{schedule}:{row['id']}: detail fields")
                for metric in ("first", "bitmap"):
                    value = detail[name][metric]
                    require(is_number(value) and isfinite(value) and value > 0,
                            f"{schedule}:{row['id']}:{name}:{metric} time")
                    timing_count += 1
        require(set(row["hashes"]) == set(READERS), f"{schedule}:{row['id']}: hashes")
        require(all(is_hex_digest(v) for v in row["hashes"].values()),
                f"{schedule}:{row['id']}: digest format")
        require(row["hashes"]["baseline"] == row["hashes"]["native"],
                f"{schedule}:{row['id']}: EXReader pixel parity")
        require(is_hex_digest(row["regression_rgba"])
                and row["regression_rgba"] == expected[row["id"]],
                f"{schedule}:{row['id']}: regression hash")
        hashes[row["id"]] = row["hashes"]
    require(timing_count == 192000, schedule + ": timing count")
    return header, rows, footer, hashes, duration, sha256(raw).hexdigest()


def validate_final_regression(path, docs, manifest_map, golden, golden_meta):
    header, rows, footer, raw = load_jsonl(path)
    expected_keys = {
        "start", "cpu", "os", "build", "python", "lanes", "timeout_s", "width",
        "engine_source", "files", "git", "all_pages", "scope", "independent",
    }
    require(set(header) == expected_keys, "regression: header keys")
    require(header["engine_source"] == AFTER_SHA, "regression: engine_source")
    require(header["files"] == REG_FILES, "regression: files")
    require(header["git"] == AFTER_GIT, "regression: git")
    require(header["all_pages"] is True and header["scope"] == "blind-2"
            and header["independent"] is False, "regression: scope")
    require(header["lanes"] == 3 and header["timeout_s"] == 30
            and header["width"] == 640 and header["python"] == "3.14.7",
            "regression: protocol")
    require(header["build"] == {}, "regression: build")
    require(isinstance(header["cpu"], str) and header["cpu"]
            and isinstance(header["os"], str) and header["os"],
            "regression: host identity")
    start = utc_timestamp(header["start"], "regression: start")
    end = utc_timestamp(footer["end"], "regression: end")
    require(end > start, "regression: duration")
    require(len(rows) == 2000 and len({r["id"] for r in rows}) == 2000,
            "regression: unique document count")
    require({r["id"] for r in rows} == {d["id"] for d in docs},
            "regression: document coverage")
    expected_keys_row = {
        "id", "split", "lane", "elapsed_ms", "opened", "rendered", "pages",
        "count_match", "draws", "texts", "replacement", "failed", "white_pages",
        "rgba", "text",
    }
    diff_counts = Counter()
    text_diffs = {}
    white_seen = {}
    replacement_seen = {}
    for row in rows:
        require(set(row) == expected_keys_row, "regression: row keys")
        doc = manifest_map[row["id"]]
        require(row["split"] == doc["split"] and row["lane"] in (0, 1, 2)
                and is_number(row["elapsed_ms"]) and isfinite(row["elapsed_ms"])
                and row["elapsed_ms"] > 0, "regression: row metadata")
        require(row["opened"] is True and row["rendered"] is True
                and row["count_match"] is True and row["failed"] == [],
                f"regression:{row['id']}: failed state")
        require(row["pages"] == doc["pages"] and row["draws"] == doc["pages"]
                and row["texts"] == doc["pages"], f"regression:{row['id']}: page counts")
        require(is_number(row["replacement"]) and row["replacement"] >= 0,
                f"regression:{row['id']}: replacement count")
        require(isinstance(row["white_pages"], list)
                and all(isinstance(p, int) and 1 <= p <= doc["pages"]
                        for p in row["white_pages"]), f"regression:{row['id']}: white pages")
        require(is_hex_digest(row["rgba"]) and is_hex_digest(row["text"]),
                f"regression:{row['id']}: digest format")
        if row["white_pages"]:
            require(doc["id"] not in white_seen, "regression: duplicate white row")
            white_seen[doc["id"]] = row["white_pages"]
        if row["replacement"]:
            require(doc["id"] not in replacement_seen, "regression: duplicate replacement row")
            replacement_seen[doc["id"]] = row["replacement"]
        gold = golden[doc["id"]]
        for field in GOLDEN_FIELDS:
            if row[field] != gold[field]:
                diff_counts[field] += 1
                if field == "text":
                    text_diffs[doc["id"]] = (gold[field], row[field])
                else:
                    require(field == "text",
                            f"regression:{doc['id']}: unexpected {field} diff")
    require(diff_counts["text"] == 2, "regression: expected two text diffs")
    require(set(text_diffs) == set(EXPECTED_TEXT_DIFFS),
            "regression: unexpected changed text documents")
    for doc_id, pair in EXPECTED_TEXT_DIFFS.items():
        require(text_diffs[doc_id] == pair, f"regression:{doc_id}: text hash pair")
    for field in GOLDEN_FIELDS:
        if field != "text":
            require(diff_counts[field] == 0, f"regression: unexpected {field} diff")
    require(white_seen == EXPECTED_WHITE, "regression: white-page set")
    require(sum(len(v) for v in white_seen.values()) == 7,
            "regression: white-page count")
    require(replacement_seen == EXPECTED_REPLACEMENT, "regression: source U+FFFD set")
    return {
        "sha256": sha256(raw).hexdigest(),
        "start": header["start"],
        "end": footer["end"],
        "duration_seconds": (end - start).total_seconds(),
        "engine_source": header["engine_source"],
        "documents": 2000,
        "pages": 40280,
        "failed_documents": 0,
        "field_diffs": {field: diff_counts.get(field, 0) for field in GOLDEN_FIELDS},
        "changed_text_documents": {
            doc_id: {"golden": pair[0], "final": pair[1]}
            for doc_id, pair in sorted(text_diffs.items())
        },
        "white_documents": len(white_seen),
        "white_pages": sum(len(v) for v in white_seen.values()),
        "white_page_map": {k: white_seen[k] for k in sorted(white_seen)},
        "replacement_documents": len(replacement_seen),
        "replacement_occurrences": sum(replacement_seen.values()),
        "replacement_map": replacement_seen,
        "golden_sha256": golden_meta["sha256"],
        "golden_rows": len(golden),
    }


def series_for(rows, metric, reader):
    if metric == "rgba":
        return [median(run[reader] for run in row["runs"]) for row in rows]
    return [median(detail[reader][metric] for detail in row["details"]) for row in rows]


def counts_for(rows, metric, docs, indices=None):
    if indices is None:
        indices = list(range(len(rows)))
    subset = [rows[i] for i in indices]
    native = series_for(subset, metric, "native")
    baseline = series_for(subset, metric, "baseline")
    pdfium = series_for(subset, metric, "pdfium")
    mupdf = series_for(subset, metric, "mupdf")
    return {
        "native_faster_than_both": sum(n < min(p, m) for n, p, m in zip(native, pdfium, mupdf)),
        "native_faster_than_baseline": sum(n < b for n, b in zip(native, baseline)),
        "native_faster_than_pdfium": sum(n < p for n, p in zip(native, pdfium)),
        "native_faster_than_mupdf": sum(n < m for n, m in zip(native, mupdf)),
        "native_fastest_of_all_four": sum(
            n < min(b, p, m) for n, b, p, m in zip(native, baseline, pdfium, mupdf)),
        "documents": len(indices),
    }


def measure(rows, docs):
    out = {}
    groups = defaultdict(list)
    for index, doc in enumerate(docs):
        groups[doc["category"]].append(index)
    for metric in METRICS:
        result = {name: stat(series_for(rows, metric, name)) for name in READERS}
        result["counts"] = counts_for(rows, metric, docs)
        result["by_category"] = {}
        for category, indices in sorted(groups.items()):
            subset = [rows[i] for i in indices]
            entry = {name: stat(series_for(subset, metric, name)) for name in READERS}
            entry["counts"] = counts_for(rows, metric, docs, indices)
            entry["documents"] = len(indices)
            entry["pages"] = sum(docs[i]["pages"] for i in indices)
            result["by_category"][category] = entry
        out[metric] = result
    return out


def focus_detail(rows, docs, indices, metric):
    doc_ids = [docs[i]["id"] for i in indices]
    med = {name: series_for([rows[i] for i in indices], metric, name) for name in READERS}
    detail = {name: stat(med[name]) for name in READERS}
    detail["documents"] = len(indices)
    detail["pages"] = sum(docs[i]["pages"] for i in indices)
    detail["ids_sha256"] = sha256("".join(x + "\n" for x in doc_ids).encode()).hexdigest()
    counts = {}
    for name in ("baseline", "pdfium", "mupdf"):
        counts["vs_" + name] = {
            "wins": sum(n < o for n, o in zip(med["native"], med[name])),
            "ties": sum(n == o for n, o in zip(med["native"], med[name])),
            "losses": sum(n > o for n, o in zip(med["native"], med[name])),
        }
    counts["both_refs"] = {
        "wins": sum(n < p and n < m for n, p, m in
                    zip(med["native"], med["pdfium"], med["mupdf"])),
        "ties": sum(n == p or n == m for n, p, m in
                    zip(med["native"], med["pdfium"], med["mupdf"])),
        "slower_than_both": sum(n > p and n > m for n, p, m in
                                zip(med["native"], med["pdfium"], med["mupdf"])),
    }
    counts["all_three_other"] = {
        "wins": sum(n < b and n < p and n < m for n, b, p, m in
                    zip(med["native"], med["baseline"], med["pdfium"], med["mupdf"])),
        "ties": sum(n == b or n == p or n == m for n, b, p, m in
                    zip(med["native"], med["baseline"], med["pdfium"], med["mupdf"])),
    }
    detail["counts"] = counts
    losses = []
    for pos, doc_id in enumerate(doc_ids):
        values = {name: med[name][pos] for name in READERS}
        slower = [name for name in ("baseline", "pdfium", "mupdf")
                  if values["native"] > values[name]]
        ties = [name for name in ("baseline", "pdfium", "mupdf")
                if values["native"] == values[name]]
        if slower or ties:
            losses.append({
                "id": doc_id,
                **values,
                "slower_than": slower,
                "ties": ties,
                "delta_vs_baseline": values["native"] - values["baseline"],
                "delta_vs_pdfium": values["native"] - values["pdfium"],
                "delta_vs_mupdf": values["native"] - values["mupdf"],
                "slower_than_both_refs": values["native"] > values["pdfium"]
                and values["native"] > values["mupdf"],
            })
    detail["losses"] = losses
    return detail, med, doc_ids


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("evidence", nargs="?", type=Path, default=DEFAULT_EVIDENCE)
    parser.add_argument("--summary-json", type=Path)
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    manifest_bytes = (BASE / "manifest.json").read_bytes()
    require(sha256(manifest_bytes).hexdigest() == MANIFEST_SHA, "manifest digest")
    docs = json.loads(manifest_bytes)["documents"]
    require(len(docs) == 2000 and len({d["id"] for d in docs}) == 2000
            and sum(d["pages"] for d in docs) == 40280, "manifest shape")
    manifest_map = {d["id"]: d for d in docs}
    golden_bytes = (BASE / "regression-widefill.jsonl").read_bytes()
    require(sha256(golden_bytes).hexdigest() == GOLDEN_SHA, "golden regression digest")
    golden_header, golden_rows, golden_footer, _ = load_jsonl(BASE / "regression-widefill.jsonl")
    require(len(golden_rows) == 2000 and len({r["id"] for r in golden_rows}) == 2000,
            "golden rows")
    golden = {r["id"]: r for r in golden_rows}
    require(set(golden) == set(manifest_map), "golden id coverage")
    require(all(is_hex_digest(v) for v in (r["rgba"] for r in golden_rows)),
            "golden rgba format")
    expected_regression = {r["id"]: r["rgba"] for r in golden_rows}

    default_header, default_rows, default_footer, default_hashes, default_duration, default_sha = validate_schedule(
        evidence, "default", docs, expected_regression)
    fixed_header, fixed_rows, fixed_footer, fixed_hashes, fixed_duration, fixed_sha = validate_schedule(
        evidence, "fixed", docs, expected_regression)
    for doc in docs:
        require(default_hashes[doc["id"]] == fixed_hashes[doc["id"]],
                doc["id"] + ": cross-schedule hashes")

    regression_info = validate_final_regression(
        evidence / "regression-final.jsonl", docs, manifest_map, golden,
        {"sha256": GOLDEN_SHA})

    summary = {
        "manifest": MANIFEST_SHA,
        "documents": 2000,
        "pages": 40280,
        "before_git": BEFORE_GIT,
        "after_git": AFTER_GIT,
        "before_sha256": BEFORE_SHA,
        "after_sha256": AFTER_SHA,
        "start": {"default": default_header["start"], "fixed": fixed_header["start"]},
        "end": {"default": default_footer["end"], "fixed": fixed_footer["end"]},
        "duration_seconds": {"default": default_duration, "fixed": fixed_duration},
        "evidence_sha256": {
            "default.jsonl": default_sha,
            "fixed.jsonl": fixed_sha,
            "regression-final.jsonl": regression_info["sha256"],
        },
    }
    for name, rows in (("default", default_rows), ("fixed", fixed_rows)):
        summary[name] = measure(rows, docs)

    groups = defaultdict(list)
    for index, doc in enumerate(docs):
        groups[doc["category"]].append(index)
    office = groups["office"]
    cjk = groups["cjk"]
    require(len(office) == 200 and sum(docs[i]["pages"] for i in office) == 2028,
            "office focus")
    require(len(cjk) == 200 and sum(docs[i]["pages"] for i in cjk) == 6800,
            "cjk focus")
    focus_sets = {
        "office_native_bitmap": (office, "bitmap", "office"),
        "cjk_first_screen": (cjk, "first", "cjk"),
    }
    languages = {
        "zh": ([i for i in cjk if docs[i]["source"] == "ssaZh"], "ssaZh"),
        "ko": ([i for i in cjk if docs[i]["source"] == "ssaKo"], "ssaKo"),
        "ja": ([i for i in cjk if docs[i]["source"] == "rieti"], "rieti"),
    }
    focus = {}
    medians = {}
    for key, (indices, metric, category) in focus_sets.items():
        focus[key] = {
            "category": category,
            "metric": metric,
            "documents": len(indices),
            "pages": sum(docs[i]["pages"] for i in indices),
            "default": {},
            "fixed": {},
        }
        medians[key] = {}
        for schedule, rows in (("default", default_rows), ("fixed", fixed_rows)):
            detail, med, doc_ids = focus_detail(rows, docs, indices, metric)
            focus[key][schedule] = detail
            medians[key][schedule] = med
    focus["cjk_languages"] = {}
    for language, (indices, source) in languages.items():
        entry = {
            "source": source,
            "documents": len(indices),
            "pages": sum(docs[i]["pages"] for i in indices),
            "default": {},
            "fixed": {},
        }
        medians["cjk_" + language] = {}
        for schedule, rows in (("default", default_rows), ("fixed", fixed_rows)):
            detail, med, _ = focus_detail(rows, docs, indices, "first")
            entry[schedule] = detail
            medians["cjk_" + language][schedule] = med
        focus["cjk_languages"][language] = entry
    summary["focus"] = focus

    persistent = {}
    for key in ("office_native_bitmap", "cjk_first_screen"):
        indices = focus_sets[key][0]
        doc_ids = [docs[i]["id"] for i in indices]
        persistent[key] = {}
        for label, check in (
            ("both_refs", lambda v: v["native"] > v["pdfium"] and v["native"] > v["mupdf"]),
            ("pdfium", lambda v: v["native"] > v["pdfium"]),
            ("mupdf", lambda v: v["native"] > v["mupdf"]),
            ("baseline", lambda v: v["native"] > v["baseline"]),
        ):
            common = []
            for pos, doc_id in enumerate(doc_ids):
                row_default = {name: medians[key]["default"][name][pos] for name in READERS}
                row_fixed = {name: medians[key]["fixed"][name][pos] for name in READERS}
                if check(row_default) and check(row_fixed):
                    common.append(doc_id)
            persistent[key][label] = common
    summary["persistent_losses"] = persistent
    summary["regression"] = regression_info

    if args.summary_json:
        args.summary_json.write_text(json.dumps(summary, indent=2) + "\n",
                                     encoding="utf8", newline="\n")

    print("Checked 2,000 documents / 40,280 pages in both schedules.")
    print("All 8 rounds x 4 readers present per document; baseline/native hashes identical; "
          "regression hashes match; default/fixed hashes identical.")
    print("Final-DLL 2,000-document / 40,280-page regression checked against golden: "
          "exactly 2 expected text differences; all other fields identical; "
          "7 blank pages in 6 documents; 1 source U+FFFD in acl24-0185.")
    print(f"Schedule durations: default {default_duration:.0f} s; fixed {fixed_duration:.0f} s.")
    print(f"Raw files: default {default_sha}; fixed {fixed_sha}")
    print(f"Final regression: {regression_info['sha256']} "
          f"({regression_info['start']} -> {regression_info['end']}, "
          f"{regression_info['duration_seconds']:.0f} s).")
    for schedule in ("default", "fixed"):
        print("\n" + schedule)
        for metric in METRICS:
            s = summary[schedule][metric]
            print(metric, " | ".join(
                f"{name} P50 {s[name]['p50']:.2f} P95 {s[name]['p95']:.2f} "
                f"P99 {s[name]['p99']:.2f} sum {s[name]['sum']:.1f}" for name in READERS))
            print("  counts", s["counts"])
        for key in ("office_native_bitmap", "cjk_first_screen"):
            f = focus[key][schedule]
            print(key, " | ".join(
                f"{name} P50 {f[name]['p50']:.2f} P95 {f[name]['p95']:.2f} "
                f"P99 {f[name]['p99']:.2f} sum {f[name]['sum']:.1f}" for name in READERS))
            print("  counts", f["counts"])
            print("  losses", [(x["id"], x["slower_than"]) for x in f["losses"]])
        for language in ("zh", "ko", "ja"):
            f = focus["cjk_languages"][language][schedule]
            print("cjk_" + language, " | ".join(
                f"{name} P50 {f[name]['p50']:.2f} P95 {f[name]['p95']:.2f} "
                f"P99 {f[name]['p99']:.2f} sum {f[name]['sum']:.1f}" for name in READERS))
            print("  counts", f["counts"])
    print("\nPersistent focus losses across both schedules:", persistent)


if __name__ == "__main__":
    main()
