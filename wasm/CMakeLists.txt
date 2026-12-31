cmake_minimum_required(VERSION 3.24)
project(EXReaderPlayground LANGUAGES C)
if(NOT EMSCRIPTEN)
  message(FATAL_ERROR "Configure with emcmake cmake -S wasm -B build/wasm -G Ninja")
endif()
set(CMAKE_BUILD_TYPE Release CACHE STRING "" FORCE)
foreach(feature AUDIO MP3 AAC LIBRARY TEXT_INDEX DOCX_EDIT DOCUMENT_EXPORT
    OPDS POWERPOINT SEVENZ IMAGE_WEBP IMAGE_TIFF IMAGE_AVIF LCP)
  set(EXR_ENABLE_${feature} OFF CACHE BOOL "" FORCE)
endforeach()
foreach(feature TESTS TOOLS SHARED_COMPAT TEXT_INDEX FUZZ JNI MANIFEST)
  set(EXR_BUILD_${feature} OFF CACHE BOOL "" FORCE)
endforeach()
foreach(feature PDF PDF_EDIT PDF_CRYPTO ICC PDF_JPX)
  set(EXR_ENABLE_${feature} ON CACHE BOOL "" FORCE)
endforeach()
# The host supplies the document fallback through web_font().
set(EXR_PDF_EMBED_ANNOTATION_FONT OFF CACHE BOOL "" FORCE)
add_subdirectory(.. engine EXCLUDE_FROM_ALL)
target_compile_definitions(exr_base_objects PRIVATE _POSIX_C_SOURCE=200809L)
set_property(SOURCE "${CMAKE_CURRENT_SOURCE_DIR}/../src/icc.c"
  TARGET_DIRECTORY exr_graphics_objects APPEND PROPERTY COMPILE_DEFINITIONS EXR_WEB_PROFILE=1)

# The toolchain already requires Python. Generate this private header from
# the checked-in font facts, without downloading fonts or CMaps.
find_package(Python3 REQUIRED COMPONENTS Interpreter)
set(name_header "${CMAKE_CURRENT_BINARY_DIR}/generated/exr_web_pdf_font_data.h")
add_custom_command(OUTPUT "${name_header}"
  COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/../tools/pack_pdf_names.py"
    "${CMAKE_CURRENT_SOURCE_DIR}/../src/pdf_font_data.h" "${name_header}"
  DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/../tools/pack_pdf_names.py"
          "${CMAKE_CURRENT_SOURCE_DIR}/../src/pdf_font_data.h"
  VERBATIM)
function(pack_table target input unit owner)
  set(header "${CMAKE_CURRENT_BINARY_DIR}/generated/exr_web_${target}.h")
  add_custom_command(OUTPUT "${header}"
    COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/../tools/pack_pdf_tables.py"
      "${target}" "${CMAKE_CURRENT_SOURCE_DIR}/../src/${input}" "${header}"
    DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/../tools/pack_pdf_tables.py"
            "${CMAKE_CURRENT_SOURCE_DIR}/../src/${input}"
    VERBATIM)
  set_property(SOURCE "${CMAKE_CURRENT_SOURCE_DIR}/../src/${unit}"
    TARGET_DIRECTORY ${owner} APPEND PROPERTY COMPILE_DEFINITIONS EXR_WEB_PACKED_TABLES=1)
  set(${target}_header "${header}" PARENT_SCOPE)
endfunction()
pack_table(cjk pdf_cmap_cjk.c pdf_cmap_cjk.c exr_pdf_objects)
pack_table(prep pdf_saslprep_data.h pdf_crypto.c exr_pdf_objects)
pack_table(cmyk profiles/default_cmyk.icc.zlib icc.c exr_graphics_objects)
add_custom_target(exr_web_glyphs DEPENDS "${name_header}" "${cjk_header}" "${prep_header}" "${cmyk_header}")
add_dependencies(exr_graphics_objects exr_web_glyphs)
target_include_directories(exr_graphics_objects PRIVATE "${CMAKE_CURRENT_BINARY_DIR}/generated")
add_dependencies(exr_pdf_objects exr_web_glyphs)
target_include_directories(exr_pdf_objects PRIVATE "${CMAKE_CURRENT_BINARY_DIR}/generated")
set_property(SOURCE "${CMAKE_CURRENT_SOURCE_DIR}/../src/pdf_encoding.c"
  TARGET_DIRECTORY exr_pdf_objects APPEND PROPERTY COMPILE_DEFINITIONS EXR_WEB_PACKED_GLYPHS=1)

# Compact the PDF interpreter and its private dependencies.
foreach(lib freetype miniz expat exr_crypto exr_lcms exr_jpx
    exr_base_objects exr_text_objects exr_doc_objects exr_layout_objects exr_formats_objects exr_pdf_edit_objects exr_pdf_objects)
  target_compile_options(${lib} PRIVATE -Oz)
endforeach()
# Cross-module dead code elimination removes unused codec features. Keep
# the reader and its Asyncify call graph in separate compilation units.
foreach(codec freetype miniz expat exr_crypto exr_lcms exr_jpx)
  target_compile_options(${codec} PRIVATE -flto)
endforeach()
# Use size-aware optimization for graphics loops. Keep canvas dispatch,
# path setup and decoding at -Oz and leave the ICC hot loops below intact.
target_compile_options(exr_graphics_objects PRIVATE -Os)
set_source_files_properties(
  "${CMAKE_CURRENT_SOURCE_DIR}/../src/canvas.c"
  "${CMAKE_CURRENT_SOURCE_DIR}/../src/curves.c"
  "${CMAKE_CURRENT_SOURCE_DIR}/../src/images.c"
  "${CMAKE_CURRENT_SOURCE_DIR}/../src/dash.c"
  "${CMAKE_CURRENT_SOURCE_DIR}/../src/stroke.c"
  "${CMAKE_CURRENT_SOURCE_DIR}/../src/image_formats.c"
  TARGET_DIRECTORY exr_graphics_objects PROPERTIES COMPILE_OPTIONS -Oz)
# Avoid expanding the ICC wrapper while keeping the hot profile
# interpolation and gamma loops at -O3.
set_source_files_properties("${CMAKE_CURRENT_SOURCE_DIR}/../src/icc.c"
  TARGET_DIRECTORY exr_graphics_objects PROPERTIES COMPILE_OPTIONS -O2)
get_target_property(lcms_units exr_lcms SOURCES)
list(FILTER lcms_units INCLUDE REGEX "/cms(gamma|intrp)[.]c$")
set_property(SOURCE ${lcms_units} TARGET_DIRECTORY exr_lcms APPEND PROPERTY COMPILE_OPTIONS -O3)
# The native build raises the form and annotation writer to -O2, which would
# override the -Oz above. It has no pixel loops, so compact it here as well.
set_source_files_properties("${CMAKE_CURRENT_SOURCE_DIR}/../src/pdf_write.c"
  TARGET_DIRECTORY exr_pdf_edit_objects PROPERTIES COMPILE_OPTIONS -Oz)
# Keep range-reader rewind working across indirect fetches. With -Oz,
# Emscripten 4.0.21 traps in read_section during a range-reader rewind.
set_source_files_properties(
  "${CMAKE_CURRENT_SOURCE_DIR}/../src/pdf_objects.c"
  "${CMAKE_CURRENT_SOURCE_DIR}/../src/pdf_softmask.c"
  "${CMAKE_CURRENT_SOURCE_DIR}/../src/pdf_image.c"
  TARGET_DIRECTORY exr_pdf_objects PROPERTIES COMPILE_OPTIONS -Os)

# Several unrelated objects have a static lookup(). Give only the range
# cache a stable name so the link does not depend on numbered suffixes.
set_property(SOURCE "${CMAKE_CURRENT_SOURCE_DIR}/../src/pdf_stream_source.c"
  TARGET_DIRECTORY exr_pdf_objects APPEND PROPERTY COMPILE_DEFINITIONS lookup=exr_web_chunk)

# Binaryen follows direct calls. Mark the indirect calls that can reach
# read_source or progress after inlining in Emscripten 4.0.21. Recheck
# with ASYNCIFY_ADVISE and test_wasm_streaming.mjs when changing flags.
set(asyncify_dispatch
  # Source.read and PDF ranges.window/read, including indirect stream lengths
  exr_web_chunk load_object indirect read_section stream_xref stream_payload
  # Progress and lazy page providers (draw and metadata can be inlined)
  exr_control_poll ensure_geometry web_text fixed_render web_inspect web_layer
  # Operator visitors and paint callbacks can still fetch resources
  syntax_ops pattern_op content_operation show stream_scope path_event clip_bounds collect_text exr_pdf_shading_draw)
list(JOIN asyncify_dispatch "," asyncify_dispatch)

add_executable(exreader_web bridge.c)
target_compile_options(exreader_web PRIVATE -Oz)
target_link_libraries(exreader_web PRIVATE EXReader::exr_pdf_edit EXReader::exr_pdf)
target_link_options(exreader_web PRIVATE -Oz -flto --no-entry -sMODULARIZE -sEXPORT_ES6
  # Compact repeated control flow after the Asyncify transformation.
  "-sBINARYEN_EXTRA_PASSES=-Oz,merge-similar-functions"
  -sEXPORT_NAME=createEXReader -sENVIRONMENT=web,worker,node -sALLOW_MEMORY_GROWTH -sABORTING_MALLOC=0
  -sMAXIMUM_MEMORY=536870912 -sSTACK_SIZE=2097152 -sFILESYSTEM=0
  -sASYNCIFY -sASYNCIFY_STACK_SIZE=1048576
  -sASYNCIFY_IMPORTS=__asyncjs__fetch_range,__asyncjs__yield_worker
  -sASYNCIFY_IGNORE_INDIRECT=1 "-sASYNCIFY_ADD=${asyncify_dispatch}"
  # Cancellation reads a flag. Editing operates on materialized bytes.
  -sASYNCIFY_REMOVE=exr_control_cancel,web_edit,web_edit_fields
  "-sEXPORTED_FUNCTIONS=['_malloc','_free']" "-sEXPORTED_RUNTIME_METHODS=['HEAPU8','UTF8ToString','ccall']")
set_target_properties(exreader_web PROPERTIES OUTPUT_NAME exreader SUFFIX ".js")

# Keep the per-pixel shading loops optimized within the web size budget.
set_source_files_properties("${CMAKE_CURRENT_SOURCE_DIR}/../src/pdf_shading.c"
  TARGET_DIRECTORY exr_pdf_objects PROPERTIES COMPILE_OPTIONS -Os)
set_source_files_properties("${CMAKE_CURRENT_SOURCE_DIR}/../src/pdf_shading_mesh.c"
  TARGET_DIRECTORY exr_pdf_objects PROPERTIES COMPILE_OPTIONS -O2)
