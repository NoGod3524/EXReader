#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Losslessly pack Adobe glyph names and values for single-threaded WASM."""
from pathlib import Path
import re
import struct
import sys
import zlib


def compressed(name, raw):
    data = zlib.compress(raw, 9)
    if zlib.decompress(data) != raw:
        raise ValueError("Inconsistent zlib round trip")
    rows = ["  "+",".join(map(str, data[i:i+24]))+"," for i in range(0, len(data), 24)]
    return f"static const unsigned char {name}[] = {{\n" + "\n".join(rows) + "\n};"


def dense_agl(text, count):
    # Almost every glyph has an AGL mapping. Use its position as the key.
    start = text.index("static const pdf_name_mapping pdf_agl[] = {")
    end = text.index("};", start)+2
    lines = text[start:end].splitlines()
    values = [0xffff]*count
    last = -1
    for line in lines[1:-1]:
        match = re.fullmatch(r"\s*\{(\d+),(0x[0-9a-f]+|\d+)\},", line)
        if not match:
            raise ValueError("Unknown generated AGL table syntax")
        key, value = int(match[1]), int(match[2], 0)
        if not last < key < count or not 0 <= value < 0xffff:
            raise ValueError("Invalid glyph number or AGL sentinel collision")
        values[key] = value
        last = key
    if last < 0:
        raise ValueError("Empty AGL table")
    # WASM uses little-endian words. Subtract adjacent entries modulo
    # 65536 to retain exact sequence indices and the missing-name marker.
    deltas = [(v - prev) & 0xffff for v, prev in zip(values, [0]+values[:-1])]
    raw = struct.pack(f"<{count}H", *deltas)
    return (text[:start] + f"static uint16_t pdf_agl_dense[{count}];\n" +
            compressed("pdf_packed_agl", raw) + text[end:])


def pack(text):
    start = text.index("static const char pdf_glyph_names[] = {")
    offsets = text.index("static const uint16_t pdf_glyph_offsets[] = {", start)
    end = text.index("};", offsets)+2

    def integers(fragment):
        match = re.fullmatch(r"[^{]+\{([\d,\s]+)\};", fragment.strip())
        if not match:
            raise ValueError("Unknown generated glyph table syntax")
        return [int(n) for n in re.findall(r"\d+", match[1])]

    names = bytes(integers(text[start:offsets]))
    indices = integers(text[offsets:end])
    expected = [0] + [i+1 for i,b in enumerate(names[:-1]) if not b]
    if len(names)>65536 or names[-1] or indices!=expected:
        raise ValueError("Glyph offsets do not match the name boundaries")
    text = dense_agl(text, len(indices))
    return (text[:start] + f"static char pdf_glyph_names[{len(names)}];\n"
            f"static uint16_t pdf_glyph_offsets[{len(indices)}];\n"
            + compressed("pdf_packed_names", names) + text[end:])


if __name__ == "__main__":
    source, target = map(Path,sys.argv[1:])
    target.parent.mkdir(exist_ok=True, parents=True)
    target.write_bytes(pack(source.read_text(encoding="utf-8")).encode())
