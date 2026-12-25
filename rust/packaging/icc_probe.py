# SPDX-License-Identifier: MIT
"""Detect ICC color conversion in built EXReader binaries by painting DeviceCMYK."""
import argparse
import ctypes as C
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

SIDE = 8
TOLERANCE = 2
# DeviceCMYK bytes, bundled profile (relative colorimetric with black point
# compensation), arithmetic fallback used by builds without ICC. The profile
# value is the LittleCMS reference that tests/test_fixed_pdf.c evaluates.
SAMPLES = [
    ((40, 80, 120, 32), (185, 147, 117), (183, 143, 103)),
]


def fixture():
    """One page with a square per sample."""
    paint = "\n".join(
        " ".join(f"{v / 255:.6f}" for v in ink) + f" k {i * SIDE} 0 {SIDE} {SIDE} re f"
        for i, (ink, _, _) in enumerate(SAMPLES))
    objects = ["<< /Type /Catalog /Pages 2 0 R >>",
               "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
               f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {len(SAMPLES) * SIDE} {SIDE}] "
               "/Contents 4 0 R >>",
               f"<< /Length {len(paint)} >>\nstream\n{paint}\nendstream"]
    data = "%PDF-1.7\n"
    rows = ["0000000000 65535 f \n"]
    for number, body in enumerate(objects, 1):
        rows.append(f"{len(data):010} 00000 n \n")
        data += f"{number} 0 obj\n{body}\nendobj\n"
    start = len(data)
    data += (f"xref\n0 {len(rows)}\n{''.join(rows)}"
             f"trailer\n<< /Size {len(rows)} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n")
    return data.encode("ascii")


def classify(pixels):
    """True for the bundled profile, False for the fallback formula."""
    def matches(column):
        return len(pixels) == len(SAMPLES) and all(
            abs(a - b) <= TOLERANCE for pixel, sample in zip(pixels, SAMPLES)
            for a, b in zip(pixel, sample[column], strict=True))

    if matches(1):
        return True
    if matches(2):
        return False
    raise ValueError(f"unexpected DeviceCMYK colors {pixels}")


def read_bmp(data):
    offset, = struct.unpack_from("<I", data, 10)
    width, height, _, bits = struct.unpack_from("<iiHH", data, 18)
    if data[:2] != b"BM" or bits != 24 or (width, abs(height)) != (len(SAMPLES) * SIDE, SIDE):
        raise ValueError("Unexpected CLI bitmap layout")
    row = offset + SIDE // 2 * ((width * 3 + 3) // 4 * 4)
    centers = (row + (i * SIDE + SIDE // 2) * 3 for i in range(len(SAMPLES)))
    return [list(data[at:at + 3][::-1]) for at in centers]


class Error(C.Structure):
    _fields_ = [("code", C.c_int), ("message", C.c_char * 256)]


class Bitmap(C.Structure):
    _fields_ = [("width", C.c_uint32), ("height", C.c_uint32), ("stride", C.c_uint32),
                ("pixels", C.POINTER(C.c_ubyte)), ("channels", C.c_uint32)]

    def colors(self):
        if (self.width, self.height, self.channels) != (len(SAMPLES) * SIDE, SIDE, 4):
            raise ValueError("Unexpected bitmap layout")
        row = SIDE // 2 * self.stride
        centers = (row + (i * SIDE + SIDE // 2) * 4 for i in range(len(SAMPLES)))
        return [self.pixels[at:at + 3] for at in centers]


class CanvasConfig(C.Structure):
    _fields_ = [("width", C.c_uint32), ("height", C.c_uint32), ("channels", C.c_uint32),
                ("background", C.c_uint32), ("mask_budget", C.c_size_t),
                ("control", C.c_void_p * 3)]


class Segment(C.Structure):
    _fields_ = [("verb", C.c_int), ("points", C.c_double * 6)]


class Style(C.Structure):
    _fields_ = [("fill", C.c_uint32), ("stroke", C.c_uint32), ("flags", C.c_uint),
                ("rule", C.c_int), ("width", C.c_double), ("miter_limit", C.c_double),
                ("cap", C.c_int), ("join", C.c_int), ("dashes", C.c_void_p),
                ("dash_count", C.c_size_t), ("dash_phase", C.c_double),
                ("stroke_matrix", C.c_void_p)]


def paint(path):
    """Render through both native entry points. Runs in a disposable process."""
    lib = C.CDLL(str(path))
    error = Error()
    handle = C.c_void_p

    def call(name, *args, types):
        function = getattr(lib, name)
        function.argtypes = [*types, C.POINTER(Error)]
        function.restype = C.c_int
        if function(*args, C.byref(error)):
            raise ValueError(f"{name}: {error.message.decode('utf-8', 'replace')}")

    def free(name, value, kind=handle):
        function = getattr(lib, name)
        function.argtypes, function.restype = [kind], None
        function(value)

    def take(name, *args, types):
        bitmap = Bitmap()
        call(name, *args, C.byref(bitmap), types=[*types, C.POINTER(Bitmap)])
        try:
            return bitmap.colors()
        finally:
            free("exr_bitmap_free", C.byref(bitmap), C.POINTER(Bitmap))

    canvas = handle()
    config = CanvasConfig(width=len(SAMPLES) * SIDE, height=SIDE, channels=4,
                          background=0xFFFFFFFF)
    call("exr_canvas_create", C.byref(config), C.byref(canvas),
         types=[C.POINTER(CanvasConfig), C.POINTER(handle)])
    try:
        lib.exr_draw_style_defaults.argtypes = []
        lib.exr_draw_style_defaults.restype = Style
        style = lib.exr_draw_style_defaults()
        style.flags, style.fill = 1, 0x000000FF
        inks = C.c_double * 4
        for i, (ink, _, _) in enumerate(SAMPLES):
            x0, x1 = i * SIDE, (i + 1) * SIDE
            corners = [(x0, 0), (x1, 0), (x1, SIDE), (x0, SIDE)]
            path_type = Segment * 5
            square = path_type(*(Segment(int(n > 0), (C.c_double * 6)(*point))
                                 for n, point in enumerate(corners)), Segment(4))
            call("exr_canvas_path_cmyk", canvas, square, 5, None, C.byref(style),
                 inks(*(v / 255 for v in ink)), inks(*(v / 255 for v in ink)),
                 types=[handle, path_type, C.c_size_t, C.c_void_p, C.POINTER(Style), inks, inks])
        native = take("exr_canvas_take", canvas, types=[handle])
    finally:
        free("exr_canvas_free", canvas)

    data = fixture()
    document = handle()
    call("exr_fixed_open_memory", 8, data, len(data), None, C.byref(document),
         types=[C.c_int, C.c_char_p, C.c_size_t, C.c_void_p, C.POINTER(handle)])
    try:
        page = take("exr_fixed_render", document, 0, 1.0, None,
                    types=[handle, C.c_size_t, C.c_double, C.c_void_p])
    finally:
        free("exr_fixed_free", document)
    return {"canvas": native, "PDF": page}


def output(*args):
    result = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            stdin=subprocess.DEVNULL, timeout=120)
    if result.returncode:
        detail = result.stderr.decode("utf-8", "replace").strip().splitlines()
        raise ValueError(f"ICC probe failed ({result.returncode}): "
                         f"{detail[-1] if detail else 'no diagnostics'}")
    return result.stdout


def measure(dll, cli=None, scratch=None):
    colors = json.loads(output(sys.executable, "-I", "-B", Path(__file__).resolve(),
                               "--child", Path(dll).resolve()))
    if cli:
        with tempfile.TemporaryDirectory(prefix="icc-probe-", dir=scratch) as temp:
            source, image = Path(temp, "cmyk.pdf"), Path(temp, "cmyk.bmp")
            source.write_bytes(fixture())
            output(Path(cli).resolve(), "render", source, image, "--scale", "1")
            colors["CLI"] = read_bmp(image.read_bytes())
    return colors


def detect(dll, cli=None, scratch=None):
    """Report whether every renderer uses the bundled profile. Mixed builds fail."""
    modes = {}
    for name, pixels in measure(dll, cli, scratch).items():
        try:
            modes[name] = classify(pixels)
        except ValueError as error:
            raise ValueError(f"{name}: {error}") from None
    if len(set(modes.values())) != 1:
        detail = ", ".join(f"{name} {'on' if on else 'off'}" for name, on in modes.items())
        raise ValueError(f"Inconsistent ICC support: {detail}")
    return modes.popitem()[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dll", type=Path)
    parser.add_argument("--cli", type=Path, help="Matching command-line executable")
    parser.add_argument("--child", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.child:
        print(json.dumps(paint(args.dll)))
        return
    colors = measure(args.dll, args.cli)
    print(json.dumps(colors))
    print("ICC", "enabled" if detect(args.dll, args.cli) else "disabled")


if __name__ == "__main__":
    main()
