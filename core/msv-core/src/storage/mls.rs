//! OpenMLS provider backed by the SQLCipher database.
//!
//! `openmls_sqlite_storage` borrows our `rusqlite::Connection`, so OpenMLS writes go
//! through the same (encrypted) connection and can share our transactions.

use openmls_libcrux_crypto::CryptoProvider;
use openmls_sqlite_storage::{Codec, SqliteStorageProvider};
use openmls_traits::OpenMlsProvider;
use rusqlite::Connection;

use crate::error::{CoreError, Result};

/// JSON codec for OpenMLS storage values.
#[derive(Default)]
pub struct JsonCodec;

impl Codec for JsonCodec {
    type Error = serde_json::Error;

    fn to_vec<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, Self::Error> {
        serde_json::to_vec(value)
    }

    fn from_slice<T: serde::de::DeserializeOwned>(slice: &[u8]) -> Result<T, Self::Error> {
        serde_json::from_slice(slice)
    }
}

pub type MlsStorage<'a> = SqliteStorageProvider<JsonCodec, &'a Connection>;

/// An `OpenMlsProvider` for one borrow of the database connection.
pub struct MlsProvider<'a> {
    crypto: &'a CryptoProvider,
    storage: MlsStorage<'a>,
}

impl<'a> MlsProvider<'a> {
    pub fn new(crypto: &'a CryptoProvider, conn: &'a Connection) -> Self {
        Self {
            crypto,
            storage: SqliteStorageProvider::new(conn),
        }
    }
}

impl<'a> OpenMlsProvider for MlsProvider<'a> {
    type CryptoProvider = CryptoProvider;
    type RandProvider = CryptoProvider;
    type StorageProvider = MlsStorage<'a>;

    fn storage(&self) -> &Self::StorageProvider {
        &self.storage
    }
    fn crypto(&self) -> &Self::CryptoProvider {
        self.crypto
    }
    fn rand(&self) -> &Self::RandProvider {
        self.crypto
    }
}

/// Creates/updates the OpenMLS tables.
pub fn run_migrations(conn: &mut Connection) -> Result<()> {
    let mut storage = SqliteStorageProvider::<JsonCodec, &mut Connection>::new(conn);
    storage
        .run_migrations()
        .map_err(|e| CoreError::storage(format!("openmls storage migrations: {e}")))
}

/// A fresh libcrux crypto provider.
pub fn new_crypto() -> Result<CryptoProvider> {
    CryptoProvider::new().map_err(|e| CoreError::crypto(format!("crypto provider: {e:?}")))
}
