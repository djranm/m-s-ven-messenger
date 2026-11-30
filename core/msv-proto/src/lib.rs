//! Protobuf types generated from `proto/` (see `build.rs`).
//!
//! - [`wire`]: `msv.wire.v1`, the client/server protocol (visible to the server).
//! - [`content`]: `msv.content.v1`, application content inside MLS (clients only).

/// `msv.wire.v1`: everything the server sees.
#[allow(clippy::large_enum_variant, clippy::module_inception)]
pub mod wire {
    include!(concat!(env!("OUT_DIR"), "/msv.wire.v1.rs"));
}

/// `msv.content.v1`: E2EE application content.
#[allow(clippy::large_enum_variant, clippy::module_inception)]
pub mod content {
    include!(concat!(env!("OUT_DIR"), "/msv.content.v1.rs"));
}

pub use prost::Message;
