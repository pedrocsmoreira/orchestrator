use orchestrator_protocol::{AppConfig, ProtocolError};
use std::fs;
use std::path::{Path, PathBuf};

/// Manages reading and writing `config.toml` on disk.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    path: PathBuf,
}

impl ConfigStore {
    pub fn default_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("orchestrator")
            .join("config.toml")
    }

    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads `config.toml` from disk if it exists, or persists and returns the
    /// default configuration on first run.
    pub fn load_or_init(&self) -> Result<AppConfig, ProtocolError> {
        if !self.path.exists() {
            let default_cfg = AppConfig::default();
            // Best-effort initial write so the user immediately has a config file on disk.
            let _ = self.save(&default_cfg);
            return Ok(default_cfg);
        }

        let raw = fs::read_to_string(&self.path).map_err(|err| {
            ProtocolError::Io(format!(
                "failed to read config at {}: {err}",
                self.path.display()
            ))
        })?;

        let parsed: AppConfig = toml::from_str(&raw).map_err(|err| {
            ProtocolError::InvalidConfig(format!(
                "failed to parse {}: {err}",
                self.path.display()
            ))
        })?;

        parsed.validate().map_err(ProtocolError::InvalidConfig)?;
        Ok(parsed)
    }

    /// Validates and atomically writes `config.toml` to disk.
    pub fn save(&self, config: &AppConfig) -> Result<(), ProtocolError> {
        config.validate().map_err(ProtocolError::InvalidConfig)?;

        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                ProtocolError::Io(format!(
                    "failed to create config directory {}: {err}",
                    parent.display()
                ))
            })?;
        }

        let serialized = toml::to_string_pretty(config)
            .map_err(|err| ProtocolError::Internal(format!("failed to serialize config: {err}")))?;

        let tmp_path = self.path.with_extension("toml.tmp");
        fs::write(&tmp_path, serialized).map_err(|err| {
            ProtocolError::Io(format!(
                "failed to write temp config {}: {err}",
                tmp_path.display()
            ))
        })?;

        fs::rename(&tmp_path, &self.path).map_err(|err| {
            let _ = fs::remove_file(&tmp_path);
            ProtocolError::Io(format!(
                "failed to replace config at {}: {err}",
                self.path.display()
            ))
        })?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orchestrator_protocol::{HarnessConfig, IdePreset, PermissionMode, TerminalPreset};
    use std::collections::BTreeMap;

    fn temp_config_path(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("orchestrator-test-{}-{}", std::process::id(), name))
            .join("config.toml")
    }

    #[test]
    fn load_or_init_creates_default_toml_and_round_trips() {
        let path = temp_config_path("roundtrip");
        let _ = fs::remove_dir_all(path.parent().unwrap());

        let store = ConfigStore::new(path.clone());
        let initial = store.load_or_init().expect("initial load should succeed");
        assert!(path.exists());
        assert_eq!(initial.default_harness_id, "antigravity-cli");

        let mut updated = initial;
        updated.defaults.permission_mode = PermissionMode::Auto;
        updated.external_tools.ide_preset = IdePreset::Zed;
        updated.external_tools.terminal_preset = TerminalPreset::Ghostty;
        updated.external_tools.shell_override = Some("/opt/homebrew/bin/fish".to_string());
        updated.worktrees.branch_prefix = "feat/".to_string();
        updated.updates.auto_update = false;

        let mut env = BTreeMap::new();
        env.insert("RUST_LOG".to_string(), "info".to_string());
        updated.harnesses.push(HarnessConfig {
            id: "claude-code".to_string(),
            name: "Claude Code".to_string(),
            command: "claude-code-acp".to_string(),
            args: vec!["--stdio".to_string()],
            env,
        });

        store.save(&updated).expect("save should succeed");

        let reloaded = store.load_or_init().expect("reload should succeed");
        assert_eq!(reloaded, updated);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn save_rejects_invalid_config() {
        let path = temp_config_path("invalid");
        let _ = fs::remove_dir_all(path.parent().unwrap());

        let store = ConfigStore::new(path.clone());
        let mut invalid = AppConfig::default();
        invalid.harnesses.clear();

        let err = store.save(&invalid).unwrap_err();
        assert!(matches!(err, ProtocolError::InvalidConfig(_)));
        assert!(!path.exists());
    }
}
