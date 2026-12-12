# SPDX-License-Identifier: MIT
"""Reader-facing AcroForm, navigation, structure and annotation features."""
from pdf_writer import FONTS, INK, ORANGE, PDF, TEAL, base_font, literal, text

FIELDS = {
    "text": ("Tx", 0, "(North bend)", ""),
    "multiline": ("Tx", 1 << 12, r"(North bend\rEast pier)", ""),
    "comb": ("Tx", 1 << 24, "(804172)", "/MaxLen 6"),
    "checkbox": ("Btn", 0, "/Yes", ""),
    "radio": ("Btn", 1 << 15, "/North", ""),
    "combo": ("Ch", 1 << 17, "(East)", "/Opt [(North) (East) (South)] /I [1]"),
    "list": ("Ch", 0, "(East)", "/Opt [(North) (East) (South)] /I [1]"),
}


def field_case(kind, ap):
    pdf = PDF()
    page, parent = pdf.obj(), pdf.obj()
    family, flags, value, extra = FIELDS[kind]
    contents = f"{INK} rg " + text(42, 255, "Station log", 28, "B") + text(42, 214, kind.upper(), 13, "M")
    attrs = (f"/FT /{family} /T (station) /Ff {flags} /V {value} /DV {value} "
             f"/DA (/Helv 23 Tf .07 .16 .26 rg) {extra}")
    widget = (f"/Type /Annot /Subtype /Widget /P {page} /F 4 /BS << /W 2 /S /S >> "
              f"/MK << /BC [{TEAL}] /BG [.94 .97 .98] >>")
    kids = []
    if family == "Btn":
        names = ["Yes"] if kind == "checkbox" else ["North", "East"]
        for i, button in enumerate(names):
            x = 42 + i*206
            appearance = ""
            if ap:
                box = "0 0 58 58"
                fill = f".94 .97 .98 rg {TEAL} RG 3 w 2 2 54 54 re B "
                mark = ("7 w 11 29 m 23 16 l 47 44 l S" if kind == "checkbox"
                        else f"{TEAL} rg 13 13 32 32 re f")
                off = pdf.form(fill, box=box)
                on = pdf.form(fill + mark, box=box)
                appearance = f"/AP << /N << /Off {off} /{button} {on} >> >>"
            contents += text(x+70, 118, button, 19)
            kids.append(pdf.obj(f"<< {widget} /Parent {parent} /Rect [{x} 96 {x+58} 154] "
                                f"/AS /{button if not i else 'Off'} {appearance} >>"))
        pdf.set(parent, f"<< {attrs} /Kids [{' '.join(kids)}] >>")
    else:
        appearance = ""
        if ap:
            base = f".94 .97 .98 rg {TEAL} RG 2 w 1 1 394 110 re B {INK} rg "
            if kind == "comb":
                body = "".join(text(25 + 66*i, 48, digit, 23) for i, digit in enumerate("804172"))
                body += " ".join(f"{66*i} 0 m {66*i} 112 l S" for i in range(1, 6))
            elif kind == "list":
                body = ".65 .86 .9 rg 2 38 392 34 re f " + INK + " rg "
                body += "".join(text(14, 81-34*i, s, 23) for i, s in enumerate(("North", "East", "South")))
            elif kind == "multiline":
                body = text(14, 76, "North bend", 23) + text(14, 44, "East pier", 23)
            else:
                body = text(14, 48, value.strip("()"), 23)
            ref = pdf.form(base + body, FONTS, box="0 0 396 112")
            appearance = f"/AP << /N {ref} >>"
        pdf.set(parent, f"<< {widget} {attrs} /Rect [42 76 438 188] {appearance} >>")
        kids.append(parent)
    pdf.catalog = (f"/AcroForm << /Fields [{parent}] /NeedAppearances {str(not ap).lower()} "
                   f"/DA (/Helv 23 Tf 0 g) /DR << /Font << /Helv {base_font()} >> >> >>")
    pdf.page(contents, FONTS, ref=page, attrs=f"/Annots [{' '.join(kids)}]")
    return pdf.case(f"{kind}-{'ap' if ap else 'no-ap'}", "AcroForm", kind, "AP" if ap else "no-AP")


def chapter(i):
    return f"{TEAL} rg 28 50 8 220 re f {INK} rg " + text(66, 193, f"Transect {i+1}", 34, "B") + text(
        66, 138, ("Bridge", "Basin", "Wetland", "Estuary")[i], 27)


def links(name, destinations):
    pdf = PDF()
    first, second = pdf.obj(), pdf.obj()
    dest = f"[{second} /Fit]"
    if name == "names-tree":
        pdf.catalog = f"/Names << /Dests << /Names [(station) << /D {dest} >>] >> >>"
    elif name == "named-dest":
        pdf.catalog = f"/Dests << /station {dest} >>"
    refs, content = [], f"{INK} rg " + text(40, 246, "Field index", 34, "B")
    for i, (label, action) in enumerate(destinations):
        y = 170 - 62*i
        content += f"{TEAL} rg " + text(40, y, label, 20)
        target = action.replace("TARGET", second)
        refs.append(pdf.obj(f"<< /Type /Annot /Subtype /Link /Rect [38 {y-6} 434 {y+26}] "
                            f"/Border [0 0 1] /C [{TEAL}] {target} >>"))
    pdf.page(content, FONTS, ref=first, attrs=f"/Annots [{' '.join(refs)}]")
    pdf.page(chapter(1), FONTS, ref=second)
    return pdf.case(name, "Link", name)


def forms():
    for field in FIELDS:
        for ap in (True, False):
            yield field_case(field, ap)
    for kind, style in (("roman", "/S /r"), ("alpha", "/S /A"), ("prefix", "/P (Bank-) /S /D"),
                        ("decimal", "/S /D /St 19")):
        pdf = PDF()
        pdf.catalog = f"/PageLabels << /Nums [0 << {style} >> 3 << /S /D /P (End-) >>] >>"
        for i in range(4):
            pdf.page(chapter(i), FONTS)
        yield pdf.case("labels-" + kind, "PageLabels", kind)

    pdf = PDF()
    pages = [pdf.page(chapter(i), FONTS) for i in range(3)]
    root, branch, leaf, last = (pdf.obj() for _ in range(4))
    pdf.set(root, f"<< /Type /Outlines /First {branch} /Last {last} /Count 3 >>")
    pdf.set(branch, f"<< /Title (Bridge) /Parent {root} /First {leaf} /Last {leaf} /Count 1 "
                    f"/Next {last} /Dest [{pages[0]} /Fit] >>")
    pdf.set(leaf, f"<< /Title (Basin) /Parent {branch} /Dest [{pages[1]} /XYZ 0 310 null] >>")
    pdf.set(last, f"<< /Title (Wetland) /Parent {root} /Prev {branch} /Dest [{pages[2]} /FitH 320] >>")
    pdf.catalog = f"/Outlines {root} /PageMode /UseOutlines"
    yield pdf.case("nested-outlines", "Outlines", "nested")
    yield links("goto", [("Basin at 150%", "/A << /S /GoTo /D [TARGET /XYZ 20 260 1.5] >>"),
                         ("Basin in full", "/Dest [TARGET /Fit]")])
    yield links("named-dest", [("Basin by name", "/Dest /station")])
    yield links("names-tree", [("Basin by string", "/A << /S /GoTo /D (station) >>")])
    # URI strings are inert test data. No JavaScript actions or network fetches.
    for kind, uris in (("safe", ["https://example.invalid/", "mailto:survey@example.invalid"]),
                       ("unsafe", ["javascript:void(0)", "file:///unavailable.pdf"])):
        yield links("uri-" + kind, [(uri, f"/A << /S /URI /URI {literal(uri)} >>") for uri in uris])

    for role in ("P", "Figure"):
        pdf = PDF()
        page, root, doc = pdf.obj(), pdf.obj(), pdf.obj()
        children = []
        for i, tag in enumerate(("H1", role)):
            alt = "/Alt (Two river banks)" if tag == "Figure" else ""
            children.append(pdf.obj(f"<< /Type /StructElem /S /{tag} /Pg {page} /P {doc} /K {i} {alt} >>"))
        kids = " ".join(children)
        pdf.set(doc, f"<< /Type /StructElem /S /Document /P {root} /K [{kids}] >>")
        pdf.set(root, f"<< /Type /StructTreeRoot /K [{doc}] /ParentTree << /Nums [0 [{kids}]] >> "
                      "/ParentTreeNextKey 1 >>")
        pdf.catalog = f"/StructTreeRoot {root} /MarkInfo << /Marked true >> /Lang (en-US)"
        body = (text(40, 140, "The inside bank is shallower.", 21) if role == "P" else
                f"{TEAL} rg 40 45 380 43 re f {ORANGE} rg 40 116 380 64 re f ")
        content = "/H1 << /MCID 0 >> BDC " + text(40, 234, "Cross section", 30, "B") + " EMC "
        pdf.page(content + f"/{role} << /MCID 1 >> BDC {body} EMC", FONTS, ref=page, attrs="/StructParents 0")
        yield pdf.case("tagged-" + role.lower(), "StructTreeRoot", "MCID", role)


MARKUP = ("Highlight", "Underline", "Squiggly", "StrikeOut")
ANNOTATIONS = (*MARKUP, "Ink", "FreeText", "Line", "Square", "Circle", "Stamp", "Text")
SQUIGGLE = " ".join(f"{8*i} {16 if i % 2 else 9} l" for i in range(1, 45))
PAINT = {
    "Highlight": "/H gs 1 .78 .08 rg 0 14 360 46 re f",
    "Underline": "0 10 m 360 10 l S",
    "Squiggly": f"0 9 m {SQUIGGLE} S",
    "StrikeOut": "0 30 m 360 30 l S",
    "Ink": "10 25 m 54 115 l 98 23 l 205 93 l 330 51 l S 220 28 m 306 30 l S",
    "FreeText": ".93 .96 .96 rg 1 1 358 138 re B 0 g " + text(20, 60, "Check this station", 30),
    "Line": "12 20 m 342 120 l S 321 96 m 342 120 l 309 125 l S",
    "Square": "4 4 352 132 re S",
    "Circle": "180 4 m 414 4 414 136 180 136 c -54 136 -54 4 180 4 c S",
    "Stamp": "8 16 344 108 re S " + text(34, 53, "APPROVED", 48, "B"),
    "Text": "3 3 42 42 re B 1 g 10 28 28 4 re f 10 17 19 4 re f",
}


def annotations():
    for kind in ANNOTATIONS:
        for ap in (True, False):
            pdf = PDF()
            content = f"{INK} rg " + text(60, 257, "Observation  /  07", 20, "M")
            w, h, extra = 360, 140, ""
            color = "1 .78 .08" if kind == "Highlight" else ORANGE
            if kind in MARKUP:
                h = 68
                extra = "/QuadPoints [60 142 420 142 60 96 420 96]"
                content += text(62, 103, "Waterline at noon", 40)
            elif kind == "Ink":
                extra = "/InkList [[70 107 114 197 158 105 265 175 390 133] [280 110 366 112]]"
            elif kind == "Line":
                extra = "/L [72 102 402 202] /LE [/None /OpenArrow]"
            elif kind == "FreeText":
                extra = "/DA (/Helvetica 30 Tf 0 g) /Q 1"
            elif kind == "Stamp":
                extra = "/Name /Approved"
            elif kind == "Text":
                w = h = 48
                extra = "/Name /Comment /Open false"
                content += text(130, 103, "Check the reading.", 24)
            appearance = ""
            if ap:
                ink = f"q {ORANGE} RG {ORANGE} rg 4 w 1 J 1 j " + PAINT[kind] + " Q"
                resources = FONTS + " /ExtGState << /H << /ca .56 /BM /Multiply >> >>"
                stream = pdf.form(ink, resources, box=f"0 0 {w} {h}")
                appearance = f"/AP << /N {stream} >>"
            note = pdf.obj(f"<< /Type /Annot /Subtype /{kind} /Rect [60 82 {60+w} {82+h}] /F 4 "
                           f"/Contents (Check this station) /C [{color}] /BS << /W 4 /S /S >> "
                           f"{extra} {appearance} >>")
            pdf.page(content, FONTS, attrs=f"/Annots [{note}]")
            variant = "ap" if ap else "no-ap"
            yield pdf.case(kind.lower() + "-" + variant, kind, "AP" if ap else "no-AP")
