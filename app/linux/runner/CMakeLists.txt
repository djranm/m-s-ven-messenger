cmake_minimum_required(VERSION 3.13)
project(runner LANGUAGES CXX)

# Define the application target. To change its name, change BINARY_NAME in the
# top-level CMakeLists.txt, not the value here, or `flutter run` will no longer
# work.
#
# Any new source files that you add to the application should be added here.
add_executable(${BINARY_NAME}
  "main.cc"
  "my_application.cc"
  "idle_monitor.cc"
  "${FLUTTER_MANAGED_DIR}/generated_plugin_registrant.cc"
)

# OS-wide idle time on Wayland (idle_monitor.cc) via ext-idle-notify-v1. The
# protocol glue was generated with wayland-scanner 1.26 from wayland-protocols'
# staging/ext-idle-notify/ext-idle-notify-v1.xml and is checked in, so neither
# the scanner nor a recent wayland-protocols is needed to build.
pkg_check_modules(WAYLAND_CLIENT IMPORTED_TARGET wayland-client)
pkg_check_modules(GDK_WAYLAND gdk-wayland-3.0)
if(WAYLAND_CLIENT_FOUND AND GDK_WAYLAND_FOUND)
  enable_language(C)
  target_sources(${BINARY_NAME} PRIVATE "ext-idle-notify-v1-protocol.c")
  target_compile_definitions(${BINARY_NAME} PRIVATE MSV_HAVE_WAYLAND_IDLE)
  target_link_libraries(${BINARY_NAME} PRIVATE PkgConfig::WAYLAND_CLIENT)
endif()

# Apply the standard set of build settings. This can be removed for applications
# that need different build settings.
apply_standard_settings(${BINARY_NAME})

# Add preprocessor definitions for the application ID.
add_definitions(-DAPPLICATION_ID="${APPLICATION_ID}")

# Add dependency libraries. Add any application-specific dependencies here.
target_link_libraries(${BINARY_NAME} PRIVATE flutter)
target_link_libraries(${BINARY_NAME} PRIVATE PkgConfig::GTK)

target_include_directories(${BINARY_NAME} PRIVATE "${CMAKE_SOURCE_DIR}")

# musl hosts (e.g. Chimera, Alpine): provide the glibc-only symbols and the
# glibc locale_t layout the prebuilt engine expects (see musl_compat.cc),
# export them to it, and give threads glibc-sized
# default stacks (musl defaults to 128 KiB, too small for the Dart UI thread;
# musl takes the default from PT_GNU_STACK's size).
include(CheckCXXSourceCompiles)
check_cxx_source_compiles("
#include <cstdlib>
#ifndef __GLIBC__
#error not glibc
#endif
int main() { return 0; }" MSV_HOST_IS_GLIBC)
if(NOT MSV_HOST_IS_GLIBC)
  target_sources(${BINARY_NAME} PRIVATE "musl_compat.cc")
  target_link_libraries(${BINARY_NAME} PRIVATE ${CMAKE_DL_LIBS})
  target_link_options(${BINARY_NAME} PRIVATE
    "-Wl,--export-dynamic-symbol=strtoll_l"
    "-Wl,--export-dynamic-symbol=strtoull_l"
    "-Wl,--export-dynamic-symbol=newlocale"
    "-Wl,--export-dynamic-symbol=duplocale"
    "-Wl,-z,stack-size=8388608")
endif()
