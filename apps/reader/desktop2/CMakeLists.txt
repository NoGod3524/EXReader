# SPDX-License-Identifier: MIT
cmake_minimum_required(VERSION 3.21)
project(EXReaderDesktop VERSION 2.0.0 LANGUAGES CXX RC)

if(NOT MINGW OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8 OR NOT CMAKE_CXX_COMPILER_ID STREQUAL "GNU")
    message(FATAL_ERROR "Use the native x86_64 MinGW-w64 GCC toolchain (UCRT).")
endif()

set(root "${CMAKE_CURRENT_SOURCE_DIR}")
get_filename_component(engine "${root}/../../.." ABSOLUTE)
set(EXR_DESKTOP_SDK "" CACHE FILEPATH "Path to matching x64 libexreader.dll")
set(EXR_DESKTOP_FONTS "" CACHE PATH "Optional directory of licensed fallback fonts and notices")
set(EXR_DESKTOP_LICENSES "" CACHE PATH "Optional SDK licenses directory")
set(sdk "${EXR_DESKTOP_SDK}")
if(NOT EXISTS "${sdk}" OR NOT EXISTS "${engine}/include/exr/pdf.h")
    message(FATAL_ERROR "Pass -DEXR_DESKTOP_SDK=<absolute path to libexreader.dll> from this SDK revision")
endif()
file(GLOB icons CONFIGURE_DEPENDS "${root}/../file-icons/ico/*.ico")

# GNU ld can link the PE export table directly. The loader will request the
# exact DLL name from its export directory, even when launched in another CWD.
add_library(EXReaderSDK SHARED IMPORTED)
set_target_properties(EXReaderSDK PROPERTIES IMPORTED_LOCATION "${sdk}" IMPORTED_IMPLIB "${sdk}")

add_executable(EXReader WIN32
    src/main.cpp src/check.cpp src/check_flow.cpp src/check_notes.cpp src/check_comic.cpp src/window.cpp src/paint.cpp
    src/model.cpp src/reader.cpp src/drawing.cpp src/library.cpp src/shelf.cpp src/cover_editor.cpp
    src/flow_style.cpp src/flow.cpp src/typo_ui.cpp src/notes.cpp src/notes_ui.cpp
    src/comic.cpp src/comic_archive.cpp src/comic_ui.cpp src/stats.cpp src/stats_ui.cpp src/check_stats.cpp
    src/sync.cpp src/sync_dav.cpp src/sync_ui.cpp src/check_sync.cpp src/app.rc
    src/enhance.cpp src/speech.cpp src/translate.cpp src/media_ui.cpp src/check_media.cpp
    src/opds_desktop.h src/opds_desktop.cpp src/opds_desktop_net.cpp src/opds_desktop_ui.cpp src/check_opds.cpp
    src/app.h src/reader.h src/epub.h src/design.h src/drawing.h src/library.h src/flow_style.h src/notes.h src/comic.h src/stats.h src/sync.h
    src/enhance.h src/speech.h src/translate.h)
target_compile_features(EXReader PRIVATE cxx_std_20)
target_compile_definitions(EXReader PRIVATE NOMINMAX WIN32_LEAN_AND_MEAN
    UNICODE _UNICODE _WIN32_WINNT=0x0A00 WINVER=0x0A00)
target_compile_options(EXReader PRIVATE
    "$<$<AND:$<CONFIG:Release>,$<COMPILE_LANGUAGE:CXX>>:-O2;-fno-align-functions;-fno-align-jumps;-fno-align-labels;-fno-align-loops>"
    "$<$<COMPILE_LANGUAGE:CXX>:-Wall;-Wextra;-Wpedantic;-finput-charset=UTF-8;-fexec-charset=UTF-8;-fno-ident>")
target_include_directories(EXReader PRIVATE "${root}" "${engine}/include" "${root}/src")
set_source_files_properties(src/app.rc PROPERTIES OBJECT_DEPENDS
    "${root}/src/app.manifest;${root}/assets/EXReader.ico;${icons}")

# Keep the application-specific PerMonitorV2 manifest. GCC 16 also inserts
# default-manifest.o in its endfile specs, duplicating RT_MANIFEST ID 1.
target_link_options(EXReader PRIVATE "-specs=${root}/src/windows.specs"
    -static -static-libgcc -static-libstdc++ -municode -Wl,--no-insert-timestamp
    "$<$<CONFIG:Release>:-s>")
target_link_libraries(EXReader PRIVATE EXReaderSDK d2d1 dwrite windowscodecs dwmapi
    comctl32 shell32 shlwapi ole32 uuid comdlg32 gdi32 user32 imm32 uxtheme
    winhttp xmllite bcrypt crypt32 advapi32 ws2_32 oleaut32 sapi)
set_target_properties(EXReader PROPERTIES CXX_EXTENSIONS OFF
    RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin" LINK_DEPENDS "${root}/src/windows.specs")
add_custom_target(package_reader ALL
    COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${sdk}" "${root}/README.md" "$<TARGET_FILE_DIR:EXReader>"
    COMMAND "${CMAKE_COMMAND}" -E copy_directory "${root}/assets" "$<TARGET_FILE_DIR:EXReader>/assets"
    COMMAND "${CMAKE_COMMAND}" -E make_directory "$<TARGET_FILE_DIR:EXReader>/licenses" "$<TARGET_FILE_DIR:EXReader>/assets/fonts"
    COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${engine}/bindings/assets/NotoSans-Regular.ttf" "${engine}/bindings/assets/NotoSans-OFL.txt" "$<TARGET_FILE_DIR:EXReader>/assets/fonts"
    COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${engine}/LICENSE" "${engine}/THIRD_PARTY_NOTICES.md" "$<TARGET_FILE_DIR:EXReader>/licenses"
    COMMAND "${CMAKE_COMMAND}" -E copy_directory "${root}/../file-icons/ico" "$<TARGET_FILE_DIR:EXReader>/assets/file-icons"
    DEPENDS EXReader COMMENT "Staging EXReader, fonts, reading guide and licenses"
    VERBATIM)

foreach(dir IN ITEMS FONTS LICENSES)
    if(EXR_DESKTOP_${dir})
        if(dir STREQUAL "FONTS")
            set(subdir "assets/fonts")
        else()
            set(subdir "licenses")
        endif()
        add_custom_command(TARGET package_reader POST_BUILD
            COMMAND "${CMAKE_COMMAND}" -E copy_directory "${EXR_DESKTOP_${dir}}" "$<TARGET_FILE_DIR:EXReader>/${subdir}" VERBATIM)
    endif()
endforeach()
