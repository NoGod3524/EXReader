# SPDX-License-Identifier: MIT
"""Compare first-page CMap conventions on four fixed diagnostic IDs only."""
from hashlib import sha256
import json
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys

import pypdf

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/hell_corpus"))
from run_benchmark import cpu_name, digest, timestamp

base = ROOT / "docs/validation/blind"
manifest = base / "manifest.json"
native = base / "native-first.jsonl"
docs = {d["id"]: d for d in json.loads(manifest.read_bytes())["documents"]
        if d["split"] == "diagnostic"}
samples = ("mit-0001", "mit-0003", "fdot-0001", "fdot-0002")
baseline = {r["id"]: r["error"] for r in map(json.loads, native.read_bytes().splitlines())
            if r.get("split") == "diagnostic" and r["id"] in samples}
poppler = Path(shutil.which("pdftoppm"))
result = dict(start=timestamp(), cpu=cpu_name(), os=platform.platform(),
              git=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
              python=platform.python_version(), pypdf=pypdf.__version__,
              poppler=subprocess.run([poppler, "-v"], capture_output=True,
                                     check=True).stderr.decode().splitlines()[0],
              hashes={p.name: digest(p) for p in
                      [manifest, native, Path(sys.executable), poppler, Path(__file__)]},
              rows=[])
for key in samples:
    d = docs[key]
    path = Path(sys.argv[1]) / d["file"]
    if digest(path) != d["sha256"]:
        raise ValueError(key)
    pdf = pypdf.PdfReader(path)
    fonts = []
    for name, ref in pdf.pages[0]["/Resources"]["/Font"].get_object().items():
        face = ref.get_object()
        if "/ToUnicode" not in face:
            continue
        stream = face["/ToUnicode"]
        data = stream.get_data()
        cid = re.search(rb"/CIDSystemInfo\s*<<(.*?)>>", data, re.S)
        ranges = re.search(rb"begincodespacerange(.*?)endcodespacerange", data, re.S)
        fonts.append(dict(resource=name, font=ref.idnum, subtype=face["/Subtype"],
                          cmap=stream.indirect_reference.idnum,
                          sha256=sha256(data).hexdigest(),
                          inner_def=len(re.findall(rb"\bdef\b", cid[1])) if cid else None,
                          codespace=b" ".join(ranges[1].split()).decode() if ranges else None))
    proc = subprocess.run([poppler, "-f", "1", "-l", "1", "-scale-to-x", "640",
                           "-scale-to-y", "-1", path], capture_output=True, timeout=30)
    ppm = proc.stdout
    result["rows"].append(dict(id=key, error=baseline[key], fonts=fonts,
        pages=len(pdf.pages), code=proc.returncode, warnings=proc.stderr.decode().splitlines(),
        header=ppm.split(b"\n", 3)[1].decode() if ppm.startswith(b"P6\n") else None,
        ppm_sha256=sha256(ppm).hexdigest(), size=len(ppm)))
result["end"] = timestamp()
with Path(sys.argv[2]).open("x", encoding="utf8", newline="\n") as out:
    print(json.dumps(result, indent=2), file=out)
