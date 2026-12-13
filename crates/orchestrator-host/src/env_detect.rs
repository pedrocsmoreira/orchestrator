use orchestrator_protocol::{
    DetectedEnvironment, DetectedHarness, DetectedTool, HarnessConfig, IdePreset, TerminalPreset,
};
use std::path::PathBuf;

/// Probes the current machine for installed ACP CLIs, IDEs, and external terminals.
pub fn detect_environment() -> DetectedEnvironment {
    let harnesses = [
        HarnessConfig::antigravity_preset(),
        HarnessConfig::claude_code_preset(),
        HarnessConfig::codex_preset(),
    ]
    .into_iter()
    .map(|preset| {
        let resolved_path = orchestrator_acp::resolve_harness_command(&preset.command);
        DetectedHarness {
            installed: resolved_path.is_some(),
            resolved_path,
            preset,
        }
    })
    .collect();

    let ides = [
        IdePreset::Antigravity,
        IdePreset::Zed,
        IdePreset::VsCode,
        IdePreset::Cursor,
    ]
    .into_iter()
    .map(|preset| {
        let resolved_path = detect_ide(preset);
        DetectedTool {
            installed: resolved_path.is_some(),
            resolved_path,
            preset,
        }
    })
    .collect();

    let terminals = [
        TerminalPreset::SystemDefault,
        TerminalPreset::Ghostty,
        TerminalPreset::ITerm2,
        TerminalPreset::Kitty,
        TerminalPreset::WezTerm,
        TerminalPreset::Alacritty,
    ]
    .into_iter()
    .map(|preset| {
        let resolved_path = detect_terminal(preset);
        DetectedTool {
            installed: resolved_path.is_some(),
            resolved_path,
            preset,
        }
    })
    .collect();

    DetectedEnvironment {
        harnesses,
        ides,
        terminals,
    }
}

fn detect_ide(preset: IdePreset) -> Option<PathBuf> {
    let cli_name = preset.default_command();
    if !cli_name.is_empty()
        && let Some(path) = find_cli_binary(cli_name)
    {
        return Some(path);
    }

    #[cfg(target_os = "macos")]
    {
        let (app_bundle, bundle_bins): (&str, &[&str]) = match preset {
            IdePreset::Antigravity => (
                "Antigravity.app",
                &[
                    "/Applications/Antigravity.app/Contents/Resources/app/bin/antigravity",
                    "/Applications/Antigravity.app/Contents/Resources/app/bin/agy",
                ],
            ),
            IdePreset::Zed => ("Zed.app", &["/Applications/Zed.app/Contents/MacOS/cli"]),
            IdePreset::VsCode => (
                "Visual Studio Code.app",
                &["/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code"],
            ),
            IdePreset::Cursor => (
                "Cursor.app",
                &["/Applications/Cursor.app/Contents/Resources/app/bin/cursor"],
            ),
            IdePreset::Custom => return None,
        };

        for bin in bundle_bins {
            let p = PathBuf::from(bin);
            if p.is_file() {
                return Some(p);
            }
        }

        if let Some(app_path) = find_macos_app(app_bundle) {
            return Some(app_path);
        }
    }

    None
}

fn detect_terminal(preset: TerminalPreset) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        match preset {
            TerminalPreset::SystemDefault => {
                let sys = PathBuf::from("/System/Applications/Utilities/Terminal.app");
                if sys.exists() {
                    return Some(sys);
                }
                find_macos_app("Terminal.app")
            }
            TerminalPreset::Ghostty => {
                find_macos_app("Ghostty.app").or_else(|| find_cli_binary("ghostty"))
            }
            TerminalPreset::ITerm2 => {
                find_macos_app("iTerm.app").or_else(|| find_macos_app("iTerm2.app"))
            }
            TerminalPreset::Kitty => {
                find_macos_app("kitty.app").or_else(|| find_cli_binary("kitty"))
            }
            TerminalPreset::WezTerm => {
                find_macos_app("WezTerm.app").or_else(|| find_cli_binary("wezterm"))
            }
            TerminalPreset::Alacritty => {
                find_macos_app("Alacritty.app").or_else(|| find_cli_binary("alacritty"))
            }
            TerminalPreset::Custom => None,
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let bin = match preset {
            TerminalPreset::SystemDefault => "x-terminal-emulator",
            TerminalPreset::Ghostty => "ghostty",
            TerminalPreset::ITerm2 => return None,
            TerminalPreset::Kitty => "kitty",
            TerminalPreset::WezTerm => "wezterm",
            TerminalPreset::Alacritty => "alacritty",
            TerminalPreset::Custom => return None,
        };
        find_cli_binary(bin)
    }
}

#[cfg(target_os = "macos")]
fn find_macos_app(bundle_name: &str) -> Option<PathBuf> {
    let mut dirs_to_check = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Applications/Utilities"),
    ];
    if let Some(home) = dirs::home_dir() {
        dirs_to_check.push(home.join("Applications"));
    }

    for dir in dirs_to_check {
        let candidate = dir.join(bundle_name);
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

fn find_cli_binary(name: &str) -> Option<PathBuf> {
    if name.trim().is_empty() {
        return None;
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let mut fallback_dirs = vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    if let Some(home) = dirs::home_dir() {
        fallback_dirs.push(home.join(".local/bin"));
        fallback_dirs.push(home.join(".cargo/bin"));
    }

    for dir in fallback_dirs {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_environment_returns_expected_preset_lists() {
        let env = detect_environment();
        assert_eq!(env.harnesses.len(), 3);
        assert_eq!(env.harnesses[0].preset.id, "antigravity-cli");
        assert_eq!(env.harnesses[1].preset.id, "claude-code");
        assert_eq!(env.harnesses[2].preset.id, "codex-acp");

        assert_eq!(env.ides.len(), 4);
        assert_eq!(env.terminals.len(), 6);

        #[cfg(target_os = "macos")]
        {
            let sys_term = env
                .terminals
                .iter()
                .find(|t| t.preset == TerminalPreset::SystemDefault)
                .expect("SystemDefault terminal preset must exist");
            assert!(sys_term.installed, "macOS Terminal.app should be detected");
        }
    }
}
