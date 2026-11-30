//! Errors returned by every public msv-core call (docs/CORE_API.md "Errors").

use std::fmt;

use msv_proto::wire;

/// What went wrong, coarse enough for the UI to react to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    /// No connection, TLS/WebSocket failure, timeout, or a malformed server frame.
    Network,
    /// The server answered with a wire `Error` (code as in `msv.wire.v1.ErrorCode`).
    Server(i32),
    NotFound,
    Forbidden,
    RateLimited {
        retry_after_ms: u32,
    },
    InvalidInput,
    /// Signature/MLS/certificate failures, including rejected peer data.
    Crypto,
    /// Local database (SQLCipher) problems.
    Storage,
    /// The API exists but its milestone hasn't been built yet.
    Unimplemented {
        milestone: &'static str,
    },
}

/// The single error type of the crate.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{kind}: {message}")]
pub struct CoreError {
    pub kind: ErrorKind,
    pub message: String,
}

pub type Result<T, E = CoreError> = std::result::Result<T, E>;

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErrorKind::Server(code) => {
                let name = wire::ErrorCode::try_from(*code)
                    .map(|c| c.as_str_name())
                    .unwrap_or("UNKNOWN");
                write!(f, "server error {name}")
            }
            ErrorKind::RateLimited { retry_after_ms } => {
                write!(f, "rate limited (retry in {retry_after_ms} ms)")
            }
            ErrorKind::Unimplemented { milestone } => {
                write!(f, "not implemented until {milestone}")
            }
            other => f.write_str(&format!("{other:?}").to_lowercase()),
        }
    }
}

impl CoreError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
    pub fn network(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::Network, m)
    }
    pub fn crypto(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::Crypto, m)
    }
    pub fn storage(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::Storage, m)
    }
    pub fn invalid(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidInput, m)
    }
    pub fn not_found(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotFound, m)
    }
    pub fn forbidden(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::Forbidden, m)
    }
    /// For CORE_API methods whose milestone hasn't been built yet.
    pub fn unimplemented(method: &str, milestone: &'static str) -> Self {
        Self::new(
            ErrorKind::Unimplemented { milestone },
            format!("{method} is implemented in {milestone}"),
        )
    }

    /// Converts a wire `Error` frame.
    pub fn from_wire(e: &wire::Error) -> Self {
        use wire::ErrorCode as C;
        let kind = match C::try_from(e.code).unwrap_or(C::Unspecified) {
            C::NotFound => ErrorKind::NotFound,
            C::Forbidden => ErrorKind::Forbidden,
            C::RateLimited => ErrorKind::RateLimited {
                retry_after_ms: e.retry_after_ms,
            },
            _ => ErrorKind::Server(e.code),
        };
        Self::new(kind, e.message.clone())
    }

    /// The wire error code, if this error came from the server.
    pub fn server_code(&self) -> Option<wire::ErrorCode> {
        match self.kind {
            ErrorKind::Server(c) => wire::ErrorCode::try_from(c).ok(),
            _ => None,
        }
    }

    pub fn is_server(&self, code: wire::ErrorCode) -> bool {
        self.server_code() == Some(code)
    }

    /// Errors that a retry (after reconnecting) may fix.
    pub fn is_transient(&self) -> bool {
        match &self.kind {
            ErrorKind::Network | ErrorKind::RateLimited { .. } => true,
            ErrorKind::Server(c) => matches!(
                wire::ErrorCode::try_from(*c),
                Ok(wire::ErrorCode::Internal | wire::ErrorCode::EpochConflict)
            ),
            _ => false,
        }
    }
}

impl From<rusqlite::Error> for CoreError {
    fn from(e: rusqlite::Error) -> Self {
        Self::storage(e.to_string())
    }
}

impl From<prost::DecodeError> for CoreError {
    fn from(e: prost::DecodeError) -> Self {
        Self::invalid(format!("protobuf: {e}"))
    }
}

impl From<std::io::Error> for CoreError {
    fn from(e: std::io::Error) -> Self {
        Self::network(e.to_string())
    }
}

impl From<tokio_tungstenite::tungstenite::Error> for CoreError {
    fn from(e: tokio_tungstenite::tungstenite::Error) -> Self {
        Self::network(format!("websocket: {e}"))
    }
}

impl From<tls_codec::Error> for CoreError {
    fn from(e: tls_codec::Error) -> Self {
        Self::crypto(format!("tls codec: {e}"))
    }
}

/// Maps any `Debug` error (OpenMLS has many error types) to a Crypto error with context.
pub(crate) fn mls_err<E: fmt::Debug>(ctx: &'static str) -> impl FnOnce(E) -> CoreError {
    move |e| CoreError::crypto(format!("{ctx}: {e:?}"))
}
