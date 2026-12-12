use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use thiserror::Error;
use tokio::sync::mpsc;

#[derive(Debug, Error)]
pub enum PtyError {
    #[error("failed to open PTY: {0}")]
    OpenFailed(String),

    #[error("failed to spawn shell `{shell}`: {reason}")]
    SpawnFailed { shell: String, reason: String },

    #[error("failed to write to PTY: {0}")]
    WriteFailed(String),

    #[error("failed to resize PTY: {0}")]
    ResizeFailed(String),
}

#[derive(Debug, Clone)]
pub enum PtyEvent {
    Output(Vec<u8>),
    Exited(Option<i32>),
}

/// Detects the current machine's default shell (honoring an optional override).
pub fn resolve_default_shell(override_shell: Option<&str>) -> String {
    if let Some(custom) = override_shell {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    if let Ok(env_shell) = std::env::var("SHELL") {
        let trimmed = env_shell.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    #[cfg(target_os = "macos")]
    {
        "/bin/zsh".to_string()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        "/bin/bash".to_string()
    }
    #[cfg(windows)]
    {
        "powershell.exe".to_string()
    }
}

/// Live OS pseudo-terminal process running a login shell inside a worktree.
pub struct PtySession {
    shell: String,
    cwd: PathBuf,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
}

impl PtySession {
    pub fn spawn(
        shell: String,
        cwd: PathBuf,
        cols: u16,
        rows: u16,
        event_tx: mpsc::UnboundedSender<PtyEvent>,
    ) -> Result<Self, PtyError> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: rows.max(4),
                cols: cols.max(10),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| PtyError::OpenFailed(err.to_string()))?;

        let mut cmd = CommandBuilder::new(&shell);
        #[cfg(unix)]
        {
            // Spawn as a login shell so the user's shell profile, PATH, aliases,
            // and prompt customizations (.zprofile/.zshrc/.bash_profile) load cleanly.
            let shell_name = std::path::Path::new(&shell)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            if matches!(shell_name, "zsh" | "bash" | "fish" | "ksh" | "mksh" | "nu") {
                cmd.arg("-l");
            }
        }

        cmd.cwd(&cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        if std::env::var_os("LANG").is_none() {
            cmd.env("LANG", "en_US.UTF-8");
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|err| PtyError::SpawnFailed {
                shell: shell.clone(),
                reason: err.to_string(),
            })?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| PtyError::OpenFailed(err.to_string()))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|err| PtyError::OpenFailed(err.to_string()))?;

        let child = Arc::new(Mutex::new(child));
        let child_for_reader = child.clone();

        std::thread::Builder::new()
            .name("orchestrator-pty-reader".to_string())
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if event_tx.send(PtyEvent::Output(buf[..n].to_vec())).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                let exit_code = child_for_reader
                    .lock()
                    .ok()
                    .and_then(|mut c| c.wait().ok())
                    .map(|status| status.exit_code() as i32);
                let _ = event_tx.send(PtyEvent::Exited(exit_code));
            })
            .map_err(|err| PtyError::OpenFailed(err.to_string()))?;

        Ok(Self {
            shell,
            cwd,
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            child,
        })
    }

    pub fn shell(&self) -> &str {
        &self.shell
    }

    pub fn cwd(&self) -> &PathBuf {
        &self.cwd
    }

    pub fn write(&self, data: &[u8]) -> Result<(), PtyError> {
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| PtyError::WriteFailed("PTY writer lock poisoned".to_string()))?;
        writer
            .write_all(data)
            .map_err(|err| PtyError::WriteFailed(err.to_string()))?;
        writer
            .flush()
            .map_err(|err| PtyError::WriteFailed(err.to_string()))
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), PtyError> {
        let master = self
            .master
            .lock()
            .map_err(|_| PtyError::ResizeFailed("PTY master lock poisoned".to_string()))?;
        master
            .resize(PtySize {
                rows: rows.max(4),
                cols: cols.max(10),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| PtyError::ResizeFailed(err.to_string()))
    }

    pub fn kill(&self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.kill();
    }
}
