#!/usr/bin/env python3
"""Resumable four-reader, eight-round comparison of all 2,000 blind-2 PDFs.

The two EXReader readers are the pre-three-optimization build (baseline) and
the current build (native).  PDFium and MuPDF are the independent references.
For each document the process warms up once, then records eight timed rounds
with a rotating reader order.  The Windows-default schedule is completed
first; the processor-6-pinned schedule runs in the same invocation afterwards.
Each document is appended and fsynced before the next one starts, so a stopped
run can be resumed without repeating completed documents.
"""
from argparse import ArgumentParser
from contextlib import ExitStack
from datetime import datetime, timezone
from hashlib import sha256
import ctypes
import json
import os
from pathlib import Path
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/hell_corpus"))
from independent import reference_inputs
from repeat_whole import MuPDF, Pdfium, pin_reader_process, trial
from run_benchmark import cpu_name, digest, timestamp
from run_native import Reader

MANIFEST = ROOT / "docs/validation/blind-2/manifest.json"
KEYS = ("baseline", "native", "pdfium", "mupdf")


def duration(seconds):
    seconds = max(0, int(seconds))
    return f"{seconds // 3600:02d}:{seconds // 60 % 60:02d}:{seconds % 60:02d}"


def read_checkpoint(path):
    """Return (header, records, ended), dropping a torn trailing line."""
    if not path.exists():
        return None, [], False
    raw = path.read_bytes()
    lines = raw.splitlines(keepends=True)
    header, records, ended, good = None, [], False, 0
    for index, line in enumerate(lines):
        if not line.endswith(b"\n"):
            break
        try:
            value = json.loads(line)
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            # A complete malformed line may precede valid records. Never
            # truncate the rest of a checkpoint to repair such a line.
            raise ValueError(f"{path}: invalid checkpoint line {index + 1}") from exc
        if not isinstance(value, dict) or ended:
            raise ValueError(f"{path}: unexpected checkpoint line {index + 1}")
        if index == 0:
            if value.get("schema") != "whole-2000-v1":
                raise ValueError("unexpected checkpoint header")
            header = value
        elif set(value) == {"end"}:
            ended = True
        elif "id" in value:
            records.append(value)
        else:
            raise ValueError(f"{path}: unexpected checkpoint line {index + 1}")
        good += len(line)
    if good != len(raw):
        with path.open("r+b") as stream:
            stream.truncate(good)
            stream.flush()
            os.fsync(stream.fileno())
    return header, records, ended


def checkpoint_fields(args, docs, manifest_digest, baseline_digest, native_digest):
    return {
        "documents": len(docs),
        "pages": sum(doc["pages"] for doc in docs),
        "manifest": manifest_digest,
        "rounds": args.rounds,
        "width": 640,
        "breakdown": True,
        "before_git": args.before_git,
        "after_git": args.after_git,
        "baseline_sha256": baseline_digest,
        "native_sha256": native_digest,
    }


def validate_checkpoint_header(header, schedule, identity, args, versions, files, path):
    expected = dict(identity, schedule=schedule, git=args.after_git,
                    versions=versions, files=files)
    if schedule == "fixed":
        expected["cpu"] = args.cpu
    elif "cpu" in header:
        raise ValueError(f"{path}: unexpected CPU pin")
    for key, value in expected.items():
        if header.get(key) != value:
            raise ValueError(f"{path}: changed {key}")


def validate_checkpoint_records(path, records, ended, docs):
    if [r["id"] for r in records] != [d["id"] for d in docs[:len(records)]]:
        raise ValueError(f"{path}: non-prefix records")
    if ended and len(records) != len(docs):
        raise ValueError(f"{path}: premature end marker")


def remaining_time(elapsed, resumed_at, completed, total):
    """Estimate using only documents timed since this process started."""
    if completed == total:
        return duration(0)
    if completed <= resumed_at:
        return "pending"
    return duration(elapsed * (total - completed) / (completed - resumed_at))


def write_status(args, state, active, counts, pages, started, schedule_started,
                 last_id, detail):
    path = args.status
    now = datetime.now(timezone.utc).isoformat(timespec="seconds")
    lines = [
        "EXREADER 2,000-PDF FOUR-READER FULL-PAGE VALIDATION",
        f"UPDATED: {now}",
        f"STATE: {state}",
        f"PROTOCOL: blind-2 manifest, 2,000 documents / 40,280 pages, width 640. Windows default then logical processor {args.cpu}. One warm-up and {args.rounds} timed rounds per document.",
        f"READERS: baseline={args.before_git}, native={args.after_git}, pdfium, mupdf.",
        f"PROGRESS: default {counts.get('default',0)}/2000 docs ({pages.get('default',0)}/40280 pages), fixed-CPU{args.cpu} {counts.get('fixed',0)}/2000 docs ({pages.get('fixed',0)}/40280 pages).",
    ]
    if active:
        lines.append(f"ACTIVE: {active}, last completed id={last_id}, session elapsed={duration(time.monotonic()-schedule_started)}, schedule ETA={detail}")
    if started is not None:
        lines.append(f"SESSION ELAPSED: {duration(time.monotonic()-started)}")
    lines += [
        "RAW RECORD DIRECTORY: " + str(args.out_dir),
        "NOTE: Each document is flushed to disk before progress is reported. ETA covers the active schedule using the rate since the latest start.",
        "NEXT: Check both schedules for full document coverage, timing rounds, pixel hashes and regression hashes.",
    ]
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    os.replace(tmp, path)


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path)
    parser.add_argument("--before", type=Path, required=True)
    parser.add_argument("--after", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--status", type=Path, required=True)
    parser.add_argument("--regression", type=Path)
    parser.add_argument("--before-git", default="ad7e384766a4ea32700a4b172d66131c6b5f5ad0")
    parser.add_argument("--after-git", default="615935ecc4467930d37074cfaa7f83fe367ec7dc")
    parser.add_argument("--rounds", type=int, default=8)
    parser.add_argument("--cpu", type=int, default=6)
    args = parser.parse_args()
    if args.rounds != 8:
        raise ValueError("the frozen protocol requires eight timed rounds")
    work, out_dir = args.work.resolve(), args.out_dir.resolve()
    args.out_dir, args.status = out_dir, args.status.resolve()
    args.before, args.after = args.before.resolve(), args.after.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    manifest_bytes = MANIFEST.read_bytes()
    manifest_digest = sha256(manifest_bytes).hexdigest()
    docs = json.loads(manifest_bytes)["documents"]
    if (manifest_digest != "dcf2ff1bbd2f0e886a162c9c8d7c4073dd56378c4de37b3739630bb906da6e2b" or
            len(docs) != 2000 or len({doc["id"] for doc in docs}) != 2000 or sum(doc["pages"] for doc in docs) != 40280):
        raise ValueError("unexpected blind-2 manifest")
    baseline_digest, native_digest = digest(args.before), digest(args.after)
    identity = checkpoint_fields(args, docs, manifest_digest, baseline_digest, native_digest)
    expected_regression = None
    if args.regression:
        expected_regression = {}
        for line in args.regression.read_bytes().splitlines()[1:-1]:
            row = json.loads(line)
            expected_regression[row["id"]] = row["rgba"]
        if len(expected_regression) != 2000:
            raise ValueError("unexpected regression rows")
    versions, references = reference_inputs()
    files = {p.name: [p.stat().st_size, digest(p)] for p in [args.before, args.after, Path(sys.executable), *references]}
    paths = {name: out_dir / (name + ".jsonl") for name in ("default", "fixed")}
    counts, pages = {}, {}
    for name, path in paths.items():
        header, records, ended = read_checkpoint(path)
        if header is not None:
            validate_checkpoint_header(header, name, identity, args, versions, files, path)
            validate_checkpoint_records(path, records, ended, docs)
        counts[name], pages[name] = len(records), sum(r["pages"] for r in records[:len(records)])
    WINDOWS_HELD = 0x80000000 | 0x00000001
    if os.name == "nt":
        ctypes.windll.kernel32.SetThreadExecutionState(WINDOWS_HELD)
    started = time.monotonic()
    os.chdir(work / "node")
    for schedule in ("default", "fixed"):
        path = paths[schedule]
        header, records, ended = read_checkpoint(path)
        if ended and len(records) == len(docs):
            counts[schedule], pages[schedule] = len(records), sum(r["pages"] for r in records)
            continue
        if schedule == "fixed":
            pin_reader_process(args.cpu)
        resumed_at = len(records)
        schedule_started = time.monotonic()
        with ExitStack() as stack, path.open("a", encoding="utf8", newline="\n") as stream:
            if header is None:
                header = {"schema": "whole-2000-v1", "start": timestamp(), "schedule": schedule,
                          "git": args.after_git, "after_git": args.after_git,
                          "before_git": args.before_git, "manifest": manifest_digest,
                          "documents": 2000, "pages": 40280, "rounds": args.rounds,
                          "width": 640, "breakdown": True, "versions": versions, "files": files,
                          "baseline_sha256": baseline_digest, "native_sha256": native_digest}
                if schedule == "fixed":
                    header["cpu"] = args.cpu
                stream.write(json.dumps(header, separators=(",", ":")) + "\n")
                stream.flush()
                os.fsync(stream.fileno())
            engines = {}
            for name, ctor in (("baseline", Reader), ("native", Reader), ("pdfium", Pdfium), ("mupdf", MuPDF)):
                reader = ctor(args.before if name == "baseline" else args.after if name == "native" else None)
                engines[name] = reader
                stack.callback(reader.destroy)
                reader.track_bitmap = True
            for index in range(len(records), len(docs)):
                doc = docs[index]
                source = work / "corpus" / doc["file"]
                if not source.resolve().is_relative_to((work / "corpus").resolve()) or digest(source) != doc["sha256"]:
                    raise ValueError(doc["id"])
                data = source.read_bytes()
                hashes, runs, details = {}, [], []
                regression = sha256()
                for rep in range(-1, args.rounds):
                    offset = (index + rep) % len(KEYS)
                    order = list(KEYS[offset:] + KEYS[:offset])
                    if rep >= args.rounds // 2:
                        order.reverse()
                    result, times = {}, {}
                    for name in order:
                        timing = {}
                        check = regression if rep == -1 and name == "native" else None
                        elapsed, rgba = trial(engines[name], data, doc["pages"], timing, check)
                        times[name] = timing
                        if hashes.setdefault(name, rgba) != rgba:
                            raise ValueError((doc["id"], name, "unstable pixels"))
                        result[name] = elapsed
                    if hashes["baseline"] != hashes["native"]:
                        raise ValueError((doc["id"], "different pixels"))
                    if rep >= 0:
                        runs.append(result)
                        details.append(times)
                item = dict(id=doc["id"], pages=doc["pages"], hashes=hashes, runs=runs,
                            details=details, regression_rgba=regression.hexdigest())
                if expected_regression is not None and item["regression_rgba"] != expected_regression[doc["id"]]:
                    raise ValueError((doc["id"], "regression digest differs"))
                stream.write(json.dumps(item, separators=(",", ":")) + "\n")
                stream.flush()
                os.fsync(stream.fileno())
                records.append(item)
                counts[schedule], pages[schedule] = len(records), sum(r["pages"] for r in records)
                elapsed = time.monotonic() - schedule_started
                eta = remaining_time(elapsed, resumed_at, len(records), len(docs))
                write_status(args, f"RUNNING {schedule.upper()}", schedule, counts, pages, started,
                             schedule_started, doc["id"], eta)
                print(f"{schedule} {len(records):4d}/2000 {doc['id']} pages={doc['pages']} elapsed={duration(elapsed)}", flush=True)
            stream.write(json.dumps({"end": timestamp()}, separators=(",", ":")) + "\n")
            stream.flush()
            os.fsync(stream.fileno())
            write_status(args, f"{schedule.upper()} COMPLETE", schedule, counts, pages, started,
                         schedule_started, docs[-1]["id"], duration(0))
    write_status(args, "COMPLETE - pending independent audit", None, counts, pages, started,
                 time.monotonic(), docs[-1]["id"], duration(0))
    if os.name == "nt":
        ctypes.windll.kernel32.SetThreadExecutionState(0x80000000)


if __name__ == "__main__":
    main()
