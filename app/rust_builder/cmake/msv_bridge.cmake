# Builds core/msv-bridge (Rust) with cargo for the Linux and Windows plugin
# builds and sets MSV_BRIDGE_LIBRARY to the resulting shared library, which the
# plugin hands to Flutter as `msv_bridge_bundled_libraries` (installed into
# the app bundle next to the other plugin libraries).
#
# cargo runs on every build (it is incremental). Debug builds use cargo's dev
# profile (dependencies are optimised, see core/Cargo.toml); Profile and
# Release use --release.
#
# Environment overrides:
#   MSV_CARGO            cargo executable (default: cargo from PATH or ~/.cargo/bin)
#   MSV_RUST_TARGET      Rust target triple (default: the host's; linux-arm64
#                        cross builds use aarch64-unknown-linux-gnu)
#   MSV_BRIDGE_MANIFEST  msv-bridge's Cargo.toml (default: core/msv-bridge in this repo)
#   CARGO_TARGET_DIR     cargo's target dir (default: core/target)

function(msv_bridge_cargo_build LIBRARY_FILE_NAME)
  # The plugin is reached through flutter's .plugin_symlinks; resolve to the repo.
  get_filename_component(here "${CMAKE_CURRENT_FUNCTION_LIST_DIR}" REALPATH)
  get_filename_component(repo "${here}/../../.." ABSOLUTE)

  if(DEFINED ENV{MSV_BRIDGE_MANIFEST})
    set(manifest "$ENV{MSV_BRIDGE_MANIFEST}")
  else()
    set(manifest "${repo}/core/msv-bridge/Cargo.toml")
  endif()
  if(NOT EXISTS "${manifest}")
    message(FATAL_ERROR "msv_bridge: ${manifest} not found (set MSV_BRIDGE_MANIFEST)")
  endif()
  get_filename_component(crate_dir "${manifest}" DIRECTORY)

  if(DEFINED ENV{CARGO_TARGET_DIR})
    set(target_dir "$ENV{CARGO_TARGET_DIR}")
  else()
    get_filename_component(target_dir "${crate_dir}/../target" ABSOLUTE)
  endif()

  if(DEFINED ENV{MSV_CARGO})
    set(cargo "$ENV{MSV_CARGO}")
  else()
    find_program(MSV_CARGO_EXECUTABLE NAMES cargo
      PATHS "$ENV{HOME}/.cargo/bin" "$ENV{USERPROFILE}/.cargo/bin")
    set(cargo "${MSV_CARGO_EXECUTABLE}")
    if(NOT cargo)
      message(FATAL_ERROR "msv_bridge: cargo not found; install Rust (https://rustup.rs) or set MSV_CARGO")
    endif()
  endif()

  set(rust_target "$ENV{MSV_RUST_TARGET}")
  if(rust_target STREQUAL "" AND FLUTTER_TARGET_PLATFORM STREQUAL "linux-arm64"
      AND NOT CMAKE_HOST_SYSTEM_PROCESSOR MATCHES "^(aarch64|arm64)$")
    set(rust_target "aarch64-unknown-linux-gnu")
  endif()
  set(target_args "")
  set(out_dir "${target_dir}")
  if(NOT rust_target STREQUAL "")
    set(target_args --target "${rust_target}")
    set(out_dir "${target_dir}/${rust_target}")
  endif()

  set(library "${out_dir}/$<IF:$<CONFIG:Debug>,debug,release>/${LIBRARY_FILE_NAME}")
  # --crate-type: only the cdylib (the staticlib is for macOS).
  add_custom_target(msv_bridge_cargo ALL
    COMMAND "${cargo}" rustc
      --manifest-path "${manifest}" --lib --crate-type cdylib
      --target-dir "${target_dir}" ${target_args}
      "$<$<NOT:$<CONFIG:Debug>>:--release>"
    BYPRODUCTS "${library}"
    WORKING_DIRECTORY "${crate_dir}"
    COMMENT "Building msv-bridge (Rust)"
    USES_TERMINAL
    COMMAND_EXPAND_LISTS
    VERBATIM
  )
  set(MSV_BRIDGE_LIBRARY "${library}" PARENT_SCOPE)
endfunction()
