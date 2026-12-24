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

echo "macOS validation passed: $(ls "$DEST/screenshots" | wc -l | tr -d ' ') screenshots in $DEST/screenshots"
