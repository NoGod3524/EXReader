#!/bin/bash
# SPDX-License-Identifier: MIT
# Launch the built macOS app in its two-phase validation mode and verify that
# real documents were imported, read, searched, annotated and restored.
set -euo pipefail

if [ "$#" -lt 2 ]; then
  echo "usage: $0 <EXReader2.app> <dest-dir> [expected-source-sha]" >&2
  exit 2
fi

APP="$1"
DEST="$2"
EXPECTED_SHA="${3:-}"
REQUIRED_SHOTS="01-library.png 02-pdf-reader.png 03-pdf-page2.png 04-epub-reader.png 05-comic-spread.png 06-txt-reader.png 07-epub-restored.png 08-library.png"
REQUIRED_DECK_SHOTS="09-decks-library.png 10-ppt-slide2.png 11-pptx-slide3.png 12-pptx-restored.png 13-ppt-restored.png"
DECK1_CHECKS="core.formats core.detect host.formats deck.import deck.formats deck.sdk.stored deck.thumbnails deck.catalog.avoided deck.reject.raw_zip deck.reject.raw_ole deck.limit32 deck.zoom.setting deck.ppt.render deck.ppt.navigation deck.ppt.bookmark deck.export.ppt deck.pptx.render deck.pptx.navigation deck.pptx.bookmark deck.export.pptx deck.annotations_export deck.snapshot deck.persist deck.no_text_search deck.no_navigation deck.no_text_selection"
DECK2_CHECKS="decks2.restart.books decks2.restart.settings decks2.restart.annotations deck.pptx.resume deck.pptx.bookmark_jump deck.ppt.resume"

if [ ! -x "$APP/Contents/MacOS/EXReader2" ]; then
  echo "missing macOS app executable: $APP/Contents/MacOS/EXReader2" >&2
  exit 1
fi
plutil -lint "$APP/Contents/Info.plist" >/dev/null
codesign --verify --deep --strict "$APP"

mkdir -p "$DEST/logs" "$DEST/phase1" "$DEST/phase2" "$DEST/screenshots"
SANDBOX_ROOT="$HOME/Library/Containers/org.exreader.reader2/Data/Library/Application Support/EXReader2"
PLAIN_ROOT="$HOME/Library/Application Support/EXReader2"

run_phase() {
  local phase="$1"
  local reset="$2"
  local log="$DEST/logs/macos-$phase.log"
  local pid="" i=0 out_root=""
  if [ "$reset" = "1" ]; then
    EXR2_AUTOMATION_RESET=1 "$APP/Contents/MacOS/EXReader2" --exreader2-automation "$phase" > "$log" 2>&1 &
  else
    "$APP/Contents/MacOS/EXReader2" --exreader2-automation "$phase" > "$log" 2>&1 &
  fi
  pid=$!
  while [ "$i" -lt 480 ]; do
    if [ "$phase" = "phase1" ] && [ -f "$SANDBOX_ROOT/automation/phase1.json" ]; then
      out_root="$SANDBOX_ROOT"
      break
    fi
    if [ "$phase" = "phase1" ] && [ -f "$PLAIN_ROOT/automation/phase1.json" ]; then
      out_root="$PLAIN_ROOT"
      break
    fi
    if [ "$phase" = "phase2" ] && [ -f "$SANDBOX_ROOT/automation/report.json" ]; then
      out_root="$SANDBOX_ROOT"
      break
    fi
    if [ "$phase" = "phase2" ] && [ -f "$PLAIN_ROOT/automation/report.json" ]; then
      out_root="$PLAIN_ROOT"
      break
    fi
    if ! kill -0 "$pid" 2>/dev/null; then
      break
    fi
    sleep 0.5
    i=$((i + 1))
  done
  if [ -z "$out_root" ]; then
    echo "macOS $phase did not produce its validation JSON (timeout or early exit)" >&2
    if kill -0 "$pid" 2>/dev/null; then kill "$pid" 2>/dev/null || true; fi
    wait "$pid" 2>/dev/null || true
    tail -n 120 "$log" >&2 || true
    exit 1
  fi
  set +e
  wait "$pid"
  local rc=$?
  set -e
  if [ "$rc" -ne 0 ]; then
    echo "macOS $phase exited with status $rc" >&2
    tail -n 120 "$log" >&2 || true
    if [ -f "$out_root/automation/phase1.json" ]; then cat "$out_root/automation/phase1.json" >&2 || true; fi
    if [ -f "$out_root/automation/report.json" ]; then cat "$out_root/automation/report.json" >&2 || true; fi
    exit 1
  fi
  echo "$out_root"
}

echo "Running macOS phase 1..."
OUT_ROOT="$(run_phase phase1 1)"
if ! grep -Eq '"passed"[[:space:]]*:[[:space:]]*true' "$OUT_ROOT/automation/phase1.json"; then
  echo "macOS phase1.json reports failure" >&2
  cat "$OUT_ROOT/automation/phase1.json" >&2 || true
  exit 1
fi
if grep -Eq '"passed"[[:space:]]*:[[:space:]]*false' "$OUT_ROOT/automation/phase1.json"; then
  echo "macOS phase1.json contains a failed check" >&2
  cat "$OUT_ROOT/automation/phase1.json" >&2 || true
  exit 1
fi
if ! grep -Eq '"name"[[:space:]]*:[[:space:]]*"sync\.catalog\.mapping"' "$OUT_ROOT/automation/phase1.json"; then
  echo "macOS phase1.json is missing sync.catalog.mapping verification" >&2
  cat "$OUT_ROOT/automation/phase1.json" >&2 || true
  exit 1
fi
if ! grep -Eq '"name"[[:space:]]*:[[:space:]]*"sync\.sdk\.epub_resume"' "$OUT_ROOT/automation/phase1.json"; then
  echo "macOS phase1.json is missing sync.sdk.epub_resume verification" >&2
  cat "$OUT_ROOT/automation/phase1.json" >&2 || true
  exit 1
fi
if [ -n "$EXPECTED_SHA" ] && ! grep -Eq "\"sourceSha\"[[:space:]]*:[[:space:]]*\"$EXPECTED_SHA\"" "$OUT_ROOT/automation/phase1.json"; then
  echo "macOS phase1 sourceSha does not match $EXPECTED_SHA" >&2
  exit 1
fi
cp -R "$OUT_ROOT/automation/." "$DEST/phase1/"

bash "$(dirname "$0")/large_fixtures.sh" "$OUT_ROOT/large-inbox"
echo "Running macOS phase 2..."
OUT_ROOT="$(run_phase phase2 0)"
REPORT="$OUT_ROOT/automation/report.json"
if ! grep -Eq '"passed"[[:space:]]*:[[:space:]]*true' "$REPORT"; then
  echo "macOS report.json reports failure" >&2
  cat "$REPORT" >&2 || true
  exit 1
fi
if grep -Eq '"passed"[[:space:]]*:[[:space:]]*false' "$REPORT"; then
  echo "macOS report.json contains a failed check" >&2
  cat "$REPORT" >&2 || true
  exit 1
fi
if ! grep -Eq '"platform"[[:space:]]*:[[:space:]]*"macOS"' "$REPORT"; then
  echo "macOS report platform mismatch" >&2
  exit 1
fi
if [ -n "$EXPECTED_SHA" ] && ! grep -Eq "\"sourceSha\"[[:space:]]*:[[:space:]]*\"$EXPECTED_SHA\"" "$REPORT"; then
  echo "macOS report sourceSha does not match $EXPECTED_SHA" >&2
  exit 1
fi
for check in large.pdf large.cbz peakRSSBytes peakRSSDeltaBytes openMs firstMs lastMs reopenMs fallbackMs rebuildMs cache=hit,reopen,fallback,rebuild,removed; do
  grep -Fq "$check" "$REPORT" || { echo "Missing large file evidence $check" >&2; exit 1; }
done
grep -F 'cache=hit,reopen,fallback,rebuild,removed' "$REPORT" | tee "$DEST/large-performance.txt"
for format in pdf cbz; do
  grep -Fq "format=$format cache=hit,reopen,fallback,rebuild,removed" "$DEST/large-performance.txt" || exit 1
done
cp -R "$OUT_ROOT/automation/." "$DEST/phase2/"

for shot in $REQUIRED_SHOTS; do
  source_file="$OUT_ROOT/automation/screenshots/$shot"
  if [ ! -f "$source_file" ]; then
    echo "missing named screenshot: $shot" >&2
    exit 1
  fi
  size="$(wc -c < "$source_file" | tr -d ' ')"
  if [ "$size" -le 1000 ]; then
    echo "screenshot is unexpectedly small ($size bytes): $shot" >&2
    exit 1
  fi
  magic="$(od -An -tx1 -N8 "$source_file" | tr -d ' \n')"
  if [ "$magic" != "89504e470d0a1a0a" ]; then
    echo "screenshot is not a PNG: $shot" >&2
    exit 1
  fi
  cp "$source_file" "$DEST/screenshots/$shot"
done

run_deck_phase() {
  local phase="$1"
  local reset_arg="$2"
  local expected_file="$3"
  local log="$DEST/logs/macos-$phase.log"
  local pid="" i=0 out_root=""
  if [ "$reset_arg" = "1" ]; then
    "$APP/Contents/MacOS/EXReader2" --exreader2-automation "$phase" --exreader2-reset > "$log" 2>&1 &
  else
    "$APP/Contents/MacOS/EXReader2" --exreader2-automation "$phase" > "$log" 2>&1 &
  fi
  pid=$!
  while [ "$i" -lt 480 ]; do
    if [ -f "$SANDBOX_ROOT/automation/$expected_file" ]; then
      out_root="$SANDBOX_ROOT"
      break
    fi
    if [ -f "$PLAIN_ROOT/automation/$expected_file" ]; then
      out_root="$PLAIN_ROOT"
      break
    fi
    if ! kill -0 "$pid" 2>/dev/null; then
      break
    fi
    sleep 0.5
    i=$((i + 1))
  done
  if [ -z "$out_root" ]; then
    echo "macOS $phase did not produce $expected_file (timeout or early exit)" >&2
    if kill -0 "$pid" 2>/dev/null; then kill "$pid" 2>/dev/null || true; fi
    wait "$pid" 2>/dev/null || true
    tail -n 120 "$log" >&2 || true
    exit 1
  fi
  set +e
  wait "$pid"
  local rc=$?
  set -e
  if [ "$rc" -ne 0 ]; then
    echo "macOS $phase exited with status $rc" >&2
    tail -n 120 "$log" >&2 || true
    cat "$out_root/automation/$expected_file" >&2 || true
    exit 1
  fi
  echo "$out_root"
}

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
  if ! grep -Eq '"platform"[[:space:]]*:[[:space:]]*"macOS"' "$report_file"; then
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

echo "Running macOS decks phase 1 (PPT/PPTX)..."
DECK_ROOT="$(run_deck_phase decks1 1 decks1.json)"
check_deck_report "$DECK_ROOT/automation/decks1.json" "macOS decks1" "$DECK1_CHECKS"
mkdir -p "$DEST/decks1"
cp -R "$DECK_ROOT/automation/." "$DEST/decks1/"

echo "Running macOS decks phase 2 (resume)..."
DECK_ROOT="$(run_deck_phase decks2 0 decks2.json)"
check_deck_report "$DECK_ROOT/automation/decks2.json" "macOS decks2" "$DECK2_CHECKS"
mkdir -p "$DEST/decks2"
cp -R "$DECK_ROOT/automation/." "$DEST/decks2/"

for shot in $REQUIRED_DECK_SHOTS; do
  source_file="$DECK_ROOT/automation/screenshots/$shot"
  if [ ! -f "$source_file" ]; then
    echo "missing named deck screenshot: $shot" >&2
    exit 1
  fi
  size="$(wc -c < "$source_file" | tr -d ' ')"
  if [ "$size" -le 1000 ]; then
    echo "deck screenshot is unexpectedly small ($size bytes): $shot" >&2
    exit 1
  fi
  magic="$(od -An -tx1 -N8 "$source_file" | tr -d ' \n')"
  if [ "$magic" != "89504e470d0a1a0a" ]; then
    echo "deck screenshot is not a PNG: $shot" >&2
    exit 1
  fi
  cp "$source_file" "$DEST/screenshots/$shot"
done

ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
PPT_FIXTURE="$ROOT/tests/fixtures/ppt-real/wide-16x9/wide-16x9.ppt"
PPTX_FIXTURE="$ROOT/tests/fixtures/pptx-real/twenty/twenty.pptx"
EXPECTED_PPT="$(shasum -a 256 "$PPT_FIXTURE" | awk '{print $1}')"
EXPECTED_PPTX="$(shasum -a 256 "$PPTX_FIXTURE" | awk '{print $1}')"
EXPORTED_PPT_FILE="$DEST/decks1/exports/EXReader2-Slides-export.ppt"
EXPORTED_PPTX_FILE="$DEST/decks1/exports/EXReader2-Deck-export.pptx"
if [ ! -s "$EXPORTED_PPT_FILE" ] || [ ! -s "$EXPORTED_PPTX_FILE" ]; then
  echo "missing exported PPT/PPTX originals in deck evidence" >&2
  exit 1
fi
if [ ! -s "$DEST/decks1/exports/decks-annotations.md" ] || [ ! -s "$DEST/decks1/exports/decks-annotations.json" ]; then
  echo "missing deck annotation exports in evidence" >&2
  exit 1
fi
EXPORTED_PPT="$(shasum -a 256 "$EXPORTED_PPT_FILE" | awk '{print $1}')"
EXPORTED_PPTX="$(shasum -a 256 "$EXPORTED_PPTX_FILE" | awk '{print $1}')"
if [ "$EXPORTED_PPT" != "$EXPECTED_PPT" ]; then
  echo "exported PPT original hash mismatch: $EXPORTED_PPT != $EXPECTED_PPT" >&2
  exit 1
fi
if [ "$EXPORTED_PPTX" != "$EXPECTED_PPTX" ]; then
  echo "exported PPTX original hash mismatch: $EXPORTED_PPTX != $EXPECTED_PPTX" >&2
  exit 1
fi
if ! grep -Eq "\"EXReader2-Slides.ppt\"[[:space:]]*:[[:space:]]*\"$EXPECTED_PPT\"" "$DEST/decks1/decks1.json"; then
  echo "decks1 report fixture hash for EXReader2-Slides.ppt mismatch" >&2
  exit 1
fi
if ! grep -Eq "\"EXReader2-Deck.pptx\"[[:space:]]*:[[:space:]]*\"$EXPECTED_PPTX\"" "$DEST/decks1/decks1.json"; then
  echo "decks1 report fixture hash for EXReader2-Deck.pptx mismatch" >&2
  exit 1
fi
{
  echo "EXReader 2.0 Apple deck validation evidence"
  echo "platform: macOS"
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

echo "macOS validation passed: $(ls "$DEST/screenshots" | wc -l | tr -d ' ') screenshots in $DEST/screenshots (legacy 8 + deck 5)"
