# SPDX-License-Identifier: MIT
"""Small byte-level PDF writer. Keep object offsets and binary streams under test control."""
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CATEGORIES = (
    "layout-typography", "images-compression", "color-blending", "vectors-shadings",
    "fonts-multilingual", "forms-navigation", "annotations", "recovery-damaged",
    "stress-scale", "real-samples",
)
INK = ".07 .16 .26"
TEAL = ".02 .48 .48"
ORANGE = ".94 .36 .12"


@dataclass(frozen=True)
class Case:
    name: str
    data: bytes
    pages: int
    tags: tuple[str, ...]
    width: int = 640
    # Additional page-one tile, in device pixels at the given pixels/point.
    tile: dict | None = None
    source: str = "generated"


def binary(value):
    return value.encode("latin-1") if isinstance(value, str) else value


def literal(value):
    return "(" + value.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)") + ")"


def text(x, y, value, size=12, font="F"):
    return f"BT /{font} {size} Tf {x} {y} Td {literal(value)} Tj ET\n"


def base_font(name="Helvetica", encoding="/WinAnsiEncoding"):
    enc = f"/Encoding {encoding}" if encoding else ""
    return f"<< /Type /Font /Subtype /Type1 /BaseFont /{name} {enc} >>"


FONTS = f"/Font << /F {base_font()} /B {base_font('Helvetica-Bold')} /M {base_font('Courier')} >>"


class PDF:
    def __init__(self):
        self.objects = [None, None]  # catalog and page tree
        self.pages = []
        self.catalog = ""

    def obj(self, value=None):
        self.objects.append(binary(value))
        return f"{len(self.objects)} 0 R"

    def set(self, ref, value):
        index = int(ref.split()[0]) - 1
        if self.objects[index] is not None:
            raise ValueError(f"duplicate definition of {ref}")
        self.objects[index] = binary(value)

    def stream(self, value, attrs="", *, length_delta=0):
        body = binary(value)
        header = f"<< {attrs} /Length {len(body) + length_delta} >>\nstream\n"
        return self.obj(binary(header) + body + b"\nendstream")

    def form(self, content, resources="", box="0 0 480 320", attrs=""):
        return self.stream(content, f"/Type /XObject /Subtype /Form /BBox [{box}] "
                                    f"/Resources << {resources} >> {attrs}")

    def page(self, content, resources="", *, box="0 0 480 320", attrs="", stream=None, ref=None):
        ref = ref or self.obj()
        self.pages.append(ref)
        stream = stream or self.stream(content)
        self.set(ref, f"<< /Type /Page /Parent 2 0 R /MediaBox [{box}] /Resources << {resources} >> "
                      f"/Contents {stream} {attrs} >>")
        return ref

    def finish(self, prefix=b""):
        if not self.pages:
            raise ValueError("missing page")
        self.set("1 0 R", f"<< /Type /Catalog /Pages 2 0 R {self.catalog} >>")
        self.set("2 0 R", f"<< /Type /Pages /Count {len(self.pages)} /Kids [{' '.join(self.pages)}] >>")
        data = bytearray(prefix + b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
        offsets = []
        for i, body in enumerate(self.objects, 1):
            if body is None:
                raise ValueError(f"unresolved object {i}")
            offsets.append(len(data))
            data.extend(f"{i} 0 obj\n".encode() + body + b"\nendobj\n")
        xref, count = len(data), len(offsets) + 1
        data.extend(f"xref\n0 {count}\n0000000000 65535 f \n".encode())
        for offset in offsets:
            data.extend(f"{offset:010d} 00000 n \n".encode())
        data.extend(f"trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode())
        return bytes(data)

    def case(self, name, *tags, width=640, tile=None):
        return Case(name, self.finish(), len(self.pages), tags, width, tile)


def single(name, content, resources, *tags, **kwargs):
    pdf = PDF()
    pdf.page(content, resources, **kwargs)
    return pdf.case(name, *tags)
