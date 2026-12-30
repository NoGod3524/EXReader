# SPDX-License-Identifier: MIT
"""Compare whole and paged reflow of long EPUB, MOBI and KF8 documents."""

import argparse
from collections import Counter
from contextlib import ExitStack
import json
from pathlib import Path
import re
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from compare_layouts import EPUB, ROOT, Engine, book, difference, digest, outcome, tool_run

MOBI = 7
EXR_LIMIT = 6
PAGE = dict(width=480., height=700., margin=16., font_size=17.,
            line_height=1.45, paragraph_spacing=4.)


def mobi(body, record_size, *, palmdoc=False, cp1252=False):
    """Split the original bytes, even within an entity, tag or UTF-8 character."""
    text = body.encode("cp1252" if cp1252 else "utf-8")
    records = []
    for start in range(0, len(text), record_size):
        part = text[start:start + record_size]
        if palmdoc:
            # Literal groups are local to the record, as are both trailers.
            part = b"".join(bytes([len(part[i:i + 8])]) + part[i:i + 8]
                            for i in range(0, len(part), 8))
        records.append(part + b"\0XY\x83")
    header = bytearray(244)
    struct.pack_into(">HHIHH", header, 0, 2 if palmdoc else 1, 0, len(text), len(records), 4096)
    struct.pack_into(">4sIII4xI", header, 16, b"MOBI", 228, 0, 1252 if cp1252 else 65001, 6)
    struct.pack_into(">II", header, 104, 6, 0xffffffff)
    struct.pack_into(">H", header, 242, 3)
    records.insert(0, header)
    directory = bytearray(78)
    directory[60:68] = b"BOOKMOBI"
    struct.pack_into(">H", directory, 76, len(records))
    offset = len(directory) + 8 * len(records)
    for index, record in enumerate(records):
        directory.extend(struct.pack(">II", offset, index))
        offset += len(record)
    return bytes(directory) + b"".join(records)


def long_bodies():
    for size in (4095, 4096, 4097, 16385, 32769):
        line = "The river, the valley and a field. "
        yield f"latin-{size}", "<p>" + (line * (size // len(line) + 1))[:size] + "</p>"
    for name, unit, count in (
        ("cjk", "「前文」……汉字，かな！𠀀", 1200),
        ("word", "officeAV", 2048),
        ("glue", "A\u2060", 6400),
        ("marks", "e\u0301i\u0323\u0302 ", 2600),
        ("raw-indent", "　　甲乙丙丁戊己\n", 1500),
        ("raw-title", "　　甲乙丙丁戊己\n第一章\n普通\n", 151),
        ("rtl-indent", "　　בית ספר\n　　قراءة كتاب\n", 300),
        ("spans", "A<span>fi</span><b>ve</b> ", 1200),
        ("breaks", "甲乙丙丁<br/>After<br/>", 600),
    ):
        yield name, "<p>" + unit * count + "</p>"
    for depth in (64, 192, 248, 255, 257):
        tree = "<span>L" * depth + "<i>X</i>" + "R</span>" * depth
        yield f"inline-{depth}", "<p>Before" + tree + "After</p><p>End</p>"


def unbroken_text(body):
    """One plain Latin word, possibly linked with Unicode word joiners."""
    match = re.fullmatch(r"<p>([A-Za-z\u2060]+)</p>", body)
    if match and match[1].strip("\u2060"):
        return match[1]
    return None


def passes(left, right, expected, found):
    if expected is None:
        return found is None
    # A word must remain readable even if both engines now reject it.
    text, parts = right
    if (text != expected.encode() or isinstance(parts, tuple)
            or not any(part["glyphs"] for part in parts)):
        return False
    if found is None:
        return True
    # Only the shaping limit in src/inline.c permits a candidate-only result.
    # When both engines succeed, every layout difference remains a failure.
    native, error = left
    if native != text or not isinstance(error, tuple) or error[0] != EXR_LIMIT:
        return False
    reason = re.fullmatch(r"Shaping segment exceeds ([0-9]+) scalars without a break", error[1])
    return bool(reason and 0 < int(reason[1]) < len(expected))


def cases():
    for name, body in long_bodies():
        chapter = ('<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Read</title>'
                   '<style>p{margin:0}</style></head><body>' + body + '</body></html>')
        expected = unbroken_text(body)
        yield "epub/" + name, EPUB, book(chapter), expected
        yield "mobi/" + name, MOBI, mobi(body, 509, palmdoc=True), expected
    for size in (1, 7, 31, 4095):
        for compressed in (False, True):
            body = "<p>甲𠀀&amp;乙&#x1f4da; <b>text</b></p>" * 150
            key = "palmdoc" if compressed else "raw"
            yield f"mobi/{key}-{size}", MOBI, mobi(body, size, palmdoc=compressed), None
    yield "mobi/cp1252", MOBI, mobi("<p>‘Café’ — €.</p>" * 900, 17, cp1252=True), None
    yield "mobi/sections", MOBI, mobi("<p>Chapter</p><mbp:pagebreak/>" * 192, 13), None
    # Cross the 256 KiB section threshold without a large rendered paragraph.
    for delta in (-1, 0, 1):
        prefix = "<p>A</p><!---->"
        fill = "x" * (256 * 1024 + delta - len(prefix))
        body = "<p>A</p><!--" + fill + "--><p>B</p>"
        yield f"mobi/section-limit-{delta:+d}", MOBI, mobi(body, 4096), None
    for extension in ("mobi", "azw3"):
        for path in sorted((ROOT / "tests/fixtures").glob("*." + extension)):
            yield "fixture/" + path.name, MOBI, path.read_bytes(), None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--font", action="append", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    tool_run(args.output)
    if args.output.exists():
        parser.error("Output already exists")
    fonts = [(path.read_bytes(), 0) for path in args.font]
    paths = [args.reference.resolve(), args.candidate.resolve()]
    counts = Counter()
    differences = {}
    failures = []
    with ExitStack() as stack:
        engines = []
        for path in paths:
            engine = Engine(path, fonts)
            stack.callback(engine.sdk.exr_font_free, engine.font)
            engines.append(engine)
        for name, fmt, data, expected in cases():
            for mode in ("whole", "paged"):
                left, right = (engine.layout(data, PAGE, mode == "paged", format_id=fmt)
                               for engine in engines)
                found = difference(left, right, .02)
                state = outcome(left, right, found)
                counts[state] += 1
                key = f"{mode}/{name}"
                if not passes(left, right, expected, found):
                    failures.append(key)
                if found:
                    differences[key] = dict(outcome=state, field=found[0], detail=found[1])
                    print(key, state, found, flush=True)
                del left, right
    print(sum(counts.values()), "checks", dict(counts))
    report = dict(schema="EXReader.extreme-layout.v1", outcomes=counts,
                  differences=differences, failures=failures,
                  engines=[digest(path.read_bytes()) for path in paths],
                  fonts=[digest(data) for data, _ in fonts])
    with args.output.open("x", encoding="utf-8") as out:
        json.dump(report, out, indent=2)
        out.write("\n")
    return int(bool(failures))


if __name__ == "__main__":
    sys.exit(main())
