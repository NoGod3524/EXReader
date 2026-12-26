#!/bin/bash
# SPDX-License-Identifier: MIT
# Build the native EXReader 2.0 Apple app bundle against an installed EXReader
# 3.42.0 SDK and product-module prefix. Bash 3 compatible (macOS /bin/bash).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
PLATFORM=""
PREFIX=""
OUTPUT=""
ARCHS_ARG=""
FIXTURES_DIR=""
FONT_DIR=""
SOURCE_SHA="local"
VERSION="2.0.0"
BUILD_NUMBER="1"
ENTITLEMENTS=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    --platform) PLATFORM="$2"; shift 2 ;;
    --prefix) PREFIX="$2"; shift 2 ;;
    --output) OUTPUT="$2"; shift 2 ;;
    --archs) ARCHS_ARG="$2"; shift 2 ;;
    --fixtures) FIXTURES_DIR="$2"; shift 2 ;;
    --font) FONT_DIR="$2"; shift 2 ;;
    --source-sha) SOURCE_SHA="$2"; shift 2 ;;
    --version) VERSION="$2"; shift 2 ;;
    --build-number) BUILD_NUMBER="$2"; shift 2 ;;
    --entitlements) ENTITLEMENTS="$2"; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

case "$PLATFORM" in
  macos)
    SDK_NAME="macosx"
    DEPLOY="12.0"
    [ -n "$ARCHS_ARG" ] || ARCHS_ARG="arm64 x86_64"
    RPATH="@executable_path/../Frameworks"
    ;;
  simulator)
    SDK_NAME="iphonesimulator"
    DEPLOY="15.0"
    [ -n "$ARCHS_ARG" ] || ARCHS_ARG="$(uname -m)"
    RPATH="@executable_path/Frameworks"
    ;;
  iphoneos)
    SDK_NAME="iphoneos"
    DEPLOY="15.0"
    [ -n "$ARCHS_ARG" ] || ARCHS_ARG="arm64"
    RPATH="@executable_path/Frameworks"
    ;;
  *) echo "usage: $0 --platform macos|simulator|iphoneos --prefix DIR --output DIR --fixtures DIR --font DIR [--archs 'arm64 x86_64'] [--source-sha SHA] [--entitlements FILE]" >&2; exit 2 ;;
esac

if [ -z "$PREFIX" ] || [ -z "$OUTPUT" ] || [ -z "$FIXTURES_DIR" ] || [ -z "$FONT_DIR" ]; then
  echo "missing required arguments" >&2
  exit 2
fi
if [ ! -f "$PREFIX/include/exreader.h" ] || [ ! -f "$PREFIX/lib/libexreader.dylib" ]; then
  echo "SDK/product prefix is incomplete: $PREFIX" >&2
  exit 1
fi
if [ ! -f "$FONT_DIR/Reader.otf" ] || [ ! -f "$FONT_DIR/OFL.txt" ]; then
  echo "Bundled CJK font or OFL license is missing in $FONT_DIR" >&2
  exit 1
fi

SDK_VERSION="$(sed -n 's/^#define EXR_SDK_VERSION "\([^"]*\)"/\1/p' "$PREFIX/include/exr/version.h" | head -n 1)"
if [ "$SDK_VERSION" != "3.42.0" ]; then
  echo "Installed SDK must be 3.42.0 (found '$SDK_VERSION')" >&2
  exit 1
fi

SDKROOT="$(xcrun --sdk "$SDK_NAME" --show-sdk-path)"
IFS=' ' read -r -a ARCH_LIST <<< "$ARCHS_ARG"
if [ "${#ARCH_LIST[@]}" -eq 0 ]; then
  echo "no architectures requested" >&2
  exit 1
fi
if [ "$PLATFORM" = "iphoneos" ] && [ "${ARCH_LIST[*]}" != "arm64" ]; then
  echo "iPhoneOS device builds require arm64" >&2
  exit 1
fi
CMAKE_ARCHS=""
for arch in "${ARCH_LIST[@]}"; do
  if [ -z "$CMAKE_ARCHS" ]; then CMAKE_ARCHS="$arch"; else CMAKE_ARCHS="$CMAKE_ARCHS;$arch"; fi
done

PREFIX="$(cd "$PREFIX" && pwd)"
mkdir -p "$OUTPUT"
OUTPUT="$(cd "$OUTPUT" && pwd)"
APP="$OUTPUT/EXReader2.app"
if [ "$PLATFORM" = "macos" ]; then
  EXE_DIR="$APP/Contents/MacOS"
  EXE="$EXE_DIR/EXReader2"
  RES="$APP/Contents/Resources"
  FW="$APP/Contents/Frameworks"
  PLIST="$APP/Contents/Info.plist"
  PW="$APP/Contents/Frameworks"
else
  EXE_DIR="$APP"
  EXE="$APP/EXReader2"
  RES="$APP"
  FW="$APP/Frameworks"
  PLIST="$APP/Info.plist"
  PW="$APP/Frameworks"
fi
mkdir -p "$EXE_DIR" "$RES" "$FW" "$OUTPUT/slices"

echo "==> building C++20 product core and portable-sync2 for $PLATFORM ($CMAKE_ARCHS)"
CORE_CMAKE=(
  -S "$ROOT/apps/reader/portable-sync2"
  -B "$OUTPUT/portable-sync2"
  -DCMAKE_BUILD_TYPE=Release
  -DEXR_CLIENTS2_BUILD_TESTS=OFF
  -DEXR_PORTABLE_SYNC2_BUILD_TESTS=OFF
  "-DCMAKE_OSX_ARCHITECTURES=$CMAKE_ARCHS"
  "-DCMAKE_OSX_DEPLOYMENT_TARGET=$DEPLOY"
)
if [ "$PLATFORM" != "macos" ]; then
  CORE_CMAKE+=(
    "-DCMAKE_SYSTEM_NAME=iOS"
    "-DCMAKE_OSX_SYSROOT=$SDK_NAME"
    "-DCMAKE_XCODE_ATTRIBUTE_CODE_SIGNING_ALLOWED=NO"
  )
fi
cmake "${CORE_CMAKE[@]}"
cmake --build "$OUTPUT/portable-sync2" --parallel 4
SYNC_ADAPTER_LIB="$(find "$OUTPUT/portable-sync2" -name libexreader2_portable_sync_clients2.a -print -quit)"
SYNC_LIB="$(find "$OUTPUT/portable-sync2" -name libexreader2_portable_sync.a -print -quit)"
CORE_LIB="$(find "$OUTPUT/portable-sync2" -name libexreader2_core.a -print -quit)"
if [ -z "$SYNC_ADAPTER_LIB" ] || [ ! -f "$SYNC_ADAPTER_LIB" ] || \
   [ -z "$SYNC_LIB" ] || [ ! -f "$SYNC_LIB" ] || \
   [ -z "$CORE_LIB" ] || [ ! -f "$CORE_LIB" ]; then
  echo "C++20 client core or portable-sync2 static libraries were not built" >&2
  exit 1
fi

echo "==> staging resources"
cp "$ROOT/apps/reader/store/001_catalog.sql" "$RES/reader-catalog-v1.sql"
cp "$ROOT/LICENSE" "$RES/EXReader-LICENSE.txt"
cp "$ROOT/THIRD_PARTY_NOTICES.md" "$RES/THIRD_PARTY_NOTICES.md"
cp "$FONT_DIR/Reader.otf" "$RES/Reader.otf"
cp "$FONT_DIR/OFL.txt" "$RES/NotoSansCJK-OFL.txt"
cp "$ROOT/apps/reader/apple2/Resources/PrivacyInfo.xcprivacy" "$RES/PrivacyInfo.xcprivacy"
mkdir -p "$RES/licenses"
if [ -d "$PREFIX/share/exreader/licenses" ]; then
  cp -R "$PREFIX/share/exreader/licenses/." "$RES/licenses/"
fi
if [ ! -s "$RES/Reader.otf" ] || [ ! -s "$RES/reader-catalog-v1.sql" ]; then
  echo "required staged resource is empty" >&2
  exit 1
fi

for fixture in EXReader2-Guide.pdf EXReader2-Pages.pdf EXReader2-PagesParser.pdf \
  EXReader2-ImageOnly.pdf EXReader2-Story.epub EXReader2-Comic.cbz EXReader2-Text.txt \
  EXReader2-Slides.ppt EXReader2-Deck.pptx; do
  if [ ! -f "$FIXTURES_DIR/$fixture" ]; then
    echo "missing automation fixture: $FIXTURES_DIR/$fixture" >&2
    exit 1
  fi
  cp "$FIXTURES_DIR/$fixture" "$RES/$fixture"
done

if [ "$PLATFORM" = "macos" ]; then
  cp "$ROOT/apps/reader/apple2/Resources/Info-macOS.plist" "$PLIST"
else
  cp "$ROOT/apps/reader/apple2/Resources/Info-iOS.plist" "$PLIST"
fi
PB=/usr/libexec/PlistBuddy
"$PB" -c "Set :CFBundleShortVersionString $VERSION" "$PLIST"
"$PB" -c "Set :CFBundleVersion $BUILD_NUMBER" "$PLIST"
"$PB" -c "Set :EXRSDKVersion $SDK_VERSION" "$PLIST"
"$PB" -c "Set :EXRSourceSHA $SOURCE_SHA" "$PLIST"
if [ "$PLATFORM" = "simulator" ]; then
  "$PB" -c "Delete :CFBundleSupportedPlatforms" "$PLIST"
  "$PB" -c "Add :CFBundleSupportedPlatforms array" "$PLIST"
  "$PB" -c "Add :CFBundleSupportedPlatforms:0 string iPhoneSimulator" "$PLIST"
fi
plutil -lint "$PLIST" >/dev/null

echo "==> generating native app icon"
ICON_MODE="ios"
if [ "$PLATFORM" = "macos" ]; then ICON_MODE="mac"; fi
xcrun swift "$ROOT/apps/reader/apple2/tools/MakeIcons.swift" "$OUTPUT/icons" "$ICON_MODE"
if [ "$PLATFORM" = "macos" ]; then
  xcrun iconutil -c icns "$OUTPUT/icons/AppIcon.iconset" -o "$RES/AppIcon.icns"
  if [ ! -s "$RES/AppIcon.icns" ]; then echo "macOS icon generation failed" >&2; exit 1; fi
else
  ICON_ASSETS="$OUTPUT/icon-assets/AppIcon.xcassets/AppIcon.appiconset"
  mkdir -p "$ICON_ASSETS"
  cat > "$OUTPUT/icon-assets/AppIcon.xcassets/Contents.json" <<'JSON'
{
  "info" : { "author" : "xcode", "version" : 1 }
}
JSON
  cp "$OUTPUT/icons/AppIcon-1024.png" "$ICON_ASSETS/AppIcon-1024.png"
  cat > "$ICON_ASSETS/Contents.json" <<'JSON'
{
  "images" : [
    {
      "filename" : "AppIcon-1024.png",
      "idiom" : "universal",
      "platform" : "ios",
      "size" : "1024x1024"
    }
  ],
  "info" : { "author" : "xcode", "version" : 1 }
}
JSON
  ACTOOL_PLATFORM="iphoneos"
  if [ "$PLATFORM" = "simulator" ]; then ACTOOL_PLATFORM="iphonesimulator"; fi
  xcrun actool --output-format human-readable-text --notices --warnings --errors \
    --compile "$RES" --platform "$ACTOOL_PLATFORM" --minimum-deployment-target "$DEPLOY" \
    --target-device iphone --target-device ipad \
    --app-icon AppIcon --output-partial-info-plist "$OUTPUT/asset-info.plist" \
    "$OUTPUT/icon-assets/AppIcon.xcassets"
  if [ ! -s "$RES/Assets.car" ]; then echo "iOS asset catalog compilation failed" >&2; exit 1; fi
fi

echo "==> linking native app slices"
ARCHIVES=(
  "$PREFIX/lib/libreader_reading_commands.a"
  "$PREFIX/lib/libreader_annotation_view.a"
  "$PREFIX/lib/libreader_navigation.a"
  "$PREFIX/lib/libreader_search.a"
  "$PREFIX/lib/libreader_session.a"
  "$PREFIX/lib/libreader_sync.a"
  "$PREFIX/lib/libexr_webdav.a"
  "$PREFIX/lib/libreader_commands.a"
  "$PREFIX/lib/libreader_reading_state_codec.a"
  "$PREFIX/lib/libreader_revisions.a"
  "$PREFIX/lib/libreader_revision_hash.a"
  "$PREFIX/lib/libreader_catalog.a"
  "$PREFIX/lib/libreader_catalog_sqlite.a"
  "$PREFIX/lib/libexr_credentials.a"
)
for archive in "${ARCHIVES[@]}"; do
  if [ ! -f "$archive" ]; then echo "missing product archive: $archive" >&2; exit 1; fi
done

SHARED_SWIFT=(
  "$ROOT/examples/apple/HostSDK.swift"
  "$ROOT/examples/apple/HostCatalog.swift"
  "$ROOT/examples/apple/HostSearch.swift"
  "$ROOT/examples/apple/HostNavigation.swift"
  "$ROOT/examples/apple/HostAccount.swift"
  "$ROOT/examples/apple/SelectableText.swift"
)
OWN_SWIFT=()
for swift_file in "$ROOT"/apps/reader/apple2/Sources/*.swift; do OWN_SWIFT+=("$swift_file"); done
BRIDGE_HEADER="$ROOT/apps/reader/apple2/bridge/EXReader2Bridge.h"
BRIDGE_SOURCE="$ROOT/apps/reader/apple2/bridge/EXReader2Bridge.mm"
SLICES=()

for arch in "${ARCH_LIST[@]}"; do
  case "$PLATFORM" in
    macos) TRIPLE="$arch-apple-macosx$DEPLOY" ;;
    simulator) TRIPLE="$arch-apple-ios$DEPLOY-simulator" ;;
    iphoneos) TRIPLE="$arch-apple-ios$DEPLOY" ;;
  esac
  BRIDGE_OBJECT="$OUTPUT/bridge-$arch.o"
  echo "==> compiling Objective-C++ bridge ($arch)"
  xcrun --sdk "$SDK_NAME" clang++ -target "$TRIPLE" -std=c++20 -fobjc-arc -O2 -fPIC \
    -Wall -Wextra -isysroot "$SDKROOT" \
    -I "$ROOT/apps/reader/clients2/include" \
    -I "$ROOT/apps/reader/portable-sync2/include" \
    -I "$ROOT/apps/reader/apple2/bridge" \
    -c "$BRIDGE_SOURCE" -o "$BRIDGE_OBJECT"

  LARGE_OBJECT="$OUTPUT/large-docs-$arch.o"
  xcrun --sdk "$SDK_NAME" clang++ -target "$TRIPLE" -std=c++20 -O2 -fPIC \
    -isysroot "$SDKROOT" -I "$PREFIX/include" \
    -c "$ROOT/apps/reader/large-docs2/large_docs2.cpp" -o "$LARGE_OBJECT"

  SLICE="$OUTPUT/slices/EXReader2-$arch"
  echo "==> compiling Swift app ($arch)"
  mkdir -p "$OUTPUT/swift-module-cache-$arch"
  SWIFT_CMD=(
    xcrun --sdk "$SDK_NAME" swiftc
    -swift-version 5 -O -parse-as-library
    -sdk "$SDKROOT" -target "$TRIPLE"
    -module-cache-path "$OUTPUT/swift-module-cache-$arch"
    -I "$PREFIX/include"
    -I "$PREFIX/include/exreader-product"
    -I "$ROOT/examples/apple/product"
    -D EXR_APPLE_PAGE_THEME -D EXR_APPLE2_LARGE -Xcc -DEXR_APPLE2_LARGE
    -import-objc-header "$BRIDGE_HEADER"
  )
  SWIFT_FRAMEWORKS=(
    -framework Foundation -framework CoreFoundation -framework Security
    -framework CoreGraphics -framework ImageIO -framework UniformTypeIdentifiers
    -framework AVFoundation -framework SwiftUI -framework QuartzCore
  )
  if [ "$PLATFORM" = "macos" ]; then
    SWIFT_FRAMEWORKS+=(-framework AppKit)
  else
    SWIFT_FRAMEWORKS+=(-framework UIKit)
  fi
  "${SWIFT_CMD[@]}" \
    "${OWN_SWIFT[@]}" "${SHARED_SWIFT[@]}" "$BRIDGE_OBJECT" "$LARGE_OBJECT" \
    "$SYNC_ADAPTER_LIB" "$SYNC_LIB" "$CORE_LIB" \
    -L "$PREFIX/lib" -lexreader \
    "${ARCHIVES[@]}" -lc++ -lxml2 \
    "${SWIFT_FRAMEWORKS[@]}" \
    -Xlinker -rpath -Xlinker "$RPATH" \
    -o "$SLICE"
  SLICES+=("$SLICE")
done

if [ "${#SLICES[@]}" -eq 1 ]; then
  cp "${SLICES[0]}" "$EXE"
else
  xcrun lipo -create "${SLICES[@]}" -o "$EXE"
fi
chmod +x "$EXE"
xcrun lipo -info "$EXE" > "$OUTPUT/architecture.txt" 2>&1

echo "==> embedding EXReader runtime"
FOUND_LIB=0
for library in "$PREFIX"/lib/libexreader*.dylib*; do
  [ -f "$library" ] || continue
  cp -L "$library" "$FW/$(basename "$library")"
  FOUND_LIB=1
done
if [ "$FOUND_LIB" -ne 1 ]; then
  echo "no libexreader dylib found in $PREFIX/lib" >&2
  exit 1
fi
check_macho_paths() {
  local bin="$1"
  local require_runtime="$2"
  local label="$3"
  local otool_l="$OUTPUT/otool-${label}.txt"
  local otool_load="$OUTPUT/otool-load-${label}.txt"
  local deps_file="$OUTPUT/otool-deps-${label}.txt"
  local rpaths_file="$OUTPUT/otool-rpaths-${label}.txt"

  otool -arch all -L "$bin" > "$otool_l"
  # Only inspect indented load-command entries; otool -L prints unindented
  # absolute filename headers (including per-architecture headers).
  awk '
    /^[[:space:]]+/ {
      line = $0
      sub(/^[[:space:]]+/, "", line)
      sub(/ \(compatibility version.*/, "", line)
      print line
    }
  ' "$otool_l" > "$deps_file"
  if [ ! -s "$deps_file" ]; then
    echo "no dynamic library load commands found in $bin" >&2
    exit 1
  fi

  local forbidden="" dep="" base=""
  for forbidden in "$ROOT" "$PREFIX" "$OUTPUT"; do
    if [ -n "$forbidden" ] && grep -F -- "$forbidden" "$deps_file" >/dev/null 2>&1; then
      echo "binary dependency contains an absolute build path ($forbidden): $bin" >&2
      grep -F -- "$forbidden" "$deps_file" >&2 || true
      exit 1
    fi
  done

  while IFS= read -r dep; do
    [ -n "$dep" ] || continue
    case "$dep" in
      @rpath/*|@executable_path/*|@loader_path/*|/System/Library/*|/usr/lib/*) ;;
      *)
        echo "binary contains a disallowed dynamic library path in $bin: $dep" >&2
        exit 1
        ;;
    esac
  done < "$deps_file"

  otool -arch all -l "$bin" > "$otool_load"
  awk '
    /^[^[:space:]].*:$/ { in_rpath = 0; next }
    $1 == "cmd" { in_rpath = ($2 == "LC_RPATH"); next }
    in_rpath && $1 == "path" {
      line = $0
      sub(/^[[:space:]]*path[[:space:]]+/, "", line)
      sub(/ \(offset [0-9]+\)[[:space:]]*$/, "", line)
      print line
      in_rpath = 0
    }
  ' "$otool_load" > "$rpaths_file"
  local rpath=""
  while IFS= read -r rpath; do
    [ -n "$rpath" ] || continue
    for forbidden in "$ROOT" "$PREFIX" "$OUTPUT"; do
      if [ -n "$forbidden" ] && printf '%s\n' "$rpath" | grep -F -- "$forbidden" >/dev/null 2>&1; then
        echo "binary LC_RPATH contains an absolute build path ($forbidden): $bin ($rpath)" >&2
        exit 1
      fi
    done
    case "$rpath" in
      @rpath/*|@executable_path/*|@loader_path/*|/System/Library/*|/usr/lib/*) ;;
      *)
        echo "binary contains a disallowed LC_RPATH in $bin: $rpath" >&2
        exit 1
        ;;
    esac
  done < "$rpaths_file"

  local slice_count=0
  slice_count="$(grep -c '^[^[:space:]].*:$' "$otool_l" || true)"
  if [ "$slice_count" -eq 0 ]; then
    echo "unable to detect architecture slice headers in otool output for $bin" >&2
    exit 1
  fi

  if [ "$require_runtime" = "1" ]; then
    if [ "$slice_count" -lt "${#ARCH_LIST[@]}" ]; then
      echo "expected ${#ARCH_LIST[@]} architecture slice(s) in $bin, found $slice_count" >&2
      exit 1
    fi
    local exr_slices=0 rpath_slices=0
    exr_slices="$(awk '
      /^[^[:space:]].*:$/ { seen = 0; next }
      /^[[:space:]]+.*libexreader/ { if (!seen) { count++; seen = 1 } }
      END { print count + 0 }
    ' "$otool_l")"
    if [ "$exr_slices" -ne "$slice_count" ]; then
      echo "expected libexreader dependency in all $slice_count slice(s) of $bin, found $exr_slices" >&2
      exit 1
    fi
    rpath_slices="$(awk -v expected="$RPATH" '
      /^[^[:space:]].*:$/ { seen = 0; in_rpath = 0; next }
      $1 == "cmd" { in_rpath = ($2 == "LC_RPATH"); next }
      in_rpath && $1 == "path" {
        line = $0
        sub(/^[[:space:]]*path[[:space:]]+/, "", line)
        sub(/ \(offset [0-9]+\)[[:space:]]*$/, "", line)
        if (line == expected && !seen) { count++; seen = 1 }
        in_rpath = 0
      }
      END { print count + 0 }
    ' "$otool_load")"
    if [ "$rpath_slices" -ne "$slice_count" ]; then
      echo "expected LC_RPATH $RPATH in all $slice_count slice(s) of $bin, found $rpath_slices" >&2
      exit 1
    fi
    local exr_dep=""
    while IFS= read -r exr_dep; do
      [ -n "$exr_dep" ] || continue
      base="$(basename "$exr_dep")"
      if [ ! -f "$FW/$base" ]; then
        echo "linked runtime library missing from bundle Frameworks: $exr_dep ($FW/$base)" >&2
        exit 1
      fi
    done <<EOF
$(grep 'libexreader' "$deps_file" | sort -u || true)
EOF
  else
    local id_out="$OUTPUT/otool-id-${label}.txt"
    local id_path=""
    local id_count=0
    otool -arch all -D "$bin" > "$id_out"
    while IFS= read -r id_path; do
      [ -n "$id_path" ] || continue
      id_count=$((id_count + 1))
      case "$id_path" in
        @rpath/*|@executable_path/*|@loader_path/*) ;;
        *)
          echo "embedded dylib install name must be relative (@rpath/@loader_path/@executable_path): $bin ($id_path)" >&2
          exit 1
          ;;
      esac
      for forbidden in "$ROOT" "$PREFIX" "$OUTPUT"; do
        if [ -n "$forbidden" ] && printf '%s\n' "$id_path" | grep -F -- "$forbidden" >/dev/null 2>&1; then
          echo "embedded dylib install name contains build path ($forbidden): $bin ($id_path)" >&2
          exit 1
        fi
      done
    done <<EOF
$(grep -v '^[^[:space:]].*:$' "$id_out" || true)
EOF
    if [ "$id_count" -ne "$slice_count" ]; then
      echo "expected $slice_count LC_ID_DYLIB install name(s) in $bin, found $id_count" >&2
      exit 1
    fi
  fi
}

check_macho_paths "$EXE" 1 "app"
cp "$OUTPUT/otool-app.txt" "$OUTPUT/otool.txt"
for library in "$FW"/libexreader*.dylib*; do
  [ -f "$library" ] || continue
  check_macho_paths "$library" 0 "$(basename "$library")"
done

echo "==> signing and verifying"
SIGN_NOTE=""
if [ "$PLATFORM" = "macos" ]; then
  for library in "$FW"/libexreader*.dylib*; do
    if [ -f "$library" ]; then codesign --force --sign - "$library"; fi
  done
  if [ -z "$ENTITLEMENTS" ]; then
    ENTITLEMENTS="$ROOT/apps/reader/apple2/Resources/EXReader2.entitlements"
  fi
  if [ ! -f "$ENTITLEMENTS" ]; then echo "missing entitlements: $ENTITLEMENTS" >&2; exit 1; fi
  codesign --force --sign - --entitlements "$ENTITLEMENTS" "$APP"
  codesign --verify --deep --strict "$APP"
  SIGN_NOTE="ad-hoc signed with App Sandbox entitlements; developer build, not Developer ID signed or notarized"
elif [ "$PLATFORM" = "simulator" ]; then
  for library in "$FW"/libexreader*.dylib*; do
    if [ -f "$library" ]; then codesign --force --sign - "$library"; fi
  done
  codesign --force --sign - "$APP"
  codesign --verify --deep --strict "$APP"
  SIGN_NOTE="ad-hoc signed iOS Simulator developer build; not installable on physical devices or the App Store"
else
  SIGN_NOTE="unsigned iPhoneOS device archive; owner must sign with own Apple Developer identity and provisioning profile before device installation or distribution"
fi

cat > "$OUTPUT/build.json" <<EOF
{
  "schema": "exreader2-apple-build-v1",
  "platform": "$PLATFORM",
  "bundle_id": "org.exreader.reader2",
  "archs": "$ARCHS_ARG",
  "client_version": "$VERSION",
  "build_number": "$BUILD_NUMBER",
  "sdk_version": "$SDK_VERSION",
  "source_sha": "$SOURCE_SHA",
  "min_os": "$DEPLOY",
  "rpath": "$RPATH",
  "signing": "$SIGN_NOTE"
}
EOF

echo "==> packaging distribution"
DIST="$OUTPUT/dist"
mkdir -p "$DIST"
cp "$OUTPUT/build.json" "$DIST/build.json"
{
  echo "EXReader 2.0 Apple build"
  echo "Platform: $PLATFORM"
  echo "Architectures: $ARCHS_ARG"
  echo "SDK: $SDK_VERSION (public EXReader SDK source)"
  echo "Source: $SOURCE_SHA"
  echo "Signing: $SIGN_NOTE"
  echo ""
  echo "This artifact is a developer build produced by the repository CI workflow."
  echo "No Apple Developer signing certificate, provisioning profile, private key or store submission credential is included or used."
} > "$DIST/SIGNING.txt"
cp "$DIST/SIGNING.txt" "$DIST/BUILD-CLASSIFICATION.txt"

HASH_FILES=()
case "$PLATFORM" in
  macos)
    (cd "$OUTPUT" && ditto -c -k --keepParent "EXReader2.app" "$DIST/EXReader2-macOS-universal-adhoc.zip")
    HASH_FILES+=("EXReader2-macOS-universal-adhoc.zip")
    ;;
  simulator)
    (cd "$OUTPUT" && ditto -c -k --keepParent "EXReader2.app" "$DIST/EXReader2-iOS-Simulator-adhoc.zip")
    HASH_FILES+=("EXReader2-iOS-Simulator-adhoc.zip")
    ;;
  iphoneos)
    DEVICE_DIR="$OUTPUT/device"
    mkdir -p "$DEVICE_DIR/Payload"
    cp -R "$APP" "$DEVICE_DIR/Payload/EXReader2.app"
    (cd "$DEVICE_DIR" && ditto -c -k --keepParent "Payload" "$DIST/EXReader2-iOS-Device-unsigned.ipa")
    HASH_FILES+=("EXReader2-iOS-Device-unsigned.ipa")

    ARCHIVE="$OUTPUT/EXReader2-iOS-Device-unsigned.xcarchive"
    mkdir -p "$ARCHIVE/Products/Applications"
    cp -R "$APP" "$ARCHIVE/Products/Applications/EXReader2.app"
    NOW_UTC="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    cat > "$ARCHIVE/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>ArchiveVersion</key><integer>2</integer>
  <key>CreationDate</key><date>$NOW_UTC</date>
  <key>Name</key><string>EXReader2</string>
  <key>SchemeName</key><string>EXReader2</string>
  <key>ApplicationProperties</key>
  <dict>
    <key>ApplicationPath</key><string>Applications/EXReader2.app</string>
    <key>CFBundleIdentifier</key><string>org.exreader.reader2</string>
    <key>CFBundleShortVersionString</key><string>$VERSION</string>
    <key>CFBundleVersion</key><string>$BUILD_NUMBER</string>
    <key>SigningIdentity</key><string></string>
    <key>ProvisioningProfile</key><string></string>
  </dict>
</dict>
</plist>
EOF
    plutil -lint "$ARCHIVE/Info.plist" >/dev/null
    (cd "$OUTPUT" && ditto -c -k --keepParent "EXReader2-iOS-Device-unsigned.xcarchive" "$DIST/EXReader2-iOS-Device-unsigned.xcarchive.zip")
    HASH_FILES+=("EXReader2-iOS-Device-unsigned.xcarchive.zip")
    ;;
esac

(cd "$OUTPUT" && find "EXReader2.app" -type f -exec shasum -a 256 {} + | sort > "$DIST/APP-FILES.sha256")
(cd "$DIST" && shasum -a 256 "${HASH_FILES[@]}" > SHA256SUMS)

echo "Built $APP"
echo "Packages in $DIST"
