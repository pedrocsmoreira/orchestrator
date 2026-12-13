use orchestrator_protocol::{ProtocolError, UpdateInfo, UpdateStatus};
use orchestrator_updater::{
    CheckOutcome, InstallTarget, UpdateClient, UpdaterConfig, UpdaterError, default_updates_dir,
    detect_install_target, fallback_url_for, open_fallback_url, spawn_macos_swap_helper,
};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

const PROGRESS_THROTTLE_INTERVAL: Duration = Duration::from_millis(100);
const PROGRESS_THROTTLE_BYTES: u64 = 128 * 1024;

/// Stateful, thread-safe coordinator for checking, streaming, verifying, staging,
/// and applying application updates inside `orchestrator-host`.
pub struct UpdateManager {
    client: UpdateClient,
    updates_dir: PathBuf,
    install_target: InstallTarget,
    status: Arc<RwLock<UpdateStatus>>,
    status_tx: broadcast::Sender<UpdateStatus>,
    op_lock: Arc<tokio::sync::Mutex<()>>,
}

impl UpdateManager {
    pub fn new() -> Result<Self, UpdaterError> {
        Self::with_config(
            UpdaterConfig::from_runtime(),
            default_updates_dir(),
            detect_install_target(),
        )
    }

    pub fn with_config(
        config: UpdaterConfig,
        updates_dir: PathBuf,
        install_target: InstallTarget,
    ) -> Result<Self, UpdaterError> {
        let client = UpdateClient::new(config)?;
        let (status_tx, _) = broadcast::channel(128);
        Ok(Self {
            client,
            updates_dir,
            install_target,
            status: Arc::new(RwLock::new(UpdateStatus::Idle)),
            status_tx,
            op_lock: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    pub fn status_snapshot(&self) -> UpdateStatus {
        self.status
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<UpdateStatus> {
        self.status_tx.subscribe()
    }

    pub fn install_target(&self) -> &InstallTarget {
        &self.install_target
    }

    pub fn current_version(&self) -> &str {
        &self.client.config().current_version
    }

    pub fn platform(&self) -> &str {
        &self.client.config().platform
    }

    fn set_status(&self, next: UpdateStatus) {
        if let Ok(mut guard) = self.status.write() {
            *guard = next.clone();
        }
        let _ = self.status_tx.send(next);
    }

    /// Checks `latest.json` for a newer release.
    ///
    /// When `silent_on_error` is `true` (used for background boot/periodic checks),
    /// transient network or offline errors reset status to `Idle` without surfacing
    /// an error banner.
    pub async fn check_for_updates(
        &self,
        silent_on_error: bool,
    ) -> Result<UpdateStatus, ProtocolError> {
        let _guard = self.op_lock.lock().await;

        // Don't clobber an active download or an already-verified staged update.
        let current = self.status_snapshot();
        if matches!(
            current,
            UpdateStatus::Downloading { .. }
                | UpdateStatus::Verifying { .. }
                | UpdateStatus::ReadyToRestart { .. }
        ) {
            return Ok(current);
        }

        self.set_status(UpdateStatus::Checking);

        match self.client.check_for_update().await {
            Ok(CheckOutcome::UpToDate {
                current_version, ..
            }) => {
                let status = UpdateStatus::UpToDate { current_version };
                self.set_status(status.clone());
                Ok(status)
            }
            Ok(CheckOutcome::UpdateAvailable(update)) => {
                let status = UpdateStatus::Available { update };
                self.set_status(status.clone());
                Ok(status)
            }
            Err(err) => {
                if silent_on_error {
                    self.set_status(UpdateStatus::Idle);
                    Ok(UpdateStatus::Idle)
                } else {
                    let message = err.to_string();
                    self.set_status(UpdateStatus::Error {
                        message: message.clone(),
                    });
                    Err(ProtocolError::Internal(message))
                }
            }
        }
    }

    /// Downloads, verifies (SHA-256 + Ed25519), and stages `update` under `~/.orchestrator/updates/`.
    ///
    /// If the running app is inside a read-only or App Translocated bundle, transitions
    /// cleanly to `UpdateStatus::FallbackRequired` instead of downloading a tarball that
    /// cannot be swapped in place.
    pub async fn download_update(&self, update: UpdateInfo) -> Result<UpdateStatus, ProtocolError> {
        let _guard = self.op_lock.lock().await;

        // Reuse an already-staged bundle for the exact same version if still intact on disk.
        if let UpdateStatus::ReadyToRestart {
            update: ref staged_update,
            ref staged_path,
        } = self.status_snapshot()
            && staged_update.version == update.version
            && staged_path.is_dir()
        {
            return Ok(UpdateStatus::ReadyToRestart {
                update: staged_update.clone(),
                staged_path: staged_path.clone(),
            });
        }

        if let InstallTarget::ReadOnlyOrTranslocated { ref reason, .. } = self.install_target {
            let status = UpdateStatus::FallbackRequired {
                fallback_url: fallback_url_for(&update),
                reason: reason.clone(),
                update,
            };
            self.set_status(status.clone());
            return Ok(status);
        }

        let status_cell = Arc::clone(&self.status);
        let status_tx = self.status_tx.clone();
        let update_for_progress = update.clone();
        let update_for_verify = update.clone();

        let mut last_emit = Instant::now() - PROGRESS_THROTTLE_INTERVAL;
        let mut last_bytes: u64 = 0;

        let staged_res = self
            .client
            .download_and_stage(
                &update,
                &self.updates_dir,
                move |progress| {
                    let is_initial = progress.bytes_downloaded == 0;
                    let is_complete = progress
                        .total_bytes
                        .is_some_and(|total| progress.bytes_downloaded >= total);
                    let enough_time = last_emit.elapsed() >= PROGRESS_THROTTLE_INTERVAL;
                    let enough_bytes =
                        progress.bytes_downloaded.saturating_sub(last_bytes)
                            >= PROGRESS_THROTTLE_BYTES;

                    if is_initial || is_complete || enough_time || enough_bytes {
                        last_emit = Instant::now();
                        last_bytes = progress.bytes_downloaded;
                        let next = UpdateStatus::Downloading {
                            update: update_for_progress.clone(),
                            bytes_downloaded: progress.bytes_downloaded,
                            total_bytes: progress.total_bytes,
                        };
                        if let Ok(mut guard) = status_cell.write() {
                            *guard = next.clone();
                        }
                        let _ = status_tx.send(next);
                    }
                },
                {
                    let status_cell = Arc::clone(&self.status);
                    let status_tx = self.status_tx.clone();
                    move || {
                        let next = UpdateStatus::Verifying {
                            update: update_for_verify.clone(),
                        };
                        if let Ok(mut guard) = status_cell.write() {
                            *guard = next.clone();
                        }
                        let _ = status_tx.send(next);
                    }
                },
            )
            .await;

        match staged_res {
            Ok(staged) => {
                let status = UpdateStatus::ReadyToRestart {
                    update,
                    staged_path: staged.staged_app_path,
                };
                self.set_status(status.clone());
                Ok(status)
            }
            Err(err) => {
                let message = err.to_string();
                self.set_status(UpdateStatus::Error {
                    message: message.clone(),
                });
                Err(ProtocolError::Internal(message))
            }
        }
    }

    /// Checks whether a verified update is staged and the current installation target
    /// supports in-place atomic replacement.
    pub fn ready_swap_paths(&self) -> Result<(PathBuf, PathBuf), ProtocolError> {
        let (update, staged_path) = match self.status_snapshot() {
            UpdateStatus::ReadyToRestart {
                update,
                staged_path,
            } => (update, staged_path),
            _ => {
                return Err(ProtocolError::Internal(
                    "No verified update is staged and ready to install.".to_string(),
                ));
            }
        };

        match &self.install_target {
            InstallTarget::WritableAppBundle(target_app) => Ok((target_app.clone(), staged_path)),
            InstallTarget::DevBuild => Err(ProtocolError::Internal(format!(
                "Update v{} was verified and staged at '{}', but in-place replacement is disabled for local dev builds (cargo run).",
                update.version,
                staged_path.display()
            ))),
            InstallTarget::ReadOnlyOrTranslocated { reason, .. } => {
                let fallback_url = fallback_url_for(&update);
                self.set_status(UpdateStatus::FallbackRequired {
                    update,
                    reason: reason.clone(),
                    fallback_url,
                });
                Err(ProtocolError::Internal(reason.clone()))
            }
        }
    }

    /// Spawns the detached macOS swap helper to replace the running `.app` bundle once
    /// the current process exits. Callers should shut down active processes and exit
    /// immediately after this returns `Ok(())`.
    pub fn spawn_staged_swap(&self, relaunch: bool) -> Result<(), ProtocolError> {
        let (target_app, staged_path) = self.ready_swap_paths()?;
        spawn_macos_swap_helper(
            std::process::id(),
            &target_app,
            &staged_path,
            &self.updates_dir,
            relaunch,
        )
        .map_err(|err| ProtocolError::Internal(err.to_string()))
    }

    /// Opens a fallback installer URL (`.dmg` or GitHub Release page) in the default browser.
    pub fn open_fallback_download(&self, url: &str) -> Result<(), ProtocolError> {
        open_fallback_url(url).map_err(|err| ProtocolError::Internal(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orchestrator_protocol::PlatformAsset;

    fn sample_update() -> UpdateInfo {
        UpdateInfo {
            version: "0.4.0".to_string(),
            tag: "v0.4.0".to_string(),
            pub_date: "2026-12-15T10:00:00Z".to_string(),
            notes: "Release notes".to_string(),
            platform: "macos-arm64".to_string(),
            asset: PlatformAsset {
                url: "http://127.0.0.1:1/Orchestrator.app.tar.gz".to_string(),
                dmg_url: Some("https://example.com/Orchestrator.dmg".to_string()),
                sha256: "deadbeef".to_string(),
                signature: "sig".to_string(),
            },
        }
    }

    #[tokio::test]
    async fn read_only_install_target_transitions_to_fallback_without_downloading() {
        let dir = std::env::temp_dir().join(format!(
            "orchestrator-host-updater-fallback-{}",
            std::process::id()
        ));
        let mgr = UpdateManager::with_config(
            UpdaterConfig {
                feed_url: "http://127.0.0.1:1/latest.json".to_string(),
                public_key_b64: String::new(),
                current_version: "0.1.0".to_string(),
                platform: "macos-arm64".to_string(),
                request_timeout: Duration::from_secs(2),
            },
            dir,
            InstallTarget::ReadOnlyOrTranslocated {
                bundle_path: PathBuf::from("/Volumes/Orchestrator/Orchestrator.app"),
                reason: "Running from mounted DMG.".to_string(),
            },
        )
        .unwrap();

        let status = mgr.download_update(sample_update()).await.unwrap();
        match status {
            UpdateStatus::FallbackRequired {
                fallback_url,
                reason,
                ..
            } => {
                assert_eq!(fallback_url, "https://example.com/Orchestrator.dmg");
                assert!(reason.contains("mounted DMG"));
            }
            other => panic!("expected FallbackRequired, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn silent_check_keeps_idle_status_when_offline() {
        let dir = std::env::temp_dir().join(format!(
            "orchestrator-host-updater-offline-{}",
            std::process::id()
        ));
        let mgr = UpdateManager::with_config(
            UpdaterConfig {
                feed_url: "http://127.0.0.1:1/latest.json".to_string(),
                public_key_b64: String::new(),
                current_version: "0.1.0".to_string(),
                platform: "macos-arm64".to_string(),
                request_timeout: Duration::from_secs(2),
            },
            dir,
            InstallTarget::DevBuild,
        )
        .unwrap();

        let status = mgr.check_for_updates(true).await.unwrap();
        assert_eq!(status, UpdateStatus::Idle);
        assert_eq!(mgr.status_snapshot(), UpdateStatus::Idle);

        let err = mgr.check_for_updates(false).await.unwrap_err();
        assert!(err.to_string().contains("network request failed"));
        assert!(matches!(mgr.status_snapshot(), UpdateStatus::Error { .. }));
    }
}
