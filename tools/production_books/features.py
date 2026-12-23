# SPDX-License-Identifier: MIT
"""Count structural signals only. No reader or layout engine is used."""
from pathlib import Path
import json
import re
import sys
import zipfile
from collect import digest

root = Path("docs/validation/books")
patterns = {
    "ruby": rb"<ruby\b",
    "vertical": rb"writing-mode\s*:\s*vertical-(rl|lr)",
    "tables": rb"<table\b",
    "note_role": rb"(?:epub:type|role)\s*=\s*[\"'](?:doc-)?(?:footnote|endnote|noteref)",
    "stylesheet": rb"<(?:style|link)\b",
    "embedded_font_rule": rb"@font-face\s*\{",
    "image_reference": rb"<(?:img|image)\b",
    "jpeg_or_png": rb"\.(?:jpe?g|png)\b",
    "nav": rb"<nav\b",
}
patterns = {k:re.compile(v,re.I) for k,v in patterns.items()}
rows = []
extra = sys.argv[2:] == ["--all"]
books = json.loads((root / "manifest.json").read_bytes())["documents"]
if extra:
    books += json.loads((root / "supplement.json").read_bytes())["documents"]
for book in books:
    path = Path(sys.argv[1]) / book["file"]
    if digest(path.read_bytes()) != book["sha256"]:
        sys.exit("Wrong input: " + book["file"])
    largest, hits = 0, set()
    with zipfile.ZipFile(path) as archive:
        for member in archive.infolist():
            if not member.filename.lower().endswith((".htm",".html",".xhtml",".css")):
                continue
            if not member.filename.lower().endswith(".css"):
                largest = max(largest,member.file_size)
            data = archive.read(member)
            hits.update(k for k,regex in patterns.items() if k not in hits and regex.search(data))
    rows.append(dict(file=book["file"],largest_html_bytes=largest,signals=sorted(hits)))
counts = {k:sum(k in row["signals"] for row in rows) for k in patterns}
print(counts)
output = root / ("features-500.json" if extra else "features.json")
output.write_text(json.dumps(dict(counts=counts,documents=rows), indent=2)+"\n", encoding="utf-8")
