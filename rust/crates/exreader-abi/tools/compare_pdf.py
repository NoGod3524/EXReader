# SPDX-License-Identifier: MIT
"""Compare first pages or complete PDFs between two trusted SDK DLLs."""

import argparse
from collections import Counter, deque
import ctypes as c
import json
import math
import os
from pathlib import Path
import queue
import re
import struct
import subprocess
import sys
import tempfile
import threading

SCRIPT = Path(__file__).resolve()
ROOT = SCRIPT.parents[4]
DEFAULT_FIXTURES = ROOT / "tests/fixtures"

# Reuse public ctypes definitions from showcase/native.py.
sys.path.insert(0, str(ROOT / "showcase"))
from native import Bitmap, Error, OpenOptions, Page  # noqa: E402

SCHEMA_VERSION = 1
EXR_OK = 0
EXR_PDF = 8

MIN_EXTENT = 8
MAX_EXTENT = 4096
DEFAULT_EXTENT = 192
DEFAULT_BATCH_SIZE = 64
MAX_BATCH_SIZE = 512
DEFAULT_TIMEOUT = 30.0
DEFAULT_MEMORY_LIMIT_MB = 768
MAX_MEMORY_LIMIT_MB = 8192
MAX_PDF_BYTES = 16 * 1024 * 1024
MAX_PIXELS_HARD = 16 * 1024 * 1024
MAX_META_BYTES = 256 * 1024
MAX_DOCUMENT_PAGES = 10_000  # Same bound as the PDF reader.

FRAME_REQ = struct.Struct(">I")
FRAME_RESP = struct.Struct(">II")

WORKER_FAILURE_STAGES = frozenset({
    "worker_timeout",
    "worker_crash",
    "worker_error",
    "abi_violation",
})

CLASSIFICATION_RANK = {
    "exact": 0,
    "agreed_non_renderable": 0,
    "pixel_diff": 1,
    "geometry_mismatch": 2,
    "size_mismatch": 3,
    "status_mismatch": 4,
    "failure": 5,
    "blocked": 5,
    "missing": 5,
}

STATUS_NAMES = {
    0: "EXR_OK",
    1: "EXR_ARGUMENT",
    2: "EXR_MEMORY",
    3: "EXR_IO",
    4: "EXR_ENCODING",
    5: "EXR_FORMAT",
    6: "EXR_LIMIT",
    7: "EXR_DATABASE",
    8: "EXR_FONT",
    9: "EXR_CANCELLED",
    10: "EXR_PASSWORD",
    11: "EXR_UNSUPPORTED",
    12: "EXR_NO_TEXT_LAYER",
    13: "EXR_NO_TEXT_AT_POINT",
    14: "EXR_DRM_PASSPHRASE_REQUIRED",
    15: "EXR_DRM_PASSPHRASE_INCORRECT",
    16: "EXR_DRM_LICENSE_EXPIRED",
    17: "EXR_DRM_UNSUPPORTED",
    18: "EXR_DRM_LICENSE_INVALID",
}

VALID_NAME_RE = re.compile(r"^[A-Za-z0-9._/-]+\.pdf$", re.IGNORECASE)


def require(ok, message):
    if not ok:
        raise ValueError(message)


def status_name(code):
    if code is None:
        return None
    return STATUS_NAMES.get(code, f"EXR_STATUS_{code}")


def max_pixels_for_extent(extent):
    side = max(1024, extent + 16)
    return min(MAX_PIXELS_HARD, side * side)


def expected_abi_version(repo_root=ROOT):
    header = (repo_root / "include/exr/version.h").read_text(encoding="ascii")
    match = re.search(r"#define\s+EXR_ABI_VERSION\s+(\d+)u", header)
    require(match is not None, "EXR_ABI_VERSION not found in include/exr/version.h")
    return int(match.group(1))


def normalize_prefix(prefix):
    return prefix.replace("\\", "/").lstrip("/")


def discover_fixtures(fixtures_root, prefixes=(), manifest=None, repo_root=ROOT):
    fixtures_root = Path(fixtures_root).resolve()
    require(fixtures_root.is_dir(), "Fixtures directory does not exist")
    norm_prefixes = [normalize_prefix(p) for p in prefixes if p]

    if manifest is not None:
        manifest_path = Path(manifest).resolve()
        require(manifest_path.is_file(), "Manifest file does not exist")
        raw = [
            line.strip().replace("\\", "/")
            for line in manifest_path.read_text(encoding="utf-8").splitlines()
            if line.strip() and not line.lstrip().startswith("#")
        ]
        require(len(raw) == len(set(raw)), "Duplicate entries in manifest")
        names = sorted(raw)
        source = "manifest"
    else:
        default_root = (repo_root / "tests/fixtures").resolve()
        names = None
        source = "filesystem-walk"
        if fixtures_root == default_root:
            names = _git_tracked_pdfs(repo_root)
            if names is not None:
                source = "git-ls-files"
        if names is None:
            names = _walk_pdfs(fixtures_root)

    if norm_prefixes:
        names = [n for n in names if any(n.startswith(p) for p in norm_prefixes)]
    return names, source


def _git_tracked_pdfs(repo_root):
    try:
        proc = subprocess.run(
            ["git", "-C", str(repo_root), "ls-files", "-z", "--", "tests/fixtures"],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            timeout=15,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if proc.returncode != 0 or not proc.stdout:
        return None
    prefix = "tests/fixtures/"
    found = set()
    for entry in proc.stdout.decode("utf-8", errors="strict").split("\0"):
        if not entry:
            continue
        posix = entry.replace("\\", "/")
        if posix.startswith(prefix) and posix.lower().endswith(".pdf"):
            found.add(posix[len(prefix):])
    return sorted(found) if found else None


def _walk_pdfs(fixtures_root):
    found = []
    for dirpath, dirnames, filenames in os.walk(fixtures_root, followlinks=False):
        dirnames[:] = sorted(
            d for d in dirnames
            if not d.startswith(".") and not (Path(dirpath) / d).is_symlink()
        )
        for filename in sorted(filenames):
            if not filename.lower().endswith(".pdf"):
                continue
            rel = (Path(dirpath) / filename).relative_to(fixtures_root).as_posix()
            found.append(rel)
    found.sort()
    return found


def validate_fixture(fixtures_root, name, max_bytes=MAX_PDF_BYTES):
    fixtures_root = Path(fixtures_root).resolve()
    parts = name.split("/") if name else []
    if (
        not name
        or "\0" in name
        or "\\" in name
        or name.startswith("/")
        or any(part in ("", ".", "..") for part in parts)
        or not VALID_NAME_RE.fullmatch(name)
    ):
        return "blocked", "invalid fixture relative path"
    candidate = fixtures_root / name
    if not os.path.lexists(candidate):
        return "missing", "fixture file not found"
    if candidate.is_symlink():
        return "blocked", "symlink fixture rejected"
    try:
        resolved = candidate.resolve(strict=True)
    except OSError:
        return "blocked", "unresolvable fixture path"
    if not resolved.is_relative_to(fixtures_root) or not resolved.is_file():
        return "blocked", "fixture outside fixtures root or not a regular file"
    try:
        size = resolved.stat().st_size
    except OSError:
        return "blocked", "unable to stat fixture"
    if size > max_bytes:
        return "blocked", f"fixture exceeds {max_bytes} byte limit"
    return "ok", resolved


def compute_scale(geometry, extent):
    bounds = geometry["bounds"]
    unit_scale = geometry["unit_scale"]
    if not all(isinstance(v, (int, float)) and math.isfinite(v) for v in (*bounds, unit_scale)):
        return None
    if unit_scale <= 0:
        return None
    longest = max(bounds[2] - bounds[0], bounds[3] - bounds[1]) * unit_scale
    if not math.isfinite(longest) or longest <= 0:
        return None
    scale = min(1.0, float(extent) / longest)
    if not math.isfinite(scale) or scale <= 0:
        return None
    return scale


def pack_rgba_bytes(raw_buffer, width, height, stride):
    """Pack a raw bitmap buffer respecting row stride into tightly packed RGBA bytes."""
    require(width > 0 and height > 0, "invalid bitmap dimensions")
    row_bytes = width * 4
    require(stride >= row_bytes, "bitmap stride smaller than width * 4")
    needed = stride * (height - 1) + row_bytes
    view = memoryview(raw_buffer)
    require(len(view) >= needed, "raw buffer shorter than declared bitmap dimensions")
    if stride == row_bytes:
        return bytes(view[: row_bytes * height])
    return b"".join(bytes(view[y * stride : y * stride + row_bytes]) for y in range(height))


def compare_rgba(ref_bytes, cand_bytes, width, height):
    """Compare two tightly packed RGBA byte buffers and return exact error metrics."""
    require(width > 0 and height > 0, "invalid dimensions for RGBA comparison")
    total_pixels = width * height
    total_channels = total_pixels * 4
    require(
        len(ref_bytes) == total_channels and len(cand_bytes) == total_channels,
        "packed RGBA byte length mismatch",
    )
    if ref_bytes == cand_bytes:
        return {
            "exact": True,
            "width": width,
            "height": height,
            "total_pixels": total_pixels,
            "total_channels": total_channels,
            "peak_channel_diff": 0,
            "total_abs_error": 0,
            "mean_abs_error": 0.0,
            "changed_channels": 0,
            "changed_pixels": 0,
        }

    ref_mv = memoryview(ref_bytes)
    cand_mv = memoryview(cand_bytes)
    row_bytes = width * 4
    peak = 0
    total_abs = 0
    changed_channels = 0
    changed_pixels = 0

    for offset in range(0, total_channels, row_bytes):
        ref_row = ref_mv[offset : offset + row_bytes]
        cand_row = cand_mv[offset : offset + row_bytes]
        if ref_row == cand_row:
            continue
        ref_u32 = ref_row.cast("I")
        cand_u32 = cand_row.cast("I")
        for x in range(width):
            if ref_u32[x] != cand_u32[x]:
                changed_pixels += 1
                base = x * 4
                for ch in range(4):
                    delta = abs(ref_row[base + ch] - cand_row[base + ch])
                    if delta:
                        changed_channels += 1
                        total_abs += delta
                        if delta > peak:
                            peak = delta

    return {
        "exact": False,
        "width": width,
        "height": height,
        "total_pixels": total_pixels,
        "total_channels": total_channels,
        "peak_channel_diff": peak,
        "total_abs_error": total_abs,
        "mean_abs_error": round(total_abs / total_channels, 6),
        "changed_channels": changed_channels,
        "changed_pixels": changed_pixels,
    }


def _apply_memory_limit(memory_limit_mb):
    if memory_limit_mb <= 0:
        return None
    limit_bytes = memory_limit_mb * 1024 * 1024
    if sys.platform == "win32":
        from ctypes import wintypes as w

        kernel32 = c.WinDLL("kernel32", use_last_error=True)
        kernel32.CreateJobObjectW.argtypes = [c.c_void_p, w.LPCWSTR]
        kernel32.CreateJobObjectW.restype = w.HANDLE
        kernel32.SetInformationJobObject.argtypes = [w.HANDLE, c.c_int, c.c_void_p, w.DWORD]
        kernel32.SetInformationJobObject.restype = w.BOOL
        kernel32.AssignProcessToJobObject.argtypes = [w.HANDLE, w.HANDLE]
        kernel32.AssignProcessToJobObject.restype = w.BOOL
        kernel32.GetCurrentProcess.restype = w.HANDLE
        kernel32.CloseHandle.argtypes = [w.HANDLE]
        kernel32.CloseHandle.restype = w.BOOL

        class BasicLimitInfo(c.Structure):
            _fields_ = [
                ("PerProcessUserTimeLimit", c.c_int64),
                ("PerJobUserTimeLimit", c.c_int64),
                ("LimitFlags", w.DWORD),
                ("MinimumWorkingSetSize", c.c_size_t),
                ("MaximumWorkingSetSize", c.c_size_t),
                ("ActiveProcessLimit", w.DWORD),
                ("Affinity", c.c_size_t),
                ("PriorityClass", w.DWORD),
                ("SchedulingClass", w.DWORD),
            ]

        class ExtendedLimitInfo(c.Structure):
            _fields_ = [
                ("BasicLimitInformation", BasicLimitInfo),
                ("IoInfo", c.c_uint64 * 6),
                ("ProcessMemoryLimit", c.c_size_t),
                ("JobMemoryLimit", c.c_size_t),
                ("PeakProcessMemoryUsed", c.c_size_t),
                ("PeakJobMemoryUsed", c.c_size_t),
            ]

        job = kernel32.CreateJobObjectW(None, None)
        if not job:
            raise c.WinError(c.get_last_error())
        info = ExtendedLimitInfo()
        info.BasicLimitInformation.LimitFlags = 0x100  # JOB_OBJECT_LIMIT_PROCESS_MEMORY
        info.ProcessMemoryLimit = limit_bytes
        if not kernel32.SetInformationJobObject(job, 9, c.byref(info), c.sizeof(info)):
            err = c.get_last_error()
            kernel32.CloseHandle(job)
            raise c.WinError(err)
        if not kernel32.AssignProcessToJobObject(job, kernel32.GetCurrentProcess()):
            err = c.get_last_error()
            kernel32.CloseHandle(job)
            raise c.WinError(err)
        return (kernel32, job)
    try:
        import resource

        resource.setrlimit(resource.RLIMIT_AS, (limit_bytes, limit_bytes))
    except (ImportError, ValueError, OSError):
        pass
    return None


def _release_memory_limit(handle):
    if handle is not None:
        kernel32, job = handle
        kernel32.CloseHandle(job)


class NativeFixedSDK:
    """Thin public-API ctypes wrapper for a single loaded EXReader library."""

    def __init__(self, library_path):
        self.path = Path(library_path).resolve()
        self._dll_dir = (
            os.add_dll_directory(str(self.path.parent))
            if os.name == "nt"
            else None
        )
        try:
            lib = c.CDLL(str(self.path))
            ptr = c.c_void_p
            size_t = c.c_size_t
            err_p = c.POINTER(Error)

            lib.exr_version.argtypes = []
            lib.exr_version.restype = c.c_char_p
            lib.exr_abi_version.argtypes = []
            lib.exr_abi_version.restype = c.c_uint32
            lib.exr_fixed_open_memory.argtypes = [
                c.c_int,
                c.c_char_p,
                size_t,
                c.POINTER(OpenOptions),
                c.POINTER(ptr),
                err_p,
            ]
            lib.exr_fixed_open_memory.restype = c.c_int
            lib.exr_fixed_pages.argtypes = [ptr, c.POINTER(size_t)]
            lib.exr_fixed_pages.restype = c.POINTER(Page)
            lib.exr_fixed_render.argtypes = [
                ptr,
                size_t,
                c.c_double,
                ptr,
                c.POINTER(Bitmap),
                err_p,
            ]
            lib.exr_fixed_render.restype = c.c_int
            lib.exr_fixed_free.argtypes = [ptr]
            lib.exr_fixed_free.restype = None
            lib.exr_bitmap_free.argtypes = [c.POINTER(Bitmap)]
            lib.exr_bitmap_free.restype = None

            self.lib = lib
            self.abi_version = int(lib.exr_abi_version())
            raw_version = lib.exr_version()
            self.version = raw_version.decode("utf-8", errors="replace") if raw_version else ""
        except Exception:
            self.close()
            raise

    def close(self):
        if self._dll_dir is not None:
            self._dll_dir.close()
            self._dll_dir = None


def _stage_result(
    stage,
    *,
    open_status=None,
    render_status=None,
    geometry=None,
    scale=None,
    size=None,
    error=None,
):
    out = {
        "stage": stage,
        "open_status": open_status,
        "render_status": render_status,
        "geometry": geometry,
        "scale": scale,
        "size": size,
    }
    if error is not None:
        out["error"] = error
    return out


def render_first_page(sdk, data, extent, requested_scale, max_pixels):
    """Compatibility entry point for callers comparing page zero."""
    return render_page(sdk, data, extent, requested_scale, max_pixels, 0)


def render_page(sdk, data, extent, requested_scale, max_pixels, page_index):
    """Open one immutable input and render a zero-based page without host fonts."""
    require(type(page_index) is int and 0 <= page_index < MAX_DOCUMENT_PAGES, "Invalid page index")
    lib = sdk.lib
    err = Error()
    doc = c.c_void_p(1)
    status = int(
        lib.exr_fixed_open_memory(
            EXR_PDF, data, len(data), None, c.byref(doc), c.byref(err)
        )
    )
    if doc.value == 1 or bool(doc) != (status == EXR_OK) or err.code != status:
        if doc.value not in (None, 0, 1):
            lib.exr_fixed_free(doc)
        return (
            _stage_result(
                "abi_violation",
                error="exr_fixed_open_memory violated handle or error contract",
                open_status=status,
                scale=requested_scale,
            ),
            b"",
        )
    if status != EXR_OK:
        return (
            _stage_result("open", open_status=status, scale=requested_scale),
            b"",
        )

    try:
        count = c.c_size_t(0)
        pages = lib.exr_fixed_pages(doc, c.byref(count))
        page_count = int(count.value)
        if page_count > MAX_DOCUMENT_PAGES:
            return (
                _stage_result("abi_violation", open_status=EXR_OK,
                              error="Page count exceeds reader limit"),
                b"",
            )
        if page_index >= page_count:
            return (
                _stage_result(
                    "pages",
                    open_status=EXR_OK,
                    geometry={"page_count": page_count},
                    scale=requested_scale,
                ),
                b"",
            )
        if not pages:
            return (
                _stage_result(
                    "abi_violation",
                    error="exr_fixed_pages returned NULL with positive page count",
                    open_status=EXR_OK,
                    geometry={"page_count": page_count},
                    scale=requested_scale,
                ),
                b"",
            )

        g = pages[page_index].geometry
        raw_bounds = [float(g.bounds[i]) for i in range(4)]
        raw_unit = float(g.unit_scale)
        finite_geom = all(math.isfinite(v) for v in (*raw_bounds, raw_unit))
        geometry = {
            "page_count": page_count,
            "bounds": raw_bounds if finite_geom else [str(v) for v in raw_bounds],
            "unit_scale": raw_unit if finite_geom else str(raw_unit),
            "rotation": int(g.rotation),
            "y_down": int(g.y_down),
        }
        if not finite_geom:
            return (
                _stage_result(
                    "invalid_geometry",
                    open_status=EXR_OK,
                    geometry=geometry,
                    scale=requested_scale,
                ),
                b"",
            )

        scale = compute_scale(geometry, extent) if requested_scale is None else requested_scale
        if scale is None or not math.isfinite(scale) or scale <= 0:
            return (
                _stage_result("invalid_geometry", open_status=EXR_OK, geometry=geometry),
                b"",
            )

        bitmap = Bitmap()
        render_err = Error()
        rc = int(
            lib.exr_fixed_render(
                doc, page_index, float(scale), None, c.byref(bitmap), c.byref(render_err)
            )
        )
        try:
            if render_err.code != rc:
                return (
                    _stage_result(
                        "abi_violation",
                        error="exr_fixed_render error.code did not match return status",
                        open_status=EXR_OK,
                        render_status=rc,
                        geometry=geometry,
                        scale=scale,
                    ),
                    b"",
                )
            if rc != EXR_OK:
                if bitmap.pixels:
                    return (
                        _stage_result(
                            "abi_violation",
                            error="exr_fixed_render returned non-null pixels on failure",
                            open_status=EXR_OK,
                            render_status=rc,
                            geometry=geometry,
                            scale=scale,
                        ),
                        b"",
                    )
                return (
                    _stage_result(
                        "render",
                        open_status=EXR_OK,
                        render_status=rc,
                        geometry=geometry,
                        scale=scale,
                    ),
                    b"",
                )

            width = int(bitmap.width)
            height = int(bitmap.height)
            stride = int(bitmap.stride)
            channels = int(bitmap.channels)
            if (
                not bitmap.pixels
                or channels != 4
                or width <= 0
                or height <= 0
                or stride < width * 4
                or width * height > max_pixels
            ):
                return (
                    _stage_result(
                        "abi_violation",
                        error=(
                            f"invalid bitmap output {width}x{height} "
                            f"ch={channels} stride={stride}"
                        ),
                        open_status=EXR_OK,
                        render_status=EXR_OK,
                        geometry=geometry,
                        scale=scale,
                        size=[width, height],
                    ),
                    b"",
                )

            row_bytes = width * 4
            if stride == row_bytes:
                rgba = c.string_at(bitmap.pixels, row_bytes * height)
            else:
                rgba = b"".join(
                    c.string_at(bitmap.pixels + y * stride, row_bytes)
                    for y in range(height)
                )
            return (
                _stage_result(
                    "rendered",
                    open_status=EXR_OK,
                    render_status=EXR_OK,
                    geometry=geometry,
                    scale=scale,
                    size=[width, height],
                ),
                rgba,
            )
        finally:
            lib.exr_bitmap_free(c.byref(bitmap))
    finally:
        lib.exr_fixed_free(doc)


def _read_exact(stream, count):
    chunks = []
    remaining = count
    while remaining > 0:
        chunk = stream.read(remaining)
        if not chunk:
            return None
        chunks.append(chunk)
        remaining -= len(chunk)
    return b"".join(chunks)


def _write_frame_resp(stream, meta, rgba):
    meta_bytes = json.dumps(meta, allow_nan=False).encode("utf-8")
    stream.write(FRAME_RESP.pack(len(meta_bytes), len(rgba)))
    stream.write(meta_bytes)
    if rgba:
        stream.write(rgba)
    stream.flush()


def _worker_main(dll_path, fixtures_root, extent, memory_limit_mb):
    # Preserve stdout fd for the private binary IPC stream and silence native fd 1 output.
    proto_fd = os.dup(1)
    devnull_fd = os.open(os.devnull, os.O_WRONLY)
    try:
        os.dup2(devnull_fd, 1)
    finally:
        os.close(devnull_fd)
    proto_out = os.fdopen(proto_fd, "wb", buffering=0)
    stdin_in = sys.stdin.buffer
    max_pixels = max_pixels_for_extent(extent)
    job_handle = None
    sdk = None
    try:
        job_handle = _apply_memory_limit(memory_limit_mb)
        abi_expected = expected_abi_version()
        sdk = NativeFixedSDK(dll_path)
        if sdk.abi_version != abi_expected:
            _write_frame_resp(
                proto_out,
                {
                    "ready": False,
                    "error": f"ABI mismatch: expected {abi_expected}, got {sdk.abi_version}",
                },
                b"",
            )
            return 1
        _write_frame_resp(
            proto_out,
            {"ready": True, "abi_version": sdk.abi_version, "version": sdk.version},
            b"",
        )

        while True:
            header = _read_exact(stdin_in, FRAME_REQ.size)
            if header is None:
                return 0
            (req_len,) = FRAME_REQ.unpack(header)
            if req_len == 0 or req_len > MAX_META_BYTES:
                return 2
            payload = _read_exact(stdin_in, req_len)
            if payload is None:
                return 0
            req = json.loads(payload.decode("utf-8"))
            name = req["name"]
            requested_scale = req.get("scale")
            state, detail = validate_fixture(fixtures_root, name)
            if state != "ok":
                _write_frame_resp(
                    proto_out,
                    _stage_result(state, error=detail, scale=requested_scale),
                    b"",
                )
                continue
            data = detail.read_bytes()
            meta, rgba = render_page(
                sdk, data, extent, requested_scale, max_pixels, req.get("page", 0)
            )
            _write_frame_resp(proto_out, meta, rgba)
    except Exception as exc:
        try:
            _write_frame_resp(
                proto_out,
                {"ready": False, "stage": "worker_error", "error": type(exc).__name__},
                b"",
            )
        except OSError:
            pass
        return 1
    finally:
        if sdk is not None:
            sdk.close()
        _release_memory_limit(job_handle)
        try:
            proto_out.close()
        except OSError:
            pass


class WorkerClient:
    """Manages one isolated native worker process with bounded frame IPC and timeouts."""

    def __init__(self, label, dll_path, fixtures_root, extent, memory_limit_mb, scratch_root, timeout):
        self.label = label
        self.dll_path = Path(dll_path).resolve()
        self.fixtures_root = Path(fixtures_root).resolve()
        self.extent = extent
        self.memory_limit_mb = memory_limit_mb
        self.max_rgba_bytes = max_pixels_for_extent(extent) * 4
        self._tmpdir = tempfile.TemporaryDirectory(
            dir=str(scratch_root) if scratch_root is not None else None,
            prefix=f"pdf-{label}-",
        )
        env = dict(
            os.environ,
            TEMP=self._tmpdir.name,
            TMP=self._tmpdir.name,
            TMPDIR=self._tmpdir.name,
            PYTHONDONTWRITEBYTECODE="1",
            PYTHONUTF8="1",
        )
        cmd = [
            sys.executable,
            "-B",
            str(SCRIPT),
            "--worker",
            str(self.dll_path),
            "--fixtures",
            str(self.fixtures_root),
            "--extent",
            str(self.extent),
            "--memory-limit-mb",
            str(self.memory_limit_mb),
        ]
        try:
            self.proc = subprocess.Popen(
                cmd,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                cwd=self._tmpdir.name,
                env=env,
            )
        except Exception:
            self._tmpdir.cleanup()
            raise
        self._queue = queue.Queue(maxsize=1)
        self._reader = threading.Thread(target=self._read_loop, daemon=True)
        self._reader.start()
        self.alive = True
        self.info = self._handshake(timeout)

    def _read_loop(self):
        stdout = self.proc.stdout
        try:
            while True:
                hdr = _read_exact(stdout, FRAME_RESP.size)
                if hdr is None:
                    self._queue.put(("eof", None, b""))
                    return
                meta_len, rgba_len = FRAME_RESP.unpack(hdr)
                if meta_len > MAX_META_BYTES or rgba_len > self.max_rgba_bytes:
                    self._queue.put(("protocol_error", "response frame exceeds bounds", b""))
                    return
                meta_raw = _read_exact(stdout, meta_len)
                if meta_raw is None:
                    self._queue.put(("eof", None, b""))
                    return
                rgba = _read_exact(stdout, rgba_len) if rgba_len else b""
                if rgba is None:
                    self._queue.put(("eof", None, b""))
                    return
                meta = json.loads(meta_raw.decode("utf-8"))
                self._queue.put(("ok", meta, rgba))
        except Exception as exc:
            self._queue.put(("protocol_error", type(exc).__name__, b""))

    def _handshake(self, timeout):
        try:
            kind, meta, _ = self._queue.get(timeout=timeout)
        except queue.Empty:
            self.kill()
            raise ValueError(f"{self.label} worker startup timed out") from None
        if kind != "ok" or not isinstance(meta, dict) or not meta.get("ready"):
            detail = meta.get("error") if isinstance(meta, dict) else meta
            rc = self.kill()
            raise ValueError(
                f"{self.label} worker failed to initialize ({rc}): {detail or kind}"
            )
        return {"version": meta.get("version", ""), "abi_version": meta.get("abi_version")}

    def request(self, name, scale, timeout, page_index=0):
        if not self.alive:
            return {"stage": "worker_error", "error": "worker is not running"}, b""
        payload = json.dumps(
            {"name": name, "scale": scale, "page": page_index}, allow_nan=False
        ).encode("utf-8")
        try:
            self.proc.stdin.write(FRAME_REQ.pack(len(payload)))
            self.proc.stdin.write(payload)
            self.proc.stdin.flush()
        except OSError:
            rc = self.kill()
            return {
                "stage": "worker_crash",
                "exit_code": rc,
                "error": f"{self.label} worker closed stdin unexpectedly ({rc})",
            }, b""

        try:
            kind, meta, rgba = self._queue.get(timeout=timeout)
        except queue.Empty:
            self.kill()
            return {
                "stage": "worker_timeout",
                "error": f"{self.label} worker timed out after {timeout}s",
            }, b""

        if kind == "ok":
            return meta, rgba
        if kind == "eof":
            rc = self.kill()
            return {
                "stage": "worker_crash",
                "exit_code": rc,
                "error": f"{self.label} worker exited unexpectedly ({rc})",
            }, b""
        self.kill()
        return {
            "stage": "worker_error",
            "error": f"{self.label} worker protocol error: {meta}",
        }, b""

    def kill(self):
        self.alive = False
        rc = self.proc.poll()
        if rc is None:
            try:
                self.proc.kill()
            except OSError:
                pass
            try:
                rc = self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                rc = -1
        self._cleanup_handles()
        return rc

    def close(self):
        self.alive = False
        try:
            if self.proc.stdin:
                self.proc.stdin.close()
        except OSError:
            pass
        try:
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            try:
                self.proc.kill()
                self.proc.wait(timeout=5)
            except OSError:
                pass
        self._cleanup_handles()

    def _cleanup_handles(self):
        for stream in (self.proc.stdin, self.proc.stdout):
            if stream:
                try:
                    stream.close()
                except OSError:
                    pass
        if self._reader.is_alive():
            self._reader.join(timeout=2)
        self._tmpdir.cleanup()


def _side_summary(result):
    stage = result.get("stage")
    status = result.get("render_status")
    if status is None:
        status = result.get("open_status")
    out = {
        "stage": stage,
        "open_status": result.get("open_status"),
        "render_status": result.get("render_status"),
        "status_name": status_name(status),
    }
    if result.get("geometry") is not None:
        out["geometry"] = result["geometry"]
    if result.get("size") is not None:
        out["size"] = result["size"]
    if result.get("scale") is not None:
        out["scale"] = result["scale"]
    if result.get("error"):
        out["error"] = result["error"]
    if result.get("exit_code") is not None:
        out["exit_code"] = result["exit_code"]
    if result.get("retried_isolated"):
        out["retried_isolated"] = True
    return out


def outcome_key(result):
    stage = result.get("stage", "unknown")
    if stage == "rendered":
        return "rendered:0"
    if stage == "open":
        return f"open:{result.get('open_status')}"
    if stage == "render":
        return f"render:{result.get('render_status')}"
    return stage


def compare_outcomes(name, ref_res, ref_rgba, cand_res, cand_rgba):
    """Compare reference and candidate outcomes for one fixture."""
    ref_stage = ref_res.get("stage")
    cand_stage = cand_res.get("stage")

    if ref_stage in WORKER_FAILURE_STAGES or cand_stage in WORKER_FAILURE_STAGES:
        return {
            "fixture": name,
            "classification": "failure",
            "reference": _side_summary(ref_res),
            "candidate": _side_summary(cand_res),
        }

    ref_pair = (ref_stage, ref_res.get("open_status"), ref_res.get("render_status"))
    cand_pair = (cand_stage, cand_res.get("open_status"), cand_res.get("render_status"))
    geom_match = ref_res.get("geometry") == cand_res.get("geometry")

    if ref_pair != cand_pair:
        return {
            "fixture": name,
            "classification": "status_mismatch",
            "geometry_match": geom_match,
            "reference": _side_summary(ref_res),
            "candidate": _side_summary(cand_res),
        }

    if ref_stage != "rendered":
        classification = "agreed_non_renderable" if geom_match else "geometry_mismatch"
        record = {
            "fixture": name,
            "classification": classification,
            "stage": ref_stage,
            "open_status": ref_res.get("open_status"),
            "render_status": ref_res.get("render_status"),
            "geometry_match": geom_match,
        }
        if classification != "agreed_non_renderable":
            record["reference"] = _side_summary(ref_res)
            record["candidate"] = _side_summary(cand_res)
        return record

    ref_size = ref_res.get("size")
    cand_size = cand_res.get("size")
    if ref_size != cand_size:
        return {
            "fixture": name,
            "classification": "size_mismatch",
            "geometry_match": geom_match,
            "reference": _side_summary(ref_res),
            "candidate": _side_summary(cand_res),
        }

    width, height = ref_size
    metrics = compare_rgba(ref_rgba, cand_rgba, width, height)
    if not geom_match:
        return {
            "fixture": name,
            "classification": "geometry_mismatch",
            "geometry_match": False,
            "scale": ref_res.get("scale"),
            "size": ref_size,
            "metrics": metrics,
            "reference": _side_summary(ref_res),
            "candidate": _side_summary(cand_res),
        }

    if metrics["exact"]:
        return {
            "fixture": name,
            "classification": "exact",
            "scale": ref_res.get("scale"),
            "size": ref_size,
            "metrics": metrics,
        }

    return {
        "fixture": name,
        "classification": "pixel_diff",
        "scale": ref_res.get("scale"),
        "size": ref_size,
        "metrics": metrics,
    }


def _compact_case(record):
    kind = record["classification"]
    if kind == "exact":
        return {
            "classification": "exact",
            "size": record["size"],
            "scale": record["scale"],
        }
    if kind == "agreed_non_renderable":
        return {
            "classification": "agreed_non_renderable",
            "stage": record["stage"],
            "open_status": record["open_status"],
            "render_status": record["render_status"],
        }
    compact = dict(record)
    compact.pop("fixture", None)
    return compact


def build_report(
    records,
    ref_outcomes,
    cand_outcomes,
    *,
    extent,
    prefixes,
    listing_source,
    ref_info,
    cand_info,
):
    counts = Counter(r["classification"] for r in records)
    pixel_diffs = [r for r in records if r["classification"] == "pixel_diff"]
    common_renderable = counts["exact"] + counts["pixel_diff"]
    peak_le_1 = counts["exact"] + sum(
        1 for r in pixel_diffs if r["metrics"]["peak_channel_diff"] <= 1
    )
    peak_le_2 = counts["exact"] + sum(
        1 for r in pixel_diffs if r["metrics"]["peak_channel_diff"] <= 2
    )
    max_peak = max((r["metrics"]["peak_channel_diff"] for r in pixel_diffs), default=0)
    total_changed_channels = sum(r["metrics"]["changed_channels"] for r in pixel_diffs)
    total_changed_pixels = sum(r["metrics"]["changed_pixels"] for r in pixel_diffs)
    total_abs_error = sum(r["metrics"]["total_abs_error"] for r in pixel_diffs)

    differences = [
        r for r in records if r["classification"] not in ("exact", "agreed_non_renderable")
    ]
    cases = {r["fixture"]: _compact_case(r) for r in records}

    return {
        "schema_version": SCHEMA_VERSION,
        "extent": extent,
        "prefixes": list(prefixes),
        "listing_source": listing_source,
        "reference": ref_info,
        "candidate": cand_info,
        "summary": {
            "total_fixtures": len(records),
            "missing": counts["missing"],
            "blocked": counts["blocked"],
            "failures": counts["failure"],
            "status_mismatches": counts["status_mismatch"],
            "geometry_mismatches": counts["geometry_mismatch"],
            "size_mismatches": counts["size_mismatch"],
            "agreed_non_renderable": counts["agreed_non_renderable"],
            "common_renderable": common_renderable,
            "exact": counts["exact"],
            "pixel_diffs": counts["pixel_diff"],
            "peak_le_1": peak_le_1,
            "peak_le_2": peak_le_2,
            "max_peak_channel_diff": max_peak,
            "total_changed_channels": total_changed_channels,
            "total_changed_pixels": total_changed_pixels,
            "total_abs_error": total_abs_error,
            "reference_outcomes": dict(sorted(ref_outcomes.items())),
            "candidate_outcomes": dict(sorted(cand_outcomes.items())),
        },
        "differences": differences,
        "cases": cases,
    }


def compare_with_baseline(report, baseline, strict=False):
    require(isinstance(baseline, dict), "Baseline report must be a JSON object")
    require(
        baseline.get("schema_version") == SCHEMA_VERSION,
        f"Unsupported baseline schema_version: {baseline.get('schema_version')}",
    )
    require(
        baseline.get("extent") == report["extent"],
        f"Baseline extent ({baseline.get('extent')}) does not match current extent ({report['extent']})",
    )
    require(baseline.get("page_scope", "first") == report.get("page_scope", "first"),
            "Baseline page scope does not match this run")
    base_cases = baseline.get("cases")
    require(isinstance(base_cases, dict), "Baseline report is missing 'cases' map")

    cur_cases = report["cases"]
    prefixes = report["prefixes"]
    scoped_base = {
        name: entry
        for name, entry in base_cases.items()
        if not prefixes or any(name.startswith(p) for p in prefixes)
    }

    regressions = []
    improvements = []
    unchanged = 0
    new_cases = 0

    for name in sorted(scoped_base.keys() | cur_cases.keys()):
        if name not in cur_cases:
            regressions.append(
                {
                    "fixture": name,
                    "reason": "missing_from_current_run",
                    "baseline": scoped_base[name].get("classification"),
                }
            )
            continue
        cur = cur_cases[name]
        cur_kind = cur["classification"]
        if name not in scoped_base:
            new_cases += 1
            bad_new = CLASSIFICATION_RANK[cur_kind] >= 2 or (strict and cur_kind == "pixel_diff")
            if bad_new:
                regressions.append(
                    {
                        "fixture": name,
                        "reason": "new_fixture_mismatch",
                        "current": cur_kind,
                    }
                )
            continue

        base = scoped_base[name]
        base_kind = base["classification"]
        base_rank = CLASSIFICATION_RANK[base_kind]
        cur_rank = CLASSIFICATION_RANK[cur_kind]

        if cur_rank > base_rank:
            regressions.append(
                {
                    "fixture": name,
                    "reason": "classification_regressed",
                    "baseline": base_kind,
                    "current": cur_kind,
                }
            )
        elif cur_rank < base_rank:
            improvements.append(
                {
                    "fixture": name,
                    "reason": "classification_improved",
                    "baseline": base_kind,
                    "current": cur_kind,
                }
            )
        elif base_kind == "exact" and cur_kind == "agreed_non_renderable":
            regressions.append(
                {
                    "fixture": name,
                    "reason": "renderability_lost",
                    "baseline": base_kind,
                    "current": cur_kind,
                }
            )
        elif base_kind == "agreed_non_renderable" and cur_kind == "exact":
            improvements.append(
                {
                    "fixture": name,
                    "reason": "renderability_gained",
                    "baseline": base_kind,
                    "current": cur_kind,
                }
            )
        elif cur_kind == "pixel_diff" and base_kind == "pixel_diff":
            bm = base["metrics"]
            cm = cur["metrics"]
            watched = (
                "peak_channel_diff",
                "total_abs_error",
                "changed_channels",
                "changed_pixels",
            )
            worse = {k: [bm[k], cm[k]] for k in watched if cm[k] > bm[k]}
            better = {k: [bm[k], cm[k]] for k in watched if cm[k] < bm[k]}
            if worse:
                regressions.append(
                    {
                        "fixture": name,
                        "reason": "pixel_metrics_regressed",
                        "metrics": worse,
                    }
                )
            elif better:
                improvements.append(
                    {
                        "fixture": name,
                        "reason": "pixel_metrics_improved",
                        "metrics": better,
                    }
                )
            else:
                unchanged += 1
        elif cur_kind == "agreed_non_renderable" and base_kind == "agreed_non_renderable":
            base_pair = (base.get("stage"), base.get("open_status"), base.get("render_status"))
            cur_pair = (cur.get("stage"), cur.get("open_status"), cur.get("render_status"))
            if cur_pair != base_pair:
                regressions.append(
                    {
                        "fixture": name,
                        "reason": "non_renderable_status_changed",
                        "baseline": list(base_pair),
                        "current": list(cur_pair),
                    }
                )
            else:
                unchanged += 1
        else:
            unchanged += 1

    return {
        "baseline_extent": baseline["extent"],
        "baseline_prefixes": baseline.get("prefixes", []),
        "compared_cases": len(scoped_base),
        "new_cases": new_cases,
        "unchanged": unchanged,
        "regression_count": len(regressions),
        "improvement_count": len(improvements),
        "regressions": regressions,
        "improvements": improvements,
    }


def compute_exit_code(report, strict=False):
    s = report["summary"]
    hard_issues = (
        s["missing"]
        + s["blocked"]
        + s["failures"]
        + s["status_mismatches"]
        + s["geometry_mismatches"]
        + s["size_mismatches"]
    )
    if hard_issues > 0:
        return 1
    reg = report.get("regression_check")
    if reg is not None and reg["regression_count"] > 0:
        return 1
    if strict and s["pixel_diffs"] > 0:
        return 1
    return 0


def _call_with_fallback(
    worker,
    make_worker,
    name,
    scale,
    timeout,
    idx_in_batch,
    page_index=0,
):
    """Retry a failed batched request with the same page in an isolated worker."""
    args = (name, scale, timeout) if not page_index else (name, scale, timeout, page_index)
    res, rgba = worker.request(*args)
    stage = res.get("stage")
    if stage not in ("worker_timeout", "worker_crash", "worker_error"):
        return worker, res, rgba

    worker.close()
    worker = None
    if idx_in_batch > 0:
        solo = make_worker()
        try:
            retry_res, retry_rgba = solo.request(*args)
            retry_res["retried_isolated"] = True
            return None, retry_res, retry_rgba
        finally:
            solo.close()
    return None, res, b""


def run_comparison(
    reference_dll,
    candidate_dll,
    *,
    fixtures_root=DEFAULT_FIXTURES,
    prefixes=(),
    manifest=None,
    extent=DEFAULT_EXTENT,
    batch_size=DEFAULT_BATCH_SIZE,
    timeout=DEFAULT_TIMEOUT,
    memory_limit_mb=DEFAULT_MEMORY_LIMIT_MB,
    scratch_root=None,
    worker_factory=None,
    all_pages=False,
):
    if worker_factory is None:
        worker_factory = WorkerClient
    reference_dll = Path(reference_dll).resolve()
    candidate_dll = Path(candidate_dll).resolve()
    fixtures_root = Path(fixtures_root).resolve()
    if scratch_root is not None:
        scratch_root = Path(scratch_root).resolve()

    require(reference_dll.is_file(), "Reference library does not exist")
    require(candidate_dll.is_file(), "Candidate library does not exist")
    require(MIN_EXTENT <= extent <= MAX_EXTENT, f"Extent must be in {MIN_EXTENT}..{MAX_EXTENT}")
    require(1 <= batch_size <= MAX_BATCH_SIZE, f"Batch size must be in 1..{MAX_BATCH_SIZE}")
    require(math.isfinite(timeout) and timeout > 0, "Timeout must be positive and finite")
    require(
        0 <= memory_limit_mb <= MAX_MEMORY_LIMIT_MB,
        f"Memory limit must be in 0..{MAX_MEMORY_LIMIT_MB} MiB",
    )

    norm_prefixes = [normalize_prefix(p) for p in prefixes if p]
    names, listing_source = discover_fixtures(
        fixtures_root, prefixes=norm_prefixes, manifest=manifest
    )
    require(len(names) > 0, "No PDF fixtures matched the selection")

    if scratch_root is not None:
        scratch_root.mkdir(parents=True, exist_ok=True)

    records_by_name = {}
    runnable = []
    for name in names:
        state, detail = validate_fixture(fixtures_root, name)
        if state != "ok":
            records_by_name[name] = {
                "fixture": name,
                "classification": state,
                "error": detail,
            }
        else:
            runnable.append(name)

    ref_outcomes = Counter()
    cand_outcomes = Counter()
    ref_info = {"version": "", "abi_version": None}
    cand_info = {"version": "", "abi_version": None}

    def make_ref():
        return worker_factory(
            "reference",
            reference_dll,
            fixtures_root,
            extent,
            memory_limit_mb,
            scratch_root,
            timeout,
        )

    def make_cand():
        return worker_factory(
            "candidate",
            candidate_dll,
            fixtures_root,
            extent,
            memory_limit_mb,
            scratch_root,
            timeout,
        )

    # Probe both libraries up front even if all selected inputs were missing/blocked.
    if not runnable:
        for setter, factory in ((ref_info, make_ref), (cand_info, make_cand)):
            w = factory()
            try:
                setter.update(w.info)
            finally:
                w.close()

    # Discover subsequent pages from the reference only. Keep the batch
    # limit in requests, even when a single file spans many worker lifetimes.
    queue_pages = deque((name, 0) for name in runnable)
    lengths = {}
    while queue_pages:
        ref_worker = make_ref()
        cand_worker = make_cand()
        ref_info.update(ref_worker.info)
        cand_info.update(cand_worker.info)
        ref_batch_idx = 0
        cand_batch_idx = 0
        try:
            for _ in range(batch_size):
                if not queue_pages:
                    break
                name, page_index = queue_pages.popleft()
                if ref_worker is None:
                    ref_worker = make_ref()
                    ref_batch_idx = 0
                if cand_worker is None:
                    cand_worker = make_cand()
                    cand_batch_idx = 0

                ref_worker, ref_res, ref_rgba = _call_with_fallback(
                    ref_worker, make_ref, name, None, timeout, ref_batch_idx, page_index
                )
                ref_batch_idx = 0 if ref_worker is None else ref_batch_idx + 1

                ref_scale = ref_res.get("scale")
                cand_worker, cand_res, cand_rgba = _call_with_fallback(
                    cand_worker, make_cand, name, ref_scale, timeout, cand_batch_idx, page_index
                )
                cand_batch_idx = 0 if cand_worker is None else cand_batch_idx + 1

                ref_outcomes[outcome_key(ref_res)] += 1
                cand_outcomes[outcome_key(cand_res)] += 1
                if all_pages and page_index == 0:
                    count = (ref_res.get("geometry") or {}).get("page_count", 0)
                    require(type(count) is int and 0 <= count <= MAX_DOCUMENT_PAGES,
                            "Invalid reference page count")
                    lengths[name] = max(1, count)
                    queue_pages.extendleft((name, i) for i in range(count - 1, 0, -1))
                key = _case_name(name, page_index)
                records_by_name[key] = compare_outcomes(
                    key, ref_res, ref_rgba, cand_res, cand_rgba
                )
        finally:
            if ref_worker is not None:
                ref_worker.close()
            if cand_worker is not None:
                cand_worker.close()

    ordered_records = [
        records_by_name[_case_name(name, i)]
        for name in names for i in range(lengths.get(name, 1))
    ]
    report = build_report(
        ordered_records,
        ref_outcomes,
        cand_outcomes,
        extent=extent,
        prefixes=norm_prefixes,
        listing_source=listing_source,
        ref_info=ref_info,
        cand_info=cand_info,
    )
    if all_pages:
        report["page_scope"] = "all"
        report["summary"]["input_files"] = len(names)
    return report


def _case_name(name, index):
    """Preserve the file key on the first page. Later pages use one-based numbers."""
    return name if index == 0 else f"{name}#{index + 1}"


def format_summary_line(report):
    s = report["summary"]
    parts = [
        f"extent={report['extent']}",
        f"total={s['total_fixtures']}",
        f"renderable={s['common_renderable']}",
        f"exact={s['exact']}",
        f"peak<=1={s['peak_le_1']}",
        f"pixel_diffs={s['pixel_diffs']}",
        f"changed_channels={s['total_changed_channels']}",
        f"changed_pixels={s['total_changed_pixels']}",
        f"agreed_non_renderable={s['agreed_non_renderable']}",
    ]
    issues = []
    for key in (
        "missing",
        "blocked",
        "failures",
        "status_mismatches",
        "geometry_mismatches",
        "size_mismatches",
    ):
        if s[key]:
            issues.append(f"{key}={s[key]}")
    reg = report.get("regression_check")
    if reg is not None:
        issues.append(f"regressions={reg['regression_count']}")
        if reg["improvement_count"]:
            issues.append(f"improvements={reg['improvement_count']}")
    if issues:
        parts.extend(issues)
    return " ".join(parts)


def write_json_atomic(path, text):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(dir=path.parent, prefix=".tmp-pdf-report-", suffix=".json")
    try:
        with os.fdopen(fd, "w", encoding="utf-8", newline="\n") as handle:
            handle.write(text)
        os.replace(tmp_name, path)
    except Exception:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass
        raise


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path, required=True, help="Reference native DLL")
    parser.add_argument("--candidate", type=Path, required=True, help="Candidate native DLL")
    parser.add_argument(
        "--all-pages", action="store_true",
        help="Compare every reference page. Report later pages with one-based #N suffixes.",
    )
    parser.add_argument(
        "--extent",
        type=int,
        default=DEFAULT_EXTENT,
        help=f"Target longest rendered page side in pixels ({MIN_EXTENT}..{MAX_EXTENT}, default {DEFAULT_EXTENT})",
    )
    parser.add_argument(
        "--prefix",
        action="append",
        default=[],
        help="Optional fixture path prefix filter (repeatable, e.g. pdf-color/)",
    )
    parser.add_argument(
        "--fixtures",
        type=Path,
        default=DEFAULT_FIXTURES,
        help="Fixtures directory (default: tests/fixtures)",
    )
    parser.add_argument(
        "--manifest",
        type=Path,
        help="Optional newline-delimited list of relative POSIX PDF fixture paths",
    )
    parser.add_argument(
        "--output",
        type=Path,
        help="Write full JSON report to this file (default: print JSON to stdout)",
    )
    parser.add_argument(
        "--baseline",
        type=Path,
        help="Previously saved JSON report to check for regressions",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="Exit nonzero if any renderable fixture is not bit-for-bit exact",
    )
    parser.add_argument(
        "--batch-size",
        type=int,
        default=DEFAULT_BATCH_SIZE,
        help=f"Fixtures processed per worker lifetime (1..{MAX_BATCH_SIZE}, default {DEFAULT_BATCH_SIZE})",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=DEFAULT_TIMEOUT,
        help=f"Seconds allowed per fixture per worker (default {DEFAULT_TIMEOUT})",
    )
    parser.add_argument(
        "--memory-limit-mb",
        type=int,
        default=DEFAULT_MEMORY_LIMIT_MB,
        help=f"Per-worker process memory cap in MiB (0 disables, default {DEFAULT_MEMORY_LIMIT_MB})",
    )
    parser.add_argument(
        "--scratch-dir",
        type=Path,
        default=None,
        help="Directory for temporary worker scratch folders (default: system temp directory)",
    )
    return parser.parse_args(argv)


def main(argv=None):
    args = parse_args(argv)
    if __name__ == "__main__":
        sys.path.insert(0, str(ROOT / "tools"))
        from exr_guard import tool_run
        tool_run(args.scratch_dir)
        if args.output:
            tool_run(args.output)
    if args.baseline is not None:
        require(args.baseline.is_file(), "Baseline report file does not exist")
        if args.output is not None:
            require(
                args.baseline.resolve() != args.output.resolve(),
                "Output path must differ from baseline path",
            )
        baseline_data = json.loads(args.baseline.read_text(encoding="utf-8"))
    else:
        baseline_data = None

    report = run_comparison(
        args.reference,
        args.candidate,
        fixtures_root=args.fixtures,
        prefixes=args.prefix,
        manifest=args.manifest,
        extent=args.extent,
        batch_size=args.batch_size,
        timeout=args.timeout,
        memory_limit_mb=args.memory_limit_mb,
        scratch_root=args.scratch_dir,
        all_pages=args.all_pages,
    )
    if baseline_data is not None:
        report["regression_check"] = compare_with_baseline(
            report, baseline_data, strict=args.strict
        )

    text = json.dumps(report, indent=2, allow_nan=False) + "\n"
    if args.output is not None:
        write_json_atomic(args.output, text)
        print(format_summary_line(report))
    else:
        print(text, end="")
    return compute_exit_code(report, strict=args.strict)


def _dispatch_worker(argv):
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--worker", type=Path, required=True)
    parser.add_argument("--fixtures", type=Path, required=True)
    parser.add_argument("--extent", type=int, required=True)
    parser.add_argument("--memory-limit-mb", type=int, required=True)
    args = parser.parse_args(argv)
    return _worker_main(args.worker, args.fixtures, args.extent, args.memory_limit_mb)


if __name__ == "__main__":
    try:
        if len(sys.argv) >= 2 and sys.argv[1] == "--worker":
            sys.exit(_dispatch_worker(sys.argv[1:]))
        sys.exit(main())
    except ValueError as exc:
        print(f"compare_pdf: {exc}", file=sys.stderr)
        sys.exit(2)
    except (OSError, json.JSONDecodeError, KeyError) as exc:
        print(f"compare_pdf: {type(exc).__name__}: {exc}", file=sys.stderr)
        sys.exit(2)
