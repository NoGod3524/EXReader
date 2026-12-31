#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Regenerate the GBK2K tables in pdf_cmap_cjk.c on stdout.

Pass Adobe-GB1-6/CMap from the cmap-resources revision named in that file.
Use only for maintenance. Builds consume the checked-in C tables offline.
"""
from pathlib import Path
import re
import sys


def read_map(directory, name):
    source = (directory / name).read_text(encoding="ascii")
    mapping = {}
    for block in re.findall(r"begincid(?:char|range)(.*?)endcid", source, re.S):
        for line in block.strip().splitlines():
            fields = line.split()
            first, last = (int(fields[i][1:-1], 16) for i in (0, -2))
            for code in range(first, last+1):
                mapping[code] = int(fields[-1])+code-first
    return mapping


def pointer(code):
    a, b, c, d = code.to_bytes(4, "big")
    assert 0x81 <= a <= 0xfe and 0x81 <= c <= 0xfe and 0x30 <= b <= 0x39 and 0x30 <= d <= 0x39
    return (((a-0x81)*10+b-0x30)*126+c-0x81)*10+d-0x30


def pairs(name, mapping):
    rows = []
    codes = sorted(mapping)
    i = 0
    while i < len(codes):
        j = i+1
        while (j < len(codes) and codes[j] == codes[i]+j-i and
               mapping[codes[j]] == mapping[codes[i]]+j-i):
            j += 1
        first, last = codes[i], codes[j-1]
        assert last <= 65535 and 0 < mapping[last] < 32768
        if first != last:
            rows.append(f"{{0x{first:04x},{mapping[first]+32768}}}")
        if first == last or j == len(codes) or codes[j] != last+1:
            rows.append(f"{{0x{last:04x},{mapping[last]}}}")
        i = j
    print(f"static const cjk_pair {name}[] = {{")
    for i in range(0, len(rows), 7):
        print("  "+",".join(rows[i:i+7])+",")
    print("};")


def generate(directory):
    horizontal = read_map(directory, "GBK2K-H")
    vertical = read_map(directory, "GBK2K-V")
    gbk = read_map(directory, "GBK-EUC-H")
    unicode_map = read_map(directory, "UniGB-UTF16-H")
    short = {k: v for k, v in horizontal.items() if k <= 65535}
    four = {pointer(k): v for k, v in horizontal.items() if k > 65535}
    assert gbk.keys() <= short.keys() and vertical.keys() <= short.keys()
    # Supplement 6 postdates Adobe-GB1-UCS2. Confirm the three new BMP
    # intervals and the shared plane 2 lookup used in gbk2k_cid.
    extra = {v: k for k, v in unicode_map.items() if k <= 65535 and v > 30283}
    expected = {cid+i: cp+i for cid, cp, n in
                [(30284, 0x9fa6, 14), (30298, 0x9fbc, 68), (30366, 0x4db6, 10)]
                for i in range(n)}
    assert extra == expected
    assert {v for k, v in four.items() if k <= 65535 and v > 30283} == extra.keys()
    plane2 = {189000 + ((k >> 16)-0xd800)*1024 + (k & 1023): v
              for k, v in unicode_map.items() if k > 65535 and v > 30283}
    assert all(189000+65536 <= k < 189000+2*65536 for k in plane2)
    assert {k: v for k, v in four.items() if k > 65535} == plane2
    pairs("gbk2k_delta", {k: v for k, v in short.items() if gbk.get(k) != v})
    pairs("gbk2k_four", {k: v for k, v in four.items() if k <= 65535})
    pairs("gbk2k_v", vertical)


if __name__ == "__main__":
    generate(Path(sys.argv[1]))
