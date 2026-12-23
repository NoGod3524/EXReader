"""Generate a sparse concordance for embedded Office math subsets.

Offline diagnostic tool. Inputs are a directory of public PDFs and two locally
installed reference fonts. Output contains scalar assignments and numerical
fingerprints only. No glyph commands or font binaries are exported.
"""
import argparse
from collections import defaultdict
from io import BytesIO
from pathlib import Path
import re

from fontTools.ttLib import TTFont


def assignments(face):
    values = defaultdict(set)
    for cp, glyph in face.getBestCmap().items():
        if 32 <= cp <= 0x10ffff and not 0xd800 <= cp <= 0xf8ff and cp != 0xfffd:
            values[glyph].add(cp)
    # ssty links script-size variants to their original Unicode base.
    gsub = face["GSUB"].table
    for record in gsub.FeatureList.FeatureRecord:
        if record.FeatureTag != "ssty":
            continue
        for index in record.Feature.LookupListIndex:
            for table in gsub.LookupList.Lookup[index].SubTable:
                table = getattr(table, "ExtSubTable", table)
                for glyph, others in getattr(table, "alternates", {}).items():
                    for other in others:
                        values[other].update(values[glyph])
    # Larger complete delimiters, never assembly fragments.
    math = face["MATH"].table.MathVariants
    for axis in ("Vert", "Horiz"):
        coverage = getattr(math, axis + "GlyphCoverage")
        constructions = getattr(math, axis + "GlyphConstruction")
        for glyph, build in zip(coverage.glyphs, constructions):
            for item in build.MathGlyphVariantRecord:
                values[item.VariantGlyph].update(values[glyph])
    return {face.getGlyphID(g): next(iter(v)) for g, v in values.items() if len(v) == 1}


def outline(face, index):
    name = face.getGlyphName(index)
    glyph = face["glyf"][name]
    if glyph.numberOfContours <= 0:
        return None
    points, ends, flags = glyph.getCoordinates(face["glyf"])
    return list(points), list(ends), [flag & 1 for flag in flags]


def fingerprint(shape):
    points, ends, flags = shape
    value = len(ends)
    x0, y0 = points[0]
    for (x, y), flag in zip(points, flags):
        x -= x0
        y -= y0
        value = (value * 65599 + (x & 0xffffffff)) & 0xffffffffffffffff
        value = (value * 65599 + (y & 0xffffffff)) & 0xffffffffffffffff
        value = (value * 5 + flag) & 0xffffffffffffffff
    for end in ends:
        value = (value * 65599 + end) & 0xffffffffffffffff
    return value


def distinct(face, codes):
    # Retain neither label when two source characters have the same
    # unscaled design and advance. Slot order alone cannot resolve this.
    groups = defaultdict(set)
    keys = {}
    for gid, cp in codes.items():
        shape = outline(face, gid)
        if not shape:
            continue
        key = (fingerprint(shape), face["hmtx"][face.getGlyphName(gid)][0])
        keys[gid] = key
        groups[key].add(cp)
    return {gid: codes[gid] for gid, key in keys.items() if len(groups[key]) == 1}


def verified(folder, references):
    import pymupdf  # Offline inspection only, never part of the runtime.
    found = defaultdict(dict)
    seen = set()
    for path in sorted(folder.glob("*.pdf")):
        with pymupdf.open(path) as doc:
            if doc.needs_pass or not doc.is_pdf:
                continue
            fonts = {i[0]: i for p in doc for i in p.get_fonts()
                     if i[1:3] == ("ttf", "Type0") and i[5] == "Identity-H"}
            for xref, info in fonts.items():
                base = re.sub(r"^[A-Z]{6}\+", "", info[3])
                if base not in ("Cambria", "CambriaMath", "Cambria Math", "SymbolMT") and not base.startswith("CIDFont+"):
                    continue
                raw = doc.extract_font(xref)[3]
                if not raw:
                    continue
                face = TTFont(BytesIO(raw))
                if "glyf" not in face or face["head"].unitsPerEm != 2048:
                    continue
                if base.startswith("CIDFont+"):
                    base = face["name"].getDebugName(6) if "name" in face else None
                group = "cambria" if base in ("Cambria", "CambriaMath", "Cambria Math") else "symbol" if base == "SymbolMT" else None
                if not group:
                    continue
                ref, codes = references[group]
                offsets = face["loca"].locations
                for gid in range(1, len(offsets) - 1):
                    if offsets[gid] == offsets[gid+1] or gid not in codes or (group, gid) in seen:
                        continue
                    shape = outline(face, gid)
                    if shape and shape == outline(ref, gid):
                        seen.add((group, gid))
                        advance = ref["hmtx"][ref.getGlyphName(gid)][0]
                        found[group][gid] = (codes[gid], advance, fingerprint(shape))
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("corpus", type=Path)
    parser.add_argument("fonts", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    cambria = TTFont(args.fonts / "cambria.ttc", fontNumber=1)
    symbol = TTFont(args.fonts / "symbol.ttf")
    byte_codes = defaultdict(set)
    for cp, glyph in symbol["cmap"].getcmap(3, 0).cmap.items():
        if 0xf020 <= cp <= 0xf0ff:
            byte_codes[symbol.getGlyphID(glyph)].add(cp - 0xf000)
    codes = {gid: next(iter(v)) for gid, v in byte_codes.items() if len(v) == 1}
    found = verified(args.corpus, {"cambria": (cambria, distinct(cambria, assignments(cambria))),
                                   "symbol": (symbol, distinct(symbol, codes))})
    lines = ["/* Generated by tools/production_corpus/math_concordance.py.",
             "   Only matching simple outlines, unique scalars or Symbol bytes. */"]
    for group in ("cambria", "symbol"):
        if not found[group]:
            raise ValueError("No evidence for " + group)
        lines.append("static const math_shape math_" + group + "[]={")
        for gid, (cp, advance, key) in sorted(found[group].items()):
            lines.append("  {%d,%d,0x%x,UINT64_C(0x%016x)}," % (gid, advance, cp, key))
        lines.append("};")
    args.output.write_bytes(("\n".join(lines) + "\n").encode("ascii"))


if __name__ == "__main__":
    main()
