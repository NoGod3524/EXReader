cmake_minimum_required(VERSION 3.24)
project(EXReaderHost LANGUAGES C)
find_package(EXReader CONFIG REQUIRED)
add_executable(reader main.c)
target_link_libraries(reader PRIVATE EXReader::exreader)
add_custom_command(TARGET reader POST_BUILD
  COMMAND ${CMAKE_COMMAND} -E copy_if_different "$<TARGET_FILE:EXReader::exreader>" "$<TARGET_FILE_DIR:reader>")
