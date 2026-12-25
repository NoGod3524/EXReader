#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# EXReader 2.0 Android contract + production UI walkthrough.
# Kept in a versioned file because reactivecircus/android-emulator-runner@v2
# executes each line of its inline `script` separately through `sh -c`.
set -Eeuo pipefail
stage=setup
trap 'rc=$?; echo "ERROR: Android validation stage=$stage line=$LINENO status=$rc" >&2; exit "$rc"' ERR

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
cd "${ROOT}"

WS="${ROOT}/build/exreader-2"
EVIDENCE="${WS}/evidence"
ARTIFACTS="${WS}/artifacts"
FIXTURES="${WS}/fixtures"

APP_PACKAGE="org.exreader.host"
APP_TEST_PACKAGE="org.exreader.host.test"
UI_PACKAGE="org.exreader.host.client2test"
UI_TEST_PACKAGE="org.exreader.host.client2test.test"
REMOTE_DOWNLOAD="/sdcard/Download"
REMOTE_CONTRACT="/sdcard/Android/data/${APP_PACKAGE}/files/client2-contract-report.json"
REMOTE_UI_EVIDENCE="/sdcard/Android/data/${UI_PACKAGE}/files/client2-evidence"
EXPORT_DIR="/data/user/0/${APP_PACKAGE}/files/client2/exports"
ORIGINAL_DIR="/data/user/0/${APP_PACKAGE}/files/client2/original-export"

APP_APK="${ARTIFACTS}/exreader2-x86_64-debug.apk"
APP_TEST_APK="${ARTIFACTS}/exreader2-x86_64-debug-androidTest.apk"
UI_APK="${ARTIFACTS}/exreader2-client2test-debug.apk"
UI_TEST_APK="${ARTIFACTS}/exreader2-client2test-debug-androidTest.apk"
CONTRACT_REPORT="${EVIDENCE}/client2-contract-report.json"
UI_REPORT="${EVIDENCE}/ui-validation.json"

fail() {
  echo "ERROR: $*" >&2
  exit 1
}

require_command() {
  command -v "$1" >/dev/null 2>&1 || fail "required command not found: $1"
}

require_file() {
  [ -s "$1" ] || fail "missing or empty file: $1"
}

wait_boot() {
  adb wait-for-device
  for _ in $(seq 1 240); do
    local value
    value="$(adb shell getprop sys.boot_completed 2>/dev/null | tr -d '\r' || true)"
    if [ "${value}" = "1" ]; then
      return 0
    fi
    sleep 3
  done
  return 1
}

try_storage() {
  # FUSE can expose a directory while MediaProvider still denies creation.
  # Only remove a file atomically created by this probe.
  adb shell '
    mkdir -p /sdcard/Download || exit 1
    probe=$(mktemp /sdcard/Download/EXReader-check-XXXXXXXX) || exit 1
    ok=1
    if printf ready > "$probe" && [ "$(cat "$probe")" = ready ]; then ok=0; fi
    rm -f -- "$probe" || exit 1
    exit "$ok"
  ' >> "${EVIDENCE}/storage-probe.txt" 2>&1
}

ensure_storage() {
  local storage_ready=0
  for _ in $(seq 1 24); do
    if try_storage; then
      storage_ready=1
      break
    fi
    sleep 5
  done
  if [ "${storage_ready}" -ne 1 ]; then
    {
      adb shell sm list-volumes all || true
      adb shell ls -ld /sdcard /storage/emulated/0 /data/media/0 || true
      adb shell mount | grep -E 'fuse|emulated|sdcard' || true
      adb logcat -d -b all | grep -iE 'MediaProvider|FUSE|vold|sdcard' | tail -n 120 || true
    } > "${EVIDENCE}/storage-before.txt" 2>&1 || true
    echo "Shared storage not writable yet. Retrying after emulator reboot." >&2
    tail -n 2 "${EVIDENCE}/storage-probe.txt" >&2
  fi
  if [ "${storage_ready}" -ne 1 ]; then
    adb reboot || true
    wait_boot || true
    sleep 20
    adb shell input keyevent 82 >/dev/null 2>&1 || true
    for _ in $(seq 1 36); do
      if try_storage; then
        storage_ready=1
        break
      fi
      sleep 5
    done
  fi
  if [ "${storage_ready}" -ne 1 ]; then
    {
      adb shell sm list-volumes all || true
      adb shell ls -ld /sdcard /storage/emulated/0 /data/media/0 || true
      adb shell mount | grep -E 'fuse|emulated|sdcard' || true
    } > "${EVIDENCE}/storage-after.txt" 2>&1 || true
    tail -n 3 "${EVIDENCE}/storage-probe.txt" >&2
    fail "shared storage ${REMOTE_DOWNLOAD} failed write/read/remove probe"
  fi
}

install_apk() {
  local apk="$1"
  local label="$2"
  local output
  require_file "${apk}"
  if ! output="$(adb install -r -t "${apk}" 2>&1)"; then
    printf '%s\n' "${output}" >&2
    fail "adb install failed: ${label}"
  fi
  printf '%s\n' "${output}"
  local cleaned
  cleaned="$(printf '%s\n' "${output}" | tr -d '\r')"
  if ! grep -qx 'Success' <<< "${cleaned}"; then
    fail "adb install did not report Success: ${label}"
  fi
}

assert_package() {
  local package="$1"
  local path
  path="$(adb shell pm path "${package}" 2>/dev/null | tr -d '\r' || true)"
  case "${path}" in
    package:*) ;;
    *) fail "package is not installed: ${package}" ;;
  esac
}

assert_instrumentation() {
  local component="$1"
  local listed
  listed="$(adb shell pm list instrumentation | tr -d '\r')"
  if ! grep -Fq "instrumentation:${component}" <<< "${listed}"; then
    fail "instrumentation is not registered: ${component}"
  fi
}

require_command adb
require_command jq
require_command unzip
require_command sha256sum
require_command timeout

mkdir -p "${EVIDENCE}/ui-shots"

for apk in "${APP_APK}" "${APP_TEST_APK}" "${UI_APK}" "${UI_TEST_APK}"; do
  require_file "${apk}"
done

# Verify the production APK really bundles the assets read at runtime.
unzip -Z -1 "${APP_APK}" > "${EVIDENCE}/x86_64-debug-apk-entries.txt" 2>&1 || true
for asset in assets/reader-catalog-v1.json assets/Reader.otf assets/OFL.txt; do
  if ! grep -Fxq "${asset}" "${EVIDENCE}/x86_64-debug-apk-entries.txt"; then
    fail "x86_64 debug APK is missing runtime asset: ${asset}"
  fi
done

stage=boot
echo "Waiting for the emulator and shared storage"
if ! wait_boot; then
  fail "emulator did not finish booting"
fi
ensure_storage

# Keep the picker fixtures in shared storage.
stage=picker-fixtures
echo "Copying and verifying SAF fixtures"
FIXTURE_NAMES=(
  EXReader-Guide.pdf
  EXReader-Story.epub
  EXReader-Comic.cbz
  EXReader-Text.txt
  EXReader-Slides.ppt
  EXReader-Deck.pptx
  EXReader-Atlas.pdf
  EXReader-Panels.cbz
)
for name in "${FIXTURE_NAMES[@]}"; do
  require_file "${FIXTURES}/${name}"
done
: > "${EVIDENCE}/adb-push-fixtures.txt"
for name in "${FIXTURE_NAMES[@]}"; do
  echo "Staging ${name}"
  for attempt in 1 2 3; do
    if adb push "${FIXTURES}/${name}" "${REMOTE_DOWNLOAD}/${name}" \
        >> "${EVIDENCE}/adb-push-fixtures.txt" 2>&1; then
      break
    fi
    tail -n 2 "${EVIDENCE}/adb-push-fixtures.txt" >&2
    if [ "${attempt}" = 3 ]; then fail "adb push failed: ${name}"; fi
    sleep 3
    ensure_storage
  done
  adb shell test -f "${REMOTE_DOWNLOAD}/${name}" >/dev/null 2>&1 \
    || fail "fixture missing on device: ${name}"
  host_sha="$(sha256sum "${FIXTURES}/${name}" | awk '{print $1}')"
  device_sha="$(adb shell sha256sum "${REMOTE_DOWNLOAD}/${name}" 2>/dev/null \
    | tr -d '\r' | awk '{print $1}' || true)"
  if [ "${host_sha}" != "${device_sha}" ]; then
    fail "device fixture checksum mismatch: ${name}"
  fi
done
adb shell ls -l "${REMOTE_DOWNLOAD}" > "${EVIDENCE}/device-downloads.txt" 2>&1 || true

# 1. Contract suite in the production package.
stage=install-contract
echo "Installing production and contract APKs"
install_apk "${APP_APK}" "production x86_64 debug APK"
install_apk "${APP_TEST_APK}" "client core contract test APK"
assert_package "${APP_PACKAGE}"
assert_package "${APP_TEST_PACKAGE}"
assert_instrumentation "${APP_TEST_PACKAGE}/${APP_PACKAGE}.ExReader2ContractTest"

adb shell pm clear "${APP_PACKAGE}" >/dev/null || true
# Downloads belong to the shell. Give instrumentation its own verified files
# without storage permissions. The UI walkthrough still selects Downloads via SAF.
stage=private-fixtures
echo "Preparing app-private contract fixtures"
adb shell run-as "${APP_PACKAGE}" mkdir -p files || fail "cannot prepare app files"
for name in EXReader-Slides.ppt EXReader-Deck.pptx EXReader-Panels.cbz; do
  adb shell -T "run-as ${APP_PACKAGE} sh -c 'cat > files/${name}'" < "${FIXTURES}/${name}" \
    || fail "cannot stage private fixture: ${name}"
  host_sha="$(sha256sum "${FIXTURES}/${name}" | awk '{print $1}')"
  private_sha="$(adb shell run-as "${APP_PACKAGE}" sha256sum "files/${name}" | awk '{print $1}')"
  [ "${host_sha}" = "${private_sha}" ] || fail "private fixture checksum mismatch: ${name}"
done
stage=contract
echo "Starting contract instrumentation"
contract_exit=0
timeout 900 adb shell am instrument -w -r \
  -e class "${APP_PACKAGE}.ExReader2ContractTest" \
  "${APP_TEST_PACKAGE}/${APP_PACKAGE}.ExReader2ContractTest" \
  > "${EVIDENCE}/client2-contract-instrument.txt" 2>&1 || contract_exit=$?
cat "${EVIDENCE}/client2-contract-instrument.txt"
adb pull "${REMOTE_CONTRACT}" "${CONTRACT_REPORT}" \
  > "${EVIDENCE}/adb-pull-contract.txt" 2>&1 || true
if [ ! -s "${CONTRACT_REPORT}" ]; then
  adb exec-out run-as "${APP_PACKAGE}" cat files/client2-contract-report.json \
    > "${CONTRACT_REPORT}" 2>/dev/null || true
fi

# 2. Production UI walkthrough driven from its own instrumentation package.
install_apk "${UI_APK}" "client2test UI driver APK"
install_apk "${UI_TEST_APK}" "client2test UI test APK"
assert_package "${UI_PACKAGE}"
assert_package "${UI_TEST_PACKAGE}"
assert_instrumentation "${UI_TEST_PACKAGE}/androidx.test.runner.AndroidJUnitRunner"

adb shell pm clear "${APP_PACKAGE}" >/dev/null || true
adb shell rm -rf "${REMOTE_UI_EVIDENCE}" >/dev/null 2>&1 || true

stage=walkthrough
echo "Starting UI instrumentation"
ui_exit=0
timeout 1800 adb shell am instrument -w -r \
  -e class "${UI_PACKAGE}.ExReader2WalkthroughTest" \
  -e exr_source_sha "${GITHUB_SHA:-}" \
  -e exr_run_id "${GITHUB_RUN_ID:-}" \
  -e exr_attempt "${GITHUB_RUN_ATTEMPT:-}" \
  "${UI_TEST_PACKAGE}/androidx.test.runner.AndroidJUnitRunner" \
  > "${EVIDENCE}/client2-ui-instrument.txt" 2>&1 || ui_exit=$?
cat "${EVIDENCE}/client2-ui-instrument.txt"

adb pull "${REMOTE_UI_EVIDENCE}/validation.json" "${UI_REPORT}" \
  > "${EVIDENCE}/adb-pull-ui.txt" 2>&1 || true
if adb shell test -d "${REMOTE_UI_EVIDENCE}/shots" >/dev/null 2>&1; then
  adb pull "${REMOTE_UI_EVIDENCE}/shots/." "${EVIDENCE}/ui-shots/" \
    >> "${EVIDENCE}/adb-pull-ui.txt" 2>&1 || true
fi
mkdir -p "${EVIDENCE}/ui-failure"
if adb shell test -d "${REMOTE_UI_EVIDENCE}" >/dev/null 2>&1; then
  {
    adb shell ls -1 "${REMOTE_UI_EVIDENCE}" 2>/dev/null | tr -d '\r' || true
  } > "${EVIDENCE}/ui-evidence-listing.txt"
  while IFS= read -r entry; do
    case "${entry}" in
      ''|validation.json|shots) continue ;;
      large-pdf-memory.txt|large-cbz-memory.txt|large-pdf-timing.json|large-cbz-timing.json)
        adb pull "${REMOTE_UI_EVIDENCE}/${entry}" "${EVIDENCE}/${entry}" \
          >> "${EVIDENCE}/adb-pull-ui.txt" 2>&1 || true
        continue ;;
      *[!A-Za-z0-9._-]*) continue ;;
    esac
    adb pull "${REMOTE_UI_EVIDENCE}/${entry}" "${EVIDENCE}/ui-failure/${entry}" \
      >> "${EVIDENCE}/adb-pull-ui.txt" 2>&1 || true
  done < "${EVIDENCE}/ui-evidence-listing.txt"
fi
if [ "${ui_exit}" != "0" ]; then
  adb exec-out screencap -p > "${EVIDENCE}/ui-failure/device-screen.png" 2>/dev/null || true
  adb shell uiautomator dump /sdcard/exreader-ui-failure.xml \
    > "${EVIDENCE}/ui-failure/uiautomator-dump.txt" 2>&1 || true
  adb pull /sdcard/exreader-ui-failure.xml \
    "${EVIDENCE}/ui-failure/device-window-hierarchy.xml" \
    >> "${EVIDENCE}/ui-failure/uiautomator-dump.txt" 2>&1 || true
  adb shell dumpsys activity activities \
    > "${EVIDENCE}/ui-failure/dumpsys-activities.txt" 2>&1 || true
fi

adb exec-out run-as "${APP_PACKAGE}" cat "${EXPORT_DIR}/annotations.md" \
  > "${EVIDENCE}/annotations-export.md" 2>/dev/null || true
adb exec-out run-as "${APP_PACKAGE}" cat "${EXPORT_DIR}/annotations.json" \
  > "${EVIDENCE}/annotations-export.json" 2>/dev/null || true
adb shell run-as "${APP_PACKAGE}" ls "${ORIGINAL_DIR}" \
  > "${EVIDENCE}/original-export.txt" 2>&1 || true
adb logcat -d > "${EVIDENCE}/logcat.txt" 2>&1 || true
{
  adb logcat -d -v threadtime 2>/dev/null || true
} | grep -E ' (EXR2|EXRHost|TestRunner|AndroidRuntime|ActivityTaskManager|ActivityManager) *:|PickActivity|DocumentsUI' \
  > "${EVIDENCE}/app-focused-log.txt" || true
{
  echo "api=$(adb shell getprop ro.build.version.sdk | tr -d '\r' || true)"
  echo "abi=$(adb shell getprop ro.product.cpu.abi | tr -d '\r' || true)"
  echo "fingerprint=$(adb shell getprop ro.build.fingerprint | tr -d '\r' || true)"
} > "${EVIDENCE}/device-info.txt" 2>&1 || true

# 3. Validate every report, screenshot, export and exit gate before succeeding.
failures=0
record_failure() {
  echo "VALIDATION FAILURE: $*" >&2
  failures=$((failures + 1))
}

if [ "${contract_exit}" != "0" ]; then
  record_failure "contract instrumentation exit ${contract_exit}"
fi
if [ "${ui_exit}" != "0" ]; then
  record_failure "ui instrumentation exit ${ui_exit}"
fi
for name in client2-contract-instrument.txt client2-ui-instrument.txt; do
  path="${EVIDENCE}/${name}"
  if [ ! -f "${path}" ]; then
    record_failure "instrumentation log missing: ${name}"
  elif ! grep -Fq "INSTRUMENTATION_CODE: -1" "${path}"; then
    record_failure "${name} did not report instrumentation success"
  fi
done

if [ ! -s "${CONTRACT_REPORT}" ]; then
  record_failure "contract report missing"
elif ! jq -e '
  (.passed == true)
  and (.failedCount == 0)
  and ((.checks | type) == "array")
  and ((.checks | length) >= 19)
  and ([.checks[].passed] | all(.[]; . == true))
' "${CONTRACT_REPORT}" >/dev/null; then
  record_failure "contract report failed"
fi

UI_REQUIRED='["cold_start_and_empty_shelf","import_pdf_epub_cbz_txt","shelf_search_filter_and_sort","pdf_reader_page_turn_and_original_export","epub_search_toc_typography_and_bookmark","txt_selection_highlight_note_export","comic_spread_and_crop","stats_and_sync_dialogs","supported_formats_privacy_about","force_stop_and_resume_saved_page","ppt_and_pptx_import_render_nav_export_and_resume","large_pdf","large_cbz"]'
for name in EXReader-Atlas.pdf EXReader-Panels.cbz; do
  size="$(stat -c %s "${FIXTURES}/${name}")"
  (( size > 33554432 && size <= 134217728 )) || record_failure "large fixture size: ${name}"
  sha="$(sha256sum "${FIXTURES}/${name}" | awk '{print $1}')"
  exported="${ORIGINAL_DIR}/${sha}.${name##*.}"
  actual="$(adb shell run-as "${APP_PACKAGE}" sha256sum "${exported}" | awk '{print $1}' || true)"
  [ "${sha}" = "${actual}" ] || record_failure "large export SHA-256: ${name}"
  cached="$(adb shell run-as "${APP_PACKAGE}" sha256sum "cache/large-docs2/exr2-${sha}.${name##*.}" \
    | awk '{print $1}' || true)"
  [ "${sha}" = "${cached}" ] || record_failure "large read cache SHA-256: ${name}"
  jq -e '[.picker_to_shelf_ms,.open_first_ms,.next_ms,.jump_last_ms,.cold_launch_resume_ms]
    | all(.[]; type == "number" and . > 0)' "${EVIDENCE}/large-${name##*.}-timing.json" >/dev/null \
    || record_failure "missing large timings: ${name}"
  adb shell run-as "${APP_PACKAGE}" sh -c "'test -s files/v2-covers/${sha}.png'" \
    || record_failure "missing large cover: ${name}"
  for stage in first last resume; do
    compgen -G "${EVIDENCE}/ui-shots/*-large-${name##*.}-${stage}.png" >/dev/null \
      || record_failure "missing large screenshot: ${name} ${stage}"
  done
  grep -Eq 'TOTAL PSS:|^VmHWM:' "${EVIDENCE}/large-${name##*.}-memory.txt" \
    || record_failure "missing large memory evidence: ${name}"
  printf '%s %s %s\n' "${name}" "${size}" "${actual}" >> "${EVIDENCE}/large-originals.txt"
done
if [ ! -s "${UI_REPORT}" ]; then
  record_failure "ui report missing"
else
  if ! jq -e --argjson required "${UI_REQUIRED}" '
    ([.cases[]? | select(.status == "pass") | .name] | unique) as $passed_names
    | (.passed == true)
      and (.summary.failed == 0)
      and (.summary.total >= 13)
      and (.summary.passed == .summary.total)
      and (([.cases[]? | .status] | length) >= 13)
      and (.package == "org.exreader.host")
      and (.api == 34)
      and (.device_is_emulator == true)
      and (($required | map(. as $name | ($passed_names | index($name)) != null))
        | all(.[]; . == true))
  ' "${UI_REPORT}" >/dev/null; then
    record_failure "ui report failed"
  fi
  if [ -n "${GITHUB_SHA:-}" ] \
      && ! jq -e --arg sha "${GITHUB_SHA}" '.source_sha == $sha' "${UI_REPORT}" >/dev/null; then
    record_failure "ui report source_sha does not match GITHUB_SHA"
  fi
  if [ -n "${GITHUB_RUN_ID:-}" ] \
      && ! jq -e --arg run "${GITHUB_RUN_ID}" '.run_id == $run' "${UI_REPORT}" >/dev/null; then
    record_failure "ui report run_id does not match GITHUB_RUN_ID"
  fi
  if [ -n "${GITHUB_RUN_ATTEMPT:-}" ] \
      && ! jq -e --arg attempt "${GITHUB_RUN_ATTEMPT}" '.attempt == $attempt' "${UI_REPORT}" >/dev/null; then
    record_failure "ui report attempt does not match GITHUB_RUN_ATTEMPT"
  fi
fi

shot_count=0
for shot in "${EVIDENCE}"/ui-shots/*.png; do
  [ -e "${shot}" ] || continue
  shot_count=$((shot_count + 1))
  size="$(wc -c < "${shot}" | tr -d '[:space:]')"
  magic="$(od -An -tx1 -N8 "${shot}" | tr -d '[:space:]')"
  if [ "${size}" -le 1000 ]; then
    record_failure "screenshot too small: $(basename "${shot}")"
  fi
  if [ "${magic}" != "89504e470d0a1a0a" ]; then
    record_failure "invalid PNG screenshot: $(basename "${shot}")"
  fi
done
if [ "${shot_count}" -lt 11 ]; then
  record_failure "screenshots missing (found ${shot_count})"
fi

if [ -s "${UI_REPORT}" ] \
    && jq -e '((.screenshots | type) == "array") and ((.screenshots | length) >= 11)' \
      "${UI_REPORT}" >/dev/null 2>&1; then
  while IFS= read -r name; do
    case "${name}" in
      ''|*[!A-Za-z0-9._-]*)
        record_failure "unsafe screenshot name in ui report"
        continue
        ;;
    esac
    if [ ! -s "${EVIDENCE}/ui-shots/${name}" ]; then
      record_failure "reported screenshot missing: ${name}"
    fi
  done < <(jq -r '.screenshots[]' "${UI_REPORT}")
else
  record_failure "ui report screenshots list incomplete"
fi

if [ ! -s "${EVIDENCE}/annotations-export.md" ] \
    || ! grep -Fq 'UI 笔记 note' "${EVIDENCE}/annotations-export.md" \
    || ! grep -Fq '页面备注 page note' "${EVIDENCE}/annotations-export.md"; then
  record_failure "markdown annotation export missing expected content"
fi
if [ ! -s "${EVIDENCE}/annotations-export.json" ] \
    || ! grep -Fq 'exreader2-annotations-v1' "${EVIDENCE}/annotations-export.json" \
    || ! grep -Fq 'UI 笔记 note' "${EVIDENCE}/annotations-export.json"; then
  record_failure "json annotation export missing expected content"
fi
if [ ! -s "${EVIDENCE}/original-export.txt" ] \
    || ! grep -Fq '.pdf' "${EVIDENCE}/original-export.txt" \
    || ! grep -Fq '.ppt' "${EVIDENCE}/original-export.txt" \
    || ! grep -Fq '.pptx' "${EVIDENCE}/original-export.txt"; then
  record_failure "original export missing pdf/ppt/pptx"
fi

if [ "${failures}" -ne 0 ]; then
  echo "EXReader 2.0 Android emulator validation failed with ${failures} failure(s)" >&2
  exit 1
fi
echo "validated contract checks and UI walkthrough; screenshots=${shot_count}"
