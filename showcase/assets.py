"""Shared runtime manifest for the loopback server and the static export."""

SAMPLES = {"atlas": "atlas.pdf", "book": "shs.pdf", "stream": "stream.pdf"}
FORM = "samples/interactive/field-notes.pdf"
BENCH = "evidence/web-bench.json"
LAB = ("lab.css", "lab.js", "reader.mjs", "tiles.mjs", "compare.mjs", "wasm-worker.mjs", "fonts.mjs")
WASM = ("exreader.js", "exreader.wasm", "pdf.mjs", "layers.mjs", "range.mjs", "worker-client.mjs",
        "pdf-worker.mjs", "worker-pool.mjs")
# Keep published download URLs working after moving the source documents.
REPORT_ALIASES = {name: f"docs/reports/{name}" for name in ("PDFJS_PARITY_REPORT.md", "SHOWCASE_REPORT.md")}
GUIDES = ("README.md", "wasm/README.md", *REPORT_ALIASES.values(),
          "docs/CAPABILITY-MATRIX.md", "LICENSE", "THIRD_PARTY_NOTICES.md")
