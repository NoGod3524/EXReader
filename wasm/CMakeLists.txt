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
add_subdirectory(.. engine EXCLUDE_FROM_ALL)
target_compile_definitions(exr_base_objects PRIVATE _POSIX_C_SOURCE=200809L)
add_executable(exreader_web bridge.c)
target_link_libraries(exreader_web PRIVATE EXReader::exr_pdf_edit EXReader::exr_pdf)
target_link_options(exreader_web PRIVATE --no-entry -sMODULARIZE -sEXPORT_ES6
  -sEXPORT_NAME=createEXReader -sENVIRONMENT=web,worker,node -sALLOW_MEMORY_GROWTH -sABORTING_MALLOC=0
  -sMAXIMUM_MEMORY=536870912 -sSTACK_SIZE=2097152 -sFILESYSTEM=0
  -sASYNCIFY -sASYNCIFY_STACK_SIZE=1048576
  "-sEXPORTED_FUNCTIONS=['_malloc','_free']" "-sEXPORTED_RUNTIME_METHODS=['HEAPU8','UTF8ToString','ccall']")
set_target_properties(exreader_web PROPERTIES OUTPUT_NAME exreader SUFFIX ".js")
