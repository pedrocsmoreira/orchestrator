use crate::crypto::verify_file;
use crate::error::UpdaterError;
use flate2::read::GzDecoder;
use futures_util::StreamExt;
use orchestrator_protocol::UpdateInfo;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use tar::Archive;

/// Incremental progress emitted while streaming an update archive from GitHub Releases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadProgress {
    pub bytes_downloaded: u64,
    pub total_bytes: Option<u64>,
}

/// Verified and extracted update bundle ready for atomic installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedUpdate {
    pub version: String,
    pub archive_path: PathBuf,
    pub staged_app_path: PathBuf,
}

/// Default cache root for downloaded and staged updates (`~/.orchestrator/updates`).
pub fn default_updates_dir() -> PathBuf {
    dirs::home_dir()
        .map(|home| home.join(".orchestrator").join("updates"))
        .unwrap_or_else(|| std::env::temp_dir().join("orchestrator-updates"))
}

/// Streams an archive from `update.asset.url` to `<updates_root>/<version>/archive.tar.gz`,
/// verifies SHA-256 + Ed25519 signature, and extracts & validates the `.app` bundle.
///
/// Any corrupt or unverified files are immediately removed on error.
pub async fn download_verify_and_stage<F, V>(
    http: &reqwest::Client,
    update: &UpdateInfo,
    public_key_b64: &str,
    updates_root: &Path,
    mut on_progress: F,
    mut on_verifying: V,
) -> Result<StagedUpdate, UpdaterError>
where
    F: FnMut(DownloadProgress),
    V: FnMut(),
{
    let version_dir_name = sanitize_version_dir(&update.version);
    let version_dir = updates_root.join(&version_dir_name);
    fs::create_dir_all(&version_dir)?;

    let part_path = version_dir.join("archive.tar.gz.part");
    let archive_path = version_dir.join("archive.tar.gz");
    let staged_root = version_dir.join("staged");

    // Clean any leftover partial download from a previous interrupted attempt.
    let _ = fs::remove_file(&part_path);

    let resp = http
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

    let total_bytes = resp.content_length();
    let mut bytes_downloaded: u64 = 0;
    on_progress(DownloadProgress {
        bytes_downloaded,
        total_bytes,
    });

    {
        let mut out_file = File::create(&part_path)?;
        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(err) => {
                    drop(out_file);
                    let _ = fs::remove_file(&part_path);
                    return Err(UpdaterError::Network(err.to_string()));
                }
            };
            if let Err(err) = out_file.write_all(&chunk) {
                drop(out_file);
                let _ = fs::remove_file(&part_path);
                return Err(UpdaterError::Io(err));
            }
            bytes_downloaded = bytes_downloaded.saturating_add(chunk.len() as u64);
            on_progress(DownloadProgress {
                bytes_downloaded,
                total_bytes,
            });
        }
        out_file.flush()?;
    }

    fs::rename(&part_path, &archive_path)?;

    on_verifying();

    if let Err(err) = verify_file(
        &archive_path,
        &update.asset.sha256,
        &update.asset.signature,
        public_key_b64,
    ) {
        let _ = fs::remove_file(&archive_path);
        return Err(err);
    }

    let archive_for_extract = archive_path.clone();
    let staged_for_extract = staged_root.clone();
    let staged_app_path = tokio::task::spawn_blocking(move || {
        extract_macos_app_bundle(&archive_for_extract, &staged_for_extract)
    })
    .await
    .map_err(|err| UpdaterError::InvalidArchive(format!("extraction task failed: {err}")))??;

    // Best-effort cleanup of older cached update versions.
    cleanup_old_updates(updates_root, Some(&version_dir_name));

    Ok(StagedUpdate {
        version: update.version.clone(),
        archive_path,
        staged_app_path,
    })
}

/// Safely extracts a verified `.app.tar.gz` archive into `staged_root` and validates
/// the resulting macOS `Orchestrator.app` bundle structure.
pub fn extract_macos_app_bundle(
    archive_path: &Path,
    staged_root: &Path,
) -> Result<PathBuf, UpdaterError> {
    if staged_root.exists() {
        fs::remove_dir_all(staged_root)?;
    }
    fs::create_dir_all(staged_root)?;

    let file = File::open(archive_path)?;
    let gz = GzDecoder::new(file);
    let mut archive = Archive::new(gz);
    archive.set_preserve_permissions(true);

    let entries = archive
        .entries()
        .map_err(|err| UpdaterError::InvalidArchive(format!("failed to read tar entries: {err}")))?;

    for entry_res in entries {
        let mut entry = entry_res.map_err(|err| {
            UpdaterError::InvalidArchive(format!("corrupt tar entry: {err}"))
        })?;

        let rel_path = entry
            .path()
            .map_err(|err| UpdaterError::InvalidArchive(format!("invalid entry path: {err}")))?
            .into_owned();

        validate_relative_archive_path(&rel_path)?;

        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            if let Some(link_target) = entry
                .link_name()
                .map_err(|err| UpdaterError::InvalidArchive(format!("invalid link target: {err}")))?
            {
                validate_link_target(&rel_path, &link_target)?;
            } else {
                return Err(UpdaterError::InvalidArchive(format!(
                    "link entry '{}' is missing a target",
                    rel_path.display()
                )));
            }
        }

        let unpacked = entry.unpack_in(staged_root).map_err(|err| {
            UpdaterError::InvalidArchive(format!(
                "failed to unpack '{}': {err}",
                rel_path.display()
            ))
        })?;
        if !unpacked {
            return Err(UpdaterError::InvalidArchive(format!(
                "refused to unpack unsafe path '{}'",
                rel_path.display()
            )));
        }
    }

    let app_bundle = locate_extracted_app_bundle(staged_root)?;
    validate_macos_app_bundle(&app_bundle)?;
    Ok(app_bundle)
}

/// Validates that `bundle_path` has the required macOS `.app` layout and executable bit.
pub fn validate_macos_app_bundle(bundle_path: &Path) -> Result<(), UpdaterError> {
    if !bundle_path.is_dir() {
        return Err(UpdaterError::InvalidArchive(format!(
            "extracted bundle '{}' is not a directory",
            bundle_path.display()
        )));
    }

    let info_plist = bundle_path.join("Contents").join("Info.plist");
    if !info_plist.is_file() {
        return Err(UpdaterError::InvalidArchive(format!(
            "bundle '{}' is missing Contents/Info.plist",
            bundle_path.display()
        )));
    }

    let executable = bundle_path
        .join("Contents")
        .join("MacOS")
        .join("orchestrator-app");
    if !executable.is_file() {
        return Err(UpdaterError::InvalidArchive(format!(
            "bundle '{}' is missing Contents/MacOS/orchestrator-app",
            bundle_path.display()
        )));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::metadata(&executable)?;
        let mode = meta.permissions().mode();
        if mode & 0o111 == 0 {
            let mut perms = meta.permissions();
            perms.set_mode(mode | 0o755);
            fs::set_permissions(&executable, perms)?;
        }
    }

    Ok(())
}

/// Removes stale version directories inside `updates_root`, keeping `keep_dir_name` if specified.
pub fn cleanup_old_updates(updates_root: &Path, keep_dir_name: Option<&str>) {
    let Ok(entries) = fs::read_dir(updates_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if keep_dir_name.is_some_and(|keep| keep == name_str) {
            continue;
        }
        let _ = fs::remove_dir_all(&path);
    }
}

fn locate_extracted_app_bundle(staged_root: &Path) -> Result<PathBuf, UpdaterError> {
    let direct = staged_root.join("Orchestrator.app");
    if direct.is_dir() {
        return Ok(direct);
    }

    let mut candidates = Vec::new();
    for entry in fs::read_dir(staged_root)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() && path.extension().and_then(|e| e.to_str()) == Some("app") {
            candidates.push(path);
        }
    }

    if candidates.len() == 1 {
        Ok(candidates.remove(0))
    } else if candidates.is_empty() {
        Err(UpdaterError::InvalidArchive(
            "archive did not contain a top-level .app bundle".to_string(),
        ))
    } else {
        Err(UpdaterError::InvalidArchive(format!(
            "archive contained multiple .app bundles ({})",
            candidates.len()
        )))
    }
}

fn validate_relative_archive_path(path: &Path) -> Result<(), UpdaterError> {
    for component in path.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(UpdaterError::InvalidArchive(format!(
                    "archive entry '{}' contains disallowed path traversal component",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

fn validate_link_target(entry_rel_path: &Path, link_target: &Path) -> Result<(), UpdaterError> {
    if link_target.is_absolute() {
        return Err(UpdaterError::InvalidArchive(format!(
            "archive link '{}' points to absolute path '{}'",
            entry_rel_path.display(),
            link_target.display()
        )));
    }

    // Track depth starting from the entry's parent directory inside staged_root.
    let mut depth: isize = entry_rel_path
        .parent()
        .map(|p| {
            p.components()
                .filter(|c| matches!(c, Component::Normal(_)))
                .count() as isize
        })
        .unwrap_or(0);

    for comp in link_target.components() {
        match comp {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return Err(UpdaterError::InvalidArchive(format!(
                        "archive link '{}' escapes extraction directory via '{}'",
                        entry_rel_path.display(),
                        link_target.display()
                    )));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(UpdaterError::InvalidArchive(format!(
                    "archive link '{}' has disallowed target '{}'",
                    entry_rel_path.display(),
                    link_target.display()
                )));
            }
        }
    }

    Ok(())
}

fn sanitize_version_dir(version: &str) -> String {
    let cleaned: String = version
        .trim()
        .trim_start_matches('v')
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    fn write_test_tar_gz(archive_path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(archive_path).unwrap();
        let gz = GzEncoder::new(file, Compression::default());
        let mut builder = tar::Builder::new(gz);
        for (rel_path, content) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, rel_path, *content).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
    }

    #[test]
    fn extracts_and_validates_valid_macos_bundle() {
        let dir = std::env::temp_dir().join(format!(
            "orchestrator-updater-extract-ok-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let archive = dir.join("Orchestrator.app.tar.gz");
        write_test_tar_gz(
            &archive,
            &[
                ("Orchestrator.app/Contents/Info.plist", b"<plist/>"),
                (
                    "Orchestrator.app/Contents/MacOS/orchestrator-app",
                    b"#!/bin/sh\necho hi\n",
                ),
            ],
        );

        let staged = dir.join("staged");
        let app_path = extract_macos_app_bundle(&archive, &staged).unwrap();
        assert_eq!(app_path, staged.join("Orchestrator.app"));
        assert!(app_path.join("Contents/Info.plist").is_file());
        assert!(app_path.join("Contents/MacOS/orchestrator-app").is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_bundle_missing_executable() {
        let dir = std::env::temp_dir().join(format!(
            "orchestrator-updater-extract-missing-bin-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let archive = dir.join("incomplete.app.tar.gz");
        write_test_tar_gz(
            &archive,
            &[("Orchestrator.app/Contents/Info.plist", b"<plist/>")],
        );

        let err = extract_macos_app_bundle(&archive, &dir.join("staged")).unwrap_err();
        assert!(matches!(err, UpdaterError::InvalidArchive(_)));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_validation_rejects_parent_dir_and_escaping_links() {
        assert!(validate_relative_archive_path(Path::new("../evil")).is_err());
        assert!(validate_relative_archive_path(Path::new("/etc/passwd")).is_err());
        assert!(validate_relative_archive_path(Path::new("Orchestrator.app/Contents/Info.plist")).is_ok());

        assert!(
            validate_link_target(
                Path::new("Orchestrator.app/Contents/link"),
                Path::new("../../../outside")
            )
            .is_err()
        );
        assert!(
            validate_link_target(
                Path::new("Orchestrator.app/Contents/link"),
                Path::new("/etc/passwd")
            )
            .is_err()
        );
        assert!(
            validate_link_target(
                Path::new("Orchestrator.app/Contents/MacOS/link"),
                Path::new("../Resources/data")
            )
            .is_ok()
        );
    }
}
