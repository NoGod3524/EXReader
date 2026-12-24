# SPDX-License-Identifier: MIT
cmake_minimum_required(VERSION 3.21)
project(EXReaderPortableSync2 VERSION 2.0.0 LANGUAGES CXX)

add_library(exreader2_portable_sync STATIC
  src/sync_json.cpp
  src/portable_sync.cpp)
target_include_directories(exreader2_portable_sync PUBLIC
  $<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/include>
  $<INSTALL_INTERFACE:include>)
target_compile_features(exreader2_portable_sync PUBLIC cxx_std_20)
set_target_properties(exreader2_portable_sync PROPERTIES
  CXX_EXTENSIONS OFF
  POSITION_INDEPENDENT_CODE ON)
if(WIN32)
  target_link_libraries(exreader2_portable_sync PUBLIC bcrypt)
endif()
if(MSVC)
  target_compile_options(exreader2_portable_sync PRIVATE /W4 /WX /utf-8)
else()
  target_compile_options(exreader2_portable_sync PRIVATE -Wall -Wextra -Wpedantic -Werror)
endif()

if(NOT TARGET exreader2_core)
  set(EXR_CLIENTS2_BUILD_TESTS OFF CACHE BOOL "" FORCE)
  add_subdirectory("${CMAKE_CURRENT_SOURCE_DIR}/../clients2"
                   "${CMAKE_CURRENT_BINARY_DIR}/clients2")
endif()

add_library(exreader2_portable_sync_clients2 STATIC
  src/clients2_sync_adapter.cpp)
target_include_directories(exreader2_portable_sync_clients2 PUBLIC
  $<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/include>
  $<INSTALL_INTERFACE:include>)
target_link_libraries(exreader2_portable_sync_clients2 PUBLIC
  exreader2_portable_sync
  exreader2_core)
target_compile_features(exreader2_portable_sync_clients2 PUBLIC cxx_std_20)
set_target_properties(exreader2_portable_sync_clients2 PROPERTIES
  CXX_EXTENSIONS OFF
  POSITION_INDEPENDENT_CODE ON)
if(MSVC)
  target_compile_options(exreader2_portable_sync_clients2 PRIVATE /W4 /WX /utf-8)
else()
  target_compile_options(exreader2_portable_sync_clients2 PRIVATE -Wall -Wextra -Wpedantic -Werror)
endif()

option(EXR_PORTABLE_SYNC2_BUILD_TESTS "Build EXReader portable sync v2 tests" ON)
if(EXR_PORTABLE_SYNC2_BUILD_TESTS)
  enable_testing()
  add_executable(exreader2-portable-sync-tests tests/portable_sync_tests.cpp)
  target_link_libraries(exreader2-portable-sync-tests PRIVATE
    exreader2_portable_sync_clients2)
  target_compile_features(exreader2-portable-sync-tests PRIVATE cxx_std_20)
  if(MSVC)
    target_compile_options(exreader2-portable-sync-tests PRIVATE /W4 /WX /utf-8)
  else()
    target_compile_options(exreader2-portable-sync-tests PRIVATE -Wall -Wextra -Wpedantic -Werror)
  endif()
  add_test(NAME exreader2-portable-sync-tests COMMAND exreader2-portable-sync-tests)

  if(WIN32)
    get_filename_component(_exr_desktop2_dir "${CMAKE_CURRENT_SOURCE_DIR}/../desktop2" ABSOLUTE)
    get_filename_component(_exr_engine_include "${CMAKE_CURRENT_SOURCE_DIR}/../../../include" ABSOLUTE)
    if(EXISTS "${_exr_desktop2_dir}/src/sync.cpp"
       AND EXISTS "${_exr_desktop2_dir}/src/notes.cpp"
       AND EXISTS "${_exr_engine_include}/exr/pdf.h")
      add_executable(exreader2-win-interop-tests
        tests/win_interop_tests.cpp
        "${_exr_desktop2_dir}/src/sync.cpp"
        "${_exr_desktop2_dir}/src/notes.cpp")
      target_include_directories(exreader2-win-interop-tests PRIVATE
        "${_exr_desktop2_dir}/src"
        "${_exr_engine_include}")
      target_link_libraries(exreader2-win-interop-tests PRIVATE
        exreader2_portable_sync_clients2
        bcrypt
        advapi32
        ole32)
      target_compile_features(exreader2-win-interop-tests PRIVATE cxx_std_20)
      target_compile_definitions(exreader2-win-interop-tests PRIVATE
        NOMINMAX WIN32_LEAN_AND_MEAN UNICODE _UNICODE _WIN32_WINNT=0x0A00 WINVER=0x0A00)
      if(MSVC)
        target_compile_options(exreader2-win-interop-tests PRIVATE /W4 /utf-8)
      else()
        target_compile_options(exreader2-win-interop-tests PRIVATE
          -Wall -Wextra -Wpedantic -finput-charset=UTF-8 -fexec-charset=UTF-8)
      endif()
      add_test(NAME exreader2-win-interop-tests COMMAND exreader2-win-interop-tests)
    endif()
  endif()
endif()
