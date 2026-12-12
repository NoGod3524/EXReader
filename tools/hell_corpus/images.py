# SPDX-License-Identifier: MIT
"""Original test cards and the repository's synthetic fax/T.88 compressed payloads."""
from base64 import a85encode
from struct import pack
import zlib

from pdf_writer import PDF, TEAL, binary, single


def samples(bits, channels, w=37, h=23):
    """Pack each scanline separately, MSB first, including partial last bytes."""
    maximum = (1 << bits) - 1
    data = bytearray()
    for y in range(h):
        row = 0
        for x in range(w):
            ramp = (x * maximum // (w - 1), y * maximum // (h - 1),
                    ((x // 4 + y // 4) % 2) * maximum, (x ^ y) * maximum // 64)
            if channels == 1 and y >= h // 2:
                ramp = (ramp[2] ^ ramp[0],)
            for component in ramp[:channels]:
                row = (row << bits) | component
        size = w * channels * bits
        data.extend((row << (-size % 8)).to_bytes((size + 7) // 8, "big"))
    return bytes(data)


def run_length(data):
    encoded = bytearray()
    start = 0
    while start < len(data):
        end = start + 1
        while end < min(len(data), start + 128) and data[end] == data[start]:
            end += 1
        if end - start >= 3:
            encoded.extend((257 - (end - start), data[start]))
        else:
            while end < min(len(data), start + 128):
                if data[end:end+3] == data[end:end+1] * 3:
                    break
                end += 1
            encoded.append(end - start - 1)
            encoded.extend(data[start:end])
        start = end
    return bytes(encoded) + b"\x80"


def image(pdf, data, attrs, w=37, h=23):
    return pdf.stream(data, f"/Type /XObject /Subtype /Image /Width {w} /Height {h} {attrs}")


def card(pdf, name, obj, *tags):
    pdf.page(f".91 .94 .96 rg 0 0 480 320 re f {TEAL} rg 12 12 456 296 re f "
             "1 .65 .12 rg 68 0 112 320 re f .65 .15 .3 rg 252 0 100 320 re f "
             "q .06 .12 .22 rg 444 0 0 276 18 22 cm /Im Do Q",
             f"/XObject << /Im {obj} >>")
    return pdf.case(name, *tags)


# tests/test_pdf_jbig2.c, generic_templates and symbol_text. These are compressed
# bits for a 13x8 test pattern and three tiny geometric glyphs, not PDF files.
GENERIC = {
    "mmr": "0126a8cd05661ca1f5ffffc3e230424535d963820a002002",
    "template-0": "0003fffdff02fefefed229ab4db60db0033de9e00e644fffac",
    "template-1": "0203ffcd6a5d3db60dc61a15926022b25fffac",
    "template-2": "0402ffc3ed7517cb066c1c3a7583d8f1ffac",
    "template-3": "0602ffd229ab4db5ac8317a4f0d62e9fffac",
}
DICTIONARY = bytes.fromhex("000003fffdff02fefefe000000030000000366e8398c1110fde15fffac")


def segment(number, kind, body=b"", *, page=1, refs=(), retain=0):
    return (pack(">IBB", number, kind, len(refs) << 5 | retain) + bytes(refs)
            + pack(">BI", page, len(body)) + body)


def jbig2():
    for name in (*GENERIC, "symbol-text", "globals"):
        pdf = PDF()
        h = 8 if name in GENERIC else 13
        data = segment(1, 48, pack(">IIIIBH", 13, h, 0, 0, 0, 0))
        region = pack(">IIIIB", 13, h, 0, 0, 0)
        attrs = "/BitsPerComponent 1 /ColorSpace /DeviceGray /Filter /JBIG2Decode"
        tags = ["JBIG2"]
        if name in GENERIC:
            data += segment(2, 38, region + bytes.fromhex(GENERIC[name]))
            tags.append("MMR" if name == "mmr" else "arithmetic-" + name)
        else:
            tags.extend(["symbol-dictionary", "text-region"])
            if name == "globals":
                shared = pdf.stream(segment(0, 0, DICTIONARY, page=0, retain=1))
                attrs += f" /DecodeParms << /JBIG2Globals {shared} >>"
                tags.append("JBIG2Globals")
                ref = 0
            else:
                data += segment(2, 0, DICTIONARY, retain=1)
                ref = 2
            body = region + pack(">HI", 8 if ref else 24, 4) + bytes.fromhex("939ba50d3597ffac")
            data += segment(3, 6, body, refs=(ref,))
        # Embedded organization ends at the PDF stream boundary, without EOP/EOF.
        yield card(pdf, "jbig2-" + name, image(pdf, data, attrs, 13, h), *tags)


def cases():
    for space, channels in [("Gray", 1), ("RGB", 3), ("CMYK", 4)]:
        for bits in (1, 2, 4, 8, 16):
            pdf = PDF()
            attrs = f"/BitsPerComponent {bits} /ColorSpace /Device{space} /Filter /FlateDecode"
            if bits in (2, 16):
                attrs += " /Decode [" + "1 0 " * channels + "]"
            obj = image(pdf, zlib.compress(samples(bits, channels)), attrs)
            yield card(pdf, f"flate-{space.lower()}-{bits}", obj, "Flate", space, f"{bits}-bit")

    rgb = "/BitsPerComponent 8 /ColorSpace /DeviceRGB"
    raw = samples(8, 3)
    for name, data, filters in (
        ("ascii85", a85encode(raw) + b"~>", "/ASCII85Decode"),
        ("hex", raw.hex().encode() + b">", "/ASCIIHexDecode"),
        ("run-length", run_length(raw), "/RunLengthDecode"),
        ("filter-chain", a85encode(zlib.compress(raw)) + b"~>", "[/ASCII85Decode /FlateDecode]"),
    ):
        pdf = PDF()
        yield card(pdf, name, image(pdf, data, f"{rgb} /Filter {filters}"), filters.strip("[]"))

    pdf = PDF()
    mask = image(pdf, samples(1, 1), "/ImageMask true /BitsPerComponent 1 /Decode [1 0]")
    yield card(pdf, "stencil-invert", mask, "ImageMask", "Decode")
    pdf = PDF()
    mask = image(pdf, samples(8, 1), "/ColorSpace /DeviceGray /BitsPerComponent 8")
    yield card(pdf, "image-soft-mask", image(pdf, raw, f"{rgb} /SMask {mask}"), "SMask")
    pdf = PDF()
    yield card(pdf, "color-key", image(pdf, raw, rgb + " /Mask [0 255 0 255 0 0]"), "Mask")
    for bits in (1, 4, 16):
        data = samples(bits, 1)
        props = f"/W 37 /H 23 /BPC {bits} /CS /G /D [1 0]"
        if bits == 4:
            props += " /F /AHx"
            data = data.hex().encode() + b">"
        content = binary(f"q 444 0 0 276 18 22 cm BI {props} ID\n") + data + b"\nEI Q"
        yield single(f"inline-{bits}", content, "", "inline-image", "Decode", f"{bits}-bit")

    # Synthetic strips from tests/fixtures/pdf-color/ccitt-g{3,4}.pdf.
    for k, name, strip in (
        (0, "g3", "0013506a" * 2 + "001357507" * 4 + "0013506a" * 2),
        (-1, "g4", "26a0d5cbabfff1e0020020"),
    ):
        pdf = PDF()
        attrs = ("/ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /CCITTFaxDecode "
                 f"/DecodeParms << /K {k} /Columns 32 /Rows 8 /EndOfBlock false >>")
        yield card(pdf, "fax-" + name, image(pdf, bytes.fromhex(strip), attrs, 32, 8), "CCITT", name)
    yield from jbig2()
