#!/bin/bash
# SPDX-License-Identifier: MIT
# Boot an iPhone or iPad simulator, install the built app, run the real
# two-phase import/read/search/restore validation and collect screenshots.
set -euo pipefail

if [ "$#" -lt 3 ] || [ "$#" -gt 4 ]; then
    echo "usage: $0 <iphone|ipad> <EXReader2.app> <dest-dir> [expected-source-sha]" >&2
    exit 2
fi

KIND="$1"
APP="$2"
DEST="$3"
EXPECTED_SHA="${4:-}"
REQUIRED_SHOTS="01-library.png 02-pdf-reader.png 03-pdf-page2.png 04-epub-reader.png 05-comic-spread.png 06-txt-reader.png 07-epub-restored.png 08-library.png"
REQUIRED_DECK_SHOTS="09-decks-library.png 10-ppt-slide2.png 11-pptx-slide3.png 12-pptx-restored.png 13-ppt-restored.png"
DECK1_CHECKS="core.formats core.detect host.formats deck.import deck.formats deck.sdk.stored deck.thumbnails deck.catalog.avoided deck.reject.raw_zip deck.reject.raw_ole deck.limit32 deck.zoom.setting deck.ppt.render deck.ppt.navigation deck.ppt.bookmark deck.export.ppt deck.pptx.render deck.pptx.navigation deck.pptx.bookmark deck.export.pptx deck.annotations_export deck.snapshot deck.persist deck.no_text_search deck.no_navigation deck.no_text_selection"
DECK2_CHECKS="decks2.restart.books decks2.restart.settings decks2.restart.annotations deck.pptx.resume deck.pptx.bookmark_jump deck.ppt.resume"

case "$KIND" in
  iphone) PREFIX="iPhone"; EXPECTED_PLATFORM="iPhone" ;;
  ipad) PREFIX="iPad"; EXPECTED_PLATFORM="iPad" ;;
  *) echo "unsupported simulator kind: $KIND" >&2; exit 2 ;;
esac

if [ ! -d "$APP" ]; then
  echo "missing simulator app bundle: $APP" >&2
  exit 1
fi
plutil -lint "$APP/Info.plist" >/dev/null
codesign --verify --deep --strict "$APP"

LISTING="$(xcrun simctl list devices available)"
UDID=""
while IFS= read -r line; do
  candidate="$(printf '%s\n' "$line" | sed -nE 's/.*\(([0-9A-Fa-f-]{36})\).*/\1/p')"
  if [ -n "$candidate" ]; then
    UDID="$candidate"
    break
  fi
done <<EOF
$(printf '%s\n' "$LISTING" | grep -E "^[[:space:]]+${PREFIX}" | head -n 20 || true)
EOF
if [ -z "$UDID" ]; then
  echo "no available $PREFIX simulator found" >&2
  xcrun simctl list devices available >&2
  exit 1
fi
echo "Selected $KIND simulator $UDID"

cleanup() {
  xcrun simctl terminate "$UDID" org.exreader.reader2 >/dev/null 2>&1 || true
  xcrun simctl shutdown "$UDID" >/dev/null 2>&1 || true
}
trap cleanup EXIT

xcrun simctl shutdown "$UDID" >/dev/null 2>&1 || true
xcrun simctl erase "$UDID"
xcrun simctl boot "$UDID"
xcrun simctl bootstatus "$UDID" -b
xcrun simctl install "$UDID" "$APP"

CONTAINER="$(xcrun simctl get_app_container "$UDID" org.exreader.reader2 data)"
if [ -z "$CONTAINER" ] || [ ! -d "$CONTAINER" ]; then
  echo "unable to resolve simulator data container" >&2
  exit 1
fi
OUTDIR="$CONTAINER/Documents/exreader2-automation"
mkdir -p "$DEST/logs" "$DEST/phase1" "$DEST/phase2" "$DEST/screenshots"

wait_for_file() {
  local file="$1" limit="$2" i=0
  while [ "$i" -lt "$limit" ]; do
    if [ -f "$file" ]; then return 0; fi
    sleep 0.5
    i=$((i + 1))
  done
  return 1
}

dump_diagnostics() {
  echo "--- simulator log (recent EXReader2 lines) ---" >&2
  xcrun simctl spawn "$UDID" log show --last 4m --style compact \
    --predicate 'process == "EXReader2"' > "$DEST/logs/simulator-log.txt" 2>&1 || true
  tail -n 100 "$DEST/logs/simulator-log.txt" >&2 || true
}

echo "Running $KIND phase 1..."
xcrun simctl launch "$UDID" org.exreader.reader2 --exreader2-automation phase1 > "$DEST/logs/launch-phase1.txt"
if ! wait_for_file "$OUTDIR/phase1.json" 360; then
  echo "$KIND phase 1 did not produce phase1.json" >&2
  dump_diagnostics
  exit 1
fi
if ! grep -Eq '"passed"[[:space:]]*:[[:space:]]*true' "$OUTDIR/phase1.json"; then
  echo "$KIND phase1.json reports failure" >&2
  cat "$OUTDIR/phase1.json" >&2 || true
  dump_diagnostics
  exit 1
fi
if grep -Eq '"passed"[[:space:]]*:[[:space:]]*false' "$OUTDIR/phase1.json"; then
  echo "$KIND phase1.json contains a failed check" >&2
  cat "$OUTDIR/phase1.json" >&2 || true
  dump_diagnostics
  exit 1
fi
if ! grep -Eq '"name"[[:space:]]*:[[:space:]]*"sync\.catalog\.mapping"' "$OUTDIR/phase1.json"; then
  echo "$KIND phase1.json is missing sync.catalog.mapping verification" >&2
  cat "$OUTDIR/phase1.json" >&2 || true
  dump_diagnostics
  exit 1
fi
if ! grep -Eq '"name"[[:space:]]*:[[:space:]]*"sync\.sdk\.epub_resume"' "$OUTDIR/phase1.json"; then
  echo "$KIND phase1.json is missing sync.sdk.epub_resume verification" >&2
  cat "$OUTDIR/phase1.json" >&2 || true
  dump_diagnostics
  exit 1
fi
if [ -n "$EXPECTED_SHA" ] && ! grep -Eq "\"sourceSha\"[[:space:]]*:[[:space:]]*\"$EXPECTED_SHA\"" "$OUTDIR/phase1.json"; then
  echo "$KIND phase1 sourceSha does not match $EXPECTED_SHA" >&2
  exit 1
fi
xcrun simctl terminate "$UDID" org.exreader.reader2 >/dev/null 2>&1 || true
cp -R "$OUTDIR/." "$DEST/phase1/"

bash "$(dirname "$0")/large_fixtures.sh" "$CONTAINER/Library/Application Support/EXReader2/large-inbox"
echo "Running $KIND phase 2..."
xcrun simctl launch "$UDID" org.exreader.reader2 --exreader2-automation phase2 > "$DEST/logs/launch-phase2.txt"
if ! wait_for_file "$OUTDIR/report.json" 360; then
  echo "$KIND phase 2 did not produce report.json" >&2
  dump_diagnostics
  exit 1
fi
if ! grep -Eq '"passed"[[:space:]]*:[[:space:]]*true' "$OUTDIR/report.json"; then
  echo "$KIND report.json reports failure" >&2
  cat "$OUTDIR/report.json" >&2 || true
  dump_diagnostics
  exit 1
fi
if grep -Eq '"passed"[[:space:]]*:[[:space:]]*false' "$OUTDIR/report.json"; then
  echo "$KIND report.json contains a failed check" >&2
  cat "$OUTDIR/report.json" >&2 || true
  dump_diagnostics
  exit 1
fi
if ! grep -Eq "\"platform\"[[:space:]]*:[[:space:]]*\"$EXPECTED_PLATFORM\"" "$OUTDIR/report.json"; then
  echo "$KIND report platform does not match $EXPECTED_PLATFORM" >&2
  cat "$OUTDIR/report.json" >&2 || true
  exit 1
fi
if [ -n "$EXPECTED_SHA" ] && ! grep -Eq "\"sourceSha\"[[:space:]]*:[[:space:]]*\"$EXPECTED_SHA\"" "$OUTDIR/report.json"; then
  echo "$KIND report sourceSha does not match $EXPECTED_SHA" >&2
  exit 1
fi
xcrun simctl terminate "$UDID" org.exreader.reader2 >/dev/null 2>&1 || true
for check in large.pdf large.cbz peakRSSBytes peakRSSDeltaBytes openMs firstMs lastMs reopenMs fallbackMs rebuildMs cache=hit,reopen,fallback,rebuild,removed; do
  grep -Fq "$check" "$OUTDIR/report.json" || { echo "Missing large file evidence $check" >&2; exit 1; }
done
grep -F 'cache=hit,reopen,fallback,rebuild,removed' "$OUTDIR/report.json" | tee "$DEST/large-performance.txt"
for format in pdf cbz; do
  grep -Fq "format=$format cache=hit,reopen,fallback,rebuild,removed" "$DEST/large-performance.txt" || exit 1
done
cp -R "$OUTDIR/." "$DEST/phase2/"

for shot in $REQUIRED_SHOTS; do
  source_file="$OUTDIR/screenshots/$shot"
  if [ ! -f "$source_file" ]; then
    echo "missing named screenshot on $KIND: $shot" >&2
    exit 1
  fi
  size="$(wc -c < "$source_file" | tr -d ' ')"
  if [ "$size" -le 1000 ]; then
    echo "screenshot is unexpectedly small ($size bytes): $shot" >&2
    exit 1
  fi
  magic="$(od -An -tx1 -N8 "$source_file" | tr -d ' \n')"
  if [ "$magic" != "89504e470d0a1a0a" ]; then
    echo "screenshot is not a PNG on $KIND: $shot" >&2
    exit 1
  fi
  cp "$source_file" "$DEST/screenshots/$shot"
done

check_deck_report() {
  local report_file="$1"
  local label="$2"
  local checks="$3"
  local name=""
  if [ ! -f "$report_file" ]; then
    echo "missing $label report: $report_file" >&2
    exit 1
  fi
  if ! grep -Eq '"passed"[[:space:]]*:[[:space:]]*true' "$report_file"; then
    echo "$label reports failure" >&2
    cat "$report_file" >&2 || true
    exit 1
  fi
  if grep -Eq '"passed"[[:space:]]*:[[:space:]]*false' "$report_file"; then
    echo "$label contains a failed check" >&2
    cat "$report_file" >&2 || true
    exit 1
  fi
  if ! grep -Eq "\"platform\"[[:space:]]*:[[:space:]]*\"$EXPECTED_PLATFORM\"" "$report_file"; then
    echo "$label platform mismatch" >&2
    exit 1
  fi
  if [ -n "$EXPECTED_SHA" ] && ! grep -Eq "\"sourceSha\"[[:space:]]*:[[:space:]]*\"$EXPECTED_SHA\"" "$report_file"; then
    echo "$label sourceSha does not match $EXPECTED_SHA" >&2
    exit 1
  fi
  for name in $checks; do
    if ! grep -Eq "\"name\"[[:space:]]*:[[:space:]]*\"$name\"" "$report_file"; then
      echo "$label is missing required check: $name" >&2
      cat "$report_file" >&2 || true
      exit 1
    fi
  done
}

echo "Running $KIND decks phase 1 (PPT/PPTX)..."
xcrun simctl terminate "$UDID" org.exreader.reader2 >/dev/null 2>&1 || true
xcrun simctl launch "$UDID" org.exreader.reader2 --exreader2-automation decks1 --exreader2-reset > "$DEST/logs/launch-decks1.txt"
if ! wait_for_file "$OUTDIR/decks1.json" 480; then
  echo "$KIND decks phase 1 did not produce decks1.json" >&2
  dump_diagnostics
  exit 1
fi
check_deck_report "$OUTDIR/decks1.json" "$KIND decks1" "$DECK1_CHECKS"
xcrun simctl terminate "$UDID" org.exreader.reader2 >/dev/null 2>&1 || true

echo "Running $KIND decks phase 2 (resume)..."
xcrun simctl launch "$UDID" org.exreader.reader2 --exreader2-automation decks2 > "$DEST/logs/launch-decks2.txt"
if ! wait_for_file "$OUTDIR/decks2.json" 480; then
  echo "$KIND decks phase 2 did not produce decks2.json" >&2
  dump_diagnostics
  exit 1
fi
check_deck_report "$OUTDIR/decks2.json" "$KIND decks2" "$DECK2_CHECKS"
xcrun simctl terminate "$UDID" org.exreader.reader2 >/dev/null 2>&1 || true

for shot in $REQUIRED_DECK_SHOTS; do
  source_file="$OUTDIR/screenshots/$shot"
  if [ ! -f "$source_file" ]; then
    echo "missing named deck screenshot on $KIND: $shot" >&2
    exit 1
  fi
  size="$(wc -c < "$source_file" | tr -d ' ')"
  if [ "$size" -le 1000 ]; then
    echo "deck screenshot is unexpectedly small on $KIND ($size bytes): $shot" >&2
    exit 1
  fi
  magic="$(od -An -tx1 -N8 "$source_file" | tr -d ' \n')"
  if [ "$magic" != "89504e470d0a1a0a" ]; then
    echo "deck screenshot is not a PNG on $KIND: $shot" >&2
    exit 1
  fi
  cp "$source_file" "$DEST/screenshots/$shot"
done

mkdir -p "$DEST/decks1/exports" "$DEST/decks2"
cp "$OUTDIR/decks1.json" "$DEST/decks1/decks1.json"
cp "$OUTDIR/decks2.json" "$DEST/decks2/decks2.json"
cp "$OUTDIR/exports/EXReader2-Slides-export.ppt" "$DEST/decks1/exports/"
cp "$OUTDIR/exports/EXReader2-Deck-export.pptx" "$DEST/decks1/exports/"
cp "$OUTDIR/exports/decks-annotations.md" "$DEST/decks1/exports/"
cp "$OUTDIR/exports/decks-annotations.json" "$DEST/decks1/exports/"
test -s "$DEST/decks1/exports/decks-annotations.md"
test -s "$DEST/decks1/exports/decks-annotations.json"

ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
PPT_FIXTURE="$ROOT/tests/fixtures/ppt-real/wide-16x9/wide-16x9.ppt"
PPTX_FIXTURE="$ROOT/tests/fixtures/pptx-real/twenty/twenty.pptx"
EXPECTED_PPT="$(shasum -a 256 "$PPT_FIXTURE" | awk '{print $1}')"
EXPECTED_PPTX="$(shasum -a 256 "$PPTX_FIXTURE" | awk '{print $1}')"
EXPORTED_PPT_FILE="$DEST/decks1/exports/EXReader2-Slides-export.ppt"
EXPORTED_PPTX_FILE="$DEST/decks1/exports/EXReader2-Deck-export.pptx"
if [ ! -s "$EXPORTED_PPT_FILE" ] || [ ! -s "$EXPORTED_PPTX_FILE" ]; then
  echo "missing exported PPT/PPTX originals in deck evidence on $KIND" >&2
  exit 1
fi
EXPORTED_PPT="$(shasum -a 256 "$EXPORTED_PPT_FILE" | awk '{print $1}')"
EXPORTED_PPTX="$(shasum -a 256 "$EXPORTED_PPTX_FILE" | awk '{print $1}')"
if [ "$EXPORTED_PPT" != "$EXPECTED_PPT" ]; then
  echo "exported PPT original hash mismatch on $KIND: $EXPORTED_PPT != $EXPECTED_PPT" >&2
  exit 1
fi
if [ "$EXPORTED_PPTX" != "$EXPECTED_PPTX" ]; then
  echo "exported PPTX original hash mismatch on $KIND: $EXPORTED_PPTX != $EXPECTED_PPTX" >&2
  exit 1
fi
if ! grep -Eq "\"EXReader2-Slides.ppt\"[[:space:]]*:[[:space:]]*\"$EXPECTED_PPT\"" "$DEST/decks1/decks1.json"; then
  echo "decks1 report fixture hash for EXReader2-Slides.ppt mismatch on $KIND" >&2
  exit 1
fi
if ! grep -Eq "\"EXReader2-Deck.pptx\"[[:space:]]*:[[:space:]]*\"$EXPECTED_PPTX\"" "$DEST/decks1/decks1.json"; then
  echo "decks1 report fixture hash for EXReader2-Deck.pptx mismatch on $KIND" >&2
  exit 1
fi
{
  echo "EXReader 2.0 Apple deck validation evidence"
  echo "platform: $EXPECTED_PLATFORM"
  echo "kind: $KIND"
  echo "sourceSha: $EXPECTED_SHA"
  echo "pptFixtureSha256: $EXPECTED_PPT"
  echo "pptxFixtureSha256: $EXPECTED_PPTX"
  echo "exportedPptSha256: $EXPORTED_PPT"
  echo "exportedPptxSha256: $EXPORTED_PPTX"
  echo "decks1Report: decks1/decks1.json"
  echo "decks2Report: decks2/decks2.json"
  echo "deckScreenshots:"
  for shot in $REQUIRED_DECK_SHOTS; do
    echo "  $shot $(shasum -a 256 "$DEST/screenshots/$shot" | awk '{print $1}')"
  done
} > "$DEST/decks-evidence.txt"

echo "$KIND simulator validation passed: $(ls "$DEST/screenshots" | wc -l | tr -d ' ') screenshots in $DEST/screenshots (legacy 8 + deck 5)"
