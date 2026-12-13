use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Application version stamped at build time via `ORCHESTRATOR_VERSION`, falling back
/// to `Cargo.toml`'s workspace version during local development.
pub const APP_VERSION: &str = match option_env!("ORCHESTRATOR_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// `true` when compiled without `ORCHESTRATOR_VERSION` (local `cargo run` / dev builds).
pub const IS_DEV_BUILD: bool = option_env!("ORCHESTRATOR_VERSION").is_none();

/// Canonical platform identifier matching keys in `latest.json`'s `platforms` map.
pub const CURRENT_PLATFORM: &str = {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "macos-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "macos-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "linux-arm64"
    }
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    {
        "unknown"
    }
};

/// Human-friendly version label for UI badges and Settings → Updates.
pub fn display_version() -> String {
    if IS_DEV_BUILD {
        format!("v{APP_VERSION}-dev")
    } else {
        format!("v{APP_VERSION}")
    }
}

/// Top-level `latest.json` update manifest published alongside each GitHub Release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    pub tag: String,
    pub pub_date: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub platforms: BTreeMap<String, PlatformAsset>,
}

/// Download metadata and cryptographic integrity proofs for a single target platform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformAsset {
    /// Direct URL to the auto-update archive (e.g. `.app.tar.gz`).
    pub url: String,
    /// Optional direct URL to the manual installer fallback (e.g. `.dmg`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dmg_url: Option<String>,
    /// Lowercase hex-encoded SHA-256 digest of the archive at `url`.
    pub sha256: String,
    /// Standard base64-encoded Ed25519 signature over the raw archive bytes at `url`.
    pub signature: String,
}

/// Update release metadata resolved for the running machine's target platform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub version: String,
    pub tag: String,
    pub pub_date: String,
    pub notes: String,
    pub platform: String,
    pub asset: PlatformAsset,
}

/// Lifecycle state of the in-app updater, shared between host runtime and GPUI shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate {
        current_version: String,
    },
    Available {
        update: UpdateInfo,
    },
    Downloading {
        update: UpdateInfo,
        bytes_downloaded: u64,
        total_bytes: Option<u64>,
    },
    Verifying {
        update: UpdateInfo,
    },
    ReadyToRestart {
        update: UpdateInfo,
        staged_path: PathBuf,
    },
    FallbackRequired {
        update: UpdateInfo,
        reason: String,
        fallback_url: String,
    },
    Error {
        message: String,
    },
}

impl UpdateStatus {
    pub fn update_info(&self) -> Option<&UpdateInfo> {
        match self {
            UpdateStatus::Available { update }
            | UpdateStatus::Downloading { update, .. }
            | UpdateStatus::Verifying { update }
            | UpdateStatus::ReadyToRestart { update, .. }
            | UpdateStatus::FallbackRequired { update, .. } => Some(update),
            UpdateStatus::Idle
            | UpdateStatus::Checking
            | UpdateStatus::UpToDate { .. }
            | UpdateStatus::Error { .. } => None,
        }
    }

    pub fn download_percent(&self) -> Option<u8> {
        match self {
            UpdateStatus::Downloading {
                bytes_downloaded,
                total_bytes: Some(total),
                ..
            } if *total > 0 => {
                let pct = ((*bytes_downloaded as u128 * 100) / (*total as u128)).min(100);
                Some(pct as u8)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_version_and_platform_are_populated() {
        assert!(!APP_VERSION.is_empty());
        assert!(!CURRENT_PLATFORM.is_empty());
        assert!(display_version().starts_with('v'));
    }

    #[test]
    fn update_status_download_percent_clamps_cleanly() {
        let info = UpdateInfo {
            version: "0.3.0".to_string(),
            tag: "v0.3.0".to_string(),
            pub_date: "2026-12-15T10:00:00Z".to_string(),
            notes: "Release notes".to_string(),
            platform: "macos-arm64".to_string(),
            asset: PlatformAsset {
                url: "https://example.com/app.tar.gz".to_string(),
                dmg_url: Some("https://example.com/app.dmg".to_string()),
                sha256: "deadbeef".to_string(),
                signature: "sig".to_string(),
            },
        };

        let status = UpdateStatus::Downloading {
            update: info.clone(),
            bytes_downloaded: 50,
            total_bytes: Some(200),
        };
        assert_eq!(status.download_percent(), Some(25));
        assert_eq!(status.update_info(), Some(&info));

        let unknown_total = UpdateStatus::Downloading {
            update: info,
            bytes_downloaded: 50,
            total_bytes: None,
        };
        assert_eq!(unknown_total.download_percent(), None);
    }
}
