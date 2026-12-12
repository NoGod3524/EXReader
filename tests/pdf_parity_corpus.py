"""Deterministic, dependency-free reader fixtures shared by native and web tests."""
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MODES = ("Normal Multiply Screen Overlay Darken Lighten ColorDodge ColorBurn "
         "HardLight SoftLight Difference Exclusion Hue Saturation Color Luminosity").split()


def make_pdf(content, resources="", catalog="", page="", extra=(), prefix=b""):
    stream = content.encode("latin1")
    objects = [
        f"<< /Type /Catalog /Pages 2 0 R {catalog} >>",
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 160 100] /Resources << {resources} >> "
        f"/Contents 4 0 R {page} >>",
        f"<< /Length {len(stream)} >>\nstream\n{content}\nendstream",
        *extra,
    ]
    data = bytearray(prefix + b"%PDF-1.7\n")
    offsets = []
    for i, obj in enumerate(objects, 1):
        offsets.append(len(data))
        data.extend(f"{i} 0 obj\n{obj}\nendobj\n".encode("latin1"))
    xref = len(data)
    data.extend(f"xref\n0 {len(objects)+1}\n0000000000 65535 f \n".encode())
    for offset in offsets:
        data.extend(f"{offset:010d} 00000 n \n".encode())
    data.extend(f"trailer\n<< /Size {len(objects)+1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode())
    return bytes(data)


def build(folder):
    folder.mkdir(parents=True, exist_ok=True)
    rectangles = "0 0.2 1 rg 8 8 56 34 re f 1 0 0 rg 50 23 60 47 re f"
    plain = make_pdf(rectangles)
    offset = int(plain.split(b"startxref\n")[-1].splitlines()[0])
    cases = {
        "rectangles": plain,
        "header-relative": b"preamble\n" + plain,
        "header-absolute": make_pdf(rectangles, prefix=b"preamble\n"),
        "missing-eof": plain[:-6],
        "partial-eof": plain[:-3],
        "xref-plus-two": plain.replace(f"\n{offset}\n".encode(), f"\n{offset+2}\n".encode()),
        "rotate": make_pdf(rectangles, page="/Rotate 90"),
        "text": make_pdf("BT /F 14 Tf 10 60 Td (Hello EXReader) Tj ET",
                         "/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>"),
        "links": make_pdf(rectangles, page="/Annots [5 0 R 6 0 R 7 0 R 8 0 R]",
            catalog="/Outlines 9 0 R /Dests << /home [3 0 R /Fit] >> /StructTreeRoot 11 0 R",
            extra=[
                "<< /Type /Annot /Subtype /Link /Rect [2 2 23 12] /A << /S /URI /URI (https://example.org/) >> >>",
                "<< /Type /Annot /Subtype /Link /Rect [2 22 23 32] /A << /S /URI /URI (javascript:bad) >> >>",
                "<< /Type /Annot /Subtype /Link /Rect [2 42 23 52] /Dest /home >>",
                "<< /Type /Annot /Subtype /Link /Rect [2 62 23 72] /A << /S /GoTo /D [3 0 R /Fit] >> >>",
                "<< /Type /Outlines /First 10 0 R /Last 10 0 R /Count 1 >>",
                "<< /Title (Home) /Parent 9 0 R /Dest [3 0 R /Fit] >>",
                "<< /Type /StructTreeRoot /K [12 0 R] >>",
                "<< /Type /StructElem /P 11 0 R /S /Figure /Pg 3 0 R /Alt (Red and blue rectangles) /K 0 >>",
            ]),
        "form": make_pdf("", page="/Annots [5 0 R]", catalog="/AcroForm << /Fields [5 0 R] >>",
                         extra=["<< /Type /Annot /Subtype /Widget /Rect [10 10 140 48] /FT /Tx "
                                "/T (name) /MaxLen 15 /V (Oscar) /DA (/Helv 11 Tf 0 g) >>"]),
    }
    # Reuse the Pillow-encoded 32x8 G4 strip from tests/fixtures/pdf-color/ccitt-g4.pdf.
    from struct import pack
    def segment(seq, kind, body):
        return pack(">IBBBI", seq, kind, 0, 1, len(body)) + body
    strip = bytes.fromhex("26a0d5cbabfff1e0020020")
    page = segment(1, 48, pack(">IIIIBH", 32, 8, 0, 0, 0, 0))
    region = segment(2, 38, pack(">IIIIBB", 32, 8, 0, 0, 0, 1) + strip)
    body = page + region + segment(3, 49, b"")
    cases["jbig2-mmr"] = make_pdf("q 128 0 0 32 16 32 cm /Im Do Q", "/XObject << /Im 5 0 R >>",
       extra=["<< /Type /XObject /Subtype /Image /Width 32 /Height 8 /BitsPerComponent 1 "
              f"/ColorSpace /DeviceGray /Filter /JBIG2Decode /Length {len(body)} >>\nstream\n"
              + body.decode("latin1") + "\nendstream"])
    for bits in (1, 2, 4, 8, 16):
        # Four samples, each row padded to a byte boundary.
        maximum = (1 << bits) - 1
        row = "".join(f"{i*maximum//3:0{bits}b}" for i in range(4))
        row = row.ljust((len(row)+7)//8*8, "0")
        data = int(row, 2).to_bytes(len(row)//8, "big").decode("latin1")
        cases[f"inline-{bits}"] = make_pdf(
            f"q 120 0 0 60 20 20 cm BI /W 4 /H 1 /BPC {bits} /CS /G /D [1 0] ID\n{data}\nEI Q")
    for mode in MODES:
        cases["blend-" + mode] = make_pdf("0.2 0.4 0.8 rg 0 0 160 100 re f "
                                         "/B gs 0.7 0.9 0.1 rg 20 20 120 60 re f",
                                         f"/ExtGState << /B << /BM /{mode} >> >>")
    for name, data in cases.items():
        (folder / f"{name}.pdf").write_bytes(data)
    return list(cases)


if __name__ == "__main__":
    print(len(build(ROOT / "build/parity/cases")), "cases")
