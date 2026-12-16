enable_language(OBJCXX)

# Small native Metal readback programs for this adapter's SDKs and assets.
set(probes metal_audit dispatch crest fft)
foreach(probe IN LISTS probes)
    add_executable(${probe} "../../../compatibility/${probe}.mm")
    set_target_properties(${probe} PROPERTIES
        OBJCXX_STANDARD 17
        OBJCXX_STANDARD_REQUIRED YES
        RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/../bin")
    target_compile_options(${probe} PRIVATE -fobjc-arc -mcpu=apple-m1)
    target_link_libraries(${probe} PRIVATE "-framework Foundation" "-framework Metal")
endforeach()
add_custom_target(foy-checks DEPENDS ${probes})
