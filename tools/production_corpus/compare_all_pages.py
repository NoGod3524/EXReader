"""Compare a complete all-page run against the original census or an earlier run."""
import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path


BLIND = Path(__file__).resolve().parents[2] / "docs/validation/blind"


def read_run(path, manifest, expected):
    header, *rows, footer = map(json.loads, path.read_bytes().splitlines())
    if not footer.get("end") or header["files"]["manifest.json"] != sha256(manifest).hexdigest():
        raise ValueError(f"{path} is incomplete or used a different manifest")
    documents = {row["id"]: row for row in rows}
    if len(documents) != len(rows) or documents.keys() != expected.keys():
        raise ValueError(f"{path} has missing, duplicate or unexpected IDs")
    for key, row in documents.items():
        if row["split"] != expected[key]["split"] or row.get("error") == "input mismatch":
            raise ValueError(f"Unexpected input for {key}")
        if row.get("rendered") and row.get("draws") != expected[key]["pages"]:
            raise ValueError(f"Incomplete page count for {key}")
    return header, documents


def compare(path, baseline=BLIND / "native-all.jsonl"):
    manifest = (BLIND / "manifest.json").read_bytes()
    expected = {r["id"]: r for r in json.loads(manifest)["documents"]}
    before, old = read_run(baseline, manifest, expected)
    after, new = read_run(path, manifest, expected)
    for key in ("width", "lanes", "timeout_s"):
        if before[key] != after[key]:
            raise ValueError(f"Different {key}")
    for name, digest in before["files"].items():
        if name not in ("libexreader.dll", "native_first.py") and after["files"].get(name) != digest:
            raise ValueError(f"Different input {name}")
    retained = {k for k in old if old[k].get("rendered") and new[k].get("rendered")}
    lost = sorted(k for k in old if old[k].get("rendered") and not new[k].get("rendered"))
    result = {"engine": after["engine_source"], "lost": lost}
    for field in ("rgba", "text"):
        result[field + "_changed"] = sorted(k for k in retained if old[k][field] != new[k][field])
    for field in ("draws", "texts"):
        result[field + "_lower"] = sorted(k for k in old if old[k].get(field, 0) > new[k].get(field, 0))
    for split in ("diagnostic", "holdout", "all"):
        ids = [k for k in expected if split == "all" or expected[k]["split"] == split]
        failures = [k for k in ids if not old[k].get("rendered")]
        remaining = [k for k in failures if not new[k].get("rendered")]
        result[split] = dict(files=len(ids), original_failures=len(failures),
                             recovered=len(failures)-len(remaining), remaining=len(remaining),
                             rendered=sum(bool(new[k].get("rendered")) for k in ids),
                             pages=sum(expected[k]["pages"] for k in ids))
        for field in ("draws", "texts", "replacement"):
            result[split][field] = [sum(run[k].get(field, 0) for k in ids) for run in (old, new)]
    reasons = Counter()
    for row in new.values():
        if not row.get("rendered"):
            reasons[next((msg for _, stage, msg in row.get("failed", []) if stage == "draw"),
                         row.get("error", "no draw result"))] += 1
    result["first_draw_error"] = dict(reasons.most_common())
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument("--baseline", type=Path, default=BLIND / "native-all.jsonl")
    args = parser.parse_args()
    print(json.dumps(compare(args.run, args.baseline), indent=2))
