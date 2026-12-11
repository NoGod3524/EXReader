"""Build the GitHub Pages showcase from checked-in assets (stdlib, no downloads)."""
from pathlib import Path
import shutil
from zipfile import ZipFile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
OUTPUT = ROOT / "build/pages-showcase"
REPO = "https://github.com/NoGod3524/EXReader/blob/main/"
AUDIT = "audit-perf-20261210.json"
EN = "docs/README_OSS_EN.md"
ZH = "docs/README_OSS_ZH.md"


def write_page(source, target, links):
    html = (HERE / source).read_text(encoding="utf-8")
    for old, new in links.items():
        href = f'href="{old}"'
        if href not in html:
            raise ValueError(f"Expected {href} in {source}")
        html = html.replace(href, f'href="{new}"')
    (OUTPUT / target).write_text(html, encoding="utf-8", newline="\n")


def main():
    OUTPUT.mkdir(parents=True, exist_ok=True)
    for name in ("lab.css", "lab.js", "wasm-worker.mjs"):
        shutil.copyfile(HERE / name, OUTPUT / name)
    (OUTPUT / "samples").mkdir(exist_ok=True)
    for name in ("atlas.pdf", "shs.pdf", "stream.pdf"):
        shutil.copyfile(HERE / "samples" / name, OUTPUT / "samples" / name)
    shutil.copytree(HERE / "evidence", OUTPUT / "evidence", dirs_exist_ok=True)
    shutil.copyfile(ROOT / "docs/validation" / AUDIT, OUTPUT / "evidence" / AUDIT)

    with ZipFile(HERE / "pdfjs.zip") as archive:
        archive.extractall(OUTPUT / "pdfjs")
    (OUTPUT / "wasm").mkdir(exist_ok=True)
    for name in ("exreader.js", "exreader.wasm", "pdf.mjs"):
        shutil.copyfile(ROOT / "wasm" / name, OUTPUT / "wasm" / name)
    shutil.copyfile(HERE / "runtime/notices.zip", OUTPUT / "wasm/notices.zip")
    for name in ("LICENSE", "THIRD_PARTY_NOTICES.md"):
        shutil.copyfile(ROOT / name, OUTPUT / name)

    write_page("landing.html", "index.html", {
        "landing.html": "./index.html",
        "index.html": "./lab.html",
        f"../docs/validation/{AUDIT}": f"./evidence/{AUDIT}",
        "../LICENSE": "./LICENSE",
        **{f"../{name}": REPO + name for name in (EN, ZH, "docs/CAPABILITY-MATRIX.md", "SHOWCASE_REPORT.md")},
        **{f"quickstart/{name}": REPO + f"showcase/quickstart/{name}" for name in ("pages.c", "pages.py", "pages.mjs")},
    })
    write_page("index.html", "lab.html", {"landing.html": "./index.html", f"../{EN}": REPO + EN})
    write_page("evidence/charts.html", "evidence/charts.html", {
        f"../../docs/validation/{AUDIT}": f"./{AUDIT}",
    })
    (OUTPUT / "api").mkdir(exist_ok=True)
    (OUTPUT / "api/status.json").write_text('{"native": false}\n', encoding="utf-8")
    (OUTPUT / ".nojekyll").write_bytes(b"")
    print(f"Built GitHub Pages showcase in {OUTPUT}")


if __name__ == "__main__":
    main()
