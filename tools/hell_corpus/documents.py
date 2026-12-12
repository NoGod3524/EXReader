# SPDX-License-Identifier: MIT
"""Bounded corruption of a known good record, plus page and operation scaling."""
import re
import zlib

from pdf_writer import Case, FONTS, INK, ORANGE, PDF, TEAL, binary, text


def recovery():
    body = binary(f"{INK} rg 0 0 480 320 re f {TEAL} rg 22 21 436 166 re f 1 g "
                  + text(36, 234, "Gauge record", 37, "B") + text(40, 78, "Stage    1.27 m", 32, "M"))

    def record(prefix=b"", delta=0, trim=0):
        doc = PDF()
        data = zlib.compress(body)[:-trim] if trim else body
        stream = doc.stream(data, "/Filter /FlateDecode" if trim else "", length_delta=delta)
        doc.page(None, FONTS, stream=stream)
        return doc.finish(prefix)

    original = record()
    xref = original.index(b"xref\n")
    marker = original.index(b"startxref\n")
    garbage = b"Scan job 731\r\n\x00discarded header\r\n"

    def damaged(name, data, feature):
        return Case(name, data, 1, ("damaged", feature))

    yield damaged("preamble-relative", garbage + original, "header-relative")
    yield damaged("preamble-physical", record(garbage), "physical")
    yield damaged("missing-eof", original[:-6], "EOF")
    yield damaged("partial-eof", original[:-3], "EOF")
    yield damaged("missing-startxref", original[:marker] + b"%%EOF\n", "startxref")
    yield damaged("startxref-no-number", original[:marker] + b"startxref\n%%EOF\n", "startxref")
    for name, offset in (("minus-one", xref-1), ("plus-three", xref+3), ("past-end", len(original)+50)):
        yield damaged("shift-" + name, original[:marker] + f"startxref\n{offset}\n%%EOF\n".encode(),
                      "shifted-xref")
    yield damaged("xref-erased", original[:xref] + original[original.index(b"trailer\n"):], "rebuild")
    yield damaged("xref-null-entries", re.sub(rb"\d{10} 00000 n", b"0000000000 00000 n", original), "rebuild")
    yield damaged("objects-only", original[:xref], "rebuild")
    yield damaged("xref-cut", original[:xref+36], "rebuild")
    for delta, name in ((-17, "short"), (34, "long"), (-len(body), "zero")):
        yield damaged("length-" + name, record(delta=delta), "Length")
    for trim in (2, 6):
        yield damaged(f"flate-tail-{trim}", record(trim=trim), "truncated-Flate")

    # A real incremental revision of content object 3. A reader falling back to
    # the previous revision paints 1.27 m instead of the new value of 2.94 m.
    update = (b"3 0 obj\n<< /Length " + str(len(body)).encode() + b" >>\nstream\n"
              + body.replace(b"1.27", b"2.94") + b"\nendstream\nendobj\n")
    new_xref = len(original) + len(update)
    revision = original + update + f"xref\n3 1\n{len(original):010d} 00000 n \n".encode()
    for name, prev, end in (("bad-prev", len(original)+9, new_xref),
                            ("shifted", xref, new_xref+2), ("torn", xref, None)):
        trailer = f"trailer\n<< /Size 5 /Root 1 0 R /Prev {prev} >>\nstartxref\n"
        yield damaged("incremental-" + name, revision + (trailer + (f"{end}\n%%EOF\n" if end else "")).encode(),
                      "incremental-update")


def grid(cols, rows, phase=0):
    # A CAD pad array with offset vias and a registration grid.
    paths = [f"{INK} RG 0 w "]
    for i in range(cols+1):
        paths.append(f"{15+10*i} 15 m {15+10*i} {15+10*rows} l S")
    for j in range(rows+1):
        paths.append(f"15 {15+10*j} m {15+10*cols} {15+10*j} l S")
    for j in range(rows):
        for i in range(cols):
            x, y = 20+10*i, 20+10*j
            if (i+3*j+phase) % 7 < 2:
                paths.append(f"{ORANGE} rg {x-3} {y-3} 6 6 re f")
            else:
                paths.append(f"{TEAL} RG {x-3} {y} m {x} {y+3} l {x+3} {y} l {x} {y-3} l h S")
    return "\n".join(paths)


def stress():
    for count in (500, 1200, 2000):
        for kind in ("paths", "text"):
            pdf = PDF()
            rows, cols = count//50, 50
            body = []
            for i in range(count):
                x, y = 12 + i % cols * 9, 16 + (i//cols)*280//rows
                if kind == "paths":
                    body.append(f"{(i*29%101)/100:.2f} .49 .63 rg {x} {y} 8 {260//rows} re f")
                else:
                    body.append(text(x, y, f"{(i*17)%100:02}", 6, "M"))
            pdf.page("\n".join(body), FONTS if kind == "text" else "")
            yield pdf.case(f"{kind}-{count}", kind, f"{count}-ops", width=960)
    for depth in (12, 24, 48):
        pdf = PDF()
        obj = pdf.form(f"{ORANGE} rg 18 18 444 284 re f")
        for i in range(depth-1):
            content = f"{INK if i % 2 else TEAL} RG 1 w 3 3 474 314 re S .94 0 0 .94 14.4 9.6 cm /G Do"
            obj = pdf.form(content, f"/XObject << /G {obj} >>")
        pdf.page("/G Do", f"/XObject << /G {obj} >>")
        yield pdf.case(f"form-depth-{depth}", "Form", f"depth-{depth}")
    for cols, rows in ((35, 24), (70, 48)):
        pdf = PDF()
        pdf.page(grid(cols, rows), box=f"0 0 {30+cols*10} {30+rows*10}")
        yield pdf.case(f"cad-{cols}x{rows}", "CAD", "grid", width=1440)
    for pages in (20, 35, 50):
        pdf = PDF()
        for i in range(pages):
            bars = "".join(f"{18+11*j} 34 8 {20+((i+1)*j*7+pages)%150} re f " for j in range(40))
            body = f"{INK} rg " + text(20, 253, f"Station {i+1} of {pages}", 31, "B")
            body += text(20, 214, "Water depth by distance from the bridge", 15)
            pdf.page(body + f"{TEAL} rg " + bars, FONTS)
        yield pdf.case(f"stations-{pages}", "multi-page", f"{pages}-pages")
    for i, scale in enumerate((4, 8, 12)):
        pdf = PDF()
        pdf.page(grid(45, 29, i))
        # Request a device-space tile in addition to the full-page overview.
        tile = dict(x=240*scale-512, y=160*scale-384, w=1024, h=768, scale=scale)
        yield pdf.case(f"tile-{72*scale}dpi", "tile", "high-dpi", tile=tile)
