use thiserror::Error;

#[derive(Debug, Error)]
pub enum UpdaterError {
    #[error("network request failed: {0}")]
    Network(String),

    #[error("unexpected HTTP status {status} from {url}")]
    HttpStatus { url: String, status: u16 },

    #[error("invalid update manifest: {0}")]
    InvalidManifest(String),

    #[error("invalid semantic version '{raw}': {reason}")]
    InvalidVersion { raw: String, reason: String },

    #[error("no update asset available for platform '{0}'")]
    UnsupportedPlatform(String),

    #[error("invalid Ed25519 public key: {0}")]
    InvalidPublicKey(String),

    #[error("invalid Ed25519 secret key: {0}")]
    InvalidSecretKey(String),

    #[error("invalid Ed25519 signature encoding: {0}")]
    InvalidSignatureEncoding(String),

    #[error("SHA-256 checksum mismatch (expected {expected}, got {actual})")]
    ChecksumMismatch { expected: String, actual: String },

    #[error("Ed25519 signature verification failed")]
    SignatureVerificationFailed,

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
