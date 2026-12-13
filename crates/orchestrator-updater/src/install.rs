use crate::download::validate_macos_app_bundle;
use crate::error::UpdaterError;
use orchestrator_protocol::UpdateInfo;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const GITHUB_RELEASES_TAG_BASE: &str =
    "https://github.com/pedrocsmoreira/orchestrator/releases/tag";

/// Classification of the currently running executable's install location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallTarget {
    /// Standard writable macOS `.app` bundle (e.g. `/Applications/Orchestrator.app`).
    WritableAppBundle(PathBuf),
    /// Launched outside a `.app` bundle (e.g. `cargo run -p orchestrator-app`).
    DevBuild,
    /// Running from a mounted DMG, macOS App Translocation, or non-writable folder.
    ReadOnlyOrTranslocated {
        bundle_path: PathBuf,
        reason: String,
    },
}

impl InstallTarget {
    pub fn can_self_replace(&self) -> bool {
        matches!(self, InstallTarget::WritableAppBundle(_))
    }

    pub fn is_dev_build(&self) -> bool {
        matches!(self, InstallTarget::DevBuild)
    }
}

/// Inspects `std::env::current_exe()` to classify the current installation target.
pub fn detect_install_target() -> InstallTarget {
    match std::env::current_exe() {
        Ok(exe) => detect_install_target_for_exe(&exe),
        Err(_) => InstallTarget::DevBuild,
    }
}

/// Pure, testable install-target classifier for an arbitrary executable path.
pub fn detect_install_target_for_exe(exe_path: &Path) -> InstallTarget {
    let Some(bundle_path) = macos_app_bundle_for_exe(exe_path) else {
        return InstallTarget::DevBuild;
    };

    let bundle_str = bundle_path.to_string_lossy();
    if bundle_str.contains("/AppTranslocation/") {
        return InstallTarget::ReadOnlyOrTranslocated {
            bundle_path,
            reason: "Orchestrator is running under macOS App Translocation. Move Orchestrator.app into /Applications to enable automatic updates.".to_string(),
        };
    }

    let Some(parent_dir) = bundle_path.parent() else {
        return InstallTarget::ReadOnlyOrTranslocated {
            bundle_path,
            reason: "Unable to determine parent directory of Orchestrator.app.".to_string(),
        };
    };

    if !is_dir_writable(parent_dir) {
        let reason = if bundle_str.starts_with("/Volumes/") {
            "Orchestrator is running directly from a read-only disk image. Drag Orchestrator.app to /Applications to enable automatic updates.".to_string()
        } else {
            format!(
                "Install directory '{}' is not writable by the current user.",
                parent_dir.display()
            )
        };
        return InstallTarget::ReadOnlyOrTranslocated {
            bundle_path,
            reason,
        };
    }

    InstallTarget::WritableAppBundle(bundle_path)
}

/// Extracts `<...>/Orchestrator.app` if `exe_path` has the layout `<...>/<Name>.app/Contents/MacOS/<bin>`.
pub fn macos_app_bundle_for_exe(exe_path: &Path) -> Option<PathBuf> {
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name().and_then(|s| s.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|s| s.to_str()) != Some("Contents") {
        return None;
    }
    let bundle_dir = contents_dir.parent()?;
    if bundle_dir.extension().and_then(|s| s.to_str()) != Some("app") {
        return None;
    }
    Some(bundle_dir.to_path_buf())
}

/// Resolves the best fallback download URL when in-place replacement isn't possible.
pub fn fallback_url_for(update: &UpdateInfo) -> String {
    if let Some(dmg) = update
        .asset
        .dmg_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return dmg.to_string();
    }
    format!("{GITHUB_RELEASES_TAG_BASE}/{}", update.tag)
}

/// Opens a fallback URL (such as the `.dmg` or GitHub Release page) in the user's browser.
pub fn open_fallback_url(url: &str) -> Result<(), UpdaterError> {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(url);
        c
    };

    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    return Err(UpdaterError::UnsafeInstallTarget(format!(
        "Cannot open fallback URL automatically on this platform: {url}"
    )));

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| UpdaterError::SwapFailed(format!("failed to open fallback URL: {err}")))?;
        Ok(())
    }
}

/// Detached swap helper script.
///
/// Strategy for atomic replacement even if `STAGED_APP` and `TARGET_APP` are on
/// different filesystems:
/// 1. Wait for `PARENT_PID` to exit (up to 15s).
/// 2. Copy `STAGED_APP` to a sibling temp bundle `${TARGET_APP}.new.$$` on the same filesystem.
///    If this fails, `TARGET_APP` is never touched.
/// 3. Atomically `mv` `TARGET_APP` → `${TARGET_APP}.bak.$$`.
/// 4. Atomically `mv` `${TARGET_APP}.new.$$` → `TARGET_APP`.
///    On failure, immediately roll back `${TARGET_APP}.bak.$$` → `TARGET_APP`.
/// 5. Remove backup & staged directories, clear any quarantine xattr, and optionally relaunch via `open -n`.
const MACOS_SWAP_SCRIPT: &str = r#"#!/bin/sh
set -u

PARENT_PID="$1"
TARGET_APP="$2"
STAGED_APP="$3"
RELAUNCH="$4"
LOG_FILE="$5"

exec >>"$LOG_FILE" 2>&1
echo "[$(date -u '+%Y-%m-%dT%H:%M:%SZ')] Starting swap: pid=$PARENT_PID target=$TARGET_APP staged=$STAGED_APP relaunch=$RELAUNCH"

if [ "$PARENT_PID" -gt 0 ] 2>/dev/null; then
  i=0
  while kill -0 "$PARENT_PID" 2>/dev/null; do
    i=$((i + 1))
    if [ "$i" -ge 150 ]; then
      echo "Timed out waiting for parent PID $PARENT_PID to exit; continuing."
      break
    fi
    sleep 0.1
  done
fi

if [ ! -d "$STAGED_APP" ]; then
  echo "ERROR: staged app bundle missing: $STAGED_APP"
  exit 1
fi

SIBLING_NEW="${TARGET_APP}.new.$$"
BACKUP_APP="${TARGET_APP}.bak.$$"

rm -rf "$SIBLING_NEW" 2>/dev/null || true

# Copy staged bundle onto target filesystem first so the swap itself is two atomic renames.
if ! cp -Rp "$STAGED_APP" "$SIBLING_NEW"; then
  echo "ERROR: failed to copy staged bundle to $SIBLING_NEW"
  rm -rf "$SIBLING_NEW" 2>/dev/null || true
  exit 1
fi

HAD_BACKUP=0
if [ -e "$TARGET_APP" ]; then
  if ! mv "$TARGET_APP" "$BACKUP_APP"; then
    echo "ERROR: failed to move existing bundle to backup $BACKUP_APP"
    rm -rf "$SIBLING_NEW" 2>/dev/null || true
    exit 1
  fi
  HAD_BACKUP=1
fi

if ! mv "$SIBLING_NEW" "$TARGET_APP"; then
  echo "ERROR: failed to move $SIBLING_NEW into $TARGET_APP; rolling back"
  if [ "$HAD_BACKUP" -eq 1 ]; then
    mv "$BACKUP_APP" "$TARGET_APP" 2>/dev/null || true
  fi
  rm -rf "$SIBLING_NEW" 2>/dev/null || true
  exit 1
fi

if [ "$HAD_BACKUP" -eq 1 ]; then
  rm -rf "$BACKUP_APP" 2>/dev/null || true
fi
rm -rf "$STAGED_APP" 2>/dev/null || true
xattr -dr com.apple.quarantine "$TARGET_APP" 2>/dev/null || true

echo "[$(date -u '+%Y-%m-%dT%H:%M:%SZ')] Swap succeeded."

if [ "$RELAUNCH" = "1" ]; then
  open -n "$TARGET_APP"
fi
"#;

/// Spawns the detached macOS swap helper to atomically replace `target_app` with `staged_app`
/// once `parent_pid` exits, and relaunches `target_app` via `open -n` when `relaunch` is `true`.
pub fn spawn_macos_swap_helper(
    parent_pid: u32,
    target_app: &Path,
    staged_app: &Path,
    log_dir: &Path,
    relaunch: bool,
) -> Result<(), UpdaterError> {
    validate_macos_app_bundle(staged_app)?;

    fs::create_dir_all(log_dir)?;
    let script_path = log_dir.join(format!("swap-helper-{}.sh", std::process::id()));
    let log_path = log_dir.join("last-swap.log");
    fs::write(&script_path, MACOS_SWAP_SCRIPT)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::process::CommandExt;

        let mut perms = fs::metadata(&script_path)?.permissions();
        perms.set_mode(0o700);
        fs::set_permissions(&script_path, perms)?;

        let mut cmd = Command::new("/bin/sh");
        cmd.arg(&script_path)
            .arg(parent_pid.to_string())
            .arg(target_app)
            .arg(staged_app)
            .arg(if relaunch { "1" } else { "0" })
            .arg(&log_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);

        cmd.spawn().map_err(|err| {
            UpdaterError::SwapFailed(format!("failed to spawn detached swap helper: {err}"))
        })?;
        Ok(())
    }

    #[cfg(not(unix))]
    {
        let _ = (parent_pid, target_app, relaunch, log_path);
        Err(UpdaterError::UnsafeInstallTarget(
            "macOS bundle swap helper is only supported on Unix platforms".to_string(),
        ))
    }
}

/// Performs an immediate synchronous atomic bundle swap (used by tests and direct swap paths),
/// automatically rolling back the original bundle if moving the staged bundle fails.
pub fn perform_atomic_bundle_swap(target_app: &Path, staged_app: &Path) -> Result<(), UpdaterError> {
    validate_macos_app_bundle(staged_app)?;

    let parent = target_app.parent().ok_or_else(|| {
        UpdaterError::SwapFailed(format!(
            "target bundle '{}' has no parent directory",
            target_app.display()
        ))
    })?;

    let unique = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let sibling_new = parent.join(format!(
        "{}.new.{unique}",
        target_app
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Orchestrator.app")
    ));
    let backup_app = parent.join(format!(
        "{}.bak.{unique}",
        target_app
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Orchestrator.app")
    ));

    copy_dir_recursive(staged_app, &sibling_new)?;

    let had_backup = if target_app.exists() {
        if let Err(err) = fs::rename(target_app, &backup_app) {
            let _ = fs::remove_dir_all(&sibling_new);
            return Err(UpdaterError::SwapFailed(format!(
                "failed to back up '{}': {err}",
                target_app.display()
            )));
        }
        true
    } else {
        false
    };

    if let Err(err) = fs::rename(&sibling_new, target_app) {
        if had_backup {
            let _ = fs::rename(&backup_app, target_app);
        }
        let _ = fs::remove_dir_all(&sibling_new);
        return Err(UpdaterError::SwapFailed(format!(
            "failed to move new bundle into '{}': {err}",
            target_app.display()
        )));
    }

    if had_backup {
        let _ = fs::remove_dir_all(&backup_app);
    }
    let _ = fs::remove_dir_all(staged_app);
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), UpdaterError> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if file_type.is_symlink() {
            #[cfg(unix)]
            {
                let link_target = fs::read_link(&src_path)?;
                std::os::unix::fs::symlink(link_target, &dst_path)?;
            }
        } else {
            fs::copy(&src_path, &dst_path)?;
            fs::set_permissions(&dst_path, fs::metadata(&src_path)?.permissions())?;
        }
    }
    Ok(())
}

fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(
        ".orchestrator-update-probe-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn create_dummy_app_bundle(bundle_path: &Path, version: &str) {
        let macos = bundle_path.join("Contents/MacOS");
        fs::create_dir_all(&macos).unwrap();
        fs::write(
            bundle_path.join("Contents/Info.plist"),
            format!("<plist><string>{version}</string></plist>"),
        )
        .unwrap();
        let bin = macos.join("orchestrator-app");
        fs::write(&bin, format!("#!/bin/sh\necho {version}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&bin).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&bin, perms).unwrap();
        }
    }

    #[test]
    fn detects_dev_build_translocation_and_writable_bundle() {
        // Cargo target binary → DevBuild
        assert_eq!(
            detect_install_target_for_exe(Path::new("/Users/dev/orchestrator/target/debug/orchestrator-app")),
            InstallTarget::DevBuild
        );

        // macOS App Translocation → ReadOnlyOrTranslocated
        let translocated = Path::new(
            "/private/var/folders/xx/yy/T/AppTranslocation/1234/d/Orchestrator.app/Contents/MacOS/orchestrator-app",
        );
        assert!(matches!(
            detect_install_target_for_exe(translocated),
            InstallTarget::ReadOnlyOrTranslocated { .. }
        ));

        // Writable temp .app bundle → WritableAppBundle
        let dir = std::env::temp_dir().join(format!(
            "orchestrator-updater-detect-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let bundle = dir.join("Orchestrator.app");
        create_dummy_app_bundle(&bundle, "0.1.0");

        let exe = bundle.join("Contents/MacOS/orchestrator-app");
        assert_eq!(
            detect_install_target_for_exe(&exe),
            InstallTarget::WritableAppBundle(bundle.clone())
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_swap_replaces_bundle_and_cleans_backup() {
        let dir = std::env::temp_dir().join(format!(
            "orchestrator-updater-swap-sync-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let target = dir.join("Orchestrator.app");
        let staged = dir.join("staged/Orchestrator.app");
        create_dummy_app_bundle(&target, "0.1.0");
        create_dummy_app_bundle(&staged, "0.2.0");

        perform_atomic_bundle_swap(&target, &staged).unwrap();

        let plist = fs::read_to_string(target.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("0.2.0"));
        assert!(!staged.exists());

        // No leftover .bak or .new directories in parent
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                name.contains(".bak.") || name.contains(".new.")
            })
            .collect();
        assert!(leftovers.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detached_macos_swap_helper_replaces_bundle_without_relaunch() {
        let dir = std::env::temp_dir().join(format!(
            "orchestrator-updater-swap-helper-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let target = dir.join("Orchestrator.app");
        let staged = dir.join("staged/Orchestrator.app");
        let log_dir = dir.join("logs");
        create_dummy_app_bundle(&target, "0.1.0");
        create_dummy_app_bundle(&staged, "0.2.0");

        // parent_pid = 0 skips waiting for parent exit; relaunch = false skips `open -n`.
        spawn_macos_swap_helper(0, &target, &staged, &log_dir, false).unwrap();

        // Poll up to 5 seconds for the detached helper to finish swapping.
        let mut updated = false;
        for _ in 0..50 {
            if let Ok(plist) = fs::read_to_string(target.join("Contents/Info.plist"))
                && plist.contains("0.2.0")
                && !staged.exists()
            {
                updated = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        assert!(
            updated,
            "detached swap helper did not update target bundle; log: {:?}",
            fs::read_to_string(log_dir.join("last-swap.log"))
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
