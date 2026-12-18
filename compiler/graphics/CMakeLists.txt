add_executable(unity-hlslcc translate.cpp)
target_compile_features(unity-hlslcc PRIVATE cxx_std_17)
target_link_libraries(unity-hlslcc PRIVATE hlslcc)

add_executable(check check.m)
add_executable(check-links links.m)

# Offscreen probes are only needed for the hardware tests.
add_executable(shader_readback EXCLUDE_FROM_ALL tests/shader_readback.m)
add_executable(proton_readback EXCLUDE_FROM_ALL tests/proton_readback.m)
add_executable(sampler_readback EXCLUDE_FROM_ALL tests/sampler_readback.m)
add_executable(storage_readback EXCLUDE_FROM_ALL tests/storage_readback.mm)
set_target_properties(storage_readback PROPERTIES OBJCXX_STANDARD 17 OBJCXX_STANDARD_REQUIRED YES)
foreach(tool check check-links shader_readback proton_readback sampler_readback storage_readback)
    target_compile_options(${tool} PRIVATE -fobjc-arc)
    target_link_libraries(${tool} PRIVATE "-framework Foundation" "-framework Metal")
endforeach()
