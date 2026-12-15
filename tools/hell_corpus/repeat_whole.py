# SPDX-License-Identifier: MIT
"""Rotate four resident readers over every file in a frozen native panel."""
from argparse import ArgumentParser
from contextlib import ExitStack
from hashlib import sha256
import json
import os
from pathlib import Path
from time import perf_counter_ns

from reference_worker import Reference
from run_benchmark import ROOT, digest, timestamp
from run_native import Reader


class Pdfium(Reference):
    pdfium = True


class MuPDF(Reference):
    pdfium = False


def trial(reader, data, pages):
    hashes = sha256()
    try:
        start = perf_counter_ns()
        count = reader.open(data)
        elapsed = perf_counter_ns() - start
        if count != pages:
            raise ValueError("page count changed")
        for index in range(count):
            start = perf_counter_ns()
            width, height, pixels = reader.render(index, 640, None)
            elapsed += perf_counter_ns() - start
            hashes.update(width.to_bytes(4, "big"))
            hashes.update(height.to_bytes(4, "big"))
            hashes.update(pixels)
            del pixels
        return elapsed / 1e6, hashes.hexdigest()
    finally:
        reader.close()


def main():
    parser = ArgumentParser(description=__doc__)
    for key in ("work", "baseline", "panel", "out"):
        parser.add_argument(key, type=Path)
    args = parser.parse_args()
    work, out = args.work.resolve(), args.out.resolve()
    panel = args.panel.read_bytes().replace(b"\r\n", b"\n")
    meta, *rows = map(json.loads, panel.splitlines())
    manifest = (ROOT / "docs/validation/blind-2/manifest.json").read_bytes()
    if sha256(manifest).hexdigest() != meta["manifest"] or len(rows) != 40 or meta["first_page"]:
        raise ValueError("unexpected panel")
    docs = {d["id"]: d for d in json.loads(manifest)["documents"]}
    libs = {"baseline": args.baseline.resolve(), "native": work / "native/libexreader.dll"}
    for lib in libs.values():
        if digest(lib) != meta["files"][lib.name][1]:
            raise ValueError(lib.name)
    os.chdir(work / "node")
    with ExitStack() as stack, out.open("x", encoding="utf8") as stream:
        engines = {}
        for name, ctor in (("baseline", Reader), ("native", Reader), ("pdfium", Pdfium), ("mupdf", MuPDF)):
            engines[name] = ctor(libs.get(name))
            stack.callback(engines[name].destroy)
        print(json.dumps(dict(start=timestamp(), panel=sha256(panel).hexdigest(),
                              git=meta["git"], rounds=8, width=640)), file=stream)
        for i, row in enumerate(rows):
            doc = docs[row["id"]]
            path = (work / "corpus" / doc["file"]).resolve()
            if not path.is_relative_to(work / "corpus") or digest(path) != doc["sha256"]:
                raise ValueError(doc["id"])
            data = path.read_bytes()
            hashes, runs = {}, []
            keys = list(engines)
            for rep in range(-1, 8):
                offset = (i + rep) % 4
                order = keys[offset:] + keys[:offset]
                if rep >= 4:
                    order.reverse()
                result = {}
                for name in order:
                    ms, rgba = trial(engines[name], data, doc["pages"])
                    if hashes.setdefault(name, rgba) != rgba:
                        raise ValueError((doc["id"], name, "unstable pixels"))
                    result[name] = ms
                if hashes["baseline"] != hashes["native"]:
                    raise ValueError((doc["id"], "different pixels"))
                if rep >= 0:
                    runs.append(result)
            print(json.dumps(dict(id=doc["id"], pages=doc["pages"], hashes=hashes, runs=runs)),
                  file=stream, flush=True)
        print(json.dumps(dict(end=timestamp())), file=stream)


if __name__ == "__main__":
    main()
