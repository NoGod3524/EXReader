# SPDX-License-Identifier: MIT
"""Rotate four resident readers over every file in a frozen native panel."""
from argparse import ArgumentParser
from contextlib import ExitStack
from hashlib import sha256
import json
import os
from pathlib import Path
import sys
from time import perf_counter_ns

from independent import reference_inputs
from reference_worker import Reference
from run_benchmark import ROOT, digest, timestamp
from run_native import FONT, Reader


class Pdfium(Reference):
    pdfium = True


class MuPDF(Reference):
    pdfium = False


def verify_inputs(meta, libs, runtime):
    """Check the binaries and fallback font before starting a new timed block."""
    versions, references = reference_inputs()
    paths = [*libs.values(), Path(sys.executable), *references]
    if len({p.name for p in paths}) != len(paths):
        raise ValueError("ambiguous benchmark filenames")
    files = {p.name: [p.stat().st_size, digest(p)] for p in paths}
    if versions != meta["versions"] or files != meta["files"]:
        raise ValueError("benchmark runtime differs from the panel")
    # Older panels recorded the DLLs but omitted the substitute font.
    fallback = digest(runtime / "build/pdfjs" / FONT)
    if fallback != meta.get("fallback_sha256", fallback):
        raise ValueError("fallback font differs from the panel")
    return fallback


def pin_reader_process(cpu):
    """Leave other applications and the launching shell untouched."""
    if cpu < 0:
        raise ValueError("expected a non-negative logical processor")
    if os.name == "nt":
        import ctypes as c
        if cpu >= 8 * c.sizeof(c.c_size_t):
            raise ValueError("processor outside the current group")
        kernel = c.WinDLL("kernel32", use_last_error=True)
        process = c.c_void_p(-1)
        mask, system = c.c_size_t(), c.c_size_t()
        if not kernel.SetProcessAffinityMask(process, c.c_size_t(1 << cpu)):
            raise c.WinError(c.get_last_error())
        if not kernel.GetProcessAffinityMask(process, c.byref(mask), c.byref(system)):
            raise c.WinError(c.get_last_error())
        if mask.value != 1 << cpu:
            raise RuntimeError("unexpected processor mask")
    elif hasattr(os, "sched_setaffinity"):
        os.sched_setaffinity(0, {cpu})
        if os.sched_getaffinity(0) != {cpu}:
            raise RuntimeError("unexpected processor mask")
    else:
        raise RuntimeError("processor affinity is unavailable")


def trial(reader, data, pages, detail=None, regression=None):
    hashes = sha256()
    try:
        start = perf_counter_ns()
        count = reader.open(data)
        elapsed = perf_counter_ns() - start
        bitmap = elapsed
        if count != pages:
            raise ValueError("page count changed")
        for index in range(count):
            if detail is not None:
                reader.bitmap_ns = None
            start = perf_counter_ns()
            width, height, pixels = reader.render(index, 640, None)
            done = perf_counter_ns()
            elapsed += done - start
            if detail is not None:
                if reader.bitmap_ns is None or not start <= reader.bitmap_ns <= done:
                    raise ValueError("missing bitmap timestamp")
                bitmap += reader.bitmap_ns - start
                if index == 0:
                    detail["first"] = elapsed / 1e6
            hashes.update(width.to_bytes(4, "big"))
            hashes.update(height.to_bytes(4, "big"))
            hashes.update(pixels)
            if regression is not None:
                regression.update(f"{index}:{width}:{height}:".encode() + sha256(pixels).digest())
            del pixels
        if detail is not None:
            detail["bitmap"] = bitmap / 1e6
        return elapsed / 1e6, hashes.hexdigest()
    finally:
        reader.close()


def extension(docs, original, block=None):
    """Select a separate panel or one of 22 disjoint blocks of 80 files."""
    groups = {}
    excluded = {row["id"] for row in original}
    for doc in docs.values():
        if doc["id"] not in excluded:
            groups.setdefault((doc["split"], doc["category"]), []).append(doc)
    rows = [d for key in sorted(groups)
            for d in sorted(groups[key], key=lambda item: (item["sha256"], item["id"]))[:10]]
    ids = "".join(d["id"] + "\n" for d in rows).encode()
    if (len(groups) != 20 or len(rows) != 200 or sum(d["pages"] for d in rows) != 3387 or
            sha256(ids).hexdigest() != "7f48c5a1df32eadec8ce99622e7a16c507072b4f411ec76a8ea994c9d842b469"):
        raise ValueError("unexpected extension panel")
    if block is None:
        return rows
    excluded.update(row["id"] for row in rows)
    rest = [d for key in sorted(groups)
            for d in sorted(groups[key], key=lambda item: (item["sha256"], item["id"]))
            if d["id"] not in excluded]
    ids = "".join(d["id"] + "\n" for d in rest).encode()
    if (len(rest) != 1760 or sum(d["pages"] for d in rest) != 36298 or
            sha256(ids).hexdigest() != "28bd24a89ec547df95e917dfed47ced8c2f1990ca01f31d5c5d07efe7bad648b"):
        raise ValueError("unexpected remaining documents")
    return rest[80 * block:80 * (block + 1)]


def main():
    parser = ArgumentParser(description=__doc__)
    for key in ("work", "baseline", "panel", "out"):
        parser.add_argument(key, type=Path)
    parser.add_argument("--cpu", type=int, help="pin all four readers to one logical processor")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--extension", action="store_true",
                       help="time 200 separate documents outside the original 40")
    group.add_argument("--block", type=int, choices=range(22),
                       help="time one block of 80 documents outside the first 240")
    group.add_argument("--focus", nargs="+", metavar="ID",
                       help="time named diagnostic files separately from the frozen panels")
    parser.add_argument("--breakdown", action="store_true",
                        help="also record time to native bitmap and to first RGBA page")
    args = parser.parse_args()
    settings = {}
    if args.cpu is not None:
        pin_reader_process(args.cpu)
        settings["cpu"] = args.cpu
    work, out = args.work.resolve(), args.out.resolve()
    panel = args.panel.read_bytes().replace(b"\r\n", b"\n")
    meta, *rows = map(json.loads, panel.splitlines())
    manifest = (ROOT / "docs/validation/blind-2/manifest.json").read_bytes()
    if sha256(manifest).hexdigest() != meta["manifest"] or len(rows) != 40 or meta["first_page"]:
        raise ValueError("unexpected panel")
    docs = {d["id"]: d for d in json.loads(manifest)["documents"]}
    if args.extension or args.block is not None:
        rows = extension(docs, rows, args.block)
        if args.extension:
            settings["extension"] = True
        else:
            settings["block"] = args.block
    if args.focus:
        if len(set(args.focus)) != len(args.focus) or not set(args.focus) <= docs.keys():
            raise ValueError("expected unique document IDs from the frozen manifest")
        rows = [docs[name] for name in args.focus]
        settings["focus"] = args.focus
    if args.breakdown:
        settings["breakdown"] = True
    libs = {"baseline": args.baseline.resolve(), "native": work / "native/libexreader.dll"}
    settings["fallback_sha256"] = verify_inputs(meta, libs, work / "node")
    os.chdir(work / "node")
    with ExitStack() as stack, out.open("x", encoding="utf8") as stream:
        engines = {}
        for name, ctor in (("baseline", Reader), ("native", Reader), ("pdfium", Pdfium), ("mupdf", MuPDF)):
            engines[name] = ctor(libs.get(name))
            stack.callback(engines[name].destroy)
            engines[name].track_bitmap = args.breakdown
        print(json.dumps(dict(start=timestamp(), panel=sha256(panel).hexdigest(),
                              git=meta["git"], rounds=8, width=640, **settings)), file=stream)
        for i, row in enumerate(rows):
            doc = docs[row["id"]]
            path = (work / "corpus" / doc["file"]).resolve()
            if not path.is_relative_to(work / "corpus") or digest(path) != doc["sha256"]:
                raise ValueError(doc["id"])
            data = path.read_bytes()
            hashes, runs, details = {}, [], []
            regression = sha256() if args.breakdown else None
            keys = list(engines)
            for rep in range(-1, 8):
                offset = (i + rep) % 4
                order = keys[offset:] + keys[:offset]
                if rep >= 4:
                    order.reverse()
                result, times = {}, {}
                for name in order:
                    timing = {} if args.breakdown else None
                    # Cross-check against native_first.py using only the warm-up draw.
                    check = regression if rep == -1 and name == "native" else None
                    ms, rgba = trial(engines[name], data, doc["pages"], timing, check)
                    if timing is not None:
                        times[name] = timing
                    if hashes.setdefault(name, rgba) != rgba:
                        raise ValueError((doc["id"], name, "unstable pixels"))
                    result[name] = ms
                if hashes["baseline"] != hashes["native"]:
                    raise ValueError((doc["id"], "different pixels"))
                if rep >= 0:
                    runs.append(result)
                    if args.breakdown:
                        details.append(times)
            record = dict(id=doc["id"], pages=doc["pages"], hashes=hashes, runs=runs)
            if args.breakdown:
                record["details"] = details
                record["regression_rgba"] = regression.hexdigest()
            print(json.dumps(record), file=stream, flush=True)
        print(json.dumps(dict(end=timestamp())), file=stream)


if __name__ == "__main__":
    main()
