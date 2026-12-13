#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Losslessly pack the generated Adobe glyph names for single-threaded WASM."""
from pathlib import Path
import re
import sys
import zlib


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
    rows = ["  "+",".join(map(str, values[i:i+20]))+"," for i in range(0, count, 20)]
    return (text[:start] + "static const uint16_t pdf_agl_dense[] = {\n" +
            "\n".join(rows) + "\n};" + text[end:])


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
    data = zlib.compress(names, 9)
    if zlib.decompress(data)!=names:
        raise ValueError("Inconsistent zlib round trip")
    rows = ["  "+",".join(map(str,data[i:i+24]))+"," for i in range(0,len(data),24)]
    return (text[:start] + f"static char pdf_glyph_names[{len(names)}];\n"
            f"static uint16_t pdf_glyph_offsets[{len(indices)}];\n"
            "static const unsigned char pdf_packed_names[] = {\n" + "\n".join(rows) + "\n};" + text[end:])


if __name__ == "__main__":
    source, target = map(Path,sys.argv[1:])
    target.parent.mkdir(exist_ok=True, parents=True)
    target.write_bytes(pack(source.read_text(encoding="utf-8")).encode())
