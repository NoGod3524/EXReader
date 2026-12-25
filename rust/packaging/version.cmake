# SPDX-License-Identifier: MIT
include(CMakePackageConfigHelpers)
set(CMAKE_SIZEOF_VOID_P 8)
write_basic_package_version_file("${OUTPUT}" VERSION "${SDK_VERSION}" COMPATIBILITY ExactVersion)
