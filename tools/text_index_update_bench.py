#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run the native text-index experiment. No Python SQLite or PDF parser."""
import argparse
import csv
import hashlib
import json
import os
import platform
import random
import shutil
import statistics
import subprocess
import tempfile
import xml.etree.ElementTree as ET
import zipfile
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BOOK = ROOT / "tests/reading_real_e1/inputs/pg2701.epub"
BOOK_SHA = "1bc88e79ef7cf9d5325abe0071e6302265b708df56d3af07db124c81e84197f6"
METHODS = ("replace", "put", "batch", "scan")
METRICS = ("new_bytes", "touched_bytes", "index_open_ms", "open_ms", "discover_ms", "extract_ms",
           "write_ms", "total_ms", "first_ms",
           "visible_ms", "reopen_visible_ms", "retain_ms", "calls", "queued", "wal_bytes", "io_bytes",
           "cache_writes", "sqlite_peak", "peak_rss")


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as src:
        for block in iter(lambda: src.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def revise(book, target, k):
    """Record the editor's own mutation events. The native check re-reads all rows."""
    with zipfile.ZipFile(book) as src:
        opf = "OEBPS/content.opf"
        root = ET.fromstring(src.read(opf))
        items = {i.get("id"): i.get("href") for i in root.findall(".//{*}manifest/{*}item")}
        spine = ["OEBPS/" + items[i.get("idref")] for i in root.findall(".//{*}spine/{*}itemref")
                 if i.get("linear", "yes") != "no"]
        slots = [(2 * j + 1) * len(spine) // (2 * k) for j in range(k)]
        changed = {spine[j] for j in slots}
        if len(spine) != 13 or len(changed) != k:
            raise ValueError("unexpected spine or duplicate edit")
        with zipfile.ZipFile(target, "w") as out:
            for info in src.infolist():
                data = src.read(info)
                if info.filename in changed:
                    if data.count(b"</body>") != 1:
                        raise ValueError(info.filename)
                    data = data.replace(b"</body>", b"<p>EXRdelta</p></body>")
                    ET.fromstring(data)
                out.writestr(info, data)
    return {"slots": slots, "sha256": digest(target)}


def summarize(folder):
    meta = json.loads((folder / "run.json").read_text(encoding="utf-8"))
    groups = {}
    settings = set()
    with (folder / "trials.csv").open(newline="", encoding="utf-8") as f:
        for row in csv.DictReader(f):
            key = (row["case"], int(row["n"]), int(row["k"]), row["method"])
            rounds = groups.setdefault(key, {})
            r = int(row["round"])
            if r in rounds:
                raise ValueError(f"duplicate trial {key} {r}")
            rounds[r] = row
            settings.add((row["sqlite"], row["page_size"], row["sync"]))
    requested = {(case, n, k, m) for case, n, k in meta["cases"] for m in METHODS}
    if groups.keys() != requested or len(settings) != 1:
        raise ValueError("missing cases or inconsistent settings")
    result = []
    for key, rounds in sorted(groups.items()):
        if rounds.keys() != set(range(meta["rounds"] + 1)):
            raise ValueError(f"missing warmup or measured trials {key}")
        rows = [row for r, row in rounds.items() if r]
        med = [statistics.median(float(row[m]) for row in rows) for m in METRICS]
        result.append([*key, *(round(x, 6) for x in med)])
    return [["case", "n", "k", "method", *METRICS], *result]


def run(binary, folder, tmp, rounds, seed, smoke):
    rng = random.Random(seed)
    cases = []
    for n in ([1000] if smoke else [100, 1000, 10000]):
        counts = [0, 1, 3, n // 10, n]
        if not smoke:
            counts += [n // 4, n // 2, 3 * n // 4, 9 * n // 10]
            if n == 1000:
                counts += [950, 990]
        cases.extend(("parts", n, k) for k in sorted(counts))
    for k in (0, 1, 3, 13) if smoke else (0, 1, 3, 6, 10, 12, 13):
        cases.append(("epub", 13, k))
    if digest(BOOK) != BOOK_SHA:
        raise ValueError("unexpected EPUB fixture")
    shutil.copyfile(BOOK, tmp / "old.epub")
    revisions = {k: revise(tmp / "old.epub", tmp / f"new{k}.epub", k)
                 for case, n, k in cases if case == "epub"}
    sources = [ROOT / "src/text_index.c", Path(__file__).resolve(),
               *(ROOT / "tests/text_index_atomic").glob("*.[ch]")]
    meta = {"started": datetime.now(timezone.utc).isoformat(), "platform": platform.platform(),
            "python": platform.python_version(), "logical_cpus": os.cpu_count(),
            "processor": platform.processor(), "binary_sha256": digest(binary),
            "sources": {p.relative_to(ROOT).as_posix(): digest(p) for p in sorted(sources)},
            "seed": seed, "rounds": rounds, "warmup": 1, "cases": cases,
            "book_sha256": BOOK_SHA, "revisions": revisions, "snapshots": {}}

    def observe(method, db, case, n, k):
        cmd = [str(binary), method, db.name, str(n), str(k), str(seed)]
        if case == "epub":
            cmd.extend(["old.epub", f"new{k}.epub", ",".join(map(str, revisions[k]["slots"]))])
        row = json.loads(subprocess.check_output(cmd, cwd=db.parent, text=True))
        expected = {"replace": n + 1, "seed": n + 1, "put": k, "batch": k + int(k > 0), "scan": n + 1}
        if (row["n"], row["k"], row["calls"]) != (n, k, expected[method]):
            raise ValueError(f"unexpected provider activity: {row}")
        if row["queued"] != (row["touched_bytes"] if method == "scan" else 0):
            raise ValueError(f"discovered data mismatch: {row}")
        if not k and method in ("batch", "scan", "put") and (row["wal_bytes"] or row["cache_writes"]):
            raise ValueError(f"empty update wrote pages: {row}")
        row["visible_ms"] = round(row["total_ms"] + row["first_ms"], 6)
        row["reopen_visible_ms"] = round(row["index_open_ms"] + row["visible_ms"], 6)
        return row

    for case, n in sorted({(case, n) for case, n, k in cases}):
        db = tmp / f"{case}-{n}.sqlite"
        row = observe("seed", db, case, n, 0)
        if list(tmp.glob(db.name + "-*")):
            raise ValueError("seed not checkpointed")
        meta["snapshots"][db.name] = {**row, "sha256": digest(db)}
    (folder / "run.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")
    with (folder / "trials.csv").open("x", newline="", encoding="utf-8") as f:
        writer = None
        for r in range(rounds + 1):
            order = cases.copy()
            rng.shuffle(order)
            for case, n, k in order:
                methods = list(METHODS)
                rng.shuffle(methods)
                source = tmp / f"{case}-{n}.sqlite"
                snapshot = meta["snapshots"][source.name]
                for method in methods:
                    with tempfile.TemporaryDirectory(dir=tmp) as work:
                        db = Path(work) / "trial.sqlite"
                        shutil.copyfile(source, db)
                        if digest(db) != snapshot["sha256"]:
                            raise ValueError("copy differs from closed seed")
                        for name in ("old.epub", f"new{k}.epub") if case == "epub" else ():
                            shutil.copyfile(tmp / name, db.parent / name)
                            if digest(db.parent / name) != (BOOK_SHA if name == "old.epub" else revisions[k]["sha256"]):
                                raise ValueError("revision differs from recorded edit")
                        row = observe(method, db, case, n, k)
                    if any(row[key] != snapshot[key] for key in ("bytes", "sqlite", "sync", "page_size")):
                        raise ValueError("trial configuration changed")
                    data = {"round": r, "case": case, "method": method, **row}
                    if not writer:
                        writer = csv.DictWriter(f, list(data), lineterminator="\n")
                        writer.writeheader()
                    writer.writerow(data)
                    f.flush()
                print(f"round {r}/{rounds}: {case} {n}/{k} OK", flush=True)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path)
    p.add_argument("--out", required=True, type=Path, help="new directory for raw data and medians")
    p.add_argument("--seed", type=int, default=29017)
    p.add_argument("--rounds", type=int, default=7, help="measured rounds after one warmup")
    p.add_argument("--smoke", action="store_true", help="only 1000 parts and real EPUB, one measured round")
    p.add_argument("--check", action="store_true", help="recompute and verify an existing summary only")
    args = p.parse_args()
    summary = args.out / "medians.csv"
    if args.check:
        with summary.open(newline="", encoding="utf-8") as f:
            if list(csv.reader(f)) != [[str(v) for v in row] for row in summarize(args.out)]:
                raise ValueError("medians differ")
        print("All groups, warmups, repetitions and medians verified")
        return
    if not args.binary or not args.binary.is_file() or args.rounds < 1 or not 0 <= args.seed <= 10**9:
        p.error("provide an existing --binary, positive --rounds and 0..1000000000 --seed")
    args.out.mkdir(parents=True)
    with tempfile.TemporaryDirectory(prefix="exr-index-") as tmp:
        run(args.binary.resolve(), args.out, Path(tmp), 1 if args.smoke else args.rounds, args.seed, args.smoke)
    with summary.open("x", newline="", encoding="utf-8") as f:
        csv.writer(f, lineterminator="\n").writerows(summarize(args.out))


if __name__ == "__main__":
    main()
