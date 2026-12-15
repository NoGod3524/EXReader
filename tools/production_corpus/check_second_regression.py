# SPDX-License-Identifier: MIT
"""Validate the fixed cohort from the second public census, including former holdouts."""
from hashlib import sha256
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[2]
BASE = ROOT / "docs/validation/blind-2"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def verify(path):
    baseline = (BASE / "native-all.jsonl").read_bytes()
    manifest = (BASE / "manifest.json").read_bytes()
    original = [json.loads(line) for line in baseline.splitlines()[1:-1]]
    expected = {item["id"] for item in original if not item.get("rendered")}
    cohort = [item for item in json.loads(manifest)["documents"] if item["id"] in expected]
    require(len(original) == 2000 and len(cohort) == len(expected) == 121, "unexpected cohort")
    require(sum(item["split"] == "holdout" for item in cohort) == 18, "former holdout count")
    meta, *rows, end = map(json.loads, path.read_bytes().splitlines())
    require(meta["baseline_sha256"] == sha256(baseline).hexdigest(), "baseline changed")
    require(meta["files"]["manifest.json"] == sha256(manifest).hexdigest(), "manifest changed")
    require(meta["independent"] is False and meta["scope"] == "blind-2-regression-failures", "scope")
    require(meta["all_pages"] and meta["width"] == 640 and meta["timeout_s"] == 30 and
            meta["lanes"] == 3 and meta["git"] == meta["engine_source"] and end["end"], "run settings")
    results = {r["id"]: r for r in rows}
    require(len(rows) == len(expected) and results.keys() == expected, "missing or duplicate record")
    pages = replacements = white = 0
    for index, item in enumerate(cohort):
        name = item["id"]
        r = results[name]
        require(r["split"] == item["split"] and r["lane"] == index % 3, name)
        require(r["opened"] and r["rendered"] and r["count_match"] and not r["failed"], name)
        require(r["pages"] == r["draws"] == r["texts"] == item["pages"], name)
        require(0 < r["elapsed_ms"] <= 30000, name)
        require(all(re.fullmatch("[0-9a-f]{64}", r[key]) for key in ("rgba", "text")), name)
        require(r["white_pages"] == sorted(set(r["white_pages"])) and
                all(1 <= p <= r["pages"] for p in r["white_pages"]), name)
        pages += r["pages"]
        replacements += r["replacement"]
        white += len(r["white_pages"])
    print(f"{len(rows)} files, {pages} pages, {white} white pages, {replacements} U+FFFD")


if __name__ == "__main__":
    verify(Path(sys.argv[1]) if len(sys.argv) > 1 else BASE / "regression-121.jsonl")
