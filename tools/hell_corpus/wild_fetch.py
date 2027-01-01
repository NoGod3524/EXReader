#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Freeze an engine-independent sample, or restore exactly those public PDFs."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
from html.parser import HTMLParser
import io
import json
import logging
from pathlib import Path
import re
import time
from urllib.parse import urljoin, urlsplit

from pdf_writer import ROOT

SEED = "exreader-wild-v1"
LIMIT = 8 * 1024 * 1024
# Equal strata. The ACL proceedings (paper zero) are multi-document compilations.
SOURCES = {
    "acl-archive": ("https://aclanthology.org/volumes/P{}-1/", range(88, 96),
                    r"/P\d{2}-1(?!000)\d{3}\.pdf"),
    "acl-modern": ("https://aclanthology.org/volumes/{}.acl-long/", (2023,),
                   r"/2023\.acl-long\.[1-9]\d*\.pdf"),
    "boj": ("https://www.boj.or.jp/mopo/mpmdeci/mpr_{}/index.htm", (2013, 2016, 2020, 2023),
            r"/mopo/mpmdeci/mpr_\d{4}/[\w-]+\.pdf"),
    "court": ("https://www.supremecourt.gov/opinions/slipopinion/{}", range(20, 24),
              r"/opinions/\d{2}pdf/[\w.-]+\.pdf"),
    "irs": ("https://www.irs.gov/downloads/irs-pdf?order=filename&sort=asc&page={}", range(12),
            r"/pub/irs-pdf/f(?!w9\.|1040\.)[\w-]+\.pdf"),
}


def rank(value):
    return sha256((SEED + "\n" + value).encode()).hexdigest()


class Links(HTMLParser):
    def __init__(self):
        super().__init__()
        self.urls = set()

    def handle_starttag(self, tag, attrs):
        if tag == "a" and (href := dict(attrs).get("href")):
            self.urls.add(href)


def allowed(group, url):
    base, _, pattern = SOURCES[group]
    parts = urlsplit(url)
    return (parts.scheme == "https" and parts.netloc == urlsplit(base).netloc
            and not parts.query and not parts.fragment and re.fullmatch(pattern, parts.path))


def download(url):
    import requests
    for attempt in range(3):
        try:
            with requests.get(url, timeout=25, stream=True) as response:
                response.raise_for_status()
                data = bytearray()
                for chunk in response.iter_content(65536):
                    data.extend(chunk)
                    if len(data) > LIMIT:
                        break
                return bytes(data)
        except OSError:
            if attempt == 2:
                raise
            time.sleep(2 ** attempt)


def catalog(group):
    base, values, _ = SOURCES[group]
    candidates = set()
    for value in values:
        url = base.format(value)
        links = Links()
        links.feed(download(url).decode("utf-8", "replace"))
        candidates.update(u for href in links.urls if allowed(group, u := urljoin(url, href)))
    return sorted(candidates, key=rank)


def targets(count):
    # Always request page 1, even when the independent page counter failed.
    return [0, count // 2] if count and count > 1 else [0]


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="utf-8", newline="\n")


def pdf_path(work, digest):
    if not re.fullmatch("[0-9a-f]{64}", digest):
        raise ValueError("invalid content key")
    return work / "corpus" / (digest + ".pdf")


def load_rows(manifest):
    """Interpret the locked input without consulting either reader or the network."""
    data = json.loads(manifest.read_bytes())
    if (data["schema"] != 1 or data["seed"] != SEED or data["max_bytes"] != LIMIT
            or data["width"] != 640 or data["per_group"] < 1):
        raise ValueError("unknown sampling protocol")
    rows = data["documents"]
    if any(len({r[key] for r in rows}) != len(rows) for key in ("id", "sha256", "url")):
        raise ValueError("duplicate PDF")
    if any(sum(r["category"] == g for r in rows) != data["per_group"] for g in SOURCES):
        raise ValueError("wrong sample size")
    if rows != sorted(rows, key=lambda r: rank(r["sha256"])):
        raise ValueError("wrong sample order")
    for row in rows:
        group, url, pages = row["category"], row["url"], row["pages"]
        if (group not in SOURCES or not allowed(group, url)
                or row["id"] != group + "/" + Path(urlsplit(url).path).stem
                or not 0 < row["bytes"] <= LIMIT or (pages is not None and pages < 1)
                or row["indices"] != targets(pages)):
            raise ValueError(f"invalid sample: {row['id']}")
        row.update(path=pdf_path(Path(), row["sha256"]).name, width=data["width"], tile=None)
    return rows


# Official archival locations only for frozen revisions whose public download
# URL now serves another edition. The manifest and content check stay unchanged.
ARCHIVES = {
    "22f32092f51ecde350ca6650d75de0334a40b1633552a7f1bf9c4faf90617f8b":
        "https://www.irs.gov/pub/irs-prior/f8882--2017.pdf",
}


def restore(work, row):
    url = row["url"]
    if not allowed(row["category"], url):
        raise ValueError(f"unexpected origin: {url}")
    path = pdf_path(work, row["sha256"])
    data = path.read_bytes() if path.exists() else download(ARCHIVES.get(row["sha256"], url))
    if len(data) != row["bytes"] or sha256(data).hexdigest() != row["sha256"]:
        raise ValueError(f"source drift: {url}. Supply the original PDF under {path}")
    if not path.exists():
        path.write_bytes(data)


def sample(work, group, urls, quota):
    import pypdf
    rows, skipped, seen = [], [], set()
    for url in urls:
        try:
            data = download(url)
        except OSError as exc:
            skipped.append([url, type(exc).__name__])
            continue
        digest = sha256(data).hexdigest()
        if len(data) > LIMIT or b"%PDF-" not in data[:1024] or digest in seen:
            reason = "size" if len(data) > LIMIT else "duplicate" if digest in seen else "non-PDF"
            skipped.append([url, reason])
            continue
        seen.add(digest)
        pdf_path(work, digest).write_bytes(data)
        try:
            pages = len(pypdf.PdfReader(io.BytesIO(data)).pages) or None
        except Exception:
            pages = None
        rows.append(dict(id=group + "/" + Path(urlsplit(url).path).stem, category=group, url=url,
                         sha256=digest, bytes=len(data), pages=pages, indices=targets(pages)))
        if len(rows) % 20 == 0:
            print(group, len(rows), "selected", len(skipped), "skipped", flush=True)
        if len(rows) == quota:
            return rows, skipped
    raise ValueError(f"{group}: only {len(rows)} eligible public PDFs")


def freeze(work, quota):
    import pypdf
    logging.getLogger("pypdf").setLevel(logging.ERROR)
    path = work / "manifest.json"
    if path.exists():
        raise ValueError(f"manifest already frozen at {path}. Use restore or a new work directory")
    index = work / "candidates.json"
    with ThreadPoolExecutor(max_workers=4) as pool:
        if not index.exists():
            write_json(index, dict(zip(SOURCES, pool.map(catalog, SOURCES))))
        candidates = json.loads(index.read_text(encoding="utf-8"))
        print("Candidates:", {k: len(v) for k, v in candidates.items()}, flush=True)
        jobs = [pool.submit(sample, work, group, candidates[group], quota) for group in SOURCES]
        rows, skipped = [], []
        for job in jobs:
            selected, rejected = job.result()
            rows.extend(selected)
            skipped.extend(rejected)
    if len({r["sha256"] for r in rows}) != len(rows):
        raise ValueError("duplicate content across strata")
    write_json(path, dict(schema=1, seed=SEED, per_group=quota, max_bytes=LIMIT, width=640,
                          pypdf=pypdf.__version__, candidates_sha256=sha256(index.read_bytes()).hexdigest(),
                          skipped=skipped, documents=sorted(rows, key=lambda r: rank(r["sha256"]))))
    print(len(rows), "PDFs frozen", sha256(path.read_bytes()).hexdigest())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, default=ROOT / "build/wild")
    choice = parser.add_mutually_exclusive_group(required=True)
    choice.add_argument("--freeze", type=int, metavar="PER_GROUP")
    choice.add_argument("--restore", type=Path, metavar="MANIFEST")
    args = parser.parse_args()
    (args.work / "corpus").mkdir(exist_ok=True, parents=True)
    if args.restore:
        rows = load_rows(args.restore)
        for i, row in enumerate(rows, 1):
            restore(args.work, row)
            if i % 50 == 0:
                print(i, "verified", flush=True)
    elif args.freeze > 0:
        freeze(args.work, args.freeze)
    else:
        parser.error("expected a positive per-group quota")


if __name__ == "__main__":
    main()
