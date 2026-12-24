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

echo "$KIND simulator validation passed: $(ls "$DEST/screenshots" | wc -l | tr -d ' ') screenshots in $DEST/screenshots"
