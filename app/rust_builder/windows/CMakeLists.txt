# Windows build of the msv_bridge FFI plugin: builds the Rust library with cargo
# (see ../cmake/msv_bridge.cmake; the default host target is
# x86_64-pc-windows-msvc) and bundles msv_bridge.dll next to the executable,
# where flutter_rust_bridge loads it from.
cmake_minimum_required(VERSION 3.17)

set(PROJECT_NAME "msv_bridge")
project(${PROJECT_NAME} LANGUAGES NONE)

include("${CMAKE_CURRENT_SOURCE_DIR}/../cmake/msv_bridge.cmake")
msv_bridge_cargo_build("msv_bridge.dll")

set(msv_bridge_bundled_libraries "${MSV_BRIDGE_LIBRARY}" PARENT_SCOPE)
