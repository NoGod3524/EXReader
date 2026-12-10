enable_language(RC)

add_library(exr-instant-engine STATIC engine.c pdf_outline.c)
target_include_directories(exr-instant-engine PRIVATE "${PROJECT_SOURCE_DIR}/src")
target_compile_definitions(exr-instant-engine PUBLIC UNICODE _UNICODE WIN32_LEAN_AND_MEAN _WIN32_WINNT=0x0A00)
target_link_libraries(exr-instant-engine PUBLIC exr_core exr_pdf psapi)

add_executable(exreader-instant-reader WIN32 window.c worker.c recent.c reader.rc)
set_target_properties(exreader-instant-reader PROPERTIES OUTPUT_NAME InstantReader)
target_include_directories(exreader-instant-reader PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}")
set_property(SOURCE reader.rc APPEND PROPERTY OBJECT_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/reader.manifest")
target_link_libraries(exreader-instant-reader PRIVATE exr-instant-engine
  comctl32 comdlg32 shell32 gdi32 msimg32 user32 uxtheme)
if(MSVC)
  target_link_options(exreader-instant-reader PRIVATE /MANIFEST:NO)
elseif(MINGW)
  target_link_options(exreader-instant-reader PRIVATE -municode -static)
  if(CMAKE_C_COMPILER_ID STREQUAL "GNU")
    # Some MinGW distributions add default-manifest.o next to our RT_MANIFEST.
    # Keep the compiler's CRT end files and omit only that fallback resource.
    execute_process(COMMAND "${CMAKE_C_COMPILER}" -dumpspecs OUTPUT_VARIABLE gcc_specs)
    string(REGEX MATCH "\\*endfile:\r?\n[^\r\n]*" endfile "${gcc_specs}")
    string(REPLACE "%{!shared:%:if-exists(default-manifest.o%s)}" "" reader_endfile "${endfile}")
    if(NOT reader_endfile STREQUAL endfile)
      set(reader_specs "${CMAKE_CURRENT_BINARY_DIR}/reader.specs")
      file(CONFIGURE OUTPUT "${reader_specs}" CONTENT "${reader_endfile}\n" @ONLY)
      target_link_options(exreader-instant-reader PRIVATE "-specs=${reader_specs}")
      set_property(TARGET exreader-instant-reader APPEND PROPERTY LINK_DEPENDS "${reader_specs}")
    endif()
  endif()
endif()

add_custom_command(TARGET exreader-instant-reader POST_BUILD
  COMMAND ${CMAKE_COMMAND} -E copy_if_different
    "${CMAKE_CURRENT_SOURCE_DIR}/Start-Instant-Reader.cmd" "$<TARGET_FILE_DIR:exreader-instant-reader>")
install(TARGETS exreader-instant-reader RUNTIME DESTINATION bin COMPONENT instant-reader EXCLUDE_FROM_ALL)
install(FILES Start-Instant-Reader.cmd DESTINATION bin COMPONENT instant-reader EXCLUDE_FROM_ALL)
install(FILES "${PROJECT_SOURCE_DIR}/LICENSE" "${PROJECT_SOURCE_DIR}/THIRD_PARTY_NOTICES.md"
  DESTINATION bin COMPONENT instant-reader EXCLUDE_FROM_ALL)

if(EXR_BUILD_TESTS)
  add_executable(exreader-instant-smoke smoke.c)
  target_link_libraries(exreader-instant-smoke PRIVATE exr-instant-engine)
  if(MINGW)
    target_link_options(exreader-instant-smoke PRIVATE -municode -static)
  endif()
  add_test(NAME instant-reader-engine COMMAND exreader-instant-smoke
    "${PROJECT_SOURCE_DIR}/tests/fixtures" "${CMAKE_CURRENT_BINARY_DIR}/outline-smoke.pdf")
  add_test(NAME instant-reader-launch COMMAND ${CMAKE_COMMAND}
    "-DREADER=$<TARGET_FILE:exreader-instant-reader>"
    "-DFIXTURES=${PROJECT_SOURCE_DIR}/tests/fixtures"
    "-DEVIDENCE=${CMAKE_CURRENT_BINARY_DIR}/launch"
    -P "${CMAKE_CURRENT_SOURCE_DIR}/verify_launch.cmake")
  set_tests_properties(instant-reader-engine instant-reader-launch PROPERTIES TIMEOUT 60 LABELS "instant-reader")
endif()
