#!/bin/bash
# SPDX-License-Identifier: MIT
# Build and install the unchanged EXReader 3.42.0 SDK and the published product
# modules used by the Apple 2.0 client. Bash 3 compatible (macOS /bin/bash).
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: $0 <macos|iphonesimulator|iphoneos> <install-prefix> <build-dir>" >&2
  exit 2
fi

ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
TARGET="$1"
PREFIX="$2"
BUILD="$3"

case "$TARGET" in
  macos|iphonesimulator|iphoneos) ;;
  *) echo "unsupported target: $TARGET" >&2; exit 2 ;;
esac

SDK_VERSION="$(sed -n 's/^#define EXR_SDK_VERSION "\([^"]*\)"/\1/p' "$ROOT/include/exr/version.h" | head -n 1)"
if [ "$SDK_VERSION" != "3.42.0" ]; then
  echo "EXReader SDK source must be 3.42.0 (found '$SDK_VERSION')" >&2
  exit 1
fi

mkdir -p "$PREFIX" "$BUILD"
NATIVE=""

REQUIRED_ARCHIVES=(
  libreader_reading_commands.a
  libreader_annotation_view.a
  libreader_navigation.a
  libreader_search.a
  libreader_session.a
  libreader_sync.a
  libexr_webdav.a
  libreader_commands.a
  libreader_reading_state_codec.a
  libreader_revisions.a
  libreader_revision_hash.a
  libreader_catalog.a
  libreader_catalog_sqlite.a
  libexr_credentials.a
)

if [ "$TARGET" = "macos" ]; then
  NATIVE="macosx"
  DEPLOY="12.0"
elif [ "$TARGET" = "iphonesimulator" ]; then
  NATIVE="iphonesimulator"
  DEPLOY="15.0"
else
  NATIVE="iphoneos"
  DEPLOY="15.0"
fi

SYSROOT="$(xcrun --sdk "$NATIVE" --show-sdk-path)"

build_sdk_and_modules() {
  local arch_prefix="$1"
  local arch_build="$2"
  local label="$3"
  shift 3
  local platform_flags=("$@")
  local sdk_extra=()
  if [ "$label" = "macos-x86_64" ]; then
    # Keep WebP SIMD detection native on x86_64. Passing WEBP_ENABLE_SIMD=OFF
    # makes libwebp v1.5.0 cmake/cpu.cmake add -mno-sse2, which breaks Xcode 16.4
    # macOS SDK math.h (_Float16 requires baseline SSE2 on x86_64).
    local x86_cflags="${CFLAGS:-}"
    if [ -n "$x86_cflags" ]; then
      x86_cflags="$x86_cflags -msse2"
    else
      x86_cflags="-msse2"
    fi
    sdk_extra+=(
      "-DWEBP_ENABLE_SIMD=ON"
      "-DCMAKE_C_FLAGS=$x86_cflags"
    )
  fi

  mkdir -p "$arch_prefix" "$arch_build"
  echo "Building EXReader SDK $SDK_VERSION for $label ($NATIVE, deployment $DEPLOY)"

  local sdk_cmd=(
    cmake -S "$ROOT" -B "$arch_build/sdk"
    -DCMAKE_BUILD_TYPE=Release
    -DCMAKE_INSTALL_PREFIX="$arch_prefix"
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON
    -DEXR_BUILD_TESTS=OFF
    -DEXR_BUILD_TOOLS=OFF
    -DEXR_BUILD_JNI=OFF
    -DEXR_ENABLE_AAC=OFF
    -DEXR_INSTALL_EXAMPLES=OFF
    -DEXR_INSTALL_DOCS=OFF
    "${platform_flags[@]}"
  )
  if [ "${#sdk_extra[@]}" -gt 0 ]; then
    sdk_cmd+=("${sdk_extra[@]}")
  fi
  "${sdk_cmd[@]}"
  if [ "$label" = "macos-x86_64" ]; then
    local bad_sse2="" webp_cfg=""
    bad_sse2="$(find "$arch_build/sdk" -type f \( -name 'flags.make' -o -name 'build.make' -o -name 'build.ninja' \) \
      -exec grep -l -E '(^|[^[:alnum:]_-])-mno-sse2([^[:alnum:]_-]|$)' {} + 2>/dev/null | head -n 5 || true)"
    if [ -n "$bad_sse2" ]; then
      echo "macos-x86_64 build flags contain -mno-sse2 (breaks Xcode 16.4 math.h _Float16):" >&2
      echo "$bad_sse2" >&2
      exit 1
    fi
    webp_cfg="$(find "$arch_build/sdk" -path '*libwebp*' -name 'config.h' -print -quit 2>/dev/null || true)"
    if [ -n "$webp_cfg" ] && [ -f "$webp_cfg" ]; then
      echo "==> libwebp SIMD config ($webp_cfg):"
      grep -E 'WEBP_HAVE_(SSE2|SSE41|AVX2|NEON)|HAVE_SSE2' "$webp_cfg" || true
    fi
  fi
  cmake --build "$arch_build/sdk" --parallel 4
  cmake --install "$arch_build/sdk"

  if [ ! -f "$arch_prefix/include/exreader.h" ] || [ ! -f "$arch_prefix/lib/libexreader.dylib" ]; then
    echo "Installed EXReader SDK is incomplete at $arch_prefix" >&2
    exit 1
  fi

  local product_common=(
    "-DCMAKE_BUILD_TYPE=Release"
    "-DCMAKE_INSTALL_PREFIX=$arch_prefix"
    "-DCMAKE_PREFIX_PATH=$arch_prefix"
    "-DEXR_SDK=$arch_prefix"
    "-DEXR_SDK_VERSION=$SDK_VERSION"
    "-DREADER_PRODUCT_PREFIX=$arch_prefix"
    "-DEXR_READER_SELECTOR_BYTES_CANDIDATE=OFF"
    "-DLIBXML2_INCLUDE_DIR=$SYSROOT/usr/include/libxml2"
    "-DLIBXML2_LIBRARY=$SYSROOT/usr/lib/libxml2.tbd"
    "${platform_flags[@]}"
  )

  local package=""
  for package in EXReader EXReaderProductCatalog EXReaderRevisions EXReaderCommands \
    EXReaderWebDAV EXReaderSync EXReaderSession EXReaderCredentials EXReaderReadingState \
    EXReaderSearch EXReaderNavigation EXReaderReadingCommands EXReaderAnnotationView; do
    product_common+=("-D${package}_DIR=$arch_prefix/lib/cmake/$package")
  done

  build_module() {
    local name="$1"
    shift
    local relative="$1"
    shift
    local directory="$arch_build/modules/$name"
    mkdir -p "$directory"
    echo "==> building product module $name ($label)"
    cmake -S "$ROOT/$relative" -B "$directory" "${product_common[@]}" ${@+"$@"}
    cmake --build "$directory" --parallel 4 --target install
  }

  build_module catalog apps/reader/store/native
  build_module revisions apps/reader/revisions
  build_module commands apps/reader/commands
  build_module webdav extras/webdav -DEXR_WEBDAV_APPLE_URLSESSION=ON
  build_module sync apps/reader/sync
  build_module session apps/reader/session
  build_module credentials extras/credentials
  build_module reading-state apps/reader/reading-state
  build_module search apps/reader/search
  build_module navigation apps/reader/navigation
  build_module reading-commands apps/reader/reading-commands
  build_module annotation-view apps/reader/annotation-view

  local library=""
  for library in libexreader.dylib "${REQUIRED_ARCHIVES[@]}"; do
    if [ ! -f "$arch_prefix/lib/$library" ]; then
      echo "Missing installed Apple product library ($label): $arch_prefix/lib/$library" >&2
      exit 1
    fi
  done
}

merge_universal_prefix() {
  local arm_prefix="$1"
  local x86_prefix="$2"
  local dest_prefix="$3"

  echo "==> merging macOS arm64 and x86_64 prefixes into $dest_prefix"
  mkdir -p "$dest_prefix"
  cp -PR "$arm_prefix/." "$dest_prefix/"

  local arm_file="" rel="" x86_file="" dest_file="" tmp_file=""
  while IFS= read -r arm_file; do
    [ -n "$arm_file" ] || continue
    rel="${arm_file#$arm_prefix/}"
    x86_file="$x86_prefix/$rel"
    dest_file="$dest_prefix/$rel"
    if [ ! -f "$x86_file" ] || [ -L "$x86_file" ]; then
      echo "Missing matching x86_64 library for universal merge: $rel" >&2
      exit 1
    fi
    tmp_file="${dest_file}.universal"
    xcrun lipo -create "$arm_file" "$x86_file" -output "$tmp_file"
    if [ "${rel##*.}" = "dylib" ]; then
      chmod 755 "$tmp_file"
    fi
    mv -f "$tmp_file" "$dest_file"
  done <<EOF
$(find "$arm_prefix/lib" -type f \( -name '*.dylib' -o -name '*.a' \) | sort)
EOF

  local library="" archs=""
  for library in libexreader.dylib "${REQUIRED_ARCHIVES[@]}"; do
    if [ ! -f "$dest_prefix/lib/$library" ]; then
      echo "Missing merged universal library: $dest_prefix/lib/$library" >&2
      exit 1
    fi
    archs="$(xcrun lipo -info "$dest_prefix/lib/$library")"
    echo "    $archs"
    case "$archs" in
      *arm64*x86_64*|*x86_64*arm64*) ;;
      *) echo "Merged library is not universal (arm64 + x86_64): $library ($archs)" >&2; exit 1 ;;
    esac
  done
}

if [ "$TARGET" = "macos" ]; then
  ARM_PREFIX="$BUILD/arch-arm64/prefix"
  ARM_BUILD="$BUILD/arch-arm64/work"
  X86_PREFIX="$BUILD/arch-x86_64/prefix"
  X86_BUILD="$BUILD/arch-x86_64/work"
  build_sdk_and_modules "$ARM_PREFIX" "$ARM_BUILD" "macos-arm64" \
    "-DCMAKE_OSX_DEPLOYMENT_TARGET=$DEPLOY" \
    "-DCMAKE_OSX_ARCHITECTURES=arm64"
  build_sdk_and_modules "$X86_PREFIX" "$X86_BUILD" "macos-x86_64" \
    "-DCMAKE_OSX_DEPLOYMENT_TARGET=$DEPLOY" \
    "-DCMAKE_OSX_ARCHITECTURES=x86_64"
  merge_universal_prefix "$ARM_PREFIX" "$X86_PREFIX" "$PREFIX"
elif [ "$TARGET" = "iphonesimulator" ]; then
  SIM_ARCH="$(uname -m)"
  build_sdk_and_modules "$PREFIX" "$BUILD" "iphonesimulator-$SIM_ARCH" \
    "-DCMAKE_SYSTEM_NAME=iOS" \
    "-DCMAKE_OSX_SYSROOT=$TARGET" \
    "-DCMAKE_OSX_ARCHITECTURES=$SIM_ARCH" \
    "-DCMAKE_OSX_DEPLOYMENT_TARGET=$DEPLOY" \
    "-DCMAKE_XCODE_ATTRIBUTE_CODE_SIGNING_ALLOWED=NO"
else
  build_sdk_and_modules "$PREFIX" "$BUILD" "iphoneos-arm64" \
    "-DCMAKE_SYSTEM_NAME=iOS" \
    "-DCMAKE_OSX_SYSROOT=$TARGET" \
    "-DCMAKE_OSX_ARCHITECTURES=arm64" \
    "-DCMAKE_OSX_DEPLOYMENT_TARGET=$DEPLOY" \
    "-DCMAKE_XCODE_ATTRIBUTE_CODE_SIGNING_ALLOWED=NO"
fi

echo "Installed SDK $SDK_VERSION and Apple product modules at $PREFIX"
