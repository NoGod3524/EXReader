#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Generate the numeric PDF text reference with fontTools from Calibri 6.27.

Pass the two licensed, complete TrueType fonts (regular, then bold), followed
by the destination header. No PDF, subset, outlines or font program are stored.
The reader uses only the checked-in header and never searches system fonts.
"""
from collections import defaultdict
from pathlib import Path
import argparse
from fontTools.misc.roundTools import otRound
from fontTools.ttLib import TTFont


def targets(font):
    cmap = font.getBestCmap()
    ascii_text = {cmap[cp]: chr(cp) for cp in range(32, 127)}
    if len(ascii_text) != 95:
        raise ValueError("Incomplete ASCII character map")
    text = ascii_text.copy()
    for lookup in font["GSUB"].table.LookupList.Lookup:
        for subtable in lookup.SubTable:
            subtable = getattr(subtable, "ExtSubTable", subtable)
            for first, ligatures in getattr(subtable, "ligatures", {}).items():
                for lig in ligatures:
                    parts = [first] + list(lig.Component)
                    if all(n in ascii_text and ascii_text[n].isalpha() for n in parts):
                        value = "".join(ascii_text[n] for n in parts)
                        if text.setdefault(lig.LigGlyph, value) != value:
                            raise ValueError("Conflicting ligature substitutions")
    return text


def shape(font, name):
    glyf = font["glyf"]
    glyph = glyf[name]
    points, ends, flags = glyph.getCoordinates(glyf)
    advance, bearing = font["hmtx"][name]
    shift = bearing - glyph.xMin if points else 0
    return (advance, tuple(ends), tuple((otRound(x+shift), otRound(y), flag & 1)
                                       for (x, y), flag in zip(points, flags)))


def signature(record):
    advance, ends, points = record
    h = len(ends)
    mask = (1 << 64)-1
    for x, y, on_curve in points:
        h = (h*65599 + (x & 0xffffffff)) & mask
        h = (h*65599 + (y & 0xffffffff)) & mask
        h = (h*5 + on_curve) & mask
    for end in ends:
        h = (h*65599 + end) & mask
    return (h*65599 + advance) & mask


def profile(path, postscript):
    with TTFont(path) as font:
        if (font["name"].getDebugName(6) != postscript or
                font["name"].getDebugName(5) != "Version 6.27" or
                font["head"].unitsPerEm != 2048 or len(font.getGlyphOrder()) >= 32768):
            raise ValueError("Expected the complete " + postscript + " version 6.27")
        text = targets(font)
        # Keep composite parts in the order constraint. They never emit text.
        pending = list(text)
        active = set(pending)
        while pending:
            glyph = font["glyf"][pending.pop()]
            if glyph.isComposite():
                for item in glyph.components:
                    if item.glyphName not in active:
                        active.add(item.glyphName)
                        pending.append(item.glyphName)
        shapes = {shape(font, name) for name in active}
        keys = {signature(s): s for s in shapes}
        if len(shapes) != len(keys):
            raise ValueError("Reference signature collision")
        rows = defaultdict(list)
        # A lookalike outside the chosen alphabet must still compete. A high
        # bit marks a candidate that blocks recovery instead of emitting text.
        for gid, name in enumerate(font.getGlyphOrder()):
            record = shape(font, name)
            key = signature(record)
            if key not in keys:
                continue
            if keys[key] != record:
                raise ValueError("Ambiguous reference signature")
            rows[key].append((gid, text.get(name)))
        return rows


def emit(out, decl, values, width):
    print("static const " + decl + "[] = {", file=out)
    for start in range(0, len(values), width):
        print("  " + ",".join(values[start:start+width]) + ",", file=out)
    print("};", file=out)


def generate(regular, bold, output):
    profiles = [profile(regular, "Calibri"), profile(bold, "Calibri-Bold")]
    runs = sorted({text for rows in profiles for group in rows.values()
                   for _, text in group if text and len(text)>1})
    if len(runs)>128 or any(len(s)>3 for s in runs):
        raise ValueError("Ligature table overflow")
    keys, buckets, ids = [], [], []
    for rows in profiles:
        for key, group in sorted(rows.items()):
            choices = {s for _, s in group if s}
            if len(choices)>1 or len(group)>255:
                raise ValueError("Conflicting glyphs in the reference alphabet")
            text = next(iter(choices), "")
            code = ord(text) if len(text)==1 else 128+runs.index(text) if text else 0
            keys.append(f"UINT64_C(0x{key:016x})")
            buckets.append(f"{{{len(ids)},{len(group)},{code}}}")
            ids.extend(str(gid if label else gid | 0x8000) for gid, label in group)
    if len(ids)>65535:
        raise ValueError("Candidate table overflow")
    with output.open("w", encoding="ascii", newline="\n") as out:
        print("/* SPDX-License-Identifier: MIT */", file=out)
        print("/* Numeric text lookup generated by tools/generate_pdf_latin.py.", file=out)
        print("   Calibri and Calibri-Bold 6.27, 2048 design units per em. */", file=out)
        print(f"enum {{ PDF_LATIN_BOLD={len(profiles[0])} }};", file=out)
        emit(out, "uint64_t latin_keys", keys, 3)
        emit(out, "pdf_latin_bucket latin_buckets", buckets, 8)
        emit(out, "uint16_t latin_ids", ids, 13)
        print("static const char latin_runs[][4] = {", file=out)
        print("  " + ",".join(f'"{s}"' for s in runs), file=out)
        print("};", file=out)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("regular", type=Path)
    parser.add_argument("bold", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    generate(args.regular, args.bold, args.output)
