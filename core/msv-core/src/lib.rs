//! msv-core: the Rust client core of the m-s-ven messenger.
//!
//! Layout (see docs/ARCHITECTURE.md §3 and docs/CORE_API.md):
//! - [`api`]: the [`Core`] handle, views and events (the app contract).
//! - [`sync`]: the sync engine (connection, deliveries, outbox, KeyPackages).
//! - [`transport`]: PQ TLS, WebSocket, handshake, request multiplexing.
//! - [`mls`]: OpenMLS with the PQ suite and DeviceCert leaf verification.
//! - [`keys`]: AIK/device keys, DeviceCert, signature contexts.
//! - [`storage`]: SQLCipher database, migrations, OpenMLS storage provider.
//! - [`contacts`], [`messages`]: contacts cache; content, padding and message store.
//! - [`selfsync`]: the self group's account data; [`profile`]: encrypted profiles;
//!   [`presence`]: presence views and active alerts; [`invite`]: invite links.
//! - [`groups`]: GroupMeta and the client-side commit policy; [`link`]: device
//!   linking over an HPKE channel; [`safety`]: safety numbers.
//! - [`error`]: the [`CoreError`] type.

pub mod api;
pub mod backup;
pub mod blobs;
pub mod contacts;
pub mod error;
pub(crate) mod group_ops;
pub mod groups;
pub(crate) mod inbound;
pub mod invite;
pub mod keys;
pub mod link;
pub mod link_preview;
pub mod messages;
pub mod mls;
pub mod presence;
pub mod profile;
pub mod safety;
pub mod selfsync;
pub mod shared_objects;
pub mod storage;
pub(crate) mod sync;
pub mod transport;
mod view_once;
pub mod webxdc;

pub use api::{Core, EventStream, guardians::*, types::*};
pub use shared_objects::{SharedObjectEdit, SharedObjectInit, SharedObjectView};
pub use error::{CoreError, ErrorKind, Result};
pub use storage::{InMemoryKeyStore, KeyStore};
