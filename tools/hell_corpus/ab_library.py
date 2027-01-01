#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Paired timing of two EXReader libraries on the same PDFs.

Every sample is a fresh process, and the order of the two libraries alternates.
The pixels and the text of all pages must be identical, unless --allow-changes
is given. Results go to standard output. No files are written.

--corpus checks the locked wild PDFs under WORK/corpus instead, once per
library. It reports only documents that fail or differ.
"""
import argparse
import ctypes as c
from hashlib import sha256
import json
import os
from pathlib import Path
from statistics import geometric_mean, median
import subprocess
import sys
from time import perf_counter
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "showcase"))
from native import Bitmap, Error, FONT, FontInput, OpenOptions, Page  # noqa: E402

STAGES = ("open", "first", "render", "text")


def worker(library, path, width):
    data = path.read_bytes()
    with ZipFile(ROOT / "showcase/pdfjs.zip") as archive:
        fallback = archive.read(FONT)
    if os.name == "nt":
        os.add_dll_directory(str(library.parent))
    lib = c.CDLL(str(library))
    ptr, size, err = c.c_void_p, c.c_size_t, c.POINTER(Error)
    lib.exr_font_create.argtypes = [c.POINTER(FontInput), size, c.POINTER(ptr), err]
    lib.exr_fixed_open_memory.argtypes = [c.c_int, c.c_char_p, size, c.POINTER(OpenOptions), c.POINTER(ptr), err]
    lib.exr_fixed_pages.argtypes = [ptr, c.POINTER(size)]
    lib.exr_fixed_pages.restype = c.POINTER(Page)
    lib.exr_fixed_render.argtypes = [ptr, size, c.c_double, ptr, c.POINTER(Bitmap), err]
    lib.exr_fixed_load_text.argtypes = [ptr, size, ptr, c.POINTER(ptr), err]
    lib.exr_fixed_text_string.argtypes = [ptr, c.POINTER(size)]
    lib.exr_fixed_text_string.restype = ptr
    lib.exr_bitmap_free.argtypes = [c.POINTER(Bitmap)]
    lib.exr_fixed_text_free.argtypes = [ptr]
    lib.exr_bitmap_free.restype = lib.exr_fixed_text_free.restype = None
    error, font, doc, count = Error(), ptr(), ptr(), size()

    def check(status):
        if status:
            raise ValueError(error.message.decode("utf-8", "replace") or f"status {status}")

    check(lib.exr_font_create(c.byref(FontInput(fallback, len(fallback), 0)), 1, c.byref(font), c.byref(error)))
    options = OpenOptions(size=c.sizeof(OpenOptions), font=font)
    pixels, text, times = sha256(), sha256(), dict.fromkeys(STAGES, 0.0)
    start = perf_counter()
    check(lib.exr_fixed_open_memory(8, data, len(data), c.byref(options), c.byref(doc), c.byref(error)))
    pages = lib.exr_fixed_pages(doc, c.byref(count))
    times["open"] = perf_counter() - start
    for index in range(count.value):
        g, bitmap = pages[index].geometry, Bitmap()
        axis = 1 if g.rotation % 180 else 0
        scale = width / ((g.bounds[axis + 2] - g.bounds[axis]) * g.unit_scale)
        start = perf_counter()
        check(lib.exr_fixed_render(doc, index, scale, None, c.byref(bitmap), c.byref(error)))
        times["render"] += perf_counter() - start
        if not index:
            times["first"] = times["open"] + times["render"]
        pixels.update(f"{bitmap.width}x{bitmap.height}".encode())
        row = bitmap.width * bitmap.channels
        for y in range(bitmap.height):
            pixels.update((c.c_ubyte * row).from_address(bitmap.pixels + y * bitmap.stride))
        lib.exr_bitmap_free(c.byref(bitmap))
    for index in range(count.value):
        layer, length = ptr(), size()
        start = perf_counter()
        check(lib.exr_fixed_load_text(doc, index, None, c.byref(layer), c.byref(error)))
        times["text"] += perf_counter() - start
        address = lib.exr_fixed_text_string(layer, c.byref(length))
        text.update(length.value.to_bytes(8, "little"))
        text.update(c.string_at(address, length.value) if length.value else b"")
        lib.exr_fixed_text_free(layer)
    # The process ends here, so the document and font need no release.
    print(json.dumps(dict(pages=count.value, pixels_key=pixels.hexdigest(), text_key=text.hexdigest(),
                          **{k: v * 1000 for k, v in times.items()})))


def sample(library, path, width):
    args = [sys.executable, "-B", __file__, "--worker", str(library), str(path), "--width", str(width)]
    done = subprocess.run(args, capture_output=True, text=True, check=False)
    if done.returncode:
        raise SystemExit(f"{library}: {path}: {done.stderr.strip().splitlines()[-1]}")
    return json.loads(done.stdout)


def check_corpus(libraries, work, width, first, last, jobs):
    from concurrent.futures import ThreadPoolExecutor
    from wild_fetch import load_rows
    here = Path(__file__).resolve().parent / "wild"
    rows = [row for name in ("manifest.json", "holdout/manifest.json") for row in load_rows(here / name)]
    rows = rows[first:last]

    def run(job):
        index, row = job
        out = [None, None]
        for which in (0, 1) if index % 2 == 0 else (1, 0):
            try:
                out[which] = sample(libraries[which], work / "corpus" / row["path"], width)
            except SystemExit as exc:
                out[which] = str(exc).rsplit(": ", 1)[-1]
        return row, out

    times, ratios = [dict.fromkeys(STAGES, 0.0) for _ in libraries], {k: [] for k in STAGES}
    pages = same = 0
    notes = []
    with ThreadPoolExecutor(jobs) as pool:
        for row, out in pool.map(run, enumerate(rows)):
            if not all(isinstance(r, dict) for r in out):
                notes.append((row["id"], *("ok" if isinstance(r, dict) else r for r in out)))
                print(*notes[-1], flush=True)
                continue
            pages += out[0]["pages"]
            kinds = [k for k in ("pixels", "text") if out[0][k + "_key"] != out[1][k + "_key"]]
            same += not kinds
            if kinds:
                notes.append((row["id"], "different", *kinds))
                print(*notes[-1], flush=True)
            for stage in STAGES:
                ratios[stage].append(out[1][stage] / out[0][stage])
                for total, r in zip(times, out):
                    total[stage] += r[stage]
    print(f"documents {first} to {first + len(rows)}: {pages} pages, {same} identical, {len(notes)} noted")
    for stage in STAGES:
        old, new = (t[stage] / 1000 for t in times)
        print(f"{stage:8} total {old:8.2f} s {new:8.2f} s, median ratio {median(ratios[stage]):.3f}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("libraries", nargs=2, type=Path, metavar="LIBRARY", help="baseline, then candidate")
    parser.add_argument("files", nargs="*", type=Path, metavar="PDF")
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--width", type=int, default=640)
    parser.add_argument("--allow-changes", action="store_true", help="report different output without failing")
    parser.add_argument("--corpus", type=Path, metavar="WORK", help="QA folder of the locked wild PDFs")
    parser.add_argument("--range", nargs=2, type=int, default=(0, 1000), metavar=("FIRST", "LAST"))
    parser.add_argument("--jobs", type=int, default=2, help="parallel corpus documents")
    args = parser.parse_args()
    libraries = [p.resolve() for p in args.libraries]
    if bool(args.corpus) == bool(args.files):
        parser.error("provide PDF files or --corpus")
    if args.corpus:
        check_corpus(libraries, args.corpus, args.width, *args.range, args.jobs)
        return
    ratios, changed = {k: [] for k in STAGES}, []
    print(f"{'document':28}{'pages':>6}" + "".join(f"{k + ' ms':>20}{'ratio':>7}" for k in STAGES))
    for path in args.files:
        runs = ([], [])
        for turn in range(args.rounds):
            for which in (0, 1) if turn % 2 == 0 else (1, 0):
                runs[which].append(sample(libraries[which], path, args.width))
        line = f"{path.stem[:27]:28}{runs[0][0]['pages']:6}"
        for stage in STAGES:
            old, new = ([r[stage] for r in side] for side in runs)
            ratio = median(b / a for a, b in zip(old, new))
            ratios[stage].append(ratio)
            line += f"{median(old):10.2f}{median(new):10.2f}{ratio:7.3f}"
        kinds = [k for k in ("pixels", "text") if len({r[k + "_key"] for side in runs for r in side}) > 1]
        if kinds:
            changed.append(path.name)
            line += "  different " + " and ".join(kinds)
        print(line, flush=True)
    print(f"{'geometric mean':34}" + "".join(f"{geometric_mean(ratios[k]):27.3f}" for k in STAGES))
    if changed and not args.allow_changes:
        raise SystemExit(f"{len(changed)} documents differ: {', '.join(changed)}")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--worker"]:
        worker(Path(sys.argv[2]), Path(sys.argv[3]), int(sys.argv[5]))
    else:
        main()
