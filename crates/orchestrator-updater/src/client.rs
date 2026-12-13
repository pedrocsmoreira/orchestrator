use crate::crypto::{PRODUCTION_PUBLIC_KEY_BASE64, verify_bytes};
use crate::download::{DownloadProgress, StagedUpdate, download_verify_and_stage};
use crate::error::UpdaterError;
use orchestrator_protocol::{APP_VERSION, CURRENT_PLATFORM, UpdateInfo, UpdateManifest};
use reqwest::redirect::Policy;
use semver::Version;
use std::path::Path;
use std::time::Duration;

/// Stable GitHub Releases CDN redirect URL for Orchestrator's update manifest.
pub const DEFAULT_FEED_URL: &str =
    "https://github.com/pedrocsmoreira/orchestrator/releases/latest/download/latest.json";

const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Runtime configuration for checking and verifying application updates.
#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    pub feed_url: String,
    pub public_key_b64: String,
    pub current_version: String,
    pub platform: String,
    pub request_timeout: Duration,
}

impl UpdaterConfig {
    /// Builds the updater config for the running process.
    ///
    /// In debug builds (`cfg!(debug_assertions)`), optional environment variables
    /// (`ORCHESTRATOR_UPDATE_FEED_URL`, `ORCHESTRATOR_UPDATE_PUBLIC_KEY`,
    /// `ORCHESTRATOR_UPDATE_CURRENT_VERSION`, `ORCHESTRATOR_UPDATE_PLATFORM`)
    /// allow deterministic local testing against a mock HTTP server.
    /// In release builds, all values remain strictly pinned to compile-time constants.
    pub fn from_runtime() -> Self {
        #[allow(unused_mut)]
        let mut cfg = Self {
            feed_url: DEFAULT_FEED_URL.to_string(),
            public_key_b64: PRODUCTION_PUBLIC_KEY_BASE64.to_string(),
            current_version: APP_VERSION.to_string(),
            platform: CURRENT_PLATFORM.to_string(),
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        };

        #[cfg(debug_assertions)]
        {
            if let Ok(val) = std::env::var("ORCHESTRATOR_UPDATE_FEED_URL")
                && !val.trim().is_empty()
            {
                cfg.feed_url = val.trim().to_string();
            }
            if let Ok(val) = std::env::var("ORCHESTRATOR_UPDATE_PUBLIC_KEY")
                && !val.trim().is_empty()
            {
                cfg.public_key_b64 = val.trim().to_string();
            }
            if let Ok(val) = std::env::var("ORCHESTRATOR_UPDATE_CURRENT_VERSION")
                && !val.trim().is_empty()
            {
                cfg.current_version = val.trim().to_string();
            }
            if let Ok(val) = std::env::var("ORCHESTRATOR_UPDATE_PLATFORM")
                && !val.trim().is_empty()
            {
                cfg.platform = val.trim().to_string();
            }
        }

        cfg
    }
}

/// Result of comparing the remote `latest.json` manifest against the running version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate {
        current_version: String,
        latest_version: String,
    },
    UpdateAvailable(UpdateInfo),
}

/// Parses a semantic version string, tolerating an optional leading `v`.
pub fn parse_semver(raw: &str) -> Result<Version, UpdaterError> {
    let normalized = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    Version::parse(normalized).map_err(|err| UpdaterError::InvalidVersion {
        raw: raw.to_string(),
        reason: err.to_string(),
    })
}

/// Returns `true` strictly when `remote` is a newer semantic version than `current`.
pub fn is_newer_version(current: &str, remote: &str) -> Result<bool, UpdaterError> {
    let current_ver = parse_semver(current)?;
    let remote_ver = parse_semver(remote)?;
    Ok(remote_ver > current_ver)
}

/// HTTP client for checking GitHub Releases update manifests and fetching verified archives.
#[derive(Debug, Clone)]
pub struct UpdateClient {
    config: UpdaterConfig,
    http: reqwest::Client,
}

impl UpdateClient {
    pub fn new(config: UpdaterConfig) -> Result<Self, UpdaterError> {
        let user_agent = format!("Orchestrator/{} ({})", config.current_version, config.platform);
        let http = reqwest::Client::builder()
            .user_agent(user_agent)
            .redirect(Policy::limited(10))
            .connect_timeout(config.request_timeout)
            .build()
            .map_err(|err| UpdaterError::Network(err.to_string()))?;

        Ok(Self { config, http })
    }

    pub fn from_runtime() -> Result<Self, UpdaterError> {
        Self::new(UpdaterConfig::from_runtime())
    }

    pub fn config(&self) -> &UpdaterConfig {
        &self.config
    }

    /// Fetches and parses `latest.json` from the configured feed URL.
    pub async fn fetch_manifest(&self) -> Result<UpdateManifest, UpdaterError> {
        let resp = self
            .http
            .get(&self.config.feed_url)
            .timeout(self.config.request_timeout)
            .send()
            .await
            .map_err(|err| UpdaterError::Network(err.to_string()))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(UpdaterError::HttpStatus {
                url: self.config.feed_url.clone(),
                status: status.as_u16(),
            });
        }

        let body = resp
            .text()
            .await
            .map_err(|err| UpdaterError::Network(err.to_string()))?;

        serde_json::from_str::<UpdateManifest>(&body)
            .map_err(|err| UpdaterError::InvalidManifest(err.to_string()))
    }

    /// Evaluates a fetched manifest against `self.config` without hitting the network.
    pub fn evaluate_manifest(&self, manifest: UpdateManifest) -> Result<CheckOutcome, UpdaterError> {
        let newer = is_newer_version(&self.config.current_version, &manifest.version)?;
        if !newer {
            return Ok(CheckOutcome::UpToDate {
                current_version: self.config.current_version.clone(),
                latest_version: manifest.version,
            });
        }

        let asset = manifest
            .platforms
            .get(&self.config.platform)
            .cloned()
            .ok_or_else(|| UpdaterError::UnsupportedPlatform(self.config.platform.clone()))?;

        if asset.url.trim().is_empty() {
            return Err(UpdaterError::InvalidManifest(format!(
                "platform '{}' asset is missing a download url",
                self.config.platform
            )));
        }
        if asset.sha256.trim().is_empty() {
            return Err(UpdaterError::InvalidManifest(format!(
                "platform '{}' asset is missing a sha256 digest",
                self.config.platform
            )));
        }
        if asset.signature.trim().is_empty() {
            return Err(UpdaterError::InvalidManifest(format!(
                "platform '{}' asset is missing an Ed25519 signature",
                self.config.platform
            )));
        }

        Ok(CheckOutcome::UpdateAvailable(UpdateInfo {
            version: manifest.version,
            tag: manifest.tag,
            pub_date: manifest.pub_date,
            notes: manifest.notes,
            platform: self.config.platform.clone(),
            asset,
        }))
    }

    /// Fetches `latest.json` and determines whether a newer version is available for this platform.
    pub async fn check_for_update(&self) -> Result<CheckOutcome, UpdaterError> {
        let manifest = self.fetch_manifest().await?;
        self.evaluate_manifest(manifest)
    }

    /// Downloads the update archive into memory and verifies both SHA-256 and Ed25519 signature.
    pub async fn fetch_and_verify_bytes(&self, update: &UpdateInfo) -> Result<Vec<u8>, UpdaterError> {
        let resp = self
            .http
            .get(&update.asset.url)
            .send()
            .await
            .map_err(|err| UpdaterError::Network(err.to_string()))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(UpdaterError::HttpStatus {
                url: update.asset.url.clone(),
                status: status.as_u16(),
            });
        }

        let bytes = resp
            .bytes()
            .await
            .map_err(|err| UpdaterError::Network(err.to_string()))?
            .to_vec();

        verify_bytes(
            &bytes,
            &update.asset.sha256,
            &update.asset.signature,
            &self.config.public_key_b64,
        )?;

        Ok(bytes)
    }

    /// Streams the update archive to disk inside `updates_root`, verifies SHA-256 and
    /// Ed25519 signature, and extracts & validates the macOS `.app` bundle.
    pub async fn download_and_stage<F, V>(
        &self,
        update: &UpdateInfo,
        updates_root: &Path,
        on_progress: F,
        on_verifying: V,
    ) -> Result<StagedUpdate, UpdaterError>
    where
        F: FnMut(DownloadProgress),
        V: FnMut(),
    {
        download_verify_and_stage(
            &self.http,
            update,
            &self.config.public_key_b64,
            updates_root,
            on_progress,
            on_verifying,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_prereleases() {
        assert!(is_newer_version("0.1.0", "0.2.0").unwrap());
        assert!(is_newer_version("v0.1.0", "v0.1.1").unwrap());
        assert!(is_newer_version("0.9.9", "1.0.0").unwrap());
        assert!(!is_newer_version("0.2.0", "0.2.0").unwrap());
        assert!(!is_newer_version("0.3.0", "0.2.9").unwrap());
        assert!(is_newer_version("0.2.0-dev", "0.2.0").unwrap());
        assert!(is_newer_version("not-a-ver", "0.2.0").is_err());
    }
}
