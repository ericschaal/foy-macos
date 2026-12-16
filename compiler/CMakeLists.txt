cmake_minimum_required(VERSION 3.18)
project(UnityMacTools LANGUAGES C CXX OBJC OBJCXX)

if(NOT CMAKE_RUNTIME_OUTPUT_DIRECTORY)
    set(CMAKE_RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")
endif()
set(HLSLCC_LIBRARY_SHARED OFF CACHE BOOL "" FORCE)
add_subdirectory(vendor/hlslcc EXCLUDE_FROM_ALL)
add_subdirectory(graphics)
