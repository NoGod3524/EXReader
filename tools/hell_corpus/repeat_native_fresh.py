# SPDX-License-Identifier: MIT
"""Recheck whole documents in alternating pairs of fresh native processes."""
from argparse import ArgumentParser
import csv
import json
from pathlib import Path
import tempfile

from independent import run_one
from repeat_whole import pin_reader_process
from run_benchmark import ROOT, digest


def main():
    parser = ArgumentParser(description=__doc__)
    for key in ("work", "baseline", "panel", "out"):
        parser.add_argument(key, type=Path)
    parser.add_argument("documents", nargs="+", help="IDs from a whole-document native panel")
    parser.add_argument("--cpu", type=int, help="repeat the default experiment on this logical processor")
    parser.add_argument("--pairs", type=int, default=6)
    args = parser.parse_args()
    if args.pairs <= 0 or args.pairs % 2:
        parser.error("an even number of pairs is needed to balance launch order")
    ids = args.documents
    work = args.work.resolve()
    manifest = ROOT / "docs/validation/blind-2/manifest.json"
    meta, *rows = map(json.loads, args.panel.read_bytes().splitlines())
    if meta["first_page"] or meta["per_group"] != 2 or digest(manifest) != meta["manifest"]:
        parser.error("expected the two-per-group whole-document panel with the same manifest")
    samples = {row["id"]: row["runs"] for row in rows}
    docs = {doc["id"]: doc for doc in json.loads(manifest.read_bytes())["documents"]}
    if len(ids) != len(set(ids)) or not set(ids) <= (samples.keys() & docs.keys()):
        parser.error("expected distinct IDs from the panel")
    libs = {"baseline": args.baseline.resolve(), "native": work / "native/libexreader.dll"}
    for library in libs.values():
        if digest(library) != meta["files"][library.name][1]:
            raise ValueError(library.name)
    fields = ("pages", "rgba_sha256", "text_sha256")
    cpus = [None] if args.cpu is None else [None, args.cpu]
    with args.out.open("x", encoding="ascii", newline="") as out:
        writer = csv.writer(out, lineterminator="\n")
        writer.writerow(("document", "cpu", "pair", "order", "build", "open1_ms", "render1_ms",
                         "open2_ms", "render2_ms", "peak_mib"))
        for cpu in cpus:
            if cpu is not None:
                pin_reader_process(cpu)
            for pair in range(args.pairs):
                for index in range(len(ids)):
                    slot = (index + pair) % len(ids)
                    name = ids[slot]
                    doc = dict(docs[name], tile=None)
                    source = (work / "corpus" / doc["file"]).resolve()
                    if not source.is_relative_to(work / "corpus") or digest(source) != doc["sha256"]:
                        raise ValueError(name)
                    order = list(libs)
                    if (slot + pair) % 2:
                        order.reverse()
                    for rank, build in enumerate(order, 1):
                        with tempfile.TemporaryDirectory(dir=work) as tmp:
                            row = run_one("native", Path(tmp) / build, doc, source, work / "node",
                                          None, libs[build])[0]
                        if (row.get("errors") or not row["rendered"] or not row["text_ok"] or
                                len(row["timings"]) != 2 or any(row[key] != samples[name][build][key]
                                                               for key in fields)):
                            raise ValueError((name, build, row.get("errors")))
                        writer.writerow((name, "default" if cpu is None else cpu, pair + 1, rank, build,
                                         *row["timings"][0], *row["timings"][1], row["peak_mib"]))
                        out.flush()


if __name__ == "__main__":
    main()
