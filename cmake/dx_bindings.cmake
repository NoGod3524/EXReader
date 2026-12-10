# SPDX-License-Identifier: MIT
if(NOT EXR_BUILD_SHARED_COMPAT OR NOT EXR_ENABLE_PDF)
  message(FATAL_ERROR "DX bindings require EXR_BUILD_SHARED_COMPAT=ON and EXR_ENABLE_PDF=ON")
endif()

add_library(exreader-outline SHARED bindings/python/pdf_outline.c)
target_include_directories(exreader-outline PRIVATE src)
target_link_libraries(exreader-outline PRIVATE exr_pdf)
set_target_properties(exreader-outline PROPERTIES C_VISIBILITY_PRESET hidden)

add_executable(exreader-node bindings/node/bridge.c)
target_link_libraries(exreader-node PRIVATE exreader)
if(WIN32)
  target_link_libraries(exreader-node PRIVATE shell32)
elseif(APPLE)
  set_target_properties(exreader-node PROPERTIES INSTALL_RPATH "@loader_path;@loader_path/../lib")
else()
  set_target_properties(exreader-node PROPERTIES INSTALL_RPATH "$ORIGIN;$ORIGIN/../lib")
endif()
if(MINGW)
  target_link_options(exreader-outline PRIVATE -static-libgcc -static)
  target_link_options(exreader-node PRIVATE -static-libgcc)
endif()
foreach(target exreader-outline exreader-node)
  if(MSVC)
    target_compile_options(${target} PRIVATE /W4)
  else()
    target_compile_options(${target} PRIVATE -Wall -Wextra -Wpedantic -Werror)
  endif()
endforeach()

install(TARGETS exreader-outline exreader-node
  RUNTIME DESTINATION bin COMPONENT DXBindings EXCLUDE_FROM_ALL
  LIBRARY DESTINATION lib COMPONENT DXBindings EXCLUDE_FROM_ALL)
