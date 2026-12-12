# SPDX-License-Identifier: MIT
"""Paint interactions. Each feature changes a large area of the sampled page."""
from pdf_writer import INK, ORANGE, PDF, TEAL, single

MODES = ("Normal Multiply Screen Overlay Darken Lighten ColorDodge ColorBurn "
         "HardLight SoftLight Difference Exclusion Hue Saturation Color Luminosity").split()
BACK = ("0.94 .95 .98 rg 0 0 480 320 re f .12 .20 .42 rg 0 0 160 320 re f "
        ".88 .33 .2 rg 160 0 160 320 re f .07 .71 .53 rg 320 0 160 320 re f ")
MARKS = (".91 .63 .18 rg 50 70 240 210 re f .43 .23 .82 rg 180 30 240 206 re f "
         ".12 .84 .77 RG 30 w 65 40 m 50 292 362 40 423 295 c S")


def transparency(isolated, knockout, space="DeviceRGB"):
    cs = f"/CS /{space}" if isolated else ""
    return (f"/Group << /S /Transparency /I {str(isolated).lower()} "
            f"/K {str(knockout).lower()} {cs} >>")


def colors():
    for mode in MODES:
        resources = "/ExtGState << " + " ".join(
            f"/B{i} << /BM /{mode} /ca {fill} /CA {stroke} >>"
            for i, (fill, stroke) in enumerate(((1, .45), (.65, 1), (.3, .7)))
        ) + " >>"
        content = BACK
        for i, color in enumerate((".86 .66 .09", ".32 .11 .68", ".05 .78 .84")):
            y = 24 + i * 100
            content += (f"q /B{i} gs {color} rg .88 .35 .49 RG 17 w 30 {y} 420 70 re B "
                        f"1 1 1 RG 7 w 52 {y+4} m 431 {y+67} l S Q\n")
        yield single(f"blend-{mode.lower()}", content, resources, "blend", mode, "alpha")

    for isolated, knockout, nested in (
        (True, False, False), (True, True, False), (False, False, False),
        (False, True, False), (True, True, True), (False, False, True),
    ):
        pdf = PDF()
        resources = "/ExtGState << /A << /ca .62 /CA .48 >> >>"
        content = "/A gs " + MARKS
        if nested:
            inner = pdf.form(content, resources, attrs=transparency(True, not knockout))
            resources += f" /XObject << /Inner {inner} >>"
            content += " q .73 0 0 .73 42 10 cm /Inner Do Q"
        group = pdf.form(content, resources, attrs=transparency(isolated, knockout))
        pdf.page(BACK + "/B gs /G Do", f"/XObject << /G {group} >> "
                 "/ExtGState << /B << /BM /Multiply /ca .82 >> >>")
        name = ("isolated" if isolated else "nonisolated") + ("-knockout" if knockout else "-over")
        yield pdf.case(name + ("-nested" if nested else ""), name, "nested" if nested else "group")

    for kind in ("Alpha", "Luminosity"):
        pdf = PDF()
        states = " ".join(f"/A{i} << /ca {i / 8} >>" for i in range(9))
        ramps = " ".join(f"/A{i} gs {1 - i / 10:.1f} g {i*54} 0 54 320 re f" for i in range(9))
        mask = pdf.form(ramps, f"/ExtGState << {states} >>", attrs=transparency(True, False, "DeviceGray"))
        pdf.page(BACK + "/M gs " + MARKS, f"/ExtGState << /M << /SMask << /S /{kind} /G {mask} >> >> >>")
        yield pdf.case("soft-mask-" + kind.lower(), "SMask", kind)

    for name, space, values in (
        ("Indexed", "[/Indexed /DeviceRGB 3 <11345217a494ed743dddad24>]", ("0", "1", "2", "3")),
        ("Separation", "[/Separation /Lagoon /DeviceCMYK << /FunctionType 2 /Domain [0 1] "
         "/C0 [0 0 0 0] /C1 [.95 .23 .4 .1] /N 1.6 >>]", (".2", ".5", ".8", "1")),
        ("Lab", "[/Lab << /WhitePoint [.9505 1 1.089] /Range [-100 100 -100 100] >>]",
         ("30 0 -25", "55 -35 12", "67 53 48", "87 5 60")),
        ("DeviceGray", "/DeviceGray", (".05", ".3", ".6", ".85")),
        ("DeviceRGB", "/DeviceRGB", (INK, TEAL, ORANGE, ".91 .82 .3")),
        ("DeviceCMYK", "/DeviceCMYK", (".8 .5 0 .5", "1 0 .6 .2", "0 .72 .9 .1", "0 .1 .9 0")),
    ):
        content = "/C cs " + " ".join(f"{v} scn {120*i} 0 120 320 re f" for i, v in enumerate(values))
        yield single("swatch-" + name.lower(), content, f"/ColorSpace << /C {space} >>", name)


def function(pdf, kind):
    def exponential(start, end, power):
        return f"<< /FunctionType 2 /Domain [0 1] /C0 [{start}] /C1 [{end}] /N {power} >>"

    if kind == "sampled":
        return pdf.stream(bytes.fromhex("11345217a494ed743dddad24"), "/FunctionType 0 /Domain [0 1] "
                          "/Range [0 1 0 1 0 1] /Size [4] /BitsPerSample 8")
    if kind == "stitch":
        parts = " ".join((exponential(INK, TEAL, 1), exponential(TEAL, "1 .91 .42", .65),
                          exponential("1 .91 .42", ORANGE, 2)))
        return f"<< /FunctionType 3 /Domain [0 1] /Functions [{parts}] /Bounds [.25 .68] /Encode [0 1 0 1 0 1] >>"
    return exponential(INK, ORANGE, 2.4 if kind == "power" else 1)


def mesh(pdf, kind):
    # One-byte coordinates/components. Patch control points follow the boundary
    # counterclockwise, then Type 7 supplies four additional interior points.
    attrs = (f"/ShadingType {kind} /ColorSpace /DeviceRGB /BitsPerCoordinate 8 "
             "/BitsPerComponent 8 /Decode [0 480 0 320 0 1 0 1 0 1] ")
    palette = [bytes.fromhex(color) for color in ("12245b", "08c4a9", "fcd97d", "ec483a")]
    data = bytearray()
    if kind == 5:
        attrs += "/VerticesPerRow 3"
        for y in range(3):
            for x in range(3):
                data.extend((10 + 115*x, 12 + 115*y))
                data += palette[(x + 3*y) % 4]
    else:
        attrs += "/BitsPerFlag 8"
        if kind == 4:
            for i, (x, y) in enumerate(((8, 12), (241, 12), (12, 237), (240, 240))):
                data.extend((int(i == 3), x, y))
                data += palette[i]
        else:
            data.append(0)
            data.extend((18, 24, 63, 4, 168, 62, 236, 24, 218, 86, 251, 192,
                         236, 230, 165, 246, 55, 186, 18, 230, 6, 168, 64, 87))
            if kind == 7:
                data.extend((180, 90, 177, 170, 71, 156, 80, 98))
            data += b"".join(palette)
    return pdf.stream(data, attrs)


def vectors():
    for kind, coords in (("axial", "74 44 379 232"), ("radial", "173 177 20 255 154 211")):
        for fn, extend in (("linear", "false false"), ("linear", "true false"),
                           ("power", "false true"), ("power", "true true"),
                           ("sampled", "true true"), ("stitch", "true true")):
            pdf = PDF()
            sh = pdf.obj(f"<< /ShadingType {2 if kind == 'axial' else 3} /ColorSpace /DeviceRGB "
                         f"/Coords [{coords}] /Extend [{extend}] /Function {function(pdf, fn)} >>")
            pdf.page("12 12 456 296 re W n /S sh", f"/Shading << /S {sh} >>")
            yield pdf.case(f"{kind}-{fn}-" + "".join(v[0] for v in extend.split()), kind, fn, "Extend")

    for kind in range(4, 8):
        pdf = PDF()
        pdf.page("/S sh", f"/Shading << /S {mesh(pdf, kind)} >>")
        yield pdf.case(f"mesh-{kind}", f"ShadingType-{kind}", "mesh")

    for paint in (1, 2):
        pdf = PDF()
        tile = (f"{TEAL} rg " if paint == 1 else "") + "0 0 m 36 0 l 18 32 l h f "
        tile += (f"{INK} rg " if paint == 1 else "") + "0 16 7 16 re f"
        ref = pdf.stream(tile, f"/Type /Pattern /PatternType 1 /PaintType {paint} /TilingType 1 "
                         "/BBox [0 0 36 32] /XStep 40 /YStep 36 /Matrix [1 .25 -.25 1 5 7] /Resources << >>")
        color = "/Pattern cs /P scn" if paint == 1 else f"/PC cs {ORANGE} /P scn"
        pdf.page(f"{color} 22 18 436 284 re f", f"/Pattern << /P {ref} >> /ColorSpace << /PC [/Pattern /DeviceRGB] >>")
        yield pdf.case("pattern-" + ("colored" if paint == 1 else "uncolored"), "tiling", f"PaintType-{paint}")

    for rule, op in (("evenodd", "W*"), ("nonzero", "W")):
        compound = ("24 18 432 284 re 68 40 224 236 re 198 65 220 185 re "
                    "40 40 m 250 335 370 25 426 280 c 228 30 l h ")
        yield single("clip-" + rule, f"q {compound}{op} n {BACK}{MARKS} Q", "", "clip", rule)
        yield single("fill-" + rule, f"{TEAL} rg {compound}{'f*' if op == 'W*' else 'f'}", "", "fill", rule)

    for name, style in (("dash", "4 w [18 6 2 6] 11 d 1 J"), ("hairline", "0 w 2 J"),
                        ("miter", "9 w 0 j 12 M"), ("bevel", "9 w 0 j 1 M"), ("round", "9 w 1 j 1 J")):
        paths = "".join(f"0 {i/12:.3f} .55 RG 22 {25+i*23} m 178 {25+i*23} l "
                        f"126 {54+i*23} l 445 {25+i*23} l S\n" for i in range(11))
        yield single("stroke-" + name, f"{style} {paths}", "", "stroke", name)

    pdf = PDF()
    ref = pdf.form(MARKS)
    for i in range(3):
        ref = pdf.form("q .5 0 0 .5 0 0 cm /G Do Q q -.5 0 0 .5 480 160 cm /G Do Q",
                       f"/XObject << /G {ref} >>", attrs="/Matrix [1 .03 -.03 1 5 0]")
    pdf.page("/G Do", f"/XObject << /G {ref} >>")
    yield pdf.case("forms-mirrored", "Form", "nested", "matrix")
