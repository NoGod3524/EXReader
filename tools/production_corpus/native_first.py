# SPDX-License-Identifier: MIT
"""Read-only native first-page census. Keep the original JSONL even on error."""
from hashlib import sha256
import json
import multiprocessing as mp
import os
from pathlib import Path
import platform
import subprocess
import sys
from time import perf_counter
from concurrent.futures import ThreadPoolExecutor

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/hell_corpus"))
from run_native import FONT, Reader
from run_benchmark import build_info, cpu_name, digest, timestamp

LANES = 3
TIMEOUT = 30


def all_pages(engine, n, result):
    pixels, strings = sha256(), sha256()
    result.update(draws=0, texts=0, replacement=0, failed=[], white_pages=[])
    for page in range(n):
        for stage in ("draw", "text"):
            try:
                if stage == "draw":
                    w, h, digest, white = engine.render_digest(page, 640)
                    pixels.update(f"{page}:{w}:{h}:".encode() + digest)
                    result["draws"] += 1
                    if white:
                        result["white_pages"].append(page + 1)
                else:
                    text = engine.text(page)
                    strings.update(f"{page}:".encode() + sha256(text.encode()).digest())
                    result["texts"] += 1
                    result["replacement"] += text.count("\ufffd")
            except ValueError as exc:
                result["failed"].append([page + 1, stage, str(exc)])
    result.update(rendered=result["count_match"] and result["draws"] == n,
                  rgba=pixels.hexdigest(), text=strings.hexdigest())


def worker(channel, work, library):
    os.chdir(work / "node")
    engine = Reader(library)
    try:
        while (item := channel.recv()) is not None:
            result = {"opened": False, "rendered": False}
            try:
                data = (work / "corpus" / item["file"]).read_bytes()
                if sha256(data).hexdigest() != item["sha256"]:
                    raise ValueError("input mismatch")
                try:
                    n = engine.open(data)
                    result.update(opened=True, pages=n, count_match=n == item["pages"])
                    if item.get("all_pages"):
                        all_pages(engine, n, result)
                        channel.send(result)
                        continue
                    w, h, rgba = engine.render(0, 640, None)
                    result.update(rendered=True, width=w, height=h,
                                  rgba=sha256(rgba).hexdigest(), white=rgba.count(255) == len(rgba))
                    text = engine.text(0)
                    result.update(chars=len(text), replacement=text.count("\ufffd"),
                                  text=sha256(text.encode()).hexdigest())
                finally:
                    engine.close()
            except (ValueError, OSError) as exc:
                result["error"] = str(exc).replace(str(work), "<work>")
            channel.send(result)
    finally:
        engine.destroy()


def lane(index, rows, work, lib, emit):
    proc = None
    try:
        for row in rows:
            if proc is None:
                channel, other = mp.Pipe()
                proc = mp.Process(target=worker, args=(other, work, lib))
                proc.start()
                other.close()
            try:
                start = perf_counter()
                channel.send(row)
                if not channel.poll(TIMEOUT):
                    raise TimeoutError()
                response = channel.recv()
            except (OSError, EOFError) as exc:
                if proc.is_alive():
                    proc.terminate()
                proc.join()
                response = dict(error=type(exc).__name__, exitcode=proc.exitcode)
                proc = None
                channel.close()
            emit(dict(id=row["id"], split=row["split"], lane=index,
                      elapsed_ms=round(1000*(perf_counter()-start), 2), **response))
    finally:
        if proc:
            channel.send(None)
            proc.join()
            channel.close()
            if proc.exitcode:
                raise RuntimeError("worker teardown failed")


def main():
    work, out = map(lambda s: Path(s).resolve(), sys.argv[1:3])
    regression = sys.argv[4:] == ["--fresh", "--all-pages", "--regression-failures"]
    fresh = regression or sys.argv[4:] in (["--fresh"], ["--fresh", "--all-pages"])
    flags = sys.argv[5:] if fresh else sys.argv[4:]
    manifest = ROOT / "docs/validation" / ("blind-2" if fresh else "blind") / "manifest.json"
    rows = json.loads(manifest.read_bytes())["documents"]
    if not regression and flags not in ([], ["--all-pages"], ["--all-pages", "--diagnostic-failures"]):
        raise SystemExit("Expected WORK OUT ENGINE_SHA [--fresh] [--all-pages [--diagnostic-failures]]")
    if fresh:
        if len(rows) != 2000 or len({r["sha256"] for r in rows}) != 2000:
            raise ValueError("Fresh census requires 2,000 distinct inputs")
        if [sum(r["split"] == s for r in rows) for s in ("diagnostic", "holdout")] != [1600, 400]:
            raise ValueError("Invalid fresh split")
        for row in rows:
            if Path(row["file"]).name != row["file"] or row["file"] != row["id"] + ".pdf":
                raise ValueError("Invalid input filename")
    diagnostic = "--diagnostic-failures" in sys.argv
    if regression:
        baseline = manifest.with_name("native-all.jsonl")
        previous = [json.loads(line) for line in baseline.read_bytes().splitlines()[1:-1]]
        ids = {r["id"] for r in previous if not r.get("rendered")}
        rows = [r for r in rows if r["id"] in ids]
        if len(ids) != 121 or len(rows) != len(ids) or sum(r["split"] == "holdout" for r in rows) != 18:
            raise ValueError("Unexpected second census regression cohort")
    if diagnostic:
        baseline = manifest.with_name("native-all.jsonl")
        previous = [json.loads(line) for line in baseline.read_bytes().splitlines()[1:-1]]
        ids = {r["id"] for r in previous if r["split"] == "diagnostic" and not r.get("rendered")}
        rows = [r for r in rows if r["split"] == "diagnostic" and r["id"] in ids]
        if len(rows) != 286 or len(ids) != len(rows):
            raise ValueError("Unexpected diagnostic failure cohort")
    if flags:
        for row in rows:
            row["all_pages"] = True
    lib = work / "native/libexreader.dll"
    inputs = [lib, work / "node/build/pdfjs" / FONT, manifest, Path(sys.executable),
              Path(__file__), ROOT / "tools/hell_corpus/run_native.py"]
    meta = dict(start=timestamp(), cpu=cpu_name(), os=platform.platform(), build=build_info(lib),
                python=platform.python_version(), lanes=LANES, timeout_s=TIMEOUT, width=640,
                engine_source=sys.argv[3], files={f.name: digest(f) for f in inputs},
                git=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip())
    meta["all_pages"] = bool(flags)
    if fresh:
        meta.update(scope="blind-2", independent=False)
    if regression:
        meta.update(scope="blind-2-regression-failures", baseline_sha256=digest(baseline))
    if diagnostic:
        meta.update(scope="diagnostic-failures", baseline_sha256=digest(baseline))
    lock = mp.Lock()
    with out.open("x", encoding="utf8", newline="\n") as log:
        def emit(row):
            with lock:
                print(json.dumps(row, separators=(",", ":")), file=log, flush=True)
        emit(meta)
        with ThreadPoolExecutor(LANES) as executor:
            futures = [executor.submit(lane, i, rows[i::LANES], work, lib, emit)
                       for i in range(LANES)]
            for future in futures:
                future.result()
        if digest(lib) != meta["files"][lib.name]:
            raise RuntimeError("library changed")
        emit(dict(end=timestamp()))


if __name__ == "__main__":
    main()
