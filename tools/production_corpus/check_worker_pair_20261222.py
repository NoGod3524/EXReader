#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Replay the two Windows worker modes over the complete regression corpus."""

import argparse
from hashlib import sha256
import json
from math import isfinite
from pathlib import Path
from statistics import median

from check_page_workers_20261222 import UPDATED_DLL
from check_whole_2000_20261221 import IMAGE_DLL
from check_whole_2000_20261220 import (
    BASE, GOLDEN_SHA, MANIFEST_SHA, REG_FILES, digest, is_hex_digest, pct, require, utc_timestamp,
)

FILES = {
    "input.txt": "97e9ce5b575f8cbf9259ae8e4dfff5efcadc0def9ae58f909770bf7bd8a49ced",
    "pair.tsv": "e598e08f4993bf33dfd387053623b336ff0af8064d78a6f4e7fd239ba9200c3e",
    "serial.tsv": "52b65d7301410b567e0d8708d351d0f2d89cc9ed9402851b723557bf45477e95",
    "lead4.tsv": "979c9eeb5faf3722434e3f4a0ad1e52a0d51a905c2bf0477117da6552922d618",
    "execution.json": "1865590715014c4ff2cddd2d3436bd5082df81c5429f94af38e2d737698ab12f"
}
IMAGE_FILES = {
    "input.txt": "97e9ce5b575f8cbf9259ae8e4dfff5efcadc0def9ae58f909770bf7bd8a49ced",
    "pair.tsv": "50b4f2aedb02be4b9486f29b7c8af8a6fd40c0591b925cdd09ec6c6b30387487",
    "serial.tsv": "3d74ca5ce039050a1ea422d406a1af8f3db597da55288fac24f3b3670cfadd79",
    "lead4.tsv": "bfe3f5417700d96026cbe84156071feca2c0fd4ac58d031f48bd287d59903afa",
    "execution.json": "83427721d0ff7eee20a7e2a5b6e9d2712e93be2a3cba24ffa530cba82d1a06eb"
}
MODES = ("serial", "lead4")
FIRST = (0, 1, 1, 0, 1, 0, 0, 1)
BY_LENGTH = ((1, 1), (2, 2), (3, 4), (5, 8), (9, 16), (17, 32), (33, 64), (65, 4096))
FOLDER = BASE / "page-workers-20261222" / "corpus"
SOURCE = Path(__file__).with_name("check_page_workers.cpp")


def load_corpus():
    manifest = BASE / "manifest.json"
    gold = BASE / "regression-widefill.jsonl"
    require(digest(manifest) == MANIFEST_SHA and digest(gold) == GOLDEN_SHA, "wrong reference data")
    docs = json.loads(manifest.read_bytes())["documents"]
    rows = [json.loads(l) for l in gold.read_bytes().splitlines()]
    golden = {r["id"]: r for r in rows if "id" in r}
    require(len(docs) == len(golden) == len({d["id"] for d in docs}) == 2000 and
            sum(d["pages"] for d in docs) == 40280, "wrong manifest size")
    for d in docs:
        g = golden[d["id"]]
        require(g["pages"] == g["draws"] == d["pages"] and is_hex_digest(g["rgba"]), d["id"])
    return docs, golden


def read_pairs(lines, docs, golden):
    rows = iter(lines)
    header = "id pages round position mode first_ms whole_ms pdf_sha256 rgba_sha256".split()
    require(next(rows, "").split("\t") == header, "worker pair columns")
    readings = []
    for d in docs:
        key = d["id"]
        values = {name: [] for name in MODES}
        for r, first in enumerate((0,) + FIRST):
            for pos in (0, 1):
                name = MODES[pos ^ first]
                fields = next(rows, "").split("\t")
                require(len(fields) == 9 and fields[:5] ==
                        [key, str(d["pages"]), str(r), str(pos + 1), name], f"{key}: order or mode")
                if not r:
                    require(fields[5:] == ["-", "-", d["sha256"], golden[key]["rgba"]],
                            f"{key}: input or pixels")
                    continue
                first_ms, whole_ms = map(float, fields[5:7])
                require(fields[7:] == ["-", "-"] and 0 < first_ms <= whole_ms and isfinite(whole_ms),
                        f"{key}: invalid timing")
                values[name].append((first_ms, whole_ms))
        readings.append({m: tuple(map(median, zip(*v))) for m, v in values.items()})
    require(next(rows, None) is None, "trailing timing data")
    return readings


def summarize(readings):
    result = {"documents": len(readings)}
    for index, metric in enumerate(("first", "whole")):
        serial = [r["serial"][index] for r in readings]
        lead = [r["lead4"][index] for r in readings]
        result[metric] = dict(
            wins=sum(b < a for a, b in zip(serial, lead)),
            median_speedup=median(a/b for a, b in zip(serial, lead)),
            median_change_percent=100*(median(b/a for a, b in zip(serial, lead)) - 1),
            serial_ms=[pct(serial, q) if q != .5 else median(serial) for q in (.5, .95, .99)],
            lead4_ms=[pct(lead, q) if q != .5 else median(lead) for q in (.5, .95, .99)],
            totals_ms=[sum(serial), sum(lead)],
        )
    return result


def group_results(docs, readings):
    groups = {"all": summarize(readings)}
    for lo, hi in BY_LENGTH:
        groups[f"{lo}-{hi}"] = summarize([v for d, v in zip(docs, readings) if lo <= d["pages"] <= hi])
    for cat in sorted({d["category"] for d in docs}):
        groups[cat] = summarize([v for d, v in zip(docs, readings) if d["category"] == cat])
    return groups


def verify(folder, files=FILES, library=UPDATED_DLL):
    for name, sha in files.items():
        require(digest(folder / name) == sha, f"{name}: wrong file digest")
    docs, golden = load_corpus()
    meta = json.loads((folder / "execution.json").read_bytes())
    order = "".join(f"{d['id']} {d['pages']}\n" for d in docs).encode("ascii")
    require((folder / "input.txt").read_bytes() == order, "worker input order")
    require(meta["input"] == sha256(order).hexdigest() and meta["source"] == digest(SOURCE) and
            meta["library"] == library and meta["font"] == REG_FILES["LiberationSans-Regular.ttf"] and
            meta["affinity"] == 255 and meta["workers_cpu_count"] == 8 and
            is_hex_digest(meta["probe"]), "unexpected reader or host")
    processes = meta["processes"]
    require(len(processes) == 3, "worker process count")
    previous_end = None
    memory = {}
    for name, run in zip(("pair",) + MODES, processes):
        start = utc_timestamp(run["start"], name)
        stop = utc_timestamp(run["end"], name)
        require(start < stop and (previous_end is None or previous_end <= start), "overlapping processes")
        previous_end = stop
        data = (folder / (name + ".tsv")).read_bytes()
        require(run["name"] == name and type(run["id"]) is int and run["id"] > 0 and
                run["exit_code"] == run["errors"] == 0 and
                b"\r" not in data and data.endswith(b"\n") and
                sha256(data.replace(b"\n", b"\r\n")).hexdigest() == run["data"],
                f"{name}: process or Windows output digest")
        if name == "pair":
            readings = read_pairs(data.decode("ascii").splitlines(), docs, golden)
        else:
            fields = data.decode("ascii").rstrip("\n").split("\t")
            require(len(fields) == 5 and fields[:3] == [name, "2000", "40280"],
                    "incorrect memory sample")
            working, commit = map(int, fields[3:])
            require(working > 0 and commit > 0, "invalid memory sample")
            memory[name] = {"peak_resident_bytes": working, "peak_commit_bytes": commit}
    longer = [v for d, v in zip(docs, readings) if d["pages"] >= 5]
    return dict(groups=group_results(docs, readings), memory=memory,
                five_or_more=summarize(longer),
                minimum_speedup_five_or_more=min(v["serial"][1]/v["lead4"][1] for v in longer))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--images", action="store_true", help="check the 98e9c8e image changes")
    if parser.parse_args().images:
        summary = verify(FOLDER.parent / "images", IMAGE_FILES, IMAGE_DLL)
    else:
        summary = verify(FOLDER)
    print(json.dumps(summary, indent=2))
