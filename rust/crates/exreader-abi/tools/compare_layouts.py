# SPDX-License-Identifier: MIT
"""Lay out random EPUB documents with two trusted DLLs and compare every page.

The documents only depend on the seed and the features. Two differences are
intended and left out: ruby in right-to-left paragraphs, and combined upright
text directly behind other combined text."""

import argparse
from collections import Counter
import ctypes as c
import copy
import hashlib
import io
import json
import math
from pathlib import Path
import random
import struct
import sys
import xml.etree.ElementTree as ET
import zipfile

ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT / "tools"))
from exr_guard import tool_run

N, P, F = c.c_size_t, c.c_void_p, c.c_float
XHTML = "http://www.w3.org/1999/xhtml"
FEATURES = ("vertical", "ruby", "table", "float", "rtl", "combine", "list", "hyphen")
MAX_PAGES = 400
EPUB = 4
# Array name, layout and field names of the public structures. An "x" skips padding.
ARRAYS = {
    "pages": ("6Q", "start end line_start line_count box_start box_count"),
    "lines": ("4Qf4xQfff4x", "start end glyph_start glyph_count y page x width height"),
    "boxes": ("i4x5Q5f3I", "kind node page resource start end x y width height border "
                           "background border_color flags"),
    "glyphs": ("QQIIffffQQIIfff4xQQI4xQffI4x",
               "start end codepoint glyph x baseline advance size page node color flags "
               "clip_left clip_right line_height cluster_start cluster_end boundaries "
               "font_index offset_x offset_y bidi_level"),
}
BORDER = 2


class Error(c.Structure):
    _fields_ = [("code", c.c_int), ("message", c.c_char * 256)]


class FontInput(c.Structure):
    _fields_ = [("data", c.c_char_p), ("size", N), ("face", c.c_uint)]


class FontCoordinate(c.Structure):
    _fields_ = [("font_index", N), ("tag", c.c_uint), ("value", c.c_double)]


class Config(c.Structure):
    _fields_ = [(name, F) for name in ("width", "height", "margin", "font_size",
                                       "line_height", "paragraph_spacing")] + [
        ("user_css", c.c_char_p), ("document_css", c.c_int), ("decode", P), ("release", P),
        ("image_context", P), ("direction", c.c_int), ("embedded_fonts", c.c_int),
        ("control", P * 3)]


class Engine:
    def __init__(self, path, fonts, coordinates=()):
        sdk = self.sdk = c.CDLL(str(path))
        self.error = Error()
        for name in ARRAYS:
            getattr(sdk, "exr_layout_" + name).restype = P
        sdk.exr_layout_config_defaults.restype = Config
        sdk.exr_document_text.restype = P
        for name in ("layout_free", "pager_free", "document_free", "font_free"):
            getattr(sdk, "exr_" + name).argtypes = [P]
            getattr(sdk, "exr_" + name).restype = None
        inputs = (FontInput * len(fonts))(*[FontInput(data, len(data), face)
                                            for data, face in fonts])
        self.font = P()
        if coordinates:
            values = (FontCoordinate * len(coordinates))(
                *(FontCoordinate(i, tag, value) for i, tag, value in coordinates))
            code = self.call("font_create_variable", inputs, N(len(fonts)),
                             values, N(len(values)), self.font)
        else:
            code = self.call("font_create", inputs, N(len(fonts)), self.font)
        if code:
            raise ValueError(f"Font: {self.message()}")

    def call(self, name, *args):
        """The last argument receives the created object."""
        *inputs, out = args
        return getattr(self.sdk, "exr_" + name)(*inputs, c.byref(out), c.byref(self.error))

    def message(self):
        return self.error.message.decode("utf-8", "replace")

    def records(self, layout):
        result = {}
        for name, (form, _) in ARRAYS.items():
            count = N()
            at = getattr(self.sdk, "exr_layout_" + name)(layout, c.byref(count))
            data = c.string_at(at, count.value * struct.calcsize("=" + form)) if count.value else b""
            result[name] = list(struct.iter_unpack("=" + form, data))
        self.sdk.exr_layout_free(layout)
        # Equal keys of one border layer have no defined order.
        borders = [box for box in result["boxes"] if box[-1] & BORDER]
        # The libraries round coordinates differently in their last bits.
        borders.sort(key=lambda b: [b[2], b[1], b[11]] +
                     [round(v, 2) for v in (min(b[8:10]), b[7], b[6], b[8], b[9])])
        ordered = iter(borders)
        result["boxes"] = [next(ordered) if box[-1] & BORDER else box for box in result["boxes"]]
        return result

    def layout(self, data, page, paged, *, format_id=EPUB):
        """Projected text and one record per layout, or a status with its message."""
        document = P()
        status = self.call("document_open_memory", format_id, data, N(len(data)), document)
        if status:
            return b"", (status, self.message())
        size = N()
        at = self.sdk.exr_document_text(document, c.byref(size))
        text = c.string_at(at, size.value)
        config = self.sdk.exr_layout_config_defaults()
        for name, value in page.items():
            setattr(config, name, value)
        parts, layout = [], P()
        if not paged:
            status = self.call("layout_create_ex", document, self.font, c.byref(config), layout)
            if not status:
                parts.append(self.records(layout))
        else:
            pager = P()
            status = self.call("pager_create", document, self.font, c.byref(config), pager)
            while not status:
                layout = P()
                status = self.call("pager_next", pager, layout)
                if status or not layout:
                    break
                if len(parts) == MAX_PAGES:
                    self.sdk.exr_layout_free(layout)
                    self.sdk.exr_pager_free(pager)
                    self.sdk.exr_document_free(document)
                    raise ValueError("Pager exceeded the comparison page limit")
                parts.append(self.records(layout))
            self.sdk.exr_pager_free(pager)
        self.sdk.exr_document_free(document)
        return text, (status, self.message()) if status else parts


LATIN = ("The quick brown fox jumps over lazy dogs near rivers and Minimum illumination "
         "VAWATA office fjord 2026 12:30 3.14").split()
HAN = ("春眠不觉晓处处闻啼鸟夜来风雨声花落知多少山川异域风月同天寄诸佛子共结来缘"
       "「你好」，。、；：（世界）——……！？《书名》")
KANA = "ひらがなカタカナ日本語の文章、「引用」。ァィッャー"
RIGHT = "שלום עולם ספר קריאה (בדיקה) מספר 12 السلام عليكم كتاب القراءة رقم 34".split()
VALUES = {
    "color": ("#123456", "red", "currentcolor"),
    "font-size": (".8em", "1.3em", "19px", "120%", "14px"),
    "letter-spacing": ("1px", ".1em", "0"),
    "font-weight": ("bold",),
    "font-style": ("italic",),
    "vertical-align": ("super", "sub", "middle", "3px", "top"),
    "text-indent": ("0", "2em", "-1em", "15px"),
    "text-align": ("left", "right", "center", "justify", "start", "end"),
    "line-height": ("1", "1.6", "24px", "normal"),
    "border": ("1px solid", "2px solid red", "3px double blue", "1px dashed"),
    "border-collapse": ("collapse", "separate"),
    "border-spacing": ("0", "4px", "3px 7px"),
    "width": ("50%", "120px", "10em", "auto", "30%"),
    "height": ("40px", "3em", "auto"),
    "background": ("#eee",),
    "white-space": ("nowrap", "pre-wrap", "normal"),
    "direction": ("ltr", "rtl"),
    "margin": ("0", "1em", "7px", ".5em", "13px", "5%", "20px"),
}
VALUES["padding"] = VALUES["margin"]
INLINE = ("color", "font-size", "letter-spacing", "font-weight", "font-style", "vertical-align",
          "border", "padding", "background", "line-height")
BLOCK = ("margin", "padding", "text-indent", "text-align", "line-height", "border", "background",
         "font-size", "width", "white-space", "direction")
TABLE = ("width", "border", "border-collapse", "border-spacing", "margin", "font-size",
         "text-align", "direction", "background")
CELL = ("width", "border", "padding", "text-align", "vertical-align", "background", "height",
        "white-space")


class Generator:
    def __init__(self, seed, features):
        self.random = random.Random(seed)
        self.features = features
        self.depth = 0
        self.vertical = "vertical" in features and self.chance(.8)
        self.rtl = "rtl" in features and self.chance(.6)
        self.ruby = "ruby" in features and not self.rtl

    def chance(self, share):
        return self.random.random() < share

    def pick(self, *items):
        return self.random.choice(items)

    def style(self, names):
        chosen = [f"{name}:{self.random.choice(VALUES[name])}" for name in names
                  if self.chance(.22) and (name != "direction" or not self.ruby)]
        return f' style="{";".join(chosen)}"' if chosen else ""

    def words(self, low=1, high=9):
        result = []
        for _ in range(self.random.randint(low, high)):
            kind = self.random.random()
            if self.rtl and kind < .6:
                word = self.random.choice(RIGHT)
            elif kind < .45:
                word = self.random.choice(LATIN)
                if "hyphen" in self.features and len(word) > 4 and self.chance(.3):
                    word = word[:3] + "­" + word[3:]
            else:
                source = self.pick(HAN, HAN, KANA)
                at = self.random.randrange(len(source) - 3)
                word = source[at:at + self.random.randint(1, 12)]
            result.append(word)
        return self.pick(" ", " ", " ", " ", "").join(result)

    def annotated(self):
        base, note = self.pick("漢字", "春", "abc"), self.pick("かんじ", "はる", "ながいふりがな", "x")
        return self.pick(f"<ruby{self.style(INLINE[:2])}>{base}<rt>{note}</rt></ruby>",
                         "<ruby>漢<rt>かん</rt>字<rt>じ</rt></ruby>",
                         f"<ruby><rb>{base}</rb><rp>(</rp><rt>{note}</rt><rp>)</rp></ruby>")

    def inline(self, count=None, leaf=False):
        parts = []
        for _ in range(count or self.random.randint(1, 4)):
            if self.ruby and self.chance(.2):
                parts.append(self.annotated())
            elif "combine" in self.features and self.chance(.15):
                text = self.pick("12", "31", "a", "!?", "100", "AB")
                parts.append(f'山<span style="text-combine-upright:all">{text}</span>')
            elif "float" in self.features and not leaf and self.chance(.1):
                width = self.pick("width:60px", "width:25%", "")
                parts.append(f'<span style="float:{self.pick("left", "right")};{width}">'
                             f"{self.words(1, 4)}</span>")
            elif leaf or self.chance(.55):
                parts.append(self.words())
            elif self.chance(.15):
                parts.append("<br/>")
            elif self.vertical and self.chance(.15):
                turn = self.pick("upright", "sideways", "mixed")
                parts.append(f'<span style="text-orientation:{turn}">{self.words(1, 4)}</span>')
            else:
                tag = self.pick("span", "b", "i", "a", "sup", "sub", "small", "code", "u")
                inner = self.inline(self.random.randint(1, 2), self.depth > 3)
                parts.append(f"<{tag}{self.style(INLINE)}>{inner}</{tag}>")
        return self.pick("", " ").join(parts)

    def table(self):
        rows = []
        for _ in range(self.random.randint(1, 4)):
            cells = []
            for _ in range(self.random.randint(1, 4)):
                span = self.pick("", "", "", ' colspan="2"', ' rowspan="2"')
                nested = self.depth < 4 and self.chance(.3)
                body = self.block() if nested else self.inline(self.random.randint(1, 2))
                cells.append(f"<td{span}{self.style(CELL)}>{body}</td>")
            row = self.style(("height", "background", "vertical-align"))
            rows.append(f"<tr{row}>{''.join(cells)}</tr>")
        return f"<table{self.style(TABLE)}>{''.join(rows)}</table>"

    def block(self):
        self.depth += 1
        kind, nested = self.random.random(), self.depth < 4
        if "table" in self.features and nested and self.chance(.35):
            result = self.table()
        elif "float" in self.features and self.chance(.2):
            style = (f'float:{self.pick("left", "right")};'
                     f'width:{self.pick("80px", "40%", "6em", "auto")};'
                     f'{self.pick("", "margin:5px", "border:1px solid")}')
            result = f'<div style="{style}">{self.inline(2)}</div>'
        elif "list" in self.features and self.chance(.2):
            tag = self.pick("ul", "ol")
            items = "".join(f"<li>{self.inline(2)}</li>" for _ in range(self.random.randint(1, 4)))
            result = f"<{tag}>{items}</{tag}>"
        elif kind < .15 and nested:
            inner = "".join(self.block() for _ in range(self.random.randint(1, 3)))
            result = f"<div{self.style(BLOCK)}>{inner}</div>"
        elif kind < .22:
            result = f"<h2>{self.words(1, 5)}</h2>"
        elif kind < .26:
            result = "<hr/>"
        else:
            result = f"<p{self.style(BLOCK)}>{self.inline()}</p>"
        self.depth -= 1
        return result

    def document(self):
        body = "".join(self.block() for _ in range(self.random.randint(1, 6)))
        css = self.pick("", "p{margin:0}", "p{text-indent:2em;margin:.5em 0}", "body{margin:10px}")
        if self.vertical:
            css += "html{writing-mode:%s}" % self.pick("vertical-rl", "vertical-rl", "vertical-lr")
        if self.rtl and self.chance(.4):
            css += "body{direction:rtl}"
        page = dict(width=self.pick(180., 260., 320., 401.), height=self.pick(200., 333., 480.),
                    margin=self.pick(0., 8., 20.), font_size=self.pick(12., 16., 17., 18., 21.5),
                    line_height=self.pick(1.2, 1.5, 1.75), paragraph_spacing=self.pick(0., 6., .5))
        return (f'<html xmlns="{XHTML}"><head><title>t</title><style>{css}</style></head>'
                f"<body>{body}</body></html>"), page


def book(chapter):
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as archive:
        archive.writestr("mimetype", "application/epub+zip")
        archive.writestr("META-INF/container.xml",
                         '<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
                         '<rootfiles><rootfile full-path="a.opf" '
                         'media-type="application/oebps-package+xml"/></rootfiles></container>')
        archive.writestr("a.opf",
                         '<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata/>'
                         '<manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/>'
                         '</manifest><spine><itemref idref="a"/></spine></package>')
        archive.writestr("a.xhtml", chapter)
    return data.getvalue()


def difference(left, right, tolerance):
    """The first difference as a field and a description, or None."""
    (text, a), (other, b) = left, right
    if text != other:
        return "text", f"{len(text)} and {len(other)} bytes"
    if isinstance(a, tuple) or isinstance(b, tuple):
        states = [part if isinstance(part, tuple) else (0, "") for part in (a, b)]
        return None if states[0][0] == states[1][0] else ("status", "{} and {}".format(*states))
    if len(a) != len(b):
        return "page count", f"{len(a)} and {len(b)}"
    for page, (one, two) in enumerate(zip(a, b)):
        for name, (_, fields) in ARRAYS.items():
            if len(one[name]) != len(two[name]):
                return f"{name} count", f"page {page}: {len(one[name])} and {len(two[name])}"
            for index, (row, own) in enumerate(zip(one[name], two[name])):
                for field, x, y in zip(fields.split(), row, own):
                    if x != y and not (isinstance(x, float) and abs(x - y) <= tolerance):
                        return f"{name} {field}", f"page {page} item {index}: {x} and {y}"
    return None


def shrink(chapter, differs, attempts=2000):
    """Remove elements, attributes and text while the same field differs."""
    ET.register_namespace("", XHTML)
    root = ET.fromstring(chapter)
    kept = {f"{{{XHTML}}}{name}" for name in ("html", "head", "title", "style", "body")}

    def nodes(tree):
        return [(None, tree)] + [(parent, node) for parent in tree.iter() for node in parent]

    def drop(tree, index, inner):
        parent, node = nodes(tree)[index]
        at = list(parent).index(node)
        parent.remove(node)
        tail = node.tail or ""
        if inner:
            for step, child in enumerate(list(node)):
                parent.insert(at + step, child)
        for place, text in ((at, (node.text or "") if inner else ""),
                            (at + len(node) * inner, tail)):
            if place:
                parent[place - 1].tail = (parent[place - 1].tail or "") + text
            else:
                parent.text = (parent.text or "") + text

    def attempt(change):
        nonlocal root, attempts
        attempts -= 1
        trial = copy.deepcopy(root)
        change(trial)
        if attempts < 0 or not differs(ET.tostring(trial, encoding="unicode")):
            return False
        root = trial
        return True

    changed = True
    while changed and attempts > 0:
        changed, index = False, 1
        while index < len(nodes(root)):
            fixed = nodes(root)[index][1].tag in kept
            if not fixed and (attempt(lambda t: drop(t, index, False))
                              or attempt(lambda t: drop(t, index, True))):
                changed = True
            else:
                index += 1
        for index in range(1, len(nodes(root))):
            node = nodes(root)[index][1]
            if node.tag in kept and not node.tag.endswith("body"):
                continue
            for name in list(node.attrib):
                changed |= attempt(lambda t: nodes(t)[index][1].attrib.pop(name))
            for field in ("text", "tail"):
                def length():
                    return len(getattr(nodes(root)[index][1], field) or "")
                step = length()
                while step:
                    at = 0
                    while at < length():
                        def cut(tree):
                            own = nodes(tree)[index][1]
                            text = getattr(own, field)
                            setattr(own, field, text[:at] + text[at + step:])
                        if attempt(cut):
                            changed = True
                        else:
                            at += step
                    step //= 2
    return ET.tostring(root, encoding="unicode")


def digest(value):
    return hashlib.sha256(value).hexdigest()


def record_inputs(hasher, chapter, page, reference):
    """Ignore ZIP timestamps and DLL rebuild timestamps. Pin the actual reference output."""
    text, parts = reference
    request = json.dumps([chapter, page], sort_keys=True, ensure_ascii=False).encode()
    hasher.update(hashlib.sha256(request).digest())
    hasher.update(hashlib.sha256(text).digest())
    if isinstance(parts, tuple):
        hasher.update(struct.pack("<ii", -1, parts[0]))
        return
    hasher.update(struct.pack("<i", len(parts)))
    for part in parts:
        for name, (fmt, _) in ARRAYS.items():
            hasher.update(struct.pack("<Q", len(part[name])))
            record = struct.Struct("<" + fmt)
            for row in part[name]:
                hasher.update(record.pack(*row))


def outcome(left, right, found):
    ref_error = isinstance(left[1], tuple)
    cand_error = isinstance(right[1], tuple)
    if ref_error and cand_error:
        return "different_errors" if found else "agreed_errors"
    if ref_error:
        return "candidate_only"
    if cand_error:
        return "reference_only"
    return "different_layouts" if found else "matched_layouts"


def changes(previous, current):
    """Compare by seed only if inputs, font faces and observed reference results match."""
    if previous.get("schema") != current["schema"] or previous.get("scope") != current["scope"]:
        raise ValueError("Incompatible layout baseline. Check seeds, fonts, settings and reference.")
    first, count = current["scope"]["first"], current["scope"]["count"]
    states = []
    for report in (previous, current):
        mismatches = report.get("differences")
        if not isinstance(mismatches, dict) or not all(
                isinstance(key, str) and key.isdecimal() and str(int(key)) == key
                and first <= int(key) < first + count for key in mismatches):
            raise ValueError("Invalid layout baseline seeds")
        totals = report.get("outcomes", {})
        if not isinstance(totals, dict) or any(type(n) is not int or n < 0 for n in totals.values()):
            raise ValueError("Invalid layout baseline counts")
        if not all(isinstance(row, dict) and row.get("outcome") in
                   ("candidate_only", "reference_only", "different_errors", "different_layouts")
                   for row in mismatches.values()):
            raise ValueError("Invalid layout baseline outcomes")
        state = {int(key): row["outcome"] for key, row in mismatches.items()}
        expected = Counter(totals)
        expected.pop("matched_layouts", None)
        expected.pop("agreed_errors", None)
        if sum(totals.values()) != count or Counter(state.values()) != expected:
            raise ValueError("Incomplete layout baseline")
        states.append(state)
    before, after = states
    # When the reference rejects a book it cannot tell us whether the
    # candidate has silently blanked or changed pages. Compare the exact
    # candidate records too, if the older report included their digest.
    lost = set()
    for seed, state in before.items():
        if state == "candidate_only":
            key = str(seed)
            expected = previous["differences"][key].get("layout_sha256")
            actual = current["differences"].get(key, {}).get("layout_sha256")
            if after.get(seed) != state or (expected is not None and actual != expected):
                lost.add(seed)
        elif state == "different_layouts" and after.get(seed) == "reference_only":
            lost.add(seed)
    old, new = set(before), set(after)
    return dict(fixed=sorted(old - new - lost), regressions=sorted((new - old) | lost),
                remaining=sorted((old & new) - lost))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--font", action="append", required=True, metavar="FILE[@FACE]",
                        help="Font in fallback order, repeatable")
    parser.add_argument("--features", default=",".join(FEATURES),
                        help="Comma separated: " + ", ".join(FEATURES))
    parser.add_argument("--first", type=int, default=0, help="First seed")
    parser.add_argument("--count", type=int, default=400)
    parser.add_argument("--paged", action="store_true", help="Use a pager for single pages")
    parser.add_argument("--tolerance", type=float, default=.02, help="Pixels")
    parser.add_argument("--show", type=int, default=20, help="Reported documents")
    parser.add_argument("--shrink", action="store_true", help="Reduce the reported documents")
    parser.add_argument("--output", type=Path, help="Write a new JSON report")
    parser.add_argument("--baseline", type=Path, help="Compare seeds against a previous report")
    args = parser.parse_args()
    tool_run(args.output)
    if args.output and args.output.exists():
        parser.error("Output already exists")
    if args.first < 0 or args.count <= 0 or not math.isfinite(args.tolerance) or args.tolerance < 0:
        parser.error("Invalid seed range or tolerance")
    features = set(args.features.split(","))
    if not features <= set(FEATURES):
        parser.error("Unknown feature")
    fonts = []
    for item in args.font:
        name, _, face = item.partition("@")
        fonts.append((Path(name).read_bytes(), int(face or 0)))
    try:
        previous = json.loads(args.baseline.read_bytes()) if args.baseline else None
    except (OSError, ValueError) as err:
        parser.error(f"Cannot read layout baseline ({err})")
    if args.baseline and not isinstance(previous, dict):
        parser.error("Invalid layout baseline")
    engines = [Engine(path.resolve(), fonts) for path in (args.reference, args.candidate)]
    sys.stdout.reconfigure(encoding="utf-8")
    fingerprint = hashlib.sha256()
    kinds, outcomes, differences = Counter(), Counter(), {}

    def compare(chapter, page, seed=None):
        data = book(chapter)
        left, right = (engine.layout(data, page, args.paged) for engine in engines)
        found = difference(left, right, args.tolerance)
        if seed is not None:
            if args.output or args.baseline:
                record_inputs(fingerprint, chapter, page, left)
            state = outcome(left, right, found)
            outcomes[state] += 1
            if found:
                differences[str(seed)] = dict(outcome=state, field=found[0], detail=found[1])
                if state == "candidate_only":
                    layout_hash = hashlib.sha256()
                    record_inputs(layout_hash, chapter, page, right)
                    differences[str(seed)]["layout_sha256"] = layout_hash.hexdigest()
        return found

    try:
        for seed in range(args.first, args.first + args.count):
            chapter, page = Generator(seed, features).document()
            found = compare(chapter, page, seed)
            if not found:
                continue
            kinds[found[0]] += 1
            if len(differences) > args.show:
                continue
            print(f"{seed}: {found[0]}, {found[1]}")
            if args.shrink:
                # Keep both errors so one rejection cannot turn into another.
                size = 2 if found[0] == "status" else 1
                small = shrink(chapter, lambda t: (compare(t, page) or ())[:size] == found[:size])
                print(f"  {page}\n  {small}")
    finally:
        for engine in engines:
            engine.sdk.exr_font_free(engine.font)
    print(f"{args.count} documents, {len(differences)} differences", dict(kinds.most_common()))
    print(dict(outcomes))
    failed = bool(differences)
    if args.output or args.baseline:
        scope = dict(first=args.first, count=args.count, tolerance=args.tolerance,
                     features=sorted(features), paged=args.paged, samples=fingerprint.hexdigest(),
                     fonts=[dict(sha256=digest(data), face=face) for data, face in fonts])
        report = dict(schema="EXReader.layout.v1", scope=scope, outcomes=outcomes,
                      reference=digest(args.reference.read_bytes()),
                      candidate=digest(args.candidate.read_bytes()), differences=differences)
        if args.baseline:
            try:
                report["changes"] = changes(previous, report)
            except (ValueError, TypeError, AttributeError) as err:
                parser.error(str(err))
            failed |= bool(report["changes"]["regressions"])
            print({kind: len(seeds) for kind, seeds in report["changes"].items()})
        if args.output:
            with args.output.open("x", encoding="utf-8") as out:
                json.dump(report, out, indent=2)
                out.write("\n")
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
