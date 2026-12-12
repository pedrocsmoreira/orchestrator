use orchestrator_protocol::{ExternalToolsConfig, IdePreset, TerminalPreset};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Launches the configured IDE/editor pointing directly at `worktree_path`.
pub fn open_in_ide(tools: &ExternalToolsConfig, worktree_path: &Path) -> Result<String, String> {
    if !worktree_path.exists() {
        return Err(format!(
            "Worktree path does not exist: {}",
            worktree_path.display()
        ));
    }

    match tools.ide_preset {
        IdePreset::Custom => {
            let cmd = tools.ide_custom_command.trim();
            if cmd.is_empty() {
                return Err("Custom IDE command is empty. Configure it in Settings.".to_string());
            }
            spawn_custom_command(cmd, worktree_path)?;
            Ok(format!("Launched `{cmd}` in {}", worktree_path.display()))
        }
        preset => {
            let cli_name = preset.default_command();
            if let Some(bin_path) = resolve_cli_binary(cli_name, preset) {
                Command::new(&bin_path)
                    .arg(worktree_path)
                    .spawn()
                    .map_err(|err| format!("Failed to launch {}: {err}", bin_path.display()))?;
                return Ok(format!(
                    "Opened {} in {}",
                    worktree_path.display(),
                    preset.label()
                ));
            }

            #[cfg(target_os = "macos")]
            {
                let app_name = macos_ide_app_name(preset);
                run_macos_open(app_name, &[worktree_path.to_string_lossy().as_ref()])?;
                Ok(format!(
                    "Opened {} in {}",
                    worktree_path.display(),
                    preset.label()
                ))
            }

            #[cfg(not(target_os = "macos"))]
            {
                Err(format!(
                    "Could not find `{cli_name}` on PATH. Install its CLI or set a Custom IDE command in Settings."
                ))
            }
        }
    }
}

/// Launches the configured external terminal application directly inside `worktree_path`.
pub fn open_in_external_terminal(
    tools: &ExternalToolsConfig,
    worktree_path: &Path,
) -> Result<String, String> {
    if !worktree_path.exists() {
        return Err(format!(
            "Worktree path does not exist: {}",
            worktree_path.display()
        ));
    }

    if tools.terminal_preset == TerminalPreset::Custom {
        let cmd = tools.terminal_custom_command.trim();
        if cmd.is_empty() {
            return Err(
                "Custom external terminal command is empty. Configure it in Settings.".to_string(),
            );
        }
        spawn_custom_command(cmd, worktree_path)?;
        return Ok(format!(
            "Launched external terminal `{cmd}` in {}",
            worktree_path.display()
        ));
    }

    #[cfg(target_os = "macos")]
    {
        let path_str = worktree_path.to_string_lossy().to_string();
        match tools.terminal_preset {
            TerminalPreset::SystemDefault => {
                run_macos_open("Terminal", &[&path_str])?;
            }
            TerminalPreset::Ghostty => {
                run_macos_open("Ghostty", &[&path_str])?;
            }
            TerminalPreset::ITerm2 => {
                run_macos_open("iTerm", &[&path_str])?;
            }
            TerminalPreset::Kitty => {
                run_macos_open("kitty", &["--args", "--directory", &path_str])?;
            }
            TerminalPreset::WezTerm => {
                run_macos_open("WezTerm", &["--args", "start", "--cwd", &path_str])?;
            }
            TerminalPreset::Alacritty => {
                run_macos_open("Alacritty", &["--args", "--working-directory", &path_str])?;
            }
            TerminalPreset::Custom => unreachable!(),
        }

        Ok(format!(
            "Opened {} in {}",
            worktree_path.display(),
            tools.terminal_preset.label()
        ))
    }

    #[cfg(not(target_os = "macos"))]
    {
        let bin = match tools.terminal_preset {
            TerminalPreset::SystemDefault => "x-terminal-emulator",
            TerminalPreset::Ghostty => "ghostty",
            TerminalPreset::ITerm2 => "x-terminal-emulator",
            TerminalPreset::Kitty => "kitty",
            TerminalPreset::WezTerm => "wezterm",
            TerminalPreset::Alacritty => "alacritty",
            TerminalPreset::Custom => unreachable!(),
        };
        Command::new(bin)
            .current_dir(worktree_path)
            .spawn()
            .map_err(|err| format!("Failed to launch {bin}: {err}"))?;
        Ok(format!(
            "Opened {} in {}",
            worktree_path.display(),
            tools.terminal_preset.label()
        ))
    }
}

#[cfg(target_os = "macos")]
fn macos_ide_app_name(preset: IdePreset) -> &'static str {
    match preset {
        IdePreset::Antigravity => "Antigravity",
        IdePreset::Zed => "Zed",
        IdePreset::VsCode => "Visual Studio Code",
        IdePreset::Cursor => "Cursor",
        IdePreset::Custom => "",
    }
}

#[cfg(target_os = "macos")]
fn run_macos_open(app_name: &str, args: &[&str]) -> Result<(), String> {
    let mut cmd = Command::new("open");
    cmd.arg("-a").arg(app_name);
    for arg in args {
        cmd.arg(arg);
    }
    let output = cmd
        .output()
        .map_err(|err| format!("Failed to execute `open -a {app_name}`: {err}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if stderr.is_empty() {
            format!("Could not open application `{app_name}`.")
        } else {
            stderr
        })
    }
}

fn resolve_cli_binary(cli_name: &str, preset: IdePreset) -> Option<PathBuf> {
    if cli_name.is_empty() {
        return None;
    }

    // 1. Search current PATH.
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(cli_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    // 2. Common user/Homebrew bin directories on macOS (useful when launched from Finder/GUI).
    let mut extra_dirs = vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    if let Some(home) = dirs::home_dir() {
        extra_dirs.push(home.join(".local/bin"));
    }
    for dir in extra_dirs {
        let candidate = dir.join(cli_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    // 3. Known macOS app-bundle CLI shims.
    #[cfg(target_os = "macos")]
    {
        let bundle_candidates: &[&str] = match preset {
            IdePreset::Antigravity => &[
                "/Applications/Antigravity.app/Contents/Resources/app/bin/antigravity",
                "/Applications/Antigravity.app/Contents/Resources/app/bin/agy",
            ],
            IdePreset::Zed => &["/Applications/Zed.app/Contents/MacOS/cli"],
            IdePreset::VsCode => {
                &["/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code"]
            }
            IdePreset::Cursor => &["/Applications/Cursor.app/Contents/Resources/app/bin/cursor"],
            IdePreset::Custom => &[],
        };
        for path in bundle_candidates {
            let candidate = PathBuf::from(path);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    let _ = preset;

    None
}

fn spawn_custom_command(raw_command: &str, worktree_path: &Path) -> Result<(), String> {
    let parts = shlex::split(raw_command)
        .ok_or_else(|| format!("Invalid shell quoting in command: `{raw_command}`"))?;
    let Some((program, args)) = parts.split_first() else {
        return Err("Command cannot be empty.".to_string());
    };

    let path_str = worktree_path.to_string_lossy().to_string();
    let mut has_placeholder = false;
    let resolved_args: Vec<String> = args
        .iter()
        .map(|arg| {
            if arg.contains("{path}") {
                has_placeholder = true;
                arg.replace("{path}", &path_str)
            } else {
                arg.clone()
            }
        })
        .collect();

    let mut cmd = Command::new(program);
    cmd.current_dir(worktree_path).args(&resolved_args);
    if !has_placeholder {
        cmd.arg(worktree_path);
    }

    cmd.spawn()
        .map_err(|err| format!("Failed to spawn `{program}`: {err}"))?;
    Ok(())
}
