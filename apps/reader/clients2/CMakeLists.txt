# SPDX-License-Identifier: MIT
cmake_minimum_required(VERSION 3.21)
project(EXReaderClients2 VERSION 2.0.0 LANGUAGES CXX)

add_library(exreader2_core STATIC
  src/json.cpp
  src/client_core.cpp)
target_include_directories(exreader2_core PUBLIC
  $<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/include>
  $<INSTALL_INTERFACE:include>)
target_compile_features(exreader2_core PUBLIC cxx_std_20)
set_target_properties(exreader2_core PROPERTIES CXX_EXTENSIONS OFF POSITION_INDEPENDENT_CODE ON)
if(MSVC)
  target_compile_options(exreader2_core PRIVATE /W4 /WX /utf-8)
else()
  target_compile_options(exreader2_core PRIVATE -Wall -Wextra -Wpedantic -Werror)
endif()

install(TARGETS exreader2_core ARCHIVE DESTINATION lib)
install(FILES include/exreader2/client_core.h DESTINATION include/exreader2)

option(EXR_CLIENTS2_BUILD_TESTS "Build portable EXReader 2.0 client core tests" ON)
if(EXR_CLIENTS2_BUILD_TESTS)
  enable_testing()
  add_executable(exreader2-core-tests tests/core_tests.cpp)
  target_link_libraries(exreader2-core-tests PRIVATE exreader2_core)
  target_compile_features(exreader2-core-tests PRIVATE cxx_std_20)
  if(MSVC)
    target_compile_options(exreader2-core-tests PRIVATE /W4 /WX /utf-8)
  else()
    target_compile_options(exreader2-core-tests PRIVATE -Wall -Wextra -Wpedantic -Werror)
  endif()
  add_test(NAME exreader2-core-tests COMMAND exreader2-core-tests)
endif()
