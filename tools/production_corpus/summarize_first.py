# SPDX-License-Identifier: MIT
"""Validate completeness against the frozen manifest and tabulate a first-page log."""
from collections import Counter, defaultdict
from hashlib import sha256
import json
from pathlib import Path
import sys

base = Path(__file__).resolve().parents[2] / "docs/validation/blind"
log = Path(sys.argv[1]) if len(sys.argv) > 1 else base / "native-first.jsonl"
manifest = (base / "manifest.json").read_bytes()
docs = json.loads(manifest)["documents"]
header, *rows, footer = map(json.loads, log.read_bytes().splitlines())
if header["files"]["manifest.json"] != sha256(manifest).hexdigest() or "end" not in footer:
    raise ValueError("Different cohort or missing end marker")
if Counter(d["id"] for d in docs) != Counter(r["id"] for r in rows):
    raise ValueError("Unexpected, duplicate or missing IDs")
if len({d["sha256"] for d in docs}) != len(docs):
    raise ValueError("Duplicate inputs")
index = {d["id"]: d for d in docs}
groups = defaultdict(Counter)
errors = defaultdict(Counter)
for row in rows:
    doc = index[row["id"]]
    if row["split"] != doc["split"]:
        raise ValueError(row["id"])
    if row.get("opened") and row["count_match"] != (doc["pages"] == row["pages"]):
        raise ValueError(row["id"])
    if row.get("rendered") and not (row["opened"] and len(row["rgba"]) == 64):
        raise ValueError(row["id"])
    if "error" in row:
        errors[row["error"]][row["split"]] += 1
    elif not (row["rendered"] and len(row["text"]) == 64):
        raise ValueError(row["id"])
    for group in ("all", row["split"], doc["category"]):
        total = groups[group]
        total["inputs"] += 1
        total["pages"] += doc["pages"]
        for key in ("opened", "count_match", "rendered", "text", "white", "error"):
            total[key] += bool(row.get(key))
        total["empty"] += row.get("chars") == 0
        total["replacement"] += row.get("replacement", 0)
        total["affected"] += bool(row.get("replacement"))
print(json.dumps(dict(groups=groups, errors=errors), sort_keys=True, indent=2))
