#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check a later all-page replay without duplicating the original raster tables."""
import argparse
import json
from pathlib import Path

from report import outcome_digest, validate_measurements
from wild_compare import summary
from wild_complete import check as check_all
from wild_forms import check as check_forms
from wild_scorecard import read
from wild_unicode import check_pair

COHORTS = ("first", "second")
FONTS = ("repaired", "variants")
TEXT = ("text_exact", "chars_compared", "edits", "similarity", "text_by_target", "first_text_diff")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def text_fields(engine):
    return dict(text_chars=engine["text_chars"], text_sha256=engine["text_sha256"],
                comparison={k: engine["vs_pdfjs"][k] for k in TEXT if k in engine["vs_pdfjs"]})


def compact(captures, audits, forms):
    """Only admit complete measured runs with the same pixels and PDF.js output."""
    check_all(*captures, read("full/second-initial.json"))
    for pair in audits.values():
        check_pair(*pair)
    report = dict(schema=1, cohorts={})
    for index, (label, data) in enumerate(zip(COHORTS, captures, strict=True)):
        base = read(f"full/{label}.json")
        changes = {}
        for old, row in zip(base["documents"], data["documents"], strict=True):
            name = row["id"]
            require(name == old["id"], "Different page plan")
            if text_fields(row["native"]) != text_fields(old["native"]):
                changes[name] = text_fields(row["native"])
            for engine in ("native", "wasm", "pdfjs"):
                for k in ("rgba_sha256", "sizes", "white_targets"):
                    require(row[engine].get(k) == old[engine].get(k), f"{name} {engine} changed {k}")
            require(text_fields(row["native"]) == text_fields(row["wasm"]), name+" text parity")
            require(row["pdfjs"]["text_sha256"] == old["pdfjs"]["text_sha256"], name+" reference text")
        run = data["run"]
        raw = {}
        for mode in FONTS:
            measured = audits[mode][index]
            before = read(f"unicode/{label}-{mode}.json")
            require(all(measured[k] == run[k] for k in ("wasm_sha256", "native_sha256", "manifest_sha256")),
                    "Unicode measurement uses a different build or input")
            require(measured["supplied_faces"] == before["supplied_faces"] and
                    measured["documents"] == before["documents"], label+" raw text changed")
            raw[mode] = measured["wasm_text_sha256"]
        report["cohorts"][label] = dict(run=run, original=base["outcomes_sha256"], raw=raw,
                                        changes=changes, outcomes_sha256=data["outcomes_sha256"],
                                        summary=data["summary"])
    check(report, forms)
    return report


def check(report, forms):
    """Rebuild timing-independent output digests from existing data and text differences."""
    require(report["schema"] == 1 and set(report["cohorts"]) == set(COHORTS), "Unknown replay")
    check_forms(forms)
    views = [read(f"browser/{b}-public.json")["documents"] for b in ("chrome", "firefox")]
    references = {mode: [read(f"unicode/{label}-{mode}.json") for label in COHORTS] for mode in FONTS}
    for items in references.values():
        check_pair(*items)
    offset = 0
    for index, label in enumerate(COHORTS):
        record = report["cohorts"][label]
        run = record["run"]
        require(run["native_sha256"] == forms["library"] and run["wasm_sha256"] == forms["wasm"],
                "Form and rendering builds differ")
        base = read(f"full/{label}.json")
        require(outcome_digest(base) == base["outcomes_sha256"] == record["original"], "Wrong raster base")
        for key in ("manifest_sha256", "scope", "rounds", "selection", "pdfjs_zip_sha256", "node_sha256"):
            require(run[key] == base["run"][key], "Changed plan or reference "+key)
        require(record["raw"] == {mode: references[mode][index]["wasm_text_sha256"] for mode in FONTS},
                "Wrong Unicode digests")
        changes = record["changes"]
        require(set(changes) <= {r["id"] for r in base["documents"]}, "Unknown document")
        for row in base["documents"]:
            name = row["id"]
            if name in changes:
                replacement = changes[name]
                require(set(replacement["comparison"]) <= set(TEXT), "Only text statistics may change")
                require(replacement != text_fields(row["native"]), "Redundant change")
                for engine in ("native", "wasm"):
                    result = row[engine]
                    result["text_chars"] = replacement["text_chars"]
                    result["text_sha256"] = replacement["text_sha256"]
                    for k in TEXT:
                        result["vs_pdfjs"].pop(k, None)
                    result["vs_pdfjs"].update(replacement["comparison"])
            for rows in views:
                view = rows[offset]
                require(view["id"] == name and view["sha256"] == row["sha256"], "Browser input mismatch")
                for k in ("rgba", "text"):
                    require(view["direct"][k] == view["worker"][k] ==
                            row["native"][k+"_sha256"] == row["wasm"][k+"_sha256"], name+" "+k)
            offset += 1
        validate_measurements(base["documents"], run, sampled=True)
        require(summary(base["documents"]) == record["summary"] and
                outcome_digest(base) == record["outcomes_sha256"], "Changed replay summary or outcomes")
    require(offset == 1000 and all(len(rows) == offset for rows in views), "Incomplete replay")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, help="Folder with first/second-verified and both text runs")
    parser.add_argument("--forms", type=Path, help="Live XFA audit from the same build")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--check", type=Path)
    args = parser.parse_args()
    if args.check:
        check(json.loads(args.check.read_bytes()), read("forms/irs-forms.json"))
        print("Verified both all-page outcome digests and both raw text configurations")
    elif args.work and args.out and args.forms:
        def inputs(mode):
            return [json.loads((args.work/f"{label}-{mode}.json").read_bytes()) for label in COHORTS]
        proof = compact(inputs("verified"), {k: inputs(k) for k in FONTS}, json.loads(args.forms.read_bytes()))
        args.out.write_bytes((json.dumps(proof, indent=2, sort_keys=True)+"\n").encode())
        print("Verified", sum(r["summary"]["sampled_pages"] for r in proof["cohorts"].values()), "pages")
    else:
        parser.error("Use --check or supply --work, --forms and --out")
