//! msv-bridge: the flutter_rust_bridge layer between the Flutter app and msv-core.
//!
//! - [`api::msv`]: the CORE_API v1.1 calls as free functions over one process-wide
//!   [`msv_core::Core`] (opened with a data dir and the 32-byte database key the app
//!   keeps in the OS keystore), plus the event stream.
//! - [`api::types`]: frb-friendly mirror DTOs (no enums with data, IDs as bytes).
//! - `convert`: msv-core ⇄ DTO conversions; `state`: the core instance and runtime.
//!
//! Regenerate the bindings after changing `api/` (from `app/`, config in
//! `app/flutter_rust_bridge.yaml`): `flutter_rust_bridge_codegen generate` (2.13.0),
//! then `cargo fmt -p msv-bridge` (frb formats its output as edition 2018).

pub mod api;
mod convert;
mod frb_generated;
mod state;
