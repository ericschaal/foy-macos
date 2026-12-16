cmake_minimum_required(VERSION 3.18)
project(UnityMacTools LANGUAGES C CXX OBJC)

# Reuse the standalone native tools. None needs a player or game to build.
add_subdirectory(../graphics graphics)
add_executable(check-links ../graphics/links.m)
set_target_properties(check-links PROPERTIES
    RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/../bin")
target_compile_options(check-links PRIVATE -fobjc-arc)
target_link_libraries(check-links PRIVATE "-framework Foundation" "-framework Metal")
