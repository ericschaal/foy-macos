cmake_minimum_required(VERSION 3.18)
project(UnityPortProbes LANGUAGES OBJCXX)

# Profiles select which middleware checks run on the installed shaders.
foreach(probe metal_audit dispatch crest fft)
    add_executable(${probe} "compatibility/${probe}.mm")
    set_target_properties(${probe} PROPERTIES OBJCXX_STANDARD 17 OBJCXX_STANDARD_REQUIRED YES)
    target_compile_options(${probe} PRIVATE -fobjc-arc -mcpu=apple-m1)
    target_link_libraries(${probe} PRIVATE "-framework Foundation" "-framework Metal")
endforeach()
