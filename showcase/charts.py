"""Embed recorded data in the portable landing page and a standalone chart."""
import base64
import json
import os
from pathlib import Path
import re
from urllib.parse import quote

from assets import BENCH

HERE = Path(__file__).resolve().parent
AUDIT = HERE.parent / "docs/validation/audit-perf-20261210.json"
LABELS = {"ascii":"ASCII text boundaries", "mixed":"Mixed-script boundaries", "media":"EPUB chapter with 4,096 media entries",
          "selection":"Fixed-page text range selection", "stream":"Large PDF stream", "deck":"120-page mixed PDF",
          "flat":"Flat PDF composition", "groups":"Grouped PDF composition", "short":"Short reflow",
          "long-single-chapter":"One long chapter", "many-chapters":"Many chapters"}


def build(report, out, hero=None):
    audit = json.loads(AUDIT.read_bytes())["balanced_summary"]
    summary = {name: {s: record[s] for s in ("exreader","pdfjs")} for name, record in report["summary"].items()}
    values = dict(races=summary, audit={LABELS[key]: [audit[s][key]["p50_ms"] for s in ("A","B")] for key in audit["A"]},
                  repeats=report["repeats"], browser=report["browser"], native_bytes=report["library"]["bytes"],
                  wasm_bytes=report["wasm"]["bytes"], pdfjs_modules_bytes=report["pdfjs"]["module_bytes"],
                  pdfjs_zip_bytes=report["pdfjs"]["zip_bytes"])
    payload = json.dumps(values, separators=(",", ":")).replace("<", "\\u003c")
    landing = (HERE / "landing.html").read_text(encoding="utf-8")
    landing = re.sub(r'(?<=<script type="application/json" id="evidence">).*?(?=</script>)',
                     lambda _: payload, landing, flags=re.S)
    if hero:
        uri = "data:image/png;base64," + base64.b64encode(hero).decode()
        landing = re.sub(r'(<img\s+id="plate"[^>]*?\s+src=")[^"]*', lambda m: m[1] + uri, landing)
        (out / "landing.html").write_text(landing, encoding="utf-8", newline="\n")
    style = re.search(r"<style>.*?</style>", landing, re.S)[0]
    chart = re.search(r'<!-- chart start -->(.*?)<!-- chart end -->', landing, re.S)[1]
    script = re.search(r'<script id="chart-code">.*?</script>', landing, re.S)[0]
    chart = chart.replace('href="evidence/head-to-head.json"', 'href="head-to-head.json"')
    # A standalone chart may live under build/ or on a different drive.
    for href in (BENCH, "../docs/reports/PDFJS_PARITY_REPORT.md", "../docs/validation/" + AUDIT.name):
        target = (HERE / href).resolve()
        try:
            link = quote(Path(os.path.relpath(target, out)).as_posix())
        except ValueError:
            link = target.as_uri()
        chart = chart.replace(f'href="{href}"', f'href="{link}"')
    page = ('<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">'
            '<meta name="color-scheme" content="light dark"><link rel="icon" href="data:,"><title>EXReader benchmark results</title>' +
            style + '<main>' + chart + '</main><script type="application/json" id="evidence">' + payload + '</script>' + script + '</html>')
    (out / "charts.html").write_text(page, encoding="utf-8", newline="\n")
