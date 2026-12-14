# SPDX-License-Identifier: MIT
"""Offline consistency checks for the combined evaluation branch. No rebuild."""
from hashlib import sha256
import json
from pathlib import Path
from production_corpus.review import ROOT, MANIFEST, load, summarize, check


def read(name):
    return json.loads((ROOT/name).read_bytes())


def verify():
    report = read("production-readiness.json")
    task_ids = {f"{prefix}{i}" for prefix, count in zip("ABCDEFG", (4, 3, 5, 4, 3, 3, 4))
                for i in range(1, count+1)}
    check(set(report["workstream_tasks"]) == task_ids, "workstreams")
    for key, item in report["workstream_tasks"].items():
        check(item["status"] in ("VERIFIED", "PARTIALLY_VERIFIED", "BLOCKED",
                                 "NOT_IMPLEMENTED", "NOT_APPLICABLE"), key)
        check((ROOT.parents[1]/item["evidence"]).is_file(), key)
    check(sum(report["weights"].values()) == 100, "weights")
    expected = report["checks"]
    summary = summarize()
    check(summary == read("panel-summary.json"), "changed comparison")
    panel = expected["panel"]
    for engine, n in panel["complete"].items():
        check(summary[engine]["complete"] == n, engine)
    _, *measurements = load("panel.jsonl")
    check(len(measurements) == panel["total_docs"], "panel size")
    for row in measurements:
        left, right = (row["runs"][k] for k in ("native", "wasm"))
        for key in ("rendered", "text_ok", "rgba_sha256", "text_sha256"):
            check(left.get(key) == right.get(key), f'{row["id"]} {key}')
    for group, key in [("all", "native_all_pages"), ("holdout", "holdout")]:
        totals = summary[group]["totals"]
        check((totals["rendered_files"], totals["files"]) ==
              (expected[key]["complete" if group == "holdout" else "complete_docs"],
               expected[key]["total" if group == "holdout" else "total_docs"]), group)
    check((summary["all"]["totals"]["rendered_pages"], summary["all"]["totals"]["expected_pages"]) ==
          (expected["native_all_pages"]["pass"], expected["native_all_pages"]["total"]), "pages")
    meta, *rows, end = load("blind/native-first.jsonl")
    check(meta["files"]["manifest.json"] == sha256(MANIFEST.read_bytes()).hexdigest(), "first PDF set")
    check(end["end"] and len(rows) == expected["first_page"]["total"] and
          {r["id"] for r in rows} == {r["id"] for r in read(MANIFEST)["documents"]}, "first IDs")
    check(sum(r.get("rendered", False) for r in rows) == expected["first_page"]["pass"], "first pages")
    files = read("books/manifest.json")["documents"]
    books = load("books/dart-import.jsonl")[8:]
    check([r["file"] for r in files] == [r["file"] for r in books], "EPUB order")
    check(len(books) == expected["epub_import"]["total"] and
          sum(r.get("characters", 0) > 0 for r in books) == expected["epub_import"]["nonempty"], "EPUB outcomes")
    win = read("windows-candidate.json")
    check(win["engine"] == report["base"] == meta["engine_source"], "engine")
    check(win["binaries"]["native/libexreader.dll"] == meta["files"]["libexreader.dll"] ==
          load("blind/native-all.jsonl")[0]["files"]["libexreader.dll"], "DLL mismatch")
    check(len(win["rows"]) == expected["windows_ctest"]["total"] == expected["windows_ctest"]["pass"] and
          len({r[0] for r in win["rows"] if r[1] == "run"}) == len(win["rows"]) and
          all(win["ctest"][k] == "0" for k in ("skipped", "disabled", "failures")), "CTest")
    check(len(read("../../tools/abi/contract.json")["symbols"]) == expected["windows_abi"]["frozen"], "ABI")
    check(read("reader-display.json")["wasm"] == sha256((ROOT.parents[1]/"wasm/exreader.wasm").read_bytes()).hexdigest(),
          "browser binary")
    print("Evidence consistent. This check does not authorize publication.")


if __name__ == "__main__":
    verify()
