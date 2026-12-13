#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Count replacement characters separately from extraction errors on every page."""
import argparse
import os
from hashlib import sha256
from pathlib import Path

from pdf_writer import ROOT
from run_native import Reader
from wild_fetch import load_rows, write_json
from wild_report import PUBLISHED


def audit(work, library, manifest):
    rows = load_rows(manifest)
    documents = []
    original = Path.cwd()
    try:
        os.chdir(work / "node")
        engine = Reader(library)
        try:
            for row in rows:
                raw = (work / "corpus" / row["path"]).read_bytes()
                if sha256(raw).hexdigest() != row["sha256"]:
                    raise ValueError(f"input mismatch {row['id']}")
                count = engine.open(raw)
                errors, blank, replacements = [], [], []
                chars = 0
                try:
                    if count != row["pages"]:
                        raise ValueError(f"wrong page count {row['id']}")
                    for i in range(count):
                        try:
                            text = engine.text(i)
                        except ValueError as exc:
                            errors.append(dict(page=i+1, error=str(exc)))
                            continue
                        chars += len(text)
                        if not text.strip():
                            blank.append(i+1)
                        if invalid := text.count("\ufffd"):
                            replacements.append(dict(page=i+1, replacements=invalid))
                finally:
                    engine.close()
                documents.append(dict(id=row["id"], pages=count, sha256=row["sha256"], text_errors=errors,
                                      chars_from_successful_pages=chars, empty=blank, replacements=replacements))
        finally:
            engine.destroy()
    finally:
        os.chdir(original)
    return dict(engine="Native", native_sha256=sha256(library.read_bytes()).hexdigest(),
                manifest_sha256=sha256(manifest.read_bytes()).hexdigest(), page_base=1, documents=documents,
                summary=summary(documents))


def summary(rows):
    return dict(files=len(rows), pages=sum(r["pages"] for r in rows),
                failed_text_pages=sum(len(r["text_errors"]) for r in rows),
                files_with_text_errors=sum(bool(r["text_errors"]) for r in rows),
                files_with_replacement_characters=sum(bool(r["replacements"]) for r in rows),
                pages_with_replacement_characters=sum(len(r["replacements"]) for r in rows),
                replacement_characters=sum(v["replacements"] for r in rows for v in r["replacements"]),
                empty_pages=sum(len(r["empty"]) for r in rows))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, default=ROOT / "build/wild")
    parser.add_argument("--library", type=Path, required=True)
    parser.add_argument("--manifest", type=Path, default=PUBLISHED / "manifest.json")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    result = audit(args.work.resolve(), args.library.resolve(), args.manifest.resolve())
    write_json(args.out, result)
    print(result["summary"])
