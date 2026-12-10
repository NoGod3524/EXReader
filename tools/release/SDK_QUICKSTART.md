# EXReader prebuilt C and C++ SDK

The ZIP contains the C11 headers, libraries and a CMake config. The Windows
SDK uses MSVC x64. The Unix SDKs target Linux x64 and macOS arm64. The SDK
keeps all public functions. The no-Perl build omits AVIF decoding.

From the extracted directory, open a sample PDF with three API calls.

```c
exr_fixed_open(path, NULL, &doc, &error);
exr_fixed_pages(doc, &page_count);
exr_fixed_free(doc);
```

The complete example checks the open result and supports Unicode paths.

**Windows** (x64 Native Tools Command Prompt)

```bat
cl /nologo /std:c11 /Iinclude examples\quickstart_3lines.c lib\exreader.lib shell32.lib /Febin\quickstart.exe
bin\quickstart.exe examples\bookmarks.pdf
```

If the SDK was built with MinGW, link with `gcc -std=c11 -Iinclude examples/quickstart_3lines.c -Llib -lexreader -lshell32 -o bin/quickstart.exe`.

**Linux** (extract with `unzip` to preserve the library links)

```sh
cc -std=c11 -Iinclude examples/quickstart_3lines.c -Llib -lexreader -Wl,-rpath,'$ORIGIN/lib' -o quickstart
./quickstart examples/bookmarks.pdf
```

**macOS** (extract with Archive Utility or `unzip`)

```sh
cc -std=c11 -Iinclude examples/quickstart_3lines.c -Llib -lexreader -Wl,-rpath,@loader_path/lib -o quickstart
./quickstart examples/bookmarks.pdf
```

For CMake, pass the extracted directory as `CMAKE_PREFIX_PATH` or its `cmake`
directory as `EXReader_DIR`. Link your target with `EXReader::exreader`.

```cmake
find_package(EXReader CONFIG REQUIRED)
add_executable(quickstart examples/quickstart_3lines.c)
target_link_libraries(quickstart PRIVATE EXReader::exreader)
if(WIN32)
  target_link_libraries(quickstart PRIVATE shell32)
  add_custom_command(TARGET quickstart POST_BUILD COMMAND ${CMAKE_COMMAND} -E copy_if_different
    $<TARGET_FILE:EXReader::exreader> $<TARGET_FILE_DIR:quickstart>)
endif()
```

The `examples` directory also includes a sample EPUB and the Noto Sans
fallback font. Open the EPUB with `exr_publication_open()` and paginate it
with `exr_session_create()` or `exr_publication_pager_create()`.
