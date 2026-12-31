"""Build the GitHub Pages showcase from checked-in assets (stdlib, no downloads)."""
from pathlib import Path
import shutil
from zipfile import ZipFile

from assets import FORM, GUIDES, LAB, REPORT_ALIASES, SAMPLES, WASM

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
OUTPUT = ROOT / "build/pages-showcase"
AUDIT = "audit-perf-20261210.json"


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
    for name in LAB:
        shutil.copyfile(HERE / name, OUTPUT / name)
    (OUTPUT / "samples").mkdir(exist_ok=True)
    for name in SAMPLES.values():
        shutil.copyfile(HERE / "samples" / name, OUTPUT / "samples" / name)
    (OUTPUT / FORM).parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(HERE / FORM, OUTPUT / FORM)
    shutil.copytree(HERE / "evidence", OUTPUT / "evidence", dirs_exist_ok=True)
    shutil.copyfile(ROOT / "docs/validation" / AUDIT, OUTPUT / "evidence" / AUDIT)

    with ZipFile(HERE / "pdfjs.zip") as archive:
        archive.extractall(OUTPUT / "pdfjs")
    (OUTPUT / "wasm").mkdir(exist_ok=True)
    for name in (*WASM, "package.json", "pdf.d.ts", "pdf.d.mts"):
        shutil.copyfile(ROOT / "wasm" / name, OUTPUT / "wasm" / name)
    shutil.copyfile(HERE / "runtime/notices.zip", OUTPUT / "wasm/notices.zip")
    for name in GUIDES:
        (OUTPUT / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / name, OUTPUT / name)
    for alias, name in REPORT_ALIASES.items():
        shutil.copyfile(OUTPUT / name, OUTPUT / alias)
    shutil.copytree(HERE / "quickstart", OUTPUT / "quickstart", dirs_exist_ok=True,
                    ignore=shutil.ignore_patterns("__pycache__"))
    # The static export flattens showcase/ by one level.
    node = OUTPUT / "quickstart/pages.mjs"
    script = node.read_text(encoding="utf-8").replace("../../wasm/", "../wasm/")
    node.write_text(script, encoding="utf-8", newline="\n")

    write_page("landing.html", "index.html", {
        "landing.html": "./index.html",
        "index.html": "./lab.html",
        "index.html?sample=form": "./lab.html?sample=form",
        f"../docs/validation/{AUDIT}": f"./evidence/{AUDIT}",
        "../README.md#native-sdk-reference": "./README.md#native-sdk-reference",
        **{f"../{name}": f"./{name}" for name in GUIDES if name != "THIRD_PARTY_NOTICES.md"},
    })
    write_page("index.html", "lab.html", {"landing.html": "./index.html", "../wasm/README.md": "./wasm/README.md",
                                         "../docs/reports/PDFJS_PARITY_REPORT.md": "./docs/reports/PDFJS_PARITY_REPORT.md"})
    # Older browser-only archives have just the audit link. Newer captures
    # also link to the Node study, one level closer in the flattened export.
    chart = OUTPUT / "evidence/charts.html"
    html = chart.read_text(encoding="utf-8")
    html = html.replace(f'href="../../docs/validation/{AUDIT}"', f'href="./{AUDIT}"')
    html = html.replace('href="../../docs/reports/PDFJS_PARITY_REPORT.md"', 'href="../docs/reports/PDFJS_PARITY_REPORT.md"')
    chart.write_text(html, encoding="utf-8", newline="\n")
    (OUTPUT / "api").mkdir(exist_ok=True)
    (OUTPUT / "api/status.json").write_text('{"native": false}\n', encoding="utf-8")
    (OUTPUT / ".nojekyll").write_bytes(b"")
    print(f"Built GitHub Pages showcase in {OUTPUT.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
