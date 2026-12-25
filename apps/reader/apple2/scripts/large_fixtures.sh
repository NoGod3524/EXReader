#!/bin/bash
# SPDX-License-Identifier: MIT
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -f "$work/large-fixtures"; rmdir "$work"' EXIT
xcrun --sdk macosx clang++ -std=c++20 -O2 "$ROOT/apps/reader/large-docs2/tests/fixtures.cpp" -o "$work/large-fixtures"
"$work/large-fixtures" "$1"
for file in "$1/panels.pdf" "$1/panels.cbz"; do
  test "$(wc -c < "$file")" -gt 33554432
done
