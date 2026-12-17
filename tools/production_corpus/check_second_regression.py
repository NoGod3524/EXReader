# SPDX-License-Identifier: MIT
"""Validate the fixed cohort from the second public census, including former holdouts."""
from hashlib import sha256
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[2]
BASE = ROOT / "docs/validation/blind-2"


# Chronological, pixel-exact follow-ups. Each entry pins the candidate
# source and its paired reference DLL name for both evidence checks.
EXACT_RUNS = {
    "profile": ("1d2e8e1f1bf18c3b0f09598bca6bbc340f43e8cb", "base18.dll"),
    "tail": ("d28084aee77eb067d895a81d5be2c76054f5be6f", "base22.dll"),
    "throughput": ("ad59aaec5f5b26cce9e53e85a5b0dbc26f8f2963", "base23.dll"),
    "groups": ("fa26de5c32f150125e3aa8b7a2a03f3c37eb7b8e", "base24.dll"),
    "curves": ("15c6fd9a0972a9f03b2a2a78dd9be08cb31bea0e", "base25.dll"),
    "fontreuse": ("88cef799ef4925f1fa5c039665cca42a50f420b0", "base26.dll"),
    "texels": ("30fe0f5d513c0d492efa0964d3b083ff6e6c356c", "base27.dll"),
    "glyphs": ("ab3eb377a5cb5e423c25f34d040a2716f0610aba", "base28.dll"),
    "paintreuse": ("f80e4d3743756778e1e99f64af753e7b0b6a6681", "base29.dll"),
    "sampling": ("90c2a3deb7ec3008265dae6892e37b9eb820d064", "base30.dll"),
    "typeset": ("08dad3a8bc48208bbbb97f92868888c758ea3ef4", "base31.dll"),
    "bookfaces": ("e9ce7b154f7175ad188d565e6c30574004f6035f", "base32.dll"),
    "colorrows": ("954b7fde30a0e570199898d7bf50902d871e8d92", "base33.dll"),
    "fax": ("b3edebca4ea112b1672347ef77dd6c6a9b2e6074", "base34.dll"),
    "translations": ("68adfbbcb3e2bb5a9b26085097c0dace2a20a95a", "base35.dll"),
    "papers": ("9898391332f8fc4efc41eda04ddf5f2742f3718b", "base36.dll"),
    "plots": ("07295ad975663f54d65f29847b4e61f8a730398b", "base37.dll"),
    "rgbmatrix": ("5e31dfa45fc20c49f934518742b7bdc6d84fd4bc", "base38.dll"),
    "edgefill": ("1d350d198026427b8fe12eac73869b13caa645bb", "base40.dll"),
    "turnrows": ("802c615b84b2282718e79a8b66166f275fedbb99", "base41.dll"),
    "widefill": ("06833431c733461e1bad2c0475bfbb14123196d5", "base42.dll"),
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def verify(path, stage="compatibility"):
    full = stage != "compatibility"
    exact = stage in EXACT_RUNS
    performance = stage == "performance" or exact
    baseline = (BASE / "native-all.jsonl").read_bytes()
    manifest = (BASE / "manifest.json").read_bytes()
    original = [json.loads(line) for line in baseline.splitlines()[1:-1]]
    expected = {item["id"] for item in original if not item.get("rendered")}
    documents = json.loads(manifest)["documents"]
    cohort = [item for item in documents if item["id"] in expected]
    require(len(original) == 2000 and len(cohort) == len(expected) == 121, "unexpected cohort")
    require(sum(item["split"] == "holdout" for item in cohort) == 18, "former holdout count")
    meta, *rows, end = map(json.loads, path.read_bytes().splitlines())
    if full:
        cohort = documents
        expected = {item["id"] for item in documents}
        require(len(expected) == 2000 and meta["scope"] == "blind-2", "full cohort")
        engine = {
            "text": "f6041eda0324723d7fabec1657708abf2d0ed3a3",
            "performance": "d9511491dda120fc3a420a43672828fdeae867fe",
            **{name: build[0] for name, build in EXACT_RUNS.items()},
        }[stage]
        require(meta["engine_source"] == engine, "engine revision")
    else:
        require(meta["baseline_sha256"] == sha256(baseline).hexdigest(), "baseline changed")
        require(meta["scope"] == "blind-2-regression-failures", "scope")
    require(meta["files"]["manifest.json"] == sha256(manifest).hexdigest(), "manifest changed")
    require(meta["independent"] is False, "regression label")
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
        if full:
            require(r["replacement"] == int(name == "acl24-0185"), name)
        replacements += r["replacement"]
        white += len(r["white_pages"])
    if full:
        require(pages == 40280, "total pages")
        previous_log = "regression-all.jsonl" if performance else "regression-121.jsonl"
        if exact:
            stages = ["final", *EXACT_RUNS]
            previous_log = f"regression-{stages[stages.index(stage) - 1]}.jsonl"
        previous = [json.loads(line) for line in (BASE / previous_log).read_bytes().splitlines()[1:-1]]
        changed = [r["id"] for r in previous if results[r["id"]]["rgba"] != r["rgba"]]
        if performance:
            panel_name = f"native-{stage}.jsonl" if exact else "native-final.jsonl"
            panel = json.loads((BASE / panel_name).read_bytes().splitlines()[0])
            require(meta["engine_source"] == panel["git"], "panel source")
            require(meta["files"]["libexreader.dll"] == panel["files"]["libexreader.dll"][1], "panel DLL")
            for r in previous:
                current = results[r["id"]]
                require(current["text"] == r["text"], r["id"] + " text changed")
                require(current["white_pages"] == r["white_pages"], r["id"] + " white pages changed")
            if exact:
                require(not changed, f"pixel differences after optimization: {changed}")
                print("All 2,000 pixel and text hashes match the previous full run")
            else:
                print(f"{len(changed)} documents changed pixels after font raster changes")
        else:
            require(not changed, f"render changes since compatibility fixes: {changed}")
    print(f"{len(rows)} files, {pages} pages, {white} white pages, {replacements} U+FFFD")


if __name__ == "__main__":
    verify(Path(sys.argv[1]) if len(sys.argv) > 1 else BASE / "regression-121.jsonl")
    if len(sys.argv) == 1:
        verify(BASE / "regression-all.jsonl", "text")
        verify(BASE / "regression-final.jsonl", "performance")
        for name in EXACT_RUNS:
            verify(BASE / f"regression-{name}.jsonl", name)
