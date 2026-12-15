# SPDX-License-Identifier: MIT
"""Check text changes without committing any extracted document strings."""
from argparse import ArgumentParser
from collections import Counter
from hashlib import sha256
import json
import os
from pathlib import Path
import re


def read_run(path):
    data = [json.loads(line) for line in path.read_bytes().splitlines()]
    if not data[-1].get("end") or len(data) < 3:
        raise ValueError("Incomplete all-page run")
    docs = {entry["id"]: entry for entry in data[1:-1]}
    if len(docs) != len(data)-2:
        raise ValueError("Duplicate IDs")
    return docs


def capture(work, report, output):
    # Keep this file local. Each row contains the text of a public PDF.
    from native_first import Reader
    expected = read_run(report)
    work = work.resolve()
    with output.open("x", encoding="utf8") as stream:
        os.chdir(work / "node")
        reader = Reader(work / "native/libexreader.dll")
        try:
            for key, row in sorted(expected.items()):
                if not row["replacement"]:
                    continue
                reader.open((work / "corpus" / (key + ".pdf")).read_bytes())
                try:
                    pages = [reader.text(i) for i in range(row["pages"])]
                finally:
                    reader.close()
                count = sum(p.count("\ufffd") for p in pages)
                print(json.dumps([key, count, pages], ensure_ascii=False), file=stream)
        finally:
            reader.destroy()


def read_capture(path, run, ids):
    result = {}
    with path.open(encoding="utf8") as stream:
        for line in stream:
            key, count, pages = json.loads(line)
            digest = sha256()
            for i, page in enumerate(pages):
                digest.update(f"{i}:".encode() + sha256(page.encode()).digest())
            if (key in result or len(pages) != run[key]["pages"] or count != run[key]["replacement"]
                    or digest.hexdigest() != run[key]["text"]):
                raise ValueError(f"Capture does not match census for {key}")
            result[key] = pages
    if result.keys() != ids:
        raise ValueError("Missing or unexpected capture IDs")
    return result


def private(text):
    return Counter(c for c in text if 0xe000 <= ord(c) <= 0xf8ff or 0xf0000 <= ord(c) <= 0x10fffd)


def ordered(source, result):
    at = 0
    for match in re.finditer(r"[^\s\ufffd]+", source):
        at = result.find(match.group(), at)
        if at < 0:
            return False
        at += len(match.group())
    return True


def compare(before, after, left, right):
    old, new = read_run(before), read_run(after)
    if old.keys() != new.keys():
        raise ValueError("Different document sets")
    ids = {k for k in old if old[k]["replacement"]}
    complete = {k for k in new if new[k].get("texts") == old[k]["pages"] and "text" in new[k]}
    if ids - complete:
        raise ValueError("Affected documents did not finish extraction")
    a, b = read_capture(left, old, ids), read_capture(right, new, ids)
    missing, pua = [], []
    for key in sorted(ids):
        for page, (x, y) in enumerate(zip(a[key], b[key], strict=True), 1):
            if x == y:
                continue
            if not ordered(x, y):
                missing.append([key, page])
            if private(y) - private(x):
                pua.append([key, page])
    return dict(captured=len(ids), pages=sum(map(len, a.values())),
                missing_or_reordered_runs=missing, added_private_use=pua,
                incomplete=sorted(old.keys()-complete),
                changed_outside_capture=sorted(k for k in complete-ids if old[k]["text"] != new[k]["text"]),
                increased=sorted(k for k in complete if old[k]["replacement"] < new[k]["replacement"]),
                affected_after=sum(bool(new[k]["replacement"]) for k in complete),
                cleared=sum(not new[k]["replacement"] for k in ids),
                remaining=sorted(([k, new[k]["replacement"]] for k in complete if new[k]["replacement"]),
                                 key=lambda item: (-item[1], item[0])))


def recheck(work, report, output):
    """Run timeouts serially. Never replace records in the original report."""
    import native_first as native
    work = work.resolve()
    previous = read_run(report)
    header = json.loads(report.read_bytes().splitlines()[0])
    library = work / "native/libexreader.dll"
    manifest = native.ROOT / "docs/validation/blind/manifest.json"
    font = work / "node/build/pdfjs" / native.FONT
    for path in (library, manifest, font, Path(native.__file__)):
        if header["files"][path.name] != native.digest(path):
            raise ValueError(f"Changed input: {path.name}")
    if not header.get("all_pages") or header["timeout_s"] != native.TIMEOUT or header["width"] != 640:
        raise ValueError("Incompatible census settings")
    docs = json.loads(manifest.read_bytes())["documents"]
    rows = [dict(row, all_pages=True) for row in docs if previous[row["id"]].get("error") == "TimeoutError"]
    with output.open("x", encoding="utf8") as out:
        def emit(record):
            print(json.dumps(record, separators=(",", ":")), file=out, flush=True)
        emit(dict(start=native.timestamp(), source=native.digest(report), lanes=1,
                  timeout_s=native.TIMEOUT, files=header["files"], scope="serial timeout recheck"))
        native.lane(0, rows, work, library, emit)
        emit(dict(end=native.timestamp()))


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for cmd, fields in (("capture", ["work", "baseline", "output"]),
                        ("recheck", ["work", "final", "output"]),
                        ("compare", ["baseline", "final", "left", "right"])):
        sub = commands.add_parser(cmd)
        for field in fields:
            sub.add_argument(field, type=Path)
    args = parser.parse_args()
    if args.command == "capture":
        capture(args.work, args.baseline, args.output)
    elif args.command == "recheck":
        recheck(args.work, args.final, args.output)
    else:
        print(json.dumps(compare(args.baseline, args.final, args.left, args.right), indent=2))
