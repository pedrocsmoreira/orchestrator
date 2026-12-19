use crate::PermissionMode;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

/// Configuration for an ACP-compatible agent harness executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessConfig {
    pub id: String,
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

impl HarnessConfig {
    pub fn antigravity_preset() -> Self {
        Self {
            id: "antigravity-cli".to_string(),
            name: "Antigravity CLI".to_string(),
            command: "agy".to_string(),
            args: vec!["acp".to_string()],
            env: BTreeMap::new(),
        }
    }

    pub fn claude_code_preset() -> Self {
        Self {
            id: "claude-code".to_string(),
            name: "Claude Code (ACP)".to_string(),
            command: "claude-code-acp".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
        }
    }

    pub fn codex_preset() -> Self {
        Self {
            id: "codex-acp".to_string(),
            name: "Codex (ACP)".to_string(),
            command: "codex-acp".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
        }
    }

    pub fn command_preview(&self) -> String {
        if self.args.is_empty() {
            self.command.clone()
        } else {
            format!("{} {}", self.command, self.args.join(" "))
        }
    }
}

/// Settings governing T3Code-style isolated Git worktrees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeConfig {
    pub base_dir: PathBuf,
    pub branch_prefix: String,
}

impl Default for WorktreeConfig {
    fn default() -> Self {
        Self {
            base_dir: PathBuf::from("~/.orchestrator/worktrees"),
            branch_prefix: "orchestrator/".to_string(),
        }
    }
}

/// Built-in IDE/editor presets for the "Open in IDE" worktree launcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IdePreset {
    #[default]
    Antigravity,
    Zed,
    VsCode,
    Cursor,
    Custom,
}

impl IdePreset {
    pub const ALL: [IdePreset; 5] = [
        IdePreset::Antigravity,
        IdePreset::Zed,
        IdePreset::VsCode,
        IdePreset::Cursor,
        IdePreset::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            IdePreset::Antigravity => "Antigravity",
            IdePreset::Zed => "Zed",
            IdePreset::VsCode => "VS Code",
            IdePreset::Cursor => "Cursor",
            IdePreset::Custom => "Custom",
        }
    }

    pub fn default_command(self) -> &'static str {
        match self {
            IdePreset::Antigravity => "antigravity",
            IdePreset::Zed => "zed",
            IdePreset::VsCode => "code",
            IdePreset::Cursor => "cursor",
            IdePreset::Custom => "",
        }
    }
}

/// Built-in external terminal presets for the "Open in External Terminal" action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TerminalPreset {
    #[default]
    SystemDefault,
    Ghostty,
    ITerm2,
    Kitty,
    WezTerm,
    Alacritty,
    Custom,
}

impl TerminalPreset {
    pub const ALL: [TerminalPreset; 7] = [
        TerminalPreset::SystemDefault,
        TerminalPreset::Ghostty,
        TerminalPreset::ITerm2,
        TerminalPreset::Kitty,
        TerminalPreset::WezTerm,
        TerminalPreset::Alacritty,
        TerminalPreset::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TerminalPreset::SystemDefault => "System Default",
            TerminalPreset::Ghostty => "Ghostty",
            TerminalPreset::ITerm2 => "iTerm2",
            TerminalPreset::Kitty => "Kitty",
            TerminalPreset::WezTerm => "WezTerm",
            TerminalPreset::Alacritty => "Alacritty",
            TerminalPreset::Custom => "Custom",
        }
    }
}

/// External editor, external terminal, and shell override preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ExternalToolsConfig {
    #[serde(default)]
    pub ide_preset: IdePreset,
    #[serde(default)]
    pub ide_custom_command: String,
    #[serde(default)]
    pub terminal_preset: TerminalPreset,
    #[serde(default)]
    pub terminal_custom_command: String,
    #[serde(default)]
    pub shell_override: Option<String>,
}

impl ExternalToolsConfig {
    pub fn resolved_ide_command(&self) -> String {
        match self.ide_preset {
            IdePreset::Custom => self.ide_custom_command.trim().to_string(),
            preset => preset.default_command().to_string(),
        }
    }
}

/// Default behavior settings for new agent sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DefaultsConfig {
    #[serde(default)]
    pub permission_mode: PermissionMode,
}

/// Application automatic update preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatesConfig {
    #[serde(default = "default_true")]
    pub auto_update: bool,
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self { auto_update: true }
    }
}

fn default_true() -> bool {
    true
}

/// Application color theme preference (Zed One Dark / One Light).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 3] = [ThemeMode::System, ThemeMode::Dark, ThemeMode::Light];

    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::System => "System",
            ThemeMode::Dark => "Dark",
            ThemeMode::Light => "Light",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            ThemeMode::System => "Match your OS appearance automatically",
            ThemeMode::Dark => "Tokyo Night dark palette",
            ThemeMode::Light => "Tokyo Night light palette",
        }
    }
}

/// Root persisted Orchestrator configuration (`config.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub onboarding_completed: bool,
    #[serde(default = "default_true")]
    pub notifications_enabled: bool,
    #[serde(default)]
    pub theme: ThemeMode,
    pub default_harness_id: String,
    #[serde(default)]
    pub harnesses: Vec<HarnessConfig>,
    #[serde(default)]
    pub worktrees: WorktreeConfig,
    #[serde(default)]
    pub external_tools: ExternalToolsConfig,
    #[serde(default)]
    pub defaults: DefaultsConfig,
    #[serde(default)]
    pub updates: UpdatesConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        let agy = HarnessConfig::antigravity_preset();
        Self {
            onboarding_completed: false,
            notifications_enabled: true,
            theme: ThemeMode::System,
            default_harness_id: agy.id.clone(),
            harnesses: vec![agy],
            worktrees: WorktreeConfig::default(),
            external_tools: ExternalToolsConfig::default(),
            defaults: DefaultsConfig::default(),
            updates: UpdatesConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn default_harness(&self) -> Option<&HarnessConfig> {
        self.harnesses
            .iter()
            .find(|h| h.id == self.default_harness_id)
            .or_else(|| self.harnesses.first())
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.harnesses.is_empty() {
            return Err("At least one ACP harness must be configured.".to_string());
        }

        let mut seen_ids = HashSet::new();
        for harness in &self.harnesses {
            let id = harness.id.trim();
            if id.is_empty() {
                return Err("Every ACP harness must have a non-empty ID.".to_string());
            }
            if !seen_ids.insert(id.to_string()) {
                return Err(format!("Duplicate ACP harness ID: '{id}'."));
            }
            if harness.name.trim().is_empty() {
                return Err(format!("ACP harness '{id}' must have a display name."));
            }
            if harness.command.trim().is_empty() {
                return Err(format!(
                    "ACP harness '{}' must specify an executable command.",
                    harness.name
                ));
            }
        }

        if !self.harnesses.iter().any(|h| h.id == self.default_harness_id) {
            return Err(format!(
                "Default harness '{}' does not match any configured harness.",
                self.default_harness_id
            ));
        }

        if self.worktrees.base_dir.as_os_str().is_empty() {
            return Err("Worktree base directory cannot be empty.".to_string());
        }

        if self.worktrees.branch_prefix.trim().is_empty() {
            return Err("Worktree branch prefix cannot be empty.".to_string());
        }

        if self.external_tools.ide_preset == IdePreset::Custom
            && self.external_tools.ide_custom_command.trim().is_empty()
        {
            return Err("Custom IDE preset requires a command.".to_string());
        }

        if self.external_tools.terminal_preset == TerminalPreset::Custom
            && self.external_tools.terminal_custom_command.trim().is_empty()
        {
            return Err("Custom external terminal preset requires a command.".to_string());
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid_and_includes_antigravity_cli() {
        let cfg = AppConfig::default();
        assert!(cfg.validate().is_ok());
        assert!(!cfg.onboarding_completed);
        assert!(cfg.notifications_enabled);
        assert!(cfg.updates.auto_update);
        let harness = cfg.default_harness().expect("default harness should exist");
        assert_eq!(harness.id, "antigravity-cli");
        assert_eq!(harness.command, "agy");
        assert_eq!(harness.args, vec!["acp"]);
    }

    #[test]
    fn validation_catches_invalid_configs() {
        let mut cfg = AppConfig::default();
        cfg.harnesses.clear();
        assert!(cfg.validate().is_err());

        let mut cfg = AppConfig::default();
        cfg.external_tools.ide_preset = IdePreset::Custom;
        cfg.external_tools.ide_custom_command = "   ".to_string();
        assert!(cfg.validate().is_err());

        let mut cfg = AppConfig::default();
        cfg.worktrees.branch_prefix = "".to_string();
        assert!(cfg.validate().is_err());
    }
}
