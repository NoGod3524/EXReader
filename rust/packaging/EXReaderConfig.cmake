# SPDX-License-Identifier: MIT
if(NOT WIN32 OR NOT MSVC OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
  set(EXReader_FOUND FALSE)
  set(EXReader_NOT_FOUND_MESSAGE "This SDK requires an x64 MSVC host")
  return()
endif()
if(EXReader_FIND_COMPONENTS)
  set(EXReader_FOUND FALSE)
  set(EXReader_NOT_FOUND_MESSAGE "This package provides the aggregate EXReader::exreader target")
  return()
endif()
if(NOT TARGET EXReader::exreader)
  get_filename_component(_exr_root "${CMAKE_CURRENT_LIST_DIR}/../../.." ABSOLUTE)
  add_library(EXReader::exreader SHARED IMPORTED)
  set_target_properties(EXReader::exreader PROPERTIES
    IMPORTED_LOCATION "${_exr_root}/bin/exreader.dll"
    IMPORTED_IMPLIB "${_exr_root}/lib/exreader.lib"
    INTERFACE_INCLUDE_DIRECTORIES "${_exr_root}/include")
  unset(_exr_root)
endif()
