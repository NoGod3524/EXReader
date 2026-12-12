# SPDX-License-Identifier: MIT
"""Original typesetting, Type 3 glyphs and embedded MIT test font subsets."""
from struct import pack, unpack_from
from textwrap import wrap
import zlib

from pdf_writer import FONTS, INK, ORANGE, PDF, ROOT, TEAL, base_font, single, text


def cmap(pdf, entries, *, wide=False, ranges=()):
    """entries maps integer character codes to Unicode strings, including sequences."""
    size = 4 if wide else 2
    char = [f"<{i:0{size}X}> <{s.encode('utf-16-be').hex()}>" for i, s in entries.items()]
    body = ("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n"
            "/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n"
            "/CMapName /EXR-UCS def /CMapType 2 def\n1 begincodespacerange\n"
            f"<{'0'*size}> <{'F'*size}>\nendcodespacerange\n")
    for name, values in (("bfchar", char), ("bfrange", ranges)):
        if values:
            body += f"{len(values)} begin{name}\n" + "\n".join(values) + f"\nend{name}\n"
    return pdf.stream(body + "endcmap\nCMapName currentdict /CMap defineresource pop\nend end")


# Hand-drawn 5 x 7 cells. Use the same designs as Type 3 paths and as packed stencils.
CELLS = {
    "A": (14, 17, 17, 31, 17, 17, 17), "V": (17, 17, 17, 17, 10, 10, 4),
    "E": (31, 16, 16, 30, 16, 16, 31), "X": (17, 17, 10, 4, 10, 17, 17),
    "R": (30, 17, 17, 30, 20, 18, 17), "Α": (14, 17, 17, 31, 17, 17, 17),
    "Θ": (14, 17, 17, 31, 17, 17, 14), "Η": (17, 17, 17, 31, 17, 17, 17),
    "Ν": (17, 25, 25, 21, 19, 19, 17), "М": (17, 27, 21, 17, 17, 17, 17),
    "О": (14, 17, 17, 17, 17, 17, 14), "С": (15, 16, 16, 16, 16, 16, 15),
    "К": (17, 18, 20, 24, 20, 18, 17), "В": (30, 17, 17, 30, 17, 17, 30),
    "А": (14, 17, 17, 31, 17, 17, 17), "ש": (0, 21, 21, 21, 25, 17, 30),
    "ל": (16, 31, 1, 1, 2, 4, 8), "ו": (0, 12, 4, 4, 4, 4, 4),
    "ם": (0, 31, 9, 9, 9, 9, 15), "日": (31, 17, 17, 31, 17, 17, 31),
    "月": (15, 9, 15, 9, 15, 9, 19), "山": (4, 4, 21, 21, 21, 21, 31),
}


def type3(name, word, bitmap, *tags, rtl=False):
    pdf = PDF()
    codes = {s: i for i, s in enumerate(dict.fromkeys(word), 65)}
    glyphs = []
    for letter, code in codes.items():
        grid = CELLS[letter]
        if bitmap:
            bits = bytes(row << 3 for row in grid).hex()
            paint = ("q 500 0 0 700 0 0 cm BI /W 5 /H 7 /IM true /BPC 1 /D [1 0] "
                     f"/F /AHx ID\n{bits}>\nEI Q")
        else:
            paint = " ".join(f"{100*x} {600-y*100} 94 94 re" for y, row in enumerate(grid)
                             for x in range(5) if row & (16 >> x)) + " f"
        proc = pdf.stream("640 0 0 0 500 700 d1\n" + paint)
        glyphs.append(f"/g{code} {proc}")
    mappings = cmap(pdf, {code: letter for letter, code in codes.items()})
    n = len(glyphs)
    differences = " ".join(f"/g{i}" for i in codes.values())
    font = pdf.obj(f"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 500 700] "
                   f"/FontMatrix [.001 0 0 .001 0 0] /FirstChar 65 /LastChar {64+n} /Widths [{'640 '*n}] "
                   f"/CharProcs << {' '.join(glyphs)} >> /Resources << >> /ToUnicode {mappings} "
                   f"/Encoding << /Type /Encoding /Differences [65 {differences}] >> >>")
    encoded = "".join(chr(codes[c]) for c in word)
    if rtl:
        content = f"{INK} rg BT /F 94 Tf 390 132 Td " + " -64 0 Td ".join(f"({c}) Tj" for c in encoded) + " ET"
        pdf.catalog = "/ViewerPreferences << /Direction /R2L >> /Lang (he)"
    else:
        content = f"{TEAL} rg " + text(38, 174, encoded, 102) + f"{INK} rg " + text(38, 70, encoded, 37)
    pdf.page(content, f"/Font << /F {font} >>")
    return pdf.case(name, "Type3", "bitmap" if bitmap else "vector", "ToUnicode", *tags)


def subset(name, keep):
    """Sparse, GID-preserving subset of our small, simple-contour test TTFs.

    These fonts have short loca, no composite dependencies and a 1000-unit em.
    Empty unselected outlines, repack glyf/loca, and fix both levels of checksums.
    """
    data = bytearray((ROOT / "tests/fixtures/fonts" / (name + ".ttf")).read_bytes())
    count = unpack_from(">H", data, 4)[0]
    tables = {}
    for pos in range(12, 12 + count*16, 16):
        tag, _, offset, size = unpack_from(">4sIII", data, pos)
        tables[tag] = (pos, offset, size)

    def checksum(body):
        padded = body + bytes(-len(body) % 4)
        return sum(unpack_from(f">{len(padded)//4}I", padded)) & 0xffffffff

    start = tables[b"head"][1]
    if unpack_from(">h", data, start+50)[0] != 0:
        raise ValueError("expected short loca")
    g = tables[b"glyf"][1]
    _, loc, size = tables[b"loca"]
    old = unpack_from(f">{size//2}H", data, loc)
    glyphs, offsets = bytearray(), [0]
    for i, (a, b) in enumerate(zip(old, old[1:])):
        if i == 0 or i in keep:
            glyphs += data[g+a*2:g+b*2]
        offsets.append(len(glyphs)//2)
    for tag, body in ((b"glyf", glyphs), (b"loca", pack(f">{len(offsets)}H", *offsets))):
        pos, offset, length = tables[tag]
        data[offset:offset+length] = body.ljust(length, b"\0")
        data[pos+4:pos+8] = pack(">I", checksum(body))
        data[pos+12:pos+16] = pack(">I", len(body))
    data[start+8:start+12] = bytes(4)
    data[start+8:start+12] = pack(">I", (0xb1b0afba - checksum(data)) & 0xffffffff)
    return data


def embedded(name, face, mapping, codes, *tags, vertical=False):
    pdf = PDF()
    # CID -> (GID, Unicode). Glyph shapes are rectangles from the EXReader test
    # fonts. This isolates CID selection, CMap reading and advances from hinting.
    program = subset(face, {gid for gid, _ in mapping.values()})
    font = pdf.stream(zlib.compress(program), f"/Filter /FlateDecode /Length1 {len(program)}")
    base = "EXRCID+EXRTest" + face.title()
    desc = pdf.obj(f"<< /Type /FontDescriptor /FontName /{base} /Flags 4 /FontBBox [0 -400 1000 1200] "
                   f"/Ascent 1200 /Descent -400 /CapHeight 700 /StemV 80 /ItalicAngle 0 /FontFile2 {font} >>")
    gids = bytearray((max(mapping) + 1)*2)
    for cid, (gid, _) in mapping.items():
        gids[2*cid:2*cid+2] = pack(">H", gid)
    cidmap = pdf.stream(zlib.compress(gids), "/Filter /FlateDecode")
    unicode = cmap(pdf, {cid: s for cid, (_, s) in mapping.items()}, wide=True)
    metrics = "/DW2 [880 -1000] /W2 [1 3 -1000 450 880]" if vertical else ""
    descendant = pdf.obj(f"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{base} /FontDescriptor {desc} "
                         f"/CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> "
                         f"/CIDToGIDMap {cidmap} /DW {500 if face == 'primary' else 900} {metrics} >>")
    encoding = "Identity-V" if vertical else "Identity-H"
    parent = pdf.obj(f"<< /Type /Font /Subtype /Type0 /BaseFont /{base} /Encoding /{encoding} "
                     f"/DescendantFonts [{descendant}] /ToUnicode {unicode} >>")
    run = "".join(f"{cid:04x}" for cid in codes)
    pos = "225 275" if vertical else "42 130"
    pdf.page(f"{INK} rg BT /F 76 Tf {pos} Td <{run}> Tj ET", f"/Font << /F {parent} >>")
    return pdf.case(name, "TrueType-subset", encoding, "ToUnicode", *tags)


def mapped(name, run, entries, ranges, tag):
    pdf = PDF()
    mapping = cmap(pdf, entries, ranges=ranges)
    font = base_font()[:-2] + f" /ToUnicode {mapping} >>"
    pdf.page(f"{INK} rg " + text(28, 145, run, 65), f"/Font << /F {font} >>")
    return pdf.case(name, "ToUnicode", tag)


def fonts():
    for family in ("Helvetica", "Times", "Courier"):
        italic = "Italic" if family == "Times" else "Oblique"
        for style in ("Roman" if family == "Times" else "", "Bold", italic, "Bold" + italic):
            face = family + ("-" + style if style else "")
            content = f"{INK} rg " + text(24, 220, "River survey", 46)
            content += text(24, 132, "Gauge A / 0.74 m", 34) + f"{TEAL} rg " + text(24, 64, "08:14   AV  fi  Wa", 27)
            yield single("base14-" + face.lower(), content, f"/Font << /F {base_font(face)} >>", "Standard-14", face)
    for face in ("Symbol", "ZapfDingbats"):
        yield single("base14-" + face.lower(), text(30, 186, "ABCDEF", 66) + text(30, 80, "abcdef", 59),
                     f"/Font << /F {base_font(face, None)} >>", "Standard-14", face)
    for enc, codec in (("WinAnsi", "cp1252"), ("MacRoman", "mac_roman")):
        run = "Café déjà vu".encode(codec).decode("latin-1")
        yield single(enc.lower(), text(42, 135, run, 62), f"/Font << /F {base_font(encoding='/'+enc+'Encoding')} >>",
                     enc, "Latin-accents")
    diff = "<< /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [65 /eacute /Aacute /fi /fl /Omega] >>"
    yield single("differences", text(26, 140, "AB CD E", 98),
                 f"/Font << /F {base_font(encoding=diff)} >>", "Differences", "ligatures")
    yield type3("type3-vector", "EXR", False)
    yield type3("type3-bitmap", "EXR", True)
    yield type3("greek", "ΑΘΗΝΑ", False, "Greek")
    yield type3("cyrillic", "МОСКВА", True, "Cyrillic")
    yield type3("cjk-strokes", "日月山", False, "CJK")
    yield embedded("subset-primary", "primary", {1: (2, "A"), 2: (3, "V")}, [1, 2, 2, 1, 2, 1], "Latin")
    yield embedded("cjk-identity", "fallback", {0x7532: (3, "甲"), 0x4e59: (6, "乙")},
                   [0x7532, 0x4e59, 0x4e59, 0x7532], "CJK", "UTF-16BE")
    yield embedded("cid-surrogate", "fallback", {7: (6, "😀"), 9: (3, "甲")}, [7, 9, 7], "surrogate")
    yield mapped("cmap-range", "ABCDEF", {}, ["<41> <46> <0391>"], "bfrange")
    yield mapped("cmap-array", "ABCD", {}, ["<41> <44> [<4E59> <7532> <00660069> <D83DDE00>]"], "bfrange-array")
    yield mapped("combining", "AeAi", {65: "A\u0301", 101: "e\u0308", 105: "i\u0300"}, [], "combining")


SECTIONS = [
    ("Transect design", "We set three markers along the upstream bank. Their shadows provide a second "
     "measure of the distance between the water and the edge of the basalt shelf. Each reading uses the "
     "same local datum. The footbridge is the only point that can be reached at every tide."),
    ("Paired readings", "A second observer recorded the downstream gauge at the same minute. The two "
     "series diverged after the first bend. Wind across the pool moved the surface by less than the width "
     "of a single division. A stone near the inlet remained visible throughout the morning."),
    ("Interpretation", "The delay between the two peaks grew on days with a strong crosswind. Early "
     "readings agree closely at each station. The small offset at dusk remains unexplained. The next visit "
     "will include a third gauge beside the island to measure the effect of the side channel."),
]


def article(columns):
    body = f"{TEAL} rg " + text(26, 282, "CHANNEL STUDIES   /   METHODS", 10, "B")
    body += f"{INK} rg " + text(26, 237, "Water levels at the lower bend", 27, "B")
    body += "26 218 428 2 re f\n"
    width = 440 // columns
    for i, (title, paragraph) in enumerate(SECTIONS[:columns]):
        x = 26 + width*i
        body += text(x, 189, title, 13, "B")
        for line, value in enumerate(wrap(paragraph, 43 if columns == 2 else 29)):
            body += text(x, 168 - line*12, value, 9)
    return body


def table(rows, cols):
    body = f"{INK} rg " + text(22, 287, "Station readings / millimetres", 16, "B")
    cell, step = 436//cols, 256//rows
    for r in range(rows):
        y = 260 - step*r
        if r % 2 == 0:
            body += f".9 .95 .95 rg 19 {y-3} 440 {step} re f "
        body += f"{TEAL if not r else INK} rg "
        for col in range(cols):
            value = f"S{col+1:02}" if not r else f"{((r+7)*(col+3)*17)%997:3}"
            body += text(24 + cell*col, y, value, min(step-2, 10), "M")
    return body


def layouts():
    for columns in (2, 3):
        yield single(f"academic-{columns}col", article(columns), FONTS, "academic", "columns")
    for rows, cols in ((16, 8), (24, 12), (32, 16)):
        yield single(f"table-{rows}x{cols}", table(rows, cols), FONTS, "table", "dense")

    content = (f"{TEAL} rg 0 0 14 320 re f {ORANGE} rg 0 300 480 20 re f "
               f"{INK} rg 40 40 m 220 218 l 435 135 l 435 40 l h f "
               + text(38, 245, "Elevation / east bank", 30, "B") + "1 g "
               + text(206, 92, "Datum 18.4 m", 23) + f"{INK} rg " + text(38, 16, "0       20       40       60", 12, "M"))
    for angle in (90, 180, 270):
        yield single(f"rotate-{angle}", content, FONTS, "Rotate", str(angle), attrs=f"/Rotate {angle}")
    for x, y, inset in ((38, 27, 0), (-160, -70, 0), (-25, 90, 8), (61, -84, 16)):
        box = f"{x} {y} {x+480} {y+320}"
        crop = f"/CropBox [{x+inset} {y+inset} {x+480-inset} {y+320-inset}]" if inset else ""
        yield single(f"origin-{x}-{y}".replace("--", "-minus-"), f"1 0 0 1 {x} {y} cm " + content,
                     FONTS, "MediaBox", "CropBox" if inset else "translated", box=box, attrs=crop)
    for unit, angle in ((1.25, 0), (2, 90), (10, 270)):
        yield single(f"user-unit-{unit}".replace(".", "-"), content, FONTS, "UserUnit", "Rotate",
                     attrs=f"/UserUnit {unit} /Rotate {angle}")

    for name, instructions in (
        ("tj-tight", "[(A) 110 (V) 120 (A) 80 (T) 95 (AR)] TJ"),
        ("tj-spread", "[(North) -580 (fork)] TJ"),
        ("tj-mixed", "[(T) 105 (ow) -60 (er) 30 (s) -350 (17)] TJ"),
        ("rise", "(H) Tj -11 Ts /F 24 Tf (2) Tj 0 Ts /F 45 Tf (O   x) Tj 19 Ts /F 24 Tf (3) Tj"),
        ("scale-tight", "53 Tz (Narrow crossing) Tj"),
        ("scale-wide", "170 Tz (WIDE) Tj"),
        ("spacing", "4 Tc 10 Tw (A B   C D) Tj"),
        ("leading", "44 TL (Upper) Tj (Middle) ' 6 1 (Lower) \""),
        ("outline", "1 Tr 1.5 w (Outline) Tj"),
        ("fill-stroke", "2 Tr 1 w (Overprint) Tj"),
    ):
        ops = f"{TEAL} RG {INK} rg BT /F 45 Tf 39 184 Td {instructions} ET"
        yield single(name, ops, FONTS, "text-state", name.split("-")[0])
    yield single("text-clip", "BT /B 126 Tf 25 105 Td 7 Tr (RIVER) Tj ET "
                 + "".join(f"{i/20:.2f} .35 .6 rg {i*24} 0 24 320 re f " for i in range(20)), FONTS, "Tr", "clip")
    pdf = PDF()
    mapping = cmap(pdf, {65: "fi", 66: "fl"}, ranges=["<61> <7A> <0061>", "<20> <20> <0020>"])
    enc = "<< /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [65 /fi /fl] >>"
    font = base_font(encoding=enc)[:-2] + f" /ToUnicode {mapping} >>"
    pdf.page(text(32, 135, "ofAce Bow", 72), f"/Font << /F {font} >>")
    yield pdf.case("ligature-run", "ligatures", "ToUnicode")
    yield type3("rtl-hebrew", "שלום", False, "RTL", rtl=True)
    yield embedded("vertical-cid", "fallback", {1: (3, "甲"), 2: (6, "乙"), 3: (2, "A")},
                   [1, 2, 3], "vertical", vertical=True)
