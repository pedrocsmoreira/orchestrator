pub mod client;
pub mod crypto;
pub mod download;
pub mod error;
pub mod install;

pub use client::{
    CheckOutcome, DEFAULT_FEED_URL, UpdateClient, UpdaterConfig, is_newer_version, parse_semver,
};
pub use crypto::{
    PRODUCTION_PUBLIC_KEY_BASE64, generate_keypair, public_key_from_secret_b64, sha256_file,
    sha256_hex, sign_bytes, sign_file, verify_bytes, verify_file,
};
pub use download::{
    DownloadProgress, StagedUpdate, cleanup_old_updates, default_updates_dir,
    download_verify_and_stage, extract_macos_app_bundle, validate_macos_app_bundle,
};
pub use error::UpdaterError;
pub use install::{
    InstallTarget, detect_install_target, detect_install_target_for_exe, fallback_url_for,
    macos_app_bundle_for_exe, open_fallback_url, perform_atomic_bundle_swap,
    spawn_macos_swap_helper,
};
