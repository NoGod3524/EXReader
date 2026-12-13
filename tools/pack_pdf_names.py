#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Losslessly pack the generated Adobe glyph names for single-threaded WASM."""
from pathlib import Path
import re
import sys
import zlib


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
