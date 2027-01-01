"""Serve the offline playground on loopback. Python 3.10+ standard library."""
import argparse
from contextlib import nullcontext
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import mimetypes
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import sys
import tempfile
import threading
from urllib.parse import parse_qs, urlsplit
import webbrowser
from zipfile import ZipFile

from assets import BENCH, FORM, GUIDES, LAB, REPORT_ALIASES, SAMPLES, WASM
from memory import Peak

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
SCRATCH = ROOT / "build" / "showcase"
FILES = {"showcase/" + name for name in ("index.html", "landing.html", "reader.png", *LAB, FORM, BENCH,
         "evidence/head-to-head.json", "evidence/render-comparison.png", "evidence/charts.html",
         "samples/README.md", *("samples/" + f for f in SAMPLES.values()))}
FILES.update("wasm/" + name for name in (*WASM, "README.md"))
FILES.update("showcase/quickstart/" + name for name in ("pages.c", "pages.py", "pages.mjs", "CMakeLists.txt"))
FILES.update((*GUIDES, "SECURITY.md",
              "docs/README_OSS_EN.md", "docs/README_OSS_ZH.md", "docs/SHOW_HN_LAUNCH.md",
              "docs/validation/audit-perf-20261210.json"))


def browser_path():
    for name in ("chrome", "google-chrome", "msedge", "chromium", "chromium-browser"):
        if path := shutil.which(name):
            return path
    for path in (r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                 r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
                 "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"):
        if Path(path).is_file():
            return path
    return None


def default_library():
    candidates = [HERE / "runtime" / "windows-x64" / "exreader.dll"] if sys.platform == "win32" else []
    candidates.extend(ROOT / "build/native" / name for name in
                      ("libexreader.dll", "exreader.dll", "Release/exreader.dll", "libexreader.so", "libexreader.dylib"))
    return next((p for p in candidates if p.is_file()), None)


class Workbench(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, port, library, landing=HERE / "landing.html"):
        self.library = library.resolve() if library else None
        self.landing = landing
        self.browser_pid = self.sampler = None
        self.token = secrets.token_urlsafe(20)
        self.sample_id = None
        self.lock = threading.Lock()
        self.slots = threading.BoundedSemaphore(2)
        super().__init__(("127.0.0.1", port), Handler)
        self.origin = "http://127.0.0.1:" + str(self.server_port)

    def memory(self, start, token, sample_id):
        unavailable = dict(peak_bytes=None, memory_scope="Open using Start-Showcase to measure browser RSS")
        if not self.browser_pid or token != self.token:
            return unavailable
        with self.lock:
            if start:
                if self.sampler:
                    self.sampler.finish()
                self.sampler = Peak(self.browser_pid)
                self.sample_id = secrets.token_hex(8)
                return {"id": self.sample_id}
            if self.sampler and sample_id == self.sample_id:
                result = self.sampler.finish()
                self.sampler = None
                return result
        return unavailable

    def server_close(self):
        if self.sampler:
            self.sampler.finish()
        super().server_close()


class Handler(BaseHTTPRequestHandler):
    timeout = 20

    def log_message(self, *unused):
        pass

    def reply(self, data, mime, status=200):
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header("Cross-Origin-Resource-Policy", "same-origin")
        self.send_header("Cache-Control", "no-store" if self.command == "POST" else "no-cache")
        self.end_headers()
        try:
            self.wfile.write(data)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def obj(self, obj, status=200):
        self.reply(json.dumps(obj).encode(), "application/json", status)

    def local_host(self):
        return self.headers.get("Host") in ("127.0.0.1:" + str(self.server.server_port),
                                            "localhost:" + str(self.server.server_port))

    def do_GET(self):
        if not self.local_host():
            return self.obj({"error": "Loopback host required"}, 403)
        key = urlsplit(self.path).path.removeprefix("/")
        key = REPORT_ALIASES.get(key, key)
        if key in ("", "showcase/", "lab"):
            self.send_response(302)
            self.send_header("Location", "/showcase/landing.html" if not key else "/showcase/index.html")
            self.end_headers()
            return
        if key == "showcase/api/status.json":
            return self.obj({"native": self.server.library is not None, "rss": bool(self.server.browser_pid)})
        if key.startswith(("showcase/pdfjs/", "showcase/wasm/")):
            key = key.removeprefix("showcase/")
        try:
            if key.startswith("pdfjs/"):
                with ZipFile(HERE / "pdfjs.zip") as runtime:
                    data = runtime.read(key.removeprefix("pdfjs/"))
            elif key == "showcase/landing.html":
                data = self.server.landing.read_bytes()
            elif key in FILES:
                data = (ROOT / key).read_bytes()
            else:
                return self.obj({"error": "Unknown resource"}, 404)
        except (FileNotFoundError, KeyError):
            return self.obj({"error": "Resource missing"}, 404)
        mime = {".mjs": "text/javascript", ".js": "text/javascript", ".wasm": "application/wasm", ".css": "text/css",
                ".md": "text/plain; charset=utf-8", ".html": "text/html; charset=utf-8"}.get(Path(key).suffix)
        self.reply(data, mime or mimetypes.guess_type(key)[0] or "application/octet-stream")

    def do_POST(self):
        host = self.headers.get("Host")
        if not self.local_host() or self.headers.get("Origin") not in (None, "http://" + host) or self.headers.get("X-Showcase") != "1":
            return self.obj({"error": "Same-origin workbench request required"}, 403)
        url = urlsplit(self.path)
        path = url.path.removeprefix("/showcase")
        params = parse_qs(url.query)
        try:
            if path in ("/api/memory/start", "/api/memory/stop"):
                return self.obj(self.server.memory(path.endswith("/start"), self.headers.get("X-Session"),
                                                   params.get("id", [None])[0]))
            if path not in ("/api/native/race", "/api/native/page"):
                return self.obj({"error": "Unknown operation"}, 404)
            # Browser-selected PDFs never enter the native subprocess. Read only
            # the three named fixtures that are already in this checkout.
            sample = SAMPLES.get(params.get("sample", [""])[0])
            if not self.server.library or not sample or int(self.headers.get("Content-Length", 0)):
                return self.obj({"error": "Native comparisons require a bundled sample name"}, 400)
            selected = []
            if path.endswith("/page"):
                index = int(params.get("index", ["-1"])[0])
                if not 0 <= index < 10000:
                    raise ValueError("Invalid page index")
                selected = [str(index)]
            with self.server.slots:
                data = (HERE / "samples" / sample).read_bytes()
                result = subprocess.run([sys.executable, str(HERE / "native.py"), str(self.server.library), *selected],
                                        input=data, capture_output=True, timeout=120)
            if result.returncode:
                message = result.stderr.decode("utf-8", "replace").strip()
                return self.obj({"error": message[-480:] or f"Native worker exited ({result.returncode})"})
            self.reply(result.stdout, "application/octet-stream" if selected else "application/json")
        except (OSError, ValueError, subprocess.TimeoutExpired) as exc:
            self.obj({"error": str(exc)[:480]})


def main():
    # A redirected Windows console can use a code page missing the SDK path.
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(errors="backslashreplace")
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--port", type=int, default=8765, help="use 0 for an available port")
    ap.add_argument("--library", type=Path, default=default_library())
    ap.add_argument("--wasm-only", action="store_true", help="disable native sample comparisons")
    ap.add_argument("--open", action="store_true", help="open a dedicated browser with RSS measurement")
    args = ap.parse_args()
    if args.wasm_only:
        args.library = None
    if args.library and not args.library.is_file():
        ap.error("--library must point to an EXReader shared library")
    process = None
    profile_dir = nullcontext()
    if args.open:
        SCRATCH.mkdir(parents=True, exist_ok=True)
        profile_dir = tempfile.TemporaryDirectory(dir=SCRATCH, ignore_cleanup_errors=True)
    with Workbench(args.port, args.library) as server, profile_dir as profile:
        url = server.origin + "/showcase/index.html"
        print(f"EXReader workbench  {url}\nNative library      {server.library or 'off'}\nStop with Ctrl+C", flush=True)
        if args.open:
            exe = browser_path()
            if exe:
                process = subprocess.Popen([exe, "--user-data-dir=" + profile, "--no-first-run",
                                            "--no-default-browser-check", "--disable-background-networking",
                                            "--app=" + url + "?track=" + server.token])
                server.browser_pid = process.pid
            else:
                webbrowser.open(url)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass
        finally:
            if process and process.poll() is None:
                process.terminate()
                process.wait(timeout=10)


if __name__ == "__main__":
    main()
