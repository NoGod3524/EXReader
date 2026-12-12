"""Drive the same race button as a reader. Store every sample and interactive charts."""
import argparse
import base64
from datetime import datetime, timezone
from hashlib import sha256
import importlib.metadata
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import threading
from zipfile import ZipFile

import charts
from server import HERE, ROOT, SCRATCH, SAMPLES, Workbench, browser_path, default_library


def record_file(path):
    return dict(sha256=sha256(path.read_bytes()).hexdigest(), bytes=path.stat().st_size)


def cpu_name():
    if sys.platform == "win32":
        import winreg
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as cpu:
            return winreg.QueryValueEx(cpu, "ProcessorNameString")[0].strip()
    return platform.processor() or platform.machine()


def check_interface(library, exe, out, playwright):
    from playwright.sync_api import expect
    errors, requests = [], []
    with Workbench(0, library, landing=out/"landing.html") as server, playwright() as pw:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            with pw.chromium.launch(executable_path=exe, headless=True, downloads_path=SCRATCH) as browser:
                page = browser.new_page(viewport={"width":390, "height":844}, color_scheme="light")
                page.on("pageerror", lambda e: errors.append(str(e)))
                page.on("console", lambda m: errors.append(m.text) if m.type == "error" else None)
                page.on("request", lambda r: requests.append(r.url) if r.url.startswith(("http://","https://")) else None)
                page.goto(server.origin + "/showcase/landing.html")
                page.wait_for_function("document.querySelector('#plate').naturalWidth === 640")
                assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), "Landing overflows the mobile viewport"
                tabs = ("python", "node", "cmake", "worker", "c")
                for name in tabs:
                    page.click("#tab-"+name)
                    expect(page.locator("#code-"+name)).to_be_visible()
                page.click("#theme")
                expect(page.locator("html")).to_have_attribute("data-theme", "dark")
                page.select_option("#dataset", "audit")
                expect(page.locator(".barrow")).to_have_count(11)
                page.select_option("#dataset", "races")
                page.select_option("#metric", "peak_bytes")
                expect(page.locator("#bars")).to_contain_text("MB")
                page.click("#open-lab")
                expect(page.locator("body")).to_have_attribute("data-ready", "true")
                page.evaluate("""async () => {
                    const data = await (await fetch('samples/atlas.pdf')).arrayBuffer();
                    const dt = new DataTransfer();
                    dt.items.add(new File([data], 'dropped-atlas.pdf', {type:'application/pdf'}));
                    document.querySelector('#drop').dispatchEvent(new DragEvent('drop', {dataTransfer:dt,bubbles:true}));
                }""")
                expect(page.locator("#sample")).to_have_value("upload")
                page.click("#race")
                page.wait_for_function("window.showcaseResult", timeout=180000)
                dropped = page.evaluate("window.showcaseResult")
                if not dropped["comparable"] or dropped["errors"] or dropped["sha256"] != record_file(HERE/"samples/atlas.pdf")["sha256"]:
                    raise ValueError(f"Drop comparison failed: {dropped['errors']}")
                page.set_input_files("#upload", {"name":"plain-text.pdf", "mimeType":"application/pdf", "buffer":b"Plain text."})
                page.click("#race")
                page.wait_for_function("window.showcaseResult?.document === 'plain-text.pdf'")
                rejected = page.evaluate("window.showcaseResult")
                if len(rejected["errors"]) != 2 or rejected["speedup"] is not None:
                    raise ValueError("Invalid PDF produced an incomplete error or a speedup")
                recovered = ROOT/"tests/fixtures/pdf-color/shading-axial.pdf"
                page.set_input_files("#upload", recovered)
                page.click("#race")
                page.wait_for_function("window.showcaseResult?.document === 'shading-axial.pdf'")
                if not page.evaluate("window.showcaseResult.comparable && !window.showcaseResult.errors.length"):
                    raise ValueError("File picker did not recover with the shading fixture")
                page.goto((out/"charts.html").as_uri())
                expect(page.locator(".barrow").nth(2)).to_be_visible()
                page.goto((out/"landing.html").as_uri())
                page.click("#open-lab")
                expect(page.locator("#launch")).to_be_visible()
                outside = [u for u in requests if not u.startswith(server.origin + "/")]
                if errors or outside:
                    raise ValueError({"console_errors":errors, "external_requests":outside})
                return dict(mobile_width=390, quickstart_tabs=len(tabs), theme="dark", local_file_landing=True,
                            standalone_chart=True, dropped_pdf_sha256=dropped["sha256"], console_errors=errors,
                            rejected_errors=rejected["errors"], file_picker_recovery=recovered.name, external_requests=outside)
        finally:
            server.shutdown()
            thread.join()


def run():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--out", type=Path, help="results directory (default: build/showcase/results)")
    ap.add_argument("--library", type=Path, default=default_library())
    ap.add_argument("--browser", type=Path, help="Chromium-family executable, defaults to installed Chrome/Edge")
    ap.add_argument("--runtime", choices=["native","wasm","both"], default="both")
    ap.add_argument("--repeats", type=int, default=4)
    ap.add_argument("--pdf", type=Path, action="append", help="use this PDF instead of the bundled set; repeatable")
    ap.add_argument("--update-landing", action="store_true", help="replace landing evidence with this complete bundled run")
    args = ap.parse_args()
    if not args.library or not args.library.is_file() or args.repeats < 1:
        ap.error("Provide an existing library and a positive repeat count")
    if args.update_landing and (args.pdf or args.runtime != "both"):
        ap.error("--update-landing requires the bundled documents and both runtimes")
    if args.pdf and args.runtime == "native":
        ap.error("Custom PDFs stay in the browser. Use --runtime wasm for --pdf.")
    try:
        from playwright.sync_api import sync_playwright
    except ImportError:
        ap.error("Install Python Playwright (python -m pip install playwright)")
    public = HERE / "evidence"
    out = (args.out or SCRATCH/"results").resolve()
    if args.update_landing and (args.out is None or out == public):
        out = SCRATCH / "release-capture"
    out.mkdir(parents=True, exist_ok=True)
    SCRATCH.mkdir(parents=True, exist_ok=True)
    for var in ("TEMP", "TMP", "TMPDIR"):
        os.environ[var] = str(SCRATCH)
    exe = str(args.browser.resolve()) if args.browser else browser_path()
    cases = [(None, p.resolve()) for p in args.pdf] if args.pdf else [(key, HERE/"samples"/file) for key,file in SAMPLES.items()]
    modes = ("wasm",) if args.pdf else ("native", "wasm") if args.runtime == "both" else (args.runtime,)
    def git(*opts):
        try:
            return subprocess.check_output(["git", "-C", str(ROOT), *opts], text=True, stderr=subprocess.DEVNULL).strip()
        except (FileNotFoundError, subprocess.CalledProcessError):
            return None  # Source archives still carry the measured artifact hashes.
    with ZipFile(HERE / "pdfjs.zip") as runtime:
        modules = ["build/pdf.min.mjs", "build/pdf.worker.min.mjs"]
        js = dict(version=json.loads(runtime.read("package.json"))["version"], zip_bytes=(HERE/"pdfjs.zip").stat().st_size,
                  module_bytes=sum(runtime.getinfo(n).file_size for n in modules),
                  module_sha256={n:sha256(runtime.read(n)).hexdigest() for n in modules})
    report = dict(captured_utc=datetime.now(timezone.utc).isoformat(), source_revision=git("rev-parse","HEAD"),
                  engine_tree=git("rev-parse","HEAD:src"), platform=platform.platform(), cpu=cpu_name(),
                  cpu_threads=os.cpu_count(), python=platform.python_version(), playwright=importlib.metadata.version("playwright"),
                  library=record_file(args.library), wasm=record_file(ROOT/"wasm/exreader.wasm"),
                  wasm_glue=record_file(ROOT/"wasm/exreader.js"), pdfjs=js,
                  harness_sha256={p:record_file(ROOT/p)["sha256"] for p in (
                      "showcase/run_head_to_head.py","showcase/server.py","showcase/native.py","showcase/memory.py",
                      "showcase/lab.js","showcase/compare.mjs","showcase/wasm-worker.mjs","wasm/pdf.mjs","wasm/bridge.c")},
                  repeats=args.repeats, width_px=640, browser=None, trials=[], summary={}, failures=[],
                  method="Fresh browser per pair; engine order alternates by repeat. Open in-memory; full deck is the sum of the first sequential render of every page. Median per engine; speedup = pdf.js median / EXReader median. Native OS high-water RSS; dedicated browser tree RSS sampled every 25 ms. Includes host overhead; MB = 1,000,000 bytes.")
    hero = None
    with Workbench(0, args.library) as server, sync_playwright() as pw:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            for rep in range(args.repeats):
                for case_index, (key, path) in enumerate(cases, 1):
                    digest = record_file(path)
                    for mode in modes:
                        # Distinct uploads can have the same filename.
                        name = path.name if key else f"{case_index}. {path.name}"
                        label = f"{name} · {mode}"
                        print(f"{rep+1}/{args.repeats}  {label}", flush=True)
                        browser = pw.chromium.launch(executable_path=exe, headless=True, downloads_path=SCRATCH,
                                                     args=["--disable-background-networking"])
                        errors, warnings = [], []
                        trial = {"case":label, "repeat":rep+1, "console_errors":errors, "warnings":warnings}
                        report["trials"].append(trial)
                        try:
                            report["browser"] = browser.version
                            cdp = browser.new_browser_cdp_session()
                            procs = cdp.send("SystemInfo.getProcessInfo")["processInfo"]
                            server.browser_pid = next(p["id"] for p in procs if p["type"] == "browser")
                            page = browser.new_page(viewport={"width":1440, "height":960}, color_scheme="light")
                            page.on("pageerror", lambda e: errors.append(str(e)))
                            page.on("console", lambda m: (errors if m.type == "error" else warnings).append(m.text) if m.type in ("warning","error") else None)
                            order = "pdfjs-first" if rep % 2 else "exreader-first"
                            page.goto(server.origin + "/showcase/index.html?order=" + order + "&track=" + server.token)
                            page.wait_for_selector("body[data-ready]")
                            if key:
                                page.select_option("#sample", key)
                            else:
                                page.set_input_files("#upload", path)
                            if key:
                                page.select_option("#engine", mode)
                            page.click("#race")
                            page.wait_for_function("window.showcaseResult || (!document.querySelector('#race').disabled && !document.querySelector('#status').textContent.startsWith('Ready'))", timeout=300000)
                            data = page.evaluate("window.showcaseResult")
                            trial["result"] = data
                            if not data or data["errors"] or errors or not data["comparable"]:
                                raise ValueError((data or {}).get("errors") or errors or page.inner_text("#status"))
                            if data["sha256"] != digest["sha256"] or data["bytes"] != digest["bytes"] or not data["pdfjs"]["real_worker"]:
                                raise ValueError("Input identity or pdf.js worker mismatch")
                            for side in ("exreader","pdfjs"):
                                metrics = data[side]
                                if len(metrics["page_ms"]) != metrics["pages"] or (key and not metrics.get("peak_bytes")) or not metrics["deck_ms"]:
                                    raise ValueError(f"Incomplete {side} measurements")
                            if not data["preview"]:
                                raise ValueError("Missing canvas comparison")
                            if key and not all(data["preview"][s+"_nonwhite_pixels"] for s in ("exreader","pdfjs")):
                                raise ValueError("Blank first-page output on a nonblank reference page")
                            # Exercise the user-visible inspection controls outside measurement.
                            if rep == 0:
                                page.check("#overlay")
                                assert page.locator("#diff").is_visible()
                                page.uncheck("#overlay")
                                if key == "atlas" and mode == "native":
                                    page.locator("#comparison").screenshot(path=out/"render-comparison.png")
                                    value = page.eval_on_selector("#ex","c => c.toDataURL('image/png').split(',')[1]")
                                    hero = base64.b64decode(value)
                                if key in ("atlas","book") and mode == "wasm":
                                    page.click("#extract")
                                    page.wait_for_selector("#extracted:visible")
                                    text = page.inner_text("#extracted")
                                    if len(text.strip()) < 15 or text == "This page has no text layer.":
                                        raise ValueError("Expected a real WASM text layer")
                                    trial["extracted_text_start"] = text[:160]
                                if data["exreader"]["pages"] > 1:
                                    page.click("#next")
                                    page.wait_for_function("!document.querySelector('#race').disabled && window.showcaseResult?.preview?.page === 2")
                            if errors:
                                raise ValueError(errors)
                        except Exception as exc:
                            report["failures"].append({"case":label, "repeat":rep+1, "error":str(exc)})
                            print("  FAILED", str(exc), flush=True)
                        finally:
                            browser.close()
                            server.browser_pid = None
        finally:
            server.shutdown()
            thread.join()
    for trial in report["trials"]:
        label = trial["case"]
        if label in report["summary"] or any(f["case"] == label for f in report["failures"]):
            continue
        runs = [t["result"] for t in report["trials"] if t["case"] == label]
        row = {"pages":runs[0]["exreader"]["pages"], "sha256":runs[0]["sha256"]}
        for side in ("exreader","pdfjs"):
            row[side] = {field: statistics.median(r[side][field] for r in runs)
                         for field in ("open_ms", "first_ms", "deck_ms", "peak_bytes", "heap_bytes")
                         if all(r[side].get(field) is not None for r in runs)}
        row["speedup"] = row["pdfjs"]["deck_ms"] / row["exreader"]["deck_ms"]
        report["summary"][label] = row
    charts.build(report, out, hero if args.update_landing and not report["failures"] else None)
    if args.update_landing and not report["failures"]:
        try:
            report["interface_checks"] = check_interface(args.library, exe, out, sync_playwright)
        except Exception as exc:
            report["failures"].append({"case":"interface checks", "error":repr(exc)})
    (out/"head-to-head.json").write_text(json.dumps(report, indent=2, ensure_ascii=False)+"\n", encoding="utf-8", newline="\n")
    if args.update_landing and not report["failures"]:
        public.mkdir(exist_ok=True)
        for name in ("head-to-head.json", "render-comparison.png"):
            shutil.copyfile(out/name, public/name)
        charts.build(report, public)
        shutil.copyfile(out/"landing.html", HERE/"landing.html")
        print(public/"head-to-head.json", flush=True)
    else:
        print(out/"head-to-head.json", flush=True)
    return bool(report["failures"])


if __name__ == "__main__":
    sys.exit(run())
