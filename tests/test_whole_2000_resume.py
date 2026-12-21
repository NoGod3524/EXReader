#!/usr/bin/env python3
"""Regression checks for whole_2000.py checkpoint recovery identity and prefix handling."""
from copy import deepcopy
from hashlib import sha256
from pathlib import Path
import importlib.util
import json
import sys
import tempfile
import types

ROOT = Path(__file__).resolve().parents[1]


def load_runner():
    """Load the runner's pure checkpoint helpers without native PDF dependencies."""
    def stub(name, **attrs):
        module = types.ModuleType(name)
        for key, value in attrs.items():
            setattr(module, key, value)
        sys.modules[name] = module
    stub("independent", reference_inputs=lambda: ({}, []))
    stub("repeat_whole", MuPDF=object, Pdfium=object,
         pin_reader_process=lambda cpu: None, trial=lambda *a, **k: (0.0, ""))
    stub("run_benchmark", cpu_name=lambda: "test",
         digest=lambda path: sha256(Path(path).read_bytes()).hexdigest(),
         timestamp=lambda: "2026-12-19T00:00:00+00:00")
    stub("run_native", Reader=object)
    path = ROOT / "tools/production_corpus/whole_2000.py"
    spec = importlib.util.spec_from_file_location("whole_2000_under_test", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


runner = load_runner()
CHECKS = 0


def check(condition, message):
    global CHECKS
    CHECKS += 1
    if not condition:
        raise AssertionError(message)


def raises_value_error(function, message):
    global CHECKS
    CHECKS += 1
    try:
        function()
    except ValueError:
        return
    raise AssertionError(message)


def write_header(identity, schedule, args, versions, files):
    header = {"schema": "whole-2000-v1", "start": "2026-12-19T00:00:00+00:00",
              "schedule": schedule, "git": args.after_git}
    header.update(deepcopy(identity))
    header.update(versions=deepcopy(versions), files=deepcopy(files))
    if schedule == "fixed":
        header["cpu"] = args.cpu
    return header


def test_torn_line_recovery():
    header = {"schema": "whole-2000-v1", "schedule": "default"}
    rows = [{"id": "doc-a", "pages": 1, "value": 1}, {"id": "doc-b", "pages": 2, "value": 2}]
    valid = b"".join(json.dumps(x, separators=(",", ":")).encode() + b"\n" for x in [header, *rows])
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "default.jsonl"
        path.write_bytes(valid + b'{"id":"torn"')
        loaded_header, records, ended = runner.read_checkpoint(path)
        check(loaded_header == header and records == rows and ended is False, "torn tail load")
        check(path.read_bytes() == valid, "torn tail truncated to valid prefix")
        with path.open("ab") as stream:
            stream.write(json.dumps({"id": "doc-c", "pages": 3}).encode() + b"\n")
            stream.write(b'{"end":"2026-12-19T00:01:00+00:00"}\n')
        loaded_header, records, ended = runner.read_checkpoint(path)
        check(loaded_header == header and len(records) == 3 and records[-1]["id"] == "doc-c" and ended is True,
              "append after truncation")
        path.write_bytes(b'{"schema":"not-whole-2000"}\n')
        raises_value_error(lambda: runner.read_checkpoint(path), "bad checkpoint schema rejected")


def test_checkpoint_fields_and_identity_validation():
    args = types.SimpleNamespace(rounds=8, before_git="b" * 40, after_git="a" * 40, cpu=6)
    docs = [{"id": "one", "pages": 3}, {"id": "two", "pages": 5}]
    identity = runner.checkpoint_fields(args, docs, "m" * 64, "1" * 64, "2" * 64)
    check(identity == {
        "documents": 2, "pages": 8, "manifest": "m" * 64, "rounds": 8,
        "width": 640, "breakdown": True, "before_git": "b" * 40,
        "after_git": "a" * 40, "baseline_sha256": "1" * 64,
        "native_sha256": "2" * 64,
    }, "checkpoint field names and values align with written header")
    check("baseline_git" not in identity and "native_git" not in identity,
          "legacy mismatched checkpoint keys absent")
    versions = {"pypdfium2": "5.15.2", "pymupdf": "1.28.2"}
    files = {"base.dll": [10, "d" * 64], "final.dll": [11, "e" * 64]}
    for schedule in ("default", "fixed"):
        header = write_header(identity, schedule, args, versions, files)
        runner.validate_checkpoint_header(header, schedule, identity, args, versions, files, Path("x.jsonl"))
        # Every identity/context field must reject a changed value.
        for key in [*identity, "schedule", "git", "versions", "files"]:
            altered = deepcopy(header)
            altered[key] = "changed" if key not in ("versions", "files", "breakdown", "rounds",
                                                      "documents", "pages", "width") else (
                {} if key in ("versions", "files") else
                False if key == "breakdown" else
                altered[key] + 1)
            raises_value_error(
                lambda h=altered, s=schedule: runner.validate_checkpoint_header(
                    h, s, identity, args, versions, files, Path("x.jsonl")),
                f"changed {key} rejected for {schedule}")
        nested_versions = deepcopy(header)
        nested_versions["versions"]["pypdfium2"] = "other"
        raises_value_error(lambda h=nested_versions: runner.validate_checkpoint_header(
            h, schedule, identity, args, versions, files, Path("x.jsonl")), "nested versions change rejected")
        nested_files = deepcopy(header)
        nested_files["files"]["base.dll"][0] += 1
        raises_value_error(lambda h=nested_files: runner.validate_checkpoint_header(
            h, schedule, identity, args, versions, files, Path("x.jsonl")), "nested files change rejected")
    fixed_header = write_header(identity, "fixed", args, versions, files)
    for bad_cpu in (None, 0, 7):
        altered = deepcopy(fixed_header)
        if bad_cpu is None:
            altered.pop("cpu")
        else:
            altered["cpu"] = bad_cpu
        raises_value_error(lambda h=altered: runner.validate_checkpoint_header(
            h, "fixed", identity, args, versions, files, Path("x.jsonl")), "fixed CPU pin must match")
    default_with_cpu = write_header(identity, "default", args, versions, files)
    default_with_cpu["cpu"] = None
    raises_value_error(lambda: runner.validate_checkpoint_header(
        default_with_cpu, "default", identity, args, versions, files, Path("x.jsonl")),
        "default header must not carry CPU pin")
    # Legacy whole-20261218 headers use the same before_git/after_git keys and remain valid.
    old_args = types.SimpleNamespace(rounds=8, before_git="0" * 40, after_git="f" * 40, cpu=6)
    old_identity = runner.checkpoint_fields(old_args, docs, "9" * 64, "3" * 64, "4" * 64)
    old_header = write_header(old_identity, "default", old_args, versions, files)
    runner.validate_checkpoint_header(old_header, "default", old_identity, old_args, versions, files, Path("old.jsonl"))


def test_prefix_and_end_marker():
    docs = [{"id": "a", "pages": 1}, {"id": "b", "pages": 2}, {"id": "c", "pages": 3}]
    path = Path("fixed.jsonl")
    runner.validate_checkpoint_records(path, [], False, docs)
    runner.validate_checkpoint_records(path, [{"id": "a"}, {"id": "b"}], False, docs)
    runner.validate_checkpoint_records(path, [{"id": "a"}, {"id": "b"}, {"id": "c"}], True, docs)
    raises_value_error(lambda: runner.validate_checkpoint_records(
        path, [{"id": "a"}, {"id": "b"}], True, docs), "premature end marker rejected")
    raises_value_error(lambda: runner.validate_checkpoint_records(
        path, [{"id": "b"}], False, docs), "non-prefix record rejected")
    raises_value_error(lambda: runner.validate_checkpoint_records(
        path, [{"id": "a"}, {"id": "b"}, {"id": "d"}], False, docs), "unknown record rejected")
    raises_value_error(lambda: runner.validate_checkpoint_records(
        path, [{"id": "a"}, {"id": "c"}], False, docs), "skipped record rejected")


def test_bad_complete_records_preserved():
    header = b'{"schema":"whole-2000-v1"}\n'
    row = b'{"id":"a"}\n'
    footer = b'{"end":"2026-12-19T00:01:00+00:00"}\n'
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "fixed.jsonl"
        for tail in (b'{bad}\n' + row, b'null\n', b'{"unexpected":1}\n',
                     footer + row, footer + footer):
            original = header + row + tail
            path.write_bytes(original)
            raises_value_error(lambda: runner.read_checkpoint(path),
                               "malformed complete record rejected")
            check(path.read_bytes() == original, "malformed checkpoint left intact")


def test_resume_progress():
    check(runner.remaining_time(30, 0, 3, 12) == "00:01:30", "new schedule ETA")
    check(runner.remaining_time(30, 480, 483, 2000) == "04:12:50", "resume ETA")
    check(runner.remaining_time(0, 482, 482, 2000) == "pending", "no new sample")
    check(runner.remaining_time(1, 1999, 2000, 2000) == "00:00:00", "complete")
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "progress.txt"
        args = types.SimpleNamespace(status=path, out_dir=Path(directory) / "timings",
                                     before_git="b" * 40, after_git="a" * 40,
                                     rounds=8, cpu=3)
        runner.write_status(args, "RUNNING FIXED", "fixed", {"fixed": 483},
                            {"fixed": 8400}, None, 0, "sample", "04:12:50")
        report = path.read_text(encoding="utf8")
        for expected in (args.before_git, args.after_git, str(args.out_dir),
                         "fixed-CPU3 483/2000", "schedule ETA=04:12:50"):
            check(expected in report, f"missing live status value {expected}")


def main():
    test_torn_line_recovery()
    test_checkpoint_fields_and_identity_validation()
    test_prefix_and_end_marker()
    test_bad_complete_records_preserved()
    test_resume_progress()
    print(f"{CHECKS} whole_2000 resume checks passed")


if __name__ == "__main__":
    main()
