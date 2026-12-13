#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Reserve the next 100 public PDFs in each frozen source list, with no engine reads."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import io
import json
import logging
from pathlib import Path
from urllib.parse import urlsplit

from pdf_writer import ROOT
from wild_fetch import LIMIT, SEED, SOURCES, download, pdf_path, rank, targets, write_json
from wild_report import PUBLISHED, audit_selection


def remaining():
    original = audit_selection(PUBLISHED / "manifest.json")
    known = {row["url"] for row in original}
    hashes = {row["sha256"] for row in original}
    hashes.update(r["sha256"] for r in json.loads((PUBLISHED.parent / "baseline.json").read_bytes())["documents"])
    candidates = json.loads((PUBLISHED / "candidates.json").read_bytes())
    return {g: [url for url in pool if url not in known] for g, pool in candidates.items()}, hashes


def validate(manifest):
    pool, known = remaining()
    if json.loads(manifest.with_name("candidates.json").read_bytes()) != pool:
        raise ValueError("unexpected holdout population")
    rows = audit_selection(manifest)
    if len(rows) != 500 or any(r["sha256"] in known for r in rows):
        raise ValueError("overlapping or incomplete holdout")
    return rows


def main():
    import pypdf
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, default=ROOT / "build/wild")
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    manifest = args.out / "manifest.json"
    if manifest.exists():
        raise ValueError("holdout already frozen")
    logging.getLogger("pypdf").setLevel(logging.ERROR)
    args.out.mkdir(parents=True, exist_ok=True)
    (args.work / "corpus").mkdir(parents=True, exist_ok=True)
    pool, known = remaining()
    index = args.out / "candidates.json"
    write_json(index, pool)
    selected, skipped = [], []

    def fetch_group(group):
        # Only independent byte, header, size, uniqueness and page count checks.
        import requests
        with requests.Session() as session:
            for url in pool[group]:
                try:
                    with session.get(url, timeout=25, stream=True) as r:
                        r.raise_for_status()
                        data = bytearray()
                        for chunk in r.iter_content(65536):
                            data.extend(chunk)
                            if len(data) > LIMIT:
                                break
                except OSError:
                    try:
                        data = download(url)
                    except OSError as exc:
                        yield url, None, type(exc).__name__
                        continue
                if len(data) > LIMIT or b"%PDF-" not in data[:1024]:
                    yield url, None, "size" if len(data) > LIMIT else "non-PDF"
                    continue
                digest = sha256(data).hexdigest()
                try:
                    pages = len(pypdf.PdfReader(io.BytesIO(data)).pages) or None
                except Exception:
                    pages = None
                yield url, dict(id=group + "/" + Path(urlsplit(url).path).stem, category=group, url=url,
                                sha256=digest, bytes=len(data), pages=pages, indices=targets(pages)), data

    # Consume one rank per source in a fixed order. Parallel completion order
    # cannot assign a duplicate to a different source.
    with ThreadPoolExecutor(max_workers=len(SOURCES)) as workers:
        streams = {g: fetch_group(g) for g in SOURCES}
        counts = dict.fromkeys(SOURCES, 0)
        while min(counts.values()) < 100:
            jobs = {g: workers.submit(next, streams[g], None) for g in SOURCES if counts[g]<100}
            for group, job in jobs.items():
                item = job.result()
                if item is None:
                    raise ValueError(f"no more candidates for {group}")
                url, row, payload = item
                if not row or row["sha256"] in known:
                    skipped.append([url, "duplicate" if row else payload])
                    continue
                known.add(row["sha256"])
                pdf_path(args.work, row["sha256"]).write_bytes(payload)
                selected.append(row)
                counts[group] += 1
            print(len(selected), "reserved", len(skipped), "excluded", flush=True)
        for stream in streams.values():
            stream.close()
    write_json(manifest, dict(schema=1, seed=SEED, per_group=100, max_bytes=LIMIT, width=640,
                              pypdf=pypdf.__version__, candidates_sha256=sha256(index.read_bytes()).hexdigest(),
                              skipped=skipped, documents=sorted(selected, key=lambda row: rank(row["sha256"]))))
    validate(manifest)
    print("Frozen", sha256(manifest.read_bytes()).hexdigest())


if __name__ == "__main__":
    main()
