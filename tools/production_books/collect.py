# SPDX-License-Identifier: MIT
"""Collect real EPUBs for local reading checks. No engine calls or redistribution."""
import hashlib
import io
import json
from pathlib import Path
import re
import subprocess
import sys
from urllib.parse import quote
import xml.etree.ElementTree as ET
import zipfile

sources = {
    "classics": ("JINGBODAI/ChineseClassicaPublicBooks", "d7f74662e9fd2ca4f604efa71b9edc89f666e0bc",
                 "Publisher offers free public-domain Chinese classics in its README."),
    "world": ("spinchange/Great-Books-of-the-World", "dbf0edac65d8250e4f8e973d94672658c7a8475e",
              "US public-domain English editions per publisher README."),
    "buddhist": ("buddhist-uni/smallepubs", "44790fd2f4a833ac31ff5eebb17658455dd52d18",
                 "Open Buddhist University public reading copies. Licenses vary by item. Local unmodified noncommercial reading only."),
}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def structure(data):
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        container = ET.fromstring(z.read("META-INF/container.xml"))
        package = ET.fromstring(z.read(container.find(".//{*}rootfile").get("full-path")))
        items = package.findall(".//{*}manifest/{*}item")
        mime = [item.get("media-type", "") for item in items]
        text = hashlib.sha256()
        for member in sorted(z.infolist(), key=lambda x: x.filename):
            if member.filename.lower().endswith((".html", ".htm", ".xhtml")):
                body = re.sub(rb"<[^>]*>", b"", z.read(member))
                text.update(b"".join(body.split()))
        return dict(title=package.findtext(".//{*}title"), language=package.findtext(".//{*}language"),
                    spine=len(package.findall(".//{*}spine/{*}itemref")),
                    images=sum(x.startswith("image/") for x in mime),
                    fonts=sum("font" in x or "opentype" in x for x in mime),
                    text_fingerprint=text.hexdigest() if text.digest() != hashlib.sha256().digest() else None)


def collect(base):
    folder = base / "epub"
    folder.mkdir(parents=True, exist_ok=True)
    docs, skipped, seen = [], [], set()

    def add(group, data, link, basis):
        key = digest(data)
        try:
            metadata = structure(data)
        except (ET.ParseError, ValueError, KeyError, AttributeError, zipfile.BadZipFile) as error:
            metadata = {"inspection_error": str(error)}
        fingerprint = metadata.get("text_fingerprint")
        if key in seen or fingerprint in seen:
            skipped.append({"source":link, "sha256":key, "reason":"duplicate bytes or normalized HTML text"})
            return
        seen.add(key)
        if fingerprint:
            seen.add(fingerprint)
        name = f"{group}-{len(docs)+1:04}.epub"
        docs.append(dict(file=name, sha256=key, source=link, basis=basis, bytes=len(data), group=group, **metadata))
        target = folder / name
        if not target.exists():
            target.write_bytes(data)
        if digest(target.read_bytes()) != key:
            raise ValueError("Conflicting local EPUB: " + name)

    real = json.loads(Path("tools/reading_corpus/real-v1.json").read_bytes())
    for item in real["files"]:
        if item["format"] != "EPUB":
            continue
        if item["id"] == "pg11-alice":
            obj = "eed3a225c3e76fdcbc7292069d5712acbe191708:evidence/dfinal-b-budget-security-20261114/frozen-books/pg11.epub"
        elif item["id"] == "pg2701-moby":
            obj = "c82d84150d04888b2c7b07f9a26be5c3051587a8:tests/reading_real_e1/inputs/pg2701.epub"
        else:
            obj = "037df9d34cbd290b3f6b5b2a9ce6eaa9f3e48f8c:tools/reading_corpus/frozen/" + item["path"]
        data = subprocess.check_output(["git","show",obj])
        if digest(data) != item["sha256"]:
            raise ValueError(obj)
        add("e1", data, item["source_url"], item["license"])

    for group, (repo, commit, basis) in sources.items():
        archive = base / f"epub-{group}.zip"
        if not archive.exists():
            subprocess.run(["curl","-fsSL","--output",str(archive),
                            f"https://codeload.github.com/{repo}/zip/{commit}"], check=True)
        with zipfile.ZipFile(archive) as z:
            for path in sorted(z.namelist()):
                if path.lower().endswith(".epub"):
                    link = f"https://github.com/{repo}/blob/{commit}/" + quote(path.split("/",1)[1])
                    add(group, z.read(path), link, basis)
    return dict(target=500, acquisition_date="2026-12-14", unit="distinct EPUB edition",
                selection="All E1 EPUBs plus all EPUBs in three pinned public archives before SDK execution.",
                duplicates=skipped, documents=docs)


if __name__ == "__main__":
    result = collect(Path(sys.argv[1]))
    dest = Path("docs/validation/books/manifest.json")
    dest.parent.mkdir(parents=True, exist_ok=True)
    if dest.exists() and json.loads(dest.read_bytes()) != result:
        sys.exit("Frozen manifest mismatch")
    if not dest.exists():
        dest.write_text(json.dumps(result, ensure_ascii=False, indent=2)+"\n", encoding="utf-8")
    print(len(result["documents"]), "EPUBs verified")
