pub mod client;
pub mod crypto;
pub mod error;

pub use client::{
    CheckOutcome, DEFAULT_FEED_URL, UpdateClient, UpdaterConfig, is_newer_version, parse_semver,
};
pub use crypto::{
    PRODUCTION_PUBLIC_KEY_BASE64, generate_keypair, public_key_from_secret_b64, sha256_file,
    sha256_hex, sign_bytes, sign_file, verify_bytes, verify_file,
};
pub use error::UpdaterError;
