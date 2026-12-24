#!/bin/bash
# SPDX-License-Identifier: MIT
# Prepare deterministic repository fixtures and the pinned open-licensed CJK font
# for the Apple 2.0 build. Bash 3 compatible (macOS /bin/bash).
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: $0 <fixtures-output-dir> <font-output-dir>" >&2
  exit 2
fi
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
FIXTURES="$1"
FONT="$2"
mkdir -p "$FIXTURES" "$FONT"

cp "$ROOT/tests/fixtures/pdf-reader-text.pdf" "$FIXTURES/EXReader2-Guide.pdf"
cp "$ROOT/tests/fixtures/pdf-hybrid-real/word-5.pdf" "$FIXTURES/EXReader2-Pages.pdf"
cp "$ROOT/tests/fixtures/pdf-pages.pdf" "$FIXTURES/EXReader2-PagesParser.pdf"
cp "$ROOT/tests/fixtures/pdf-hybrid-real/image-only.pdf" "$FIXTURES/EXReader2-ImageOnly.pdf"
cp "$ROOT/tests/fixtures/structure.epub" "$FIXTURES/EXReader2-Story.epub"
cp "$ROOT/tests/fixtures/comic.cbz" "$FIXTURES/EXReader2-Comic.cbz"
cp "$ROOT/tests/fixtures/sample.txt" "$FIXTURES/EXReader2-Text.txt"
cp "$ROOT/tests/fixtures/ppt-real/wide-16x9/wide-16x9.ppt" "$FIXTURES/EXReader2-Slides.ppt"
cp "$ROOT/tests/fixtures/pptx-real/twenty/twenty.pptx" "$FIXTURES/EXReader2-Deck.pptx"
(
  cd "$FIXTURES"
  shasum -a 256 EXReader2-Guide.pdf EXReader2-Pages.pdf EXReader2-PagesParser.pdf \
    EXReader2-ImageOnly.pdf EXReader2-Story.epub EXReader2-Comic.cbz EXReader2-Text.txt \
    EXReader2-Slides.ppt EXReader2-Deck.pptx > SHA256SUMS.txt
)

NOTO_REV="f8d157532fbfaeda587e826d4cd5b21a49186f7c"
BASE="https://raw.githubusercontent.com/notofonts/noto-cjk/$NOTO_REV/Sans"
if [ ! -f "$FONT/Reader.otf" ]; then
  curl -fsSL --retry 3 "$BASE/OTF/SimplifiedChinese/NotoSansCJKsc-Regular.otf" -o "$FONT/Reader.otf"
fi
if [ ! -f "$FONT/OFL.txt" ]; then
  curl -fsSL --retry 3 "$BASE/LICENSE" -o "$FONT/OFL.txt"
fi
echo "2c76254f6fc379fddfce0a7e84fb5385bb135d3e399294f6eeb6680d0365b74b  $FONT/Reader.otf" | shasum -a 256 -c -
echo "6a73f9541c2de74158c0e7cf6b0a58ef774f5a780bf191f2d7ec9cc53efe2bf2  $FONT/OFL.txt" | shasum -a 256 -c -
echo "Prepared fixtures in $FIXTURES and Noto Sans CJK SC in $FONT"
