#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the independent Windows page-worker experiment against the public PDF manifest."""

from hashlib import sha256
import json
from math import isfinite
from pathlib import Path
from statistics import median

from check_whole_2000_20261220 import (
    BASE, MANIFEST_SHA, REG_FILES, digest, is_hex_digest, require, utc_timestamp,
)

UPDATED_DLL = "783f4f3dc3a70b906fdc32817507a37e3a4f42c9a98d2b7efad03bd93b3b2cb5"
WORKER_FILES = {
    "workers.tsv": "ad52f0a8ea8c7874c76ba5d4125183bf78f7a4a412620e289ce8ec0fd4a7e87f",
    "workers.json": "9e7b5da0750904b04aa4ded97561f5a31a6f16c3a390067afe0fcfaa73feae70",
    "workers-memory.tsv": "fee13f7e9f7bdf954430ec7519d020bf3002641b75c22be00dc32ae234c2d1fc",
    "workers-input.txt": "eb70b5ae6d231fc96655f5c7cafb093443b96cb628dde8b35075ac688f152ed5"
}


def worker_sample(docs):
    """Eight page-count quantiles per category and eight explicit follow-ups."""
    extra = ["prices-0062", "prices-0200", "rieti-0193", "rieti-0204", "acl24-0104",
             "acl24-0273", "ssaZh-0001", "ssaKo-0001"]
    groups = []
    for category in ("office", "large", "cjk", "science"):
        pool = sorted((d["pages"], d["id"]) for d in docs
                      if d["category"] == category and d["pages"] <= 64 and d["id"] not in extra)
        groups.append([pool[(2*i+1)*len(pool)//16][1] for i in range(8)])
    ids = [key for group in zip(*groups) for key in group] + extra
    index = {d["id"]: d for d in docs}
    require(len(set(ids)) == 40 and sum(index[key]["pages"] for key in ids) == 944, "page sample")
    return [index[key] for key in ids]


def check_workers(folder, docs):
    from csv import reader
    sample = worker_sample(docs)
    for name, value in WORKER_FILES.items():
        require(digest(folder / name) == value, f"worker record changed: {name}")
    meta = json.loads((folder / "workers.json").read_bytes())
    code = Path(__file__).with_name("check_page_workers.cpp")
    require(sha256(code.read_bytes().replace(b"\r\n", b"\n")).hexdigest() == meta["source"] and
            meta["library"] == UPDATED_DLL and meta["font"] == REG_FILES["LiberationSans-Regular.ttf"]
            and meta["affinity"] == 255 and meta["workers_cpu_count"] == 8 and is_hex_digest(meta["probe"])
            and meta["exit_code"] == meta["errors"] == 0 and
            utc_timestamp(meta["start"], "worker start") < utc_timestamp(meta["end"], "worker end"),
            "wrong worker setup")
    data = (folder / "workers.tsv").read_bytes()
    require(sha256(data.replace(b"\n", b"\r\n")).hexdigest() == meta["data"], "Windows TSV digest")
    manifest = "".join(f"{d['id']} {d['pages']}\n" for d in sample).encode("ascii")
    require((folder / "workers-input.txt").read_bytes() == manifest and
            sha256(manifest).hexdigest() == meta["input"], "worker inputs")
    modes = ("serial", "2", "4", "8", "lead2", "lead4", "lead8")
    lines = list(reader(data.decode("ascii").splitlines(), delimiter="\t"))
    require(lines[0] == "id pages round position mode first_ms whole_ms".split() and
            len(lines) == len(sample)*98 + 1, "incomplete worker timings")
    medians = []
    for i, d in enumerate(sample):
        values = {m: [] for m in modes}
        for j in range(98):
            r, pos = divmod(j, 7)
            name = modes[(r + (pos if r < 7 else 6 - pos)) % 7]
            line = lines[1+i*98+j]
            require(len(line) == 7 and line[:5] == [d["id"], str(d["pages"]), str(r+1), str(pos+1), name],
                    "wrong worker rotation")
            first, whole = map(float, line[5:])
            require(0 < first <= whole and isfinite(whole), "bad worker timing")
            values[name].append((first, whole))
        medians.append({m: tuple(map(median, zip(*v))) for m, v in values.items()})
    memory = (folder / "workers-memory.tsv").read_text(encoding="ascii").splitlines()
    require(len(memory) == len(modes)+1 and memory[0].split("\t") ==
            "mode documents pages peak_working_set_bytes peak_commit_bytes".split(), "worker memory")
    summary = {}
    for mode, line in zip(modes, memory[1:]):
        fields = line.split("\t")
        require(fields[:3] == [mode, "40", "944"] and len(fields) == 5, "worker memory order")
        working, commit = map(int, fields[3:])
        require(working > 0 and commit > 0, "invalid peak memory")
        result = dict(peak_working_set=working, peak_commit=commit)
        for cat in ("all", "office", "large", "science", "cjk"):
            subset = [v for d, v in zip(sample, medians) if cat == "all" or d["category"] == cat]
            first = [v[mode][0] / v["serial"][0] for v in subset]
            whole = [v[mode][1] / v["serial"][1] for v in subset]
            result[cat] = dict(documents=len(subset), wins=sum(t < 1 for t in whole),
                               speedup=median(1/t for t in whole), whole_ratio=median(whole),
                               first_ratio=median(first), first_ms=median(v[mode][0] for v in subset),
                               whole_ms=median(v[mode][1] for v in subset))
        summary[mode] = result
    return summary


def main():
    manifest = BASE / "manifest.json"
    require(digest(manifest) == MANIFEST_SHA, "wrong corpus manifest")
    docs = json.loads(manifest.read_bytes())["documents"]
    summary = check_workers(BASE / "page-workers-20261222", docs)
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
