# SPDX-License-Identifier: MIT
"""Compare the public book APIs of two trusted DLLs in separate processes."""

import argparse
import ctypes as c
from collections import Counter
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile

SCRIPT = Path(__file__).resolve()
ROOT = SCRIPT.parents[4]
FIX = ROOT / "tests/fixtures"
MANIFEST = SCRIPT.with_name("book_fixtures.txt")
sys.path.insert(0, str(ROOT / "tools"))
from exr_guard import tool_run

TARGET = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "rust/target").resolve()

# Reuse the unmodified upstream ctypes definitions and cdecl signatures.
sys.path.insert(0, str(ROOT / "tests"))
from book_formats import Error, N, Navigation, P, SDK, bind

EXPECTED = {"publications": 412, "documents": 60, "inputs": 44}
SAMPLES = (None, "sample.txt", "sample.html", "sample.fb2",
           "sample.epub", "sample.docx", None, "sample.mobi")
MAX_FILE = 2_000_000
MAX_OUTPUT = 16 * 1024 * 1024
READ = c.CFUNCTYPE(N, P, c.c_uint64, P, N)
RELEASE = c.CFUNCTYPE(None, P)
CANCEL = c.CFUNCTYPE(c.c_int, P)


class Control(c.Structure):
    _fields_ = [("cancelled", CANCEL), ("progress", P), ("context", P)]


class Source(c.Structure):
    _fields_ = [("size", c.c_uint64), ("read", READ), ("release", RELEASE),
                ("context", P), ("control", Control)]


class Part(c.Structure):
    _fields_ = [("id", c.c_char_p), ("path", c.c_char_p),
                ("title", c.c_char_p), ("linear", c.c_int)]


class Toc(c.Structure):
    _fields_ = [("title", c.c_char_p), ("level", N), ("part", N),
                ("fragment", c.c_char_p), ("offset", N),
                ("source", c.c_int), ("play_order", N)]


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def fixtures():
    names = MANIFEST.read_text(encoding="ascii").splitlines()
    require(len(names) == len(set(names)) == EXPECTED["publications"],
            "Incomplete or duplicate fixture list")
    documents = [name for name in names if not name.endswith(".epub")] + ["sample.txt"]
    require(len(documents) == EXPECTED["documents"], "Incomplete document list")
    for name in [*names, "sample.txt"]:
        require(re.fullmatch(r"(?:rtl/|style-footnotes/)?[a-zA-Z0-9_-]+\.(epub|azw3|mobi|fb2|docx|html|txt)",
                             name), "Invalid fixture name")
        path = FIX / name
        require(path.is_file() and path.resolve() == path and 0 < path.stat().st_size <= MAX_FILE,
                f"Missing, redirected or oversized fixture: {name}")
        if path.suffix in (".epub", ".docx"):
            with zipfile.ZipFile(path) as archive:
                files = archive.infolist()
                require(len(files) <= 90 and sum(f.file_size for f in files) <= MAX_FILE,
                        f"Archive exceeds fixture budget: {name}")
    return names, documents


def open_sdk(dll):
    sdk = bind(SDK(dll))
    header = (ROOT / "include/exr/version.h").read_text(encoding="ascii")
    abi = int(re.search(r"#define EXR_ABI_VERSION (\d+)u", header)[1])
    require(sdk.abi_version() == abi, "DLL/header ABI version mismatch")
    sdk.toc = sdk.dll.exr_publication_toc
    sdk.toc.argtypes = [P, c.POINTER(c.POINTER(Toc)), c.POINTER(N), c.POINTER(Error)]
    sdk.toc.restype = c.c_int
    sdk.source = sdk.dll.exr_publication_open_source
    sdk.source.argtypes = [c.POINTER(Source), c.POINTER(P), c.POINTER(Error)]
    sdk.source.restype = c.c_int
    return sdk


def field_hashes(entry):
    # Keep numeric routing fields. Distinguish empty strings from null pointers.
    result = {}
    for name, _ in entry._fields_:
        value = getattr(entry, name)
        result[name] = digest(value) if isinstance(value, bytes) else value
    return result


def opened(call, *args):
    handle, error = P(1), Error()
    status = call(*args, c.byref(handle), c.byref(error))
    require(handle.value != 1 and bool(handle) == (status == 0), "Invalid output handle")
    require(error.code == status and (status == 0 or bool(error.message)), "Invalid error output")
    return handle, {"status": status, "diagnostic": bool(error.message)}


def document(sdk, call, *args):
    doc, row = opened(call, *args)
    if doc:
        try:
            length = N()
            text = sdk.document_text(doc, c.byref(length))
            require(length.value < 4_000_000 and (text or not length.value), "Invalid text span")
            data = c.string_at(text, length.value) if length.value else b""
            compact = "".join(data.decode("utf-8").split()).encode("utf-8")
            row["text"] = {"bytes": len(data), "raw": digest(data),
                           "lines": digest(data.translate(None, b"\r\n")),
                           "words": digest(compact)}
        finally:
            sdk.document_free(doc)
    return row


def publication(sdk, path):
    pub, row = opened(sdk.publication_open, str(path).encode())
    if not pub:
        return row
    try:
        count = N()
        parts = c.cast(sdk.publication_parts(pub, c.byref(count)), c.POINTER(Part))
        require(count.value < 1024 and (parts or not count.value), "Invalid part count")
        row["parts"] = [field_hashes(parts[i]) for i in range(count.value)]
        row["loads"] = [document(sdk, sdk.publication_load, pub, i) for i in range(count.value)]
        for name, kind, op in [("navigation", Navigation, sdk.publication_navigation),
                               ("toc", Toc, sdk.toc)]:
            entries, count, error = c.POINTER(kind)(), N(), Error()
            status = op(pub, c.byref(entries), c.byref(count), c.byref(error))
            require(count.value < 10_000 and (entries or not count.value), "Invalid index count")
            require(not status or (not entries and not count.value), "Uncleared index on failure")
            row[name] = {"status": status,
                         "entries": [field_hashes(entries[i]) for i in range(count.value)]}
    finally:
        sdk.publication_free(pub)
    return row


def input_cases(sdk, scratch):
    def check(call, *args):
        pub, row = opened(call, *args)
        if pub:
            try:
                count = N()
                sdk.publication_parts(pub, c.byref(count))
                row["parts"] = count.value
            finally:
                sdk.publication_free(pub)
        return row

    for fmt, name in enumerate(SAMPLES):
        data = (FIX / name).read_bytes() if name else b"Hello"
        yield f"memory-{fmt}", check(sdk.publication_open_memory, fmt, data, len(data))
        yield f"memory-empty-{fmt}", check(sdk.publication_open_memory, fmt, None, 0)
        if name:
            yield f"path-{fmt}", check(sdk.publication_open, str(FIX / name).encode())

    for name in ["sample.epub", "sample.mobi", "sample.fb2", "sample.docx", "sample.html"]:
        data = (FIX / name).read_bytes()
        for mode in ("read", "cancel", "fault"):
            events = {"read": False, "releases": 0}

            @READ
            def read(context, offset, buffer, length):
                events["read"] = True
                if mode == "fault":
                    return 0
                chunk = data[offset:offset + min(length, 17)]
                if chunk:
                    c.memmove(buffer, chunk, len(chunk))
                return len(chunk)

            @RELEASE
            def release(context):
                events["releases"] += 1

            @CANCEL
            def cancel(context):
                return int(mode == "cancel")

            source = Source(len(data), read, release, None, Control(cancel, None, None))
            row = check(sdk.source, c.byref(source))
            require(events["releases"] == int(row["status"] == 0), "Source ownership mismatch")
            yield f"source-{mode}-{name}", row | events

    for ext, name in [("book", "sample.epub"), ("html", "sample.epub"),
                      ("azw", "sample.mobi"), ("prc", "sample.mobi"), ("kf8", "sample.mobi"),
                      ("fbz", "sample.fb2"), ("zip", "sample.fb2")]:
        alias = scratch / ("sample." + ext)
        shutil.copyfile(FIX / name, alias)
        yield "alias-" + ext, check(sdk.publication_open, str(alias).encode())


def worker(dll):
    scratch = Path.cwd()
    require(scratch.parent == TARGET and scratch.name.startswith("book-check-")
            and not any(scratch.iterdir()), "Expected a fresh private worker directory")
    books, docs = fixtures()
    sdk = open_sdk(dll)
    report = {group: {} for group in EXPECTED}
    for group, names in [("publications", books), ("documents", docs)]:
        for name in names:
            try:
                report[group][name] = (publication(sdk, FIX / name) if group == "publications"
                                       else document(sdk, sdk.document_open, str(FIX / name).encode()))
            except Exception:
                (scratch / "failure.txt").write_text(f"{group}/{name}", encoding="ascii")
                raise
    try:
        report["inputs"] = dict(input_cases(sdk, scratch))
    except Exception:
        (scratch / "failure.txt").write_text("input boundary checks", encoding="ascii")
        raise
    (scratch / "results.json").write_text(json.dumps(report), encoding="ascii")


def run(label, dll, timeout):
    with tempfile.TemporaryDirectory(dir=TARGET, prefix="book-check-") as directory:
        env = dict(os.environ, TEMP=directory, TMP=directory, TMPDIR=directory,
                   PYTHONDONTWRITEBYTECODE="1", PYTHONUTF8="1")
        try:
            proc = subprocess.run([sys.executable, "-B", SCRIPT, "--worker", dll],
                                  env=env, cwd=directory, timeout=timeout,
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except subprocess.TimeoutExpired:
            raise ValueError(f"{label} worker timed out") from None
        if proc.returncode:
            # Do not relay DLL diagnostics, which can include paths and book text.
            note = Path(directory) / "failure.txt"
            detail = note.read_text(encoding="ascii") if note.is_file() else ""
            raise ValueError(f"{label} worker failed ({proc.returncode}) {detail}")
        results = Path(directory) / "results.json"
        require(results.is_file() and results.stat().st_size <= MAX_OUTPUT,
                f"{label} worker returned invalid results")
        report = json.loads(results.read_text(encoding="ascii"))
        require({group: len(rows) for group, rows in report.items()} == EXPECTED,
                f"{label} worker returned incomplete results")
        return report


def differences(left, right, field=""):
    if left == right:
        return
    if field == "text" or field.endswith(".text"):
        kind = ("line_breaks" if left["lines"] == right["lines"] else
                "whitespace" if left["words"] == right["words"] else "content")
        yield dict(field=field, kind=kind, reference_bytes=left["bytes"],
                   candidate_bytes=right["bytes"])
    elif isinstance(left, dict) and isinstance(right, dict):
        for key in sorted(left.keys() | right.keys()):
            path = f"{field}.{key}" if field else key
            if key not in left or key not in right:
                yield dict(field=path, missing="reference" if key not in left else "candidate")
            else:
                yield from differences(left[key], right[key], path)
    elif isinstance(left, list) and isinstance(right, list):
        if len(left) != len(right):
            yield dict(field=field + ".count", reference=len(left), candidate=len(right))
        for i, (a, b) in enumerate(zip(left, right)):
            yield from differences(a, b, f"{field}[{i}]")
    elif isinstance(left, str) or isinstance(right, str):
        yield dict(field=field, kind="nullness" if None in (left, right) else "metadata")
    else:
        yield dict(field=field, reference=left, candidate=right)


def totals(results):
    books = list(results["publications"].values())
    loads = [row for book in books for row in book.get("loads", [])]
    return dict(open_statuses=Counter(row["status"] for row in books),
                load_statuses=Counter(row["status"] for row in loads),
                utf8_bytes=sum(row.get("text", {}).get("bytes", 0) for row in loads))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--timeout", type=float, default=120, help="Seconds per DLL")
    parser.add_argument("--output", type=Path, help="Fresh JSON report, default stdout")
    args = parser.parse_args()
    tool_run(args.output)
    require(math.isfinite(args.timeout) and args.timeout > 0, "Invalid timeout")
    require(not args.output or not args.output.exists(), "Output already exists")
    require(args.reference.is_file(), "Missing reference DLL")
    require(args.candidate.is_file(), "Missing candidate DLL")
    fixtures()
    TARGET.mkdir(parents=True, exist_ok=True)
    reference = run("reference", args.reference.resolve(), args.timeout)
    candidate = run("candidate", args.candidate.resolve(), args.timeout)
    changes = []
    for group in EXPECTED:
        require(reference[group].keys() == candidate[group].keys(), f"Incomplete {group}")
        for sample, original in reference[group].items():
            delta = list(differences(original, candidate[group][sample]))
            if delta:
                changes.append(dict(group=group, sample=sample, count=len(delta), first=delta[:12]))
    summary = dict(checked=EXPECTED, reference=totals(reference), candidate=totals(candidate),
                   differing_cases=len(changes), differences=changes)
    text = json.dumps(summary, indent=2) + "\n"
    if args.output:
        with args.output.open("x", encoding="utf-8") as output:
            output.write(text)
        print(f"{sum(EXPECTED.values())} comparisons, {len(changes)} differences")
    else:
        print(text, end="")
    return int(bool(changes))


if __name__ == "__main__":
    try:
        if len(sys.argv) == 3 and sys.argv[1] == "--worker":
            worker(Path(sys.argv[2]))
        else:
            sys.exit(main())
    except ValueError as exc:
        sys.exit(f"check: {exc}")
    except (OSError, KeyError, AttributeError, zipfile.BadZipFile) as exc:
        sys.exit(f"check: {type(exc).__name__}")
