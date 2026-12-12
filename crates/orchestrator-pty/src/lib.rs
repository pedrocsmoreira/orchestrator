pub mod emulator;
pub mod pty;

pub use emulator::{
    DEFAULT_BG, DEFAULT_FG, RgbColor, TerminalCell, TerminalEmulator, TerminalSnapshot,
};
pub use pty::{PtyError, PtyEvent, PtySession, resolve_default_shell};

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;
    use tokio::sync::mpsc;

    #[test]
    fn emulator_parses_ansi_colors_text_and_selection() {
        let mut emu = TerminalEmulator::new(40, 10);
        emu.feed(b"\x1b[32mhello\x1b[0m world\r\nsecond line");

        let snap = emu.snapshot();
        assert_eq!(snap.cols, 40);
        assert_eq!(snap.rows, 10);
        assert_eq!(snap.extract_text((0, 0), (0, 10)), "hello world");
        assert_eq!(snap.extract_text((1, 0), (1, 10)), "second line");
        // Green ANSI foreground on 'h' vs default foreground on 'w'.
        assert_ne!(snap.grid[0][0].fg, DEFAULT_FG);
        assert_eq!(snap.grid[0][6].fg, DEFAULT_FG);
    }

    #[tokio::test]
    async fn real_pty_spawns_shell_and_echoes_output() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let shell = resolve_default_shell(None);
        let cwd = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| PathBuf::from("/tmp"));

        let pty = PtySession::spawn(shell, cwd, 80, 24, tx).expect("PTY spawn should succeed");
        pty.write(b"echo ORCHESTRATOR_PTY_OK\n").unwrap();
        pty.write(b"exit\n").unwrap();

        let mut emu = TerminalEmulator::new(80, 24);
        let mut found = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);

        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(250), rx.recv()).await {
                Ok(Some(PtyEvent::Output(bytes))) => {
                    emu.feed(&bytes);
                    let snap = emu.snapshot();
                    let all_text = snap.extract_text((0, 0), (23, 79));
                    if all_text.contains("ORCHESTRATOR_PTY_OK") {
                        found = true;
                        break;
                    }
                }
                Ok(Some(PtyEvent::Exited(_))) | Ok(None) => break,
                Err(_) => continue,
            }
        }

        assert!(found, "expected PTY output to contain ORCHESTRATOR_PTY_OK");
        pty.kill();
    }
}
