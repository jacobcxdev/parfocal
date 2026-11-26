cmake_minimum_required(VERSION 3.24)
project(parfocal_d3d12 LANGUAGES CXX)

find_program(DXC dxc HINTS
    "[HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Windows Kits\\Installed Roots;KitsRoot10]/bin/${CMAKE_VS_WINDOWS_TARGET_PLATFORM_VERSION}/x64"
    REQUIRED)
execute_process(COMMAND "${DXC}" --version OUTPUT_VARIABLE dxc_version
    OUTPUT_STRIP_TRAILING_WHITESPACE COMMAND_ERROR_IS_FATAL ANY)
file(CONFIGURE OUTPUT "${CMAKE_CURRENT_BINARY_DIR}/compiler_version.h"
    CONTENT "constexpr char dxc_version[] = R\"DXC(@dxc_version@)DXC\";\n" @ONLY)

set(shader_header "${CMAKE_CURRENT_BINARY_DIR}/ballot.dxil.h")
add_custom_command(OUTPUT "${shader_header}"
    COMMAND "${DXC}" -nologo -WX -T cs_6_6 -E main -Fh "${shader_header}"
        -Vn ballot_dxil "${CMAKE_CURRENT_SOURCE_DIR}/ballot.hlsl"
    DEPENDS ballot.hlsl "${DXC}" VERBATIM)
add_executable(parfocal-d3d12 worker.cpp "${shader_header}")
target_compile_features(parfocal-d3d12 PRIVATE cxx_std_17)
target_include_directories(parfocal-d3d12 PRIVATE "${CMAKE_CURRENT_BINARY_DIR}")
target_compile_definitions(parfocal-d3d12 PRIVATE NOMINMAX)
target_link_libraries(parfocal-d3d12 PRIVATE d3d12 dxgi bcrypt)
