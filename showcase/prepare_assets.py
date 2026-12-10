"""Recreate the bundled browser runtime and two original PDF fixtures (stdlib)."""
import base64
import argparse
import hashlib
import io
import math
from pathlib import Path
import tarfile
import urllib.request
import zipfile
import zlib

HERE = Path(__file__).resolve().parent
SAMPLES = HERE / "samples"
PDFJS_VERSION = "6.5.438"
PDFJS_SHA512 = "vg8Pw1x+AFKy4AMDvhuWl5cOYV8d698UoEANoFFhc79hqXDnZQqnOXoxw3HG907WHOg1JYOvLhP756boddFxpA=="
BOOK_URL = "https://nvlpubs.nist.gov/nistpubs/FIPS/NIST.FIPS.180-4.pdf"
BOOK_SHA256 = "0455b406d89648d20cbde375561e19c245b9815e894164c2670772e3d54deb82"


def download(url):
    with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "Mozilla/5.0"}), timeout=120) as handle:
        return handle.read()


def pack_pdfjs():
    name = f"pdfjs-dist-{PDFJS_VERSION}.tgz"
    cached = HERE.parent / "build" / name
    data = cached.read_bytes() if cached.exists() else download("https://registry.npmjs.org/pdfjs-dist/-/" + name)
    if base64.b64encode(hashlib.sha512(data).digest()).decode() != PDFJS_SHA512:
        raise ValueError("pdfjs-dist integrity mismatch")
    files = {"LICENSE", "package.json", "build/pdf.min.mjs", "build/pdf.worker.min.mjs"}
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as source, zipfile.ZipFile(HERE / "pdfjs.zip", "w") as target:
        for member in source:
            path = member.name.removeprefix("package/")
            if member.isfile() and (path in files or path.startswith(("cmaps/", "iccs/", "standard_fonts/", "wasm/"))):
                target.writestr(zipfile.ZipInfo(path), source.extractfile(member).read(), zipfile.ZIP_DEFLATED)


def pack_notices(stage, emscripten):
    share = stage / "share/exreader"
    inputs = {p.relative_to(share).as_posix(): p for p in (share / "licenses").rglob("*") if p.is_file()}
    if "freetype/FTL.TXT" not in {key.removeprefix("licenses/") for key in inputs}:
        raise ValueError("Supply a completed native SDK installation")
    for name in ("LICENSE", "THIRD_PARTY_NOTICES.md", "hyph-en-us.LICENSE.txt"):
        inputs[name] = share / name
    for name in ("LICENSE", "system/lib/libc/musl/COPYRIGHT", "system/lib/compiler-rt/LICENSE.TXT"):
        inputs["emscripten/" + name] = emscripten / name
    with zipfile.ZipFile(HERE / "runtime/notices.zip", "w") as output:
        for name, path in sorted(inputs.items()):
            output.writestr(zipfile.ZipInfo(name), path.read_bytes(), zipfile.ZIP_DEFLATED)


def write_pdf(path, streams, compress=True):
    # The page tree uses one standard Helvetica resource. All geometry is original.
    refs = " ".join(f"{4 + 2*i} 0 R" for i in range(len(streams)))
    objects = [b"<< /Type /Catalog /Pages 2 0 R >>",
               f"<< /Type /Pages /Count {len(streams)} /Kids [{refs}] >>".encode(),
               b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"]
    for stream in streams:
        data = stream.encode("ascii")
        filters = ""
        if compress:
            data = zlib.compress(data, 9)
            filters = " /Filter /FlateDecode"
        objects.append(f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 640 440] /Resources << /Font << /F1 3 0 R >> >> /Contents {len(objects)+2} 0 R >>".encode())
        objects.append(f"<< /Length {len(data)}{filters} >>\nstream\n".encode() + data + b"\nendstream")
    pdf = bytearray(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")
    offsets = [0]
    for i, obj in enumerate(objects, 1):
        offsets.append(len(pdf))
        pdf.extend(f"{i} 0 obj\n".encode() + obj + b"\nendobj\n")
    xref = len(pdf)
    pdf.extend(f"xref\n0 {len(offsets)}\n0000000000 65535 f \n".encode())
    for offset in offsets[1:]:
        pdf.extend(f"{offset:010d} 00000 n \n".encode())
    pdf.extend(f"trailer\n<< /Root 1 0 R /Size {len(offsets)} >>\nstartxref\n{xref}\n%%EOF\n".encode())
    path.write_bytes(pdf)


def label(x, y, size, s):
    return f"BT /F1 {size} Tf 1 0 0 1 {x} {y} Tm ({s}) Tj ET\n"


def plate(i):
    page = [".025 .14 .16 rg 0 0 640 440 re f\n", ".77 .90 .83 rg\n",
            label(30, 409, 10, "F I E L D   A T L A S"), label(527, 409, 10, f"PLATE   {i+1:02} / 16"),
            ".96 .97 .90 rg\n", label(28, 339, 55, "Tidal harmonics"),
            label(31, 315, 13, "Contour studies of two interfering waves")]
    # Filled sun and clipped contour plot, composed entirely of PDF paths.
    page.append("q 30 52 580 239 re W n\n.98 .60 .33 rg 439 199 m 439 227 462 250 490 250 c 518 250 541 227 541 199 c 541 171 518 148 490 148 c 462 148 439 171 439 199 c f\n")
    for j in range(54):
        coords = []
        for x in range(20, 627, 5):
            y = 28 + j * 4.1 + 19 * math.sin(x/65+i*.18+j*.068) + 69*math.exp(-((x-300-i*2)/119)**2)*math.sin(1.0+j*.038)
            coords.append(f"{x} {y:.2f} {'m' if x == 20 else 'l'}")
        page.append(f"{.27+j*.008:.3f} {.63+j*.005:.3f} {.59+j*.005:.3f} RG .85 w " + " ".join(coords) + " S\n")
    page.append("Q .77 .90 .83 rg\n" + label(30, 25, 10, "EXREADER   /   VECTOR STUDIES") + label(487, 25, 10, "NATIVE GEOMETRY"))
    return "".join(page)


def mosaic():
    parts = [".06 .12 .18 rg 0 0 640 440 re f\n"]
    for y in range(180):
        for x in range(320):
            v = .5 + .25 * math.sin(x/31 + math.sin(y/28)*2) + .25 * math.cos(y/19-x/43)
            parts.append(f"{.14+v*.61:.3f} {.28+v*.50:.3f} {.33+v*.28:.3f} rg {2*x} {2*y} 2 2 re f\n")
    parts.extend([".93 .97 .94 rg\n", label(25, 390, 30, "Interference field"), label(26, 369, 11, "57,600 filled cells   /   one uncompressed page stream")])
    return "".join(parts)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--notices", nargs=2, metavar=("INSTALLED_SDK", "EMSCRIPTEN_DIR"), type=Path)
    args = cli.parse_args()
    if args.notices:
        pack_notices(*args.notices)
        raise SystemExit(0)
    SAMPLES.mkdir(exist_ok=True)
    pack_pdfjs()
    book = SAMPLES / "shs.pdf"
    original = book.read_bytes() if book.exists() else download(BOOK_URL)
    if hashlib.sha256(original).hexdigest() != BOOK_SHA256:
        raise ValueError("NIST edition differs from the recorded input")
    book.write_bytes(original)
    write_pdf(SAMPLES / "atlas.pdf", [plate(i) for i in range(16)])
    write_pdf(SAMPLES / "stream.pdf", [mosaic()], compress=False)
