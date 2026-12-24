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
COMMON_PLATFORM=()

if [ "$TARGET" = "macos" ]; then
  NATIVE="macosx"
  DEPLOY="12.0"
  COMMON_PLATFORM+=(
    "-DCMAKE_OSX_DEPLOYMENT_TARGET=$DEPLOY"
    "-DCMAKE_OSX_ARCHITECTURES=arm64;x86_64"
  )
elif [ "$TARGET" = "iphonesimulator" ]; then
  NATIVE="iphonesimulator"
  DEPLOY="15.0"
  SIM_ARCH="$(uname -m)"
  COMMON_PLATFORM+=(
    "-DCMAKE_SYSTEM_NAME=iOS"
    "-DCMAKE_OSX_SYSROOT=$TARGET"
    "-DCMAKE_OSX_ARCHITECTURES=$SIM_ARCH"
    "-DCMAKE_OSX_DEPLOYMENT_TARGET=$DEPLOY"
    "-DCMAKE_XCODE_ATTRIBUTE_CODE_SIGNING_ALLOWED=NO"
  )
else
  NATIVE="iphoneos"
  DEPLOY="15.0"
  COMMON_PLATFORM+=(
    "-DCMAKE_SYSTEM_NAME=iOS"
    "-DCMAKE_OSX_SYSROOT=$TARGET"
    "-DCMAKE_OSX_ARCHITECTURES=arm64"
    "-DCMAKE_OSX_DEPLOYMENT_TARGET=$DEPLOY"
    "-DCMAKE_XCODE_ATTRIBUTE_CODE_SIGNING_ALLOWED=NO"
  )
fi

SYSROOT="$(xcrun --sdk "$NATIVE" --show-sdk-path)"
echo "Building EXReader SDK $SDK_VERSION for $TARGET ($NATIVE, deployment $DEPLOY)"

cmake -S "$ROOT" -B "$BUILD/sdk" \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX="$PREFIX" \
  -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
  -DEXR_BUILD_TESTS=OFF \
  -DEXR_BUILD_TOOLS=OFF \
  -DEXR_BUILD_JNI=OFF \
  -DEXR_ENABLE_AAC=OFF \
  -DEXR_INSTALL_EXAMPLES=OFF \
  -DEXR_INSTALL_DOCS=OFF \
  "${COMMON_PLATFORM[@]}"
cmake --build "$BUILD/sdk" --parallel 4
cmake --install "$BUILD/sdk"

if [ ! -f "$PREFIX/include/exreader.h" ] || [ ! -f "$PREFIX/lib/libexreader.dylib" ]; then
  echo "Installed EXReader SDK is incomplete at $PREFIX" >&2
  exit 1
fi

PRODUCT_COMMON=(
  "-DCMAKE_BUILD_TYPE=Release"
  "-DCMAKE_INSTALL_PREFIX=$PREFIX"
  "-DCMAKE_PREFIX_PATH=$PREFIX"
  "-DEXR_SDK=$PREFIX"
  "-DEXR_SDK_VERSION=$SDK_VERSION"
  "-DREADER_PRODUCT_PREFIX=$PREFIX"
  "-DEXR_READER_SELECTOR_BYTES_CANDIDATE=OFF"
  "-DLIBXML2_INCLUDE_DIR=$SYSROOT/usr/include/libxml2"
  "-DLIBXML2_LIBRARY=$SYSROOT/usr/lib/libxml2.tbd"
)
PRODUCT_COMMON+=("${COMMON_PLATFORM[@]}")

for package in EXReader EXReaderProductCatalog EXReaderRevisions EXReaderCommands \
  EXReaderWebDAV EXReaderSync EXReaderSession EXReaderCredentials EXReaderReadingState \
  EXReaderSearch EXReaderNavigation EXReaderReadingCommands EXReaderAnnotationView; do
  PRODUCT_COMMON+=("-D${package}_DIR=$PREFIX/lib/cmake/$package")
done

build_module() {
  local name="$1"
  shift
  local relative="$1"
  shift
  local directory="$BUILD/modules/$name"
  mkdir -p "$directory"
  echo "==> building product module $name"
  cmake -S "$ROOT/$relative" -B "$directory" "${PRODUCT_COMMON[@]}" "$@"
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

for library in libexreader.dylib libreader_reading_commands.a libreader_annotation_view.a \
  libreader_navigation.a libreader_search.a libreader_session.a libreader_sync.a \
  libexr_webdav.a libreader_commands.a libreader_reading_state_codec.a \
  libreader_revisions.a libreader_revision_hash.a libreader_catalog.a \
  libreader_catalog_sqlite.a libexr_credentials.a; do
  if [ ! -f "$PREFIX/lib/$library" ]; then
    echo "Missing installed Apple product library: $PREFIX/lib/$library" >&2
    exit 1
  fi
done

echo "Installed SDK $SDK_VERSION and Apple product modules at $PREFIX"
