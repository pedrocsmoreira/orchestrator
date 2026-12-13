# Phase 4: Daemon, Remote Connections & Linux

**Goal:** Extend the Host Runtime to support remote machines (both headless daemons and remote workstations running the full GPUI app) over Cloudflare Tunnels, and add Linux support — broken into small steps with a **Human Testing Checkpoint** after each step.

---

## Step 4.1: Unified Host WebSocket Server & Remote Client (Localhost Loopback Test)

**Goal:** Expose `orchestrator-host` over an authenticated loopback WebSocket server and verify the entire app works remotely over `ws://127.0.0.1:<port>` before introducing daemons or tunnels.

**Deliverables:**
- Add an embedded `axum` HTTP/WebSocket server inside `orchestrator-host` (bound to `127.0.0.1:<port>`):
  - Bearer token authentication (generated & rotatable via Config UI).
  - Multiplexed RPC + streaming framing for workspaces, worktrees, diffs, Git actions, ACP sessions/permissions, and PTY streams.
- Implement `RemoteHostClient` implementing the exact same `HostClient` trait from Phase 1 (with auto-reconnect and state resync).
- Expose **Host / Remote Access** settings in the Config UI so the full GPUI app itself can act as a remote host (without mirroring remote sessions onto its local display).

**Human Testing Checkpoint:**
- [ ] Enable Remote Host mode in Instance A of the GPUI app (listening on `127.0.0.1:<port>`).
- [ ] Connect Instance B of the GPUI app to Instance A using `ws://127.0.0.1:<port>` + the auth token.
- [ ] From Instance B, create a worktree, run an Antigravity CLI ACP session, approve a permission in Edit mode, inspect Turn/Branch diffs, and run commands in the embedded terminal.
- [ ] Kill and restart Instance A to verify Instance B detects disconnect and reconnects cleanly.

---

## Step 4.2: Headless `orchestrator-daemon` Binary

**Goal:** Package `orchestrator-host` into a standalone headless CLI daemon for servers and remote coding machines that do not run a GUI.

**Deliverables:**
- Add `crates/orchestrator-daemon` binary crate:
  - CLI subcommands (`start`, `status`, `token`, `--config`, `--port`).
  - Clean structured logging and graceful shutdown (stopping child ACP/PTY/tunnel processes cleanly).
  - Reference `launchd` (macOS) and `systemd` (Linux) service templates in `docs/`.

**Human Testing Checkpoint:**
- [ ] Start `orchestrator-daemon` from the command line on a machine without opening the GPUI app.
- [ ] Connect the GPUI app to the running daemon and verify all core flows (worktrees, Antigravity CLI ACP session, diffs, embedded terminal) work identically to Step 4.1.
- [ ] Stop the daemon (`Ctrl+C` / `SIGTERM`) and verify no orphaned harness or shell child processes remain.

---

## Step 4.3: Cloudflare Tunnels (Managed & Bring-Your-Own) + App-to-App Remote Control

**Goal:** Enable secure remote access over Cloudflare Tunnels with full user choice in the Config UI and zero conflict with existing `cloudflared` setups.

**Deliverables:**
- Implement the **Cloudflare Tunnel Supervisor** inside `orchestrator-host` with 3 selectable modes in **Config UI → Remote / Tunnel**:
  1. **Local Only (Disabled)** — no tunnel spawned.
  2. **Managed Cloudflare Tunnel** — spawns and supervises an isolated child `cloudflared` process (`cloudflared tunnel run --token <token>` or dedicated config file) targeting `http://127.0.0.1:<port>`, never touching system `/etc/cloudflared`.
  3. **Bring Your Own Tunnel** — binds `127.0.0.1:<port>` and displays the exact local ingress target (`http://localhost:<port>`) for users routing through an existing `cloudflared` instance.
- Add **Remote Machines** management in Config UI (display name, `wss://` tunnel URL, auth token, optional Cloudflare Access headers, "Test Connection" button).
- Surface live tunnel status & recent `cloudflared` log output in the Config UI for easy troubleshooting.

**Human Testing Checkpoint:**
- [ ] Test **Managed Cloudflare Tunnel** mode on a host machine (even if another `cloudflared` instance already runs on the network/machine) and verify zero conflict.
- [ ] Test **Bring Your Own Tunnel** mode by adding an ingress rule to an existing tunnel.
- [ ] **App-to-Daemon test:** Control a headless `orchestrator-daemon` machine remotely over Cloudflare Tunnel from your laptop.
- [ ] **App-to-App test:** Control your desktop machine (running the full GPUI app) remotely over Cloudflare Tunnel from your laptop.

---

## Step 4.4: Multi-Machine Sidebar UX & Remote IDE Support

**Goal:** Make working across Local and multiple Remote machines effortless inside one unified interface.

**Deliverables:**
- Upgrade the **Multi-Agent Sidebar** to group projects/agents by Machine (`Local` + each configured Remote Machine) with live connection & latency indicators.
- Ensure embedded terminals opened on remote agents spawn the **remote machine's** default shell (`zsh`/`bash`/`fish` with remote customizations).
- Add optional per-machine **SSH Host Alias** in Config UI and wire **"Open in IDE"** for remote worktrees to launch SSH-capable editors (e.g., Antigravity, VS Code, Cursor, Zed) directly against the remote worktree path.

**Human Testing Checkpoint:**
- [ ] Manage agents on both your Local machine and at least one Remote machine side by side in the same sidebar.
- [ ] Open an embedded terminal on a remote agent — verify it opens the remote machine's default shell inside the remote worktree.
- [ ] Configure an SSH host alias for the remote machine and click **Open in IDE** on a remote worktree — verify your IDE opens the remote worktree directly.

---

## Step 4.5: Linux Cross-Platform Support & Release Hardening

**Goal:** Ensure full first-class support for both **macOS** and **Linux** (desktop app and headless daemon).

**Deliverables:**
- Verify and fix Linux-specific behavior across all crates:
  - Raw `gpui` rendering, windowing, fonts, and clipboard on Linux (Wayland & X11).
  - Linux shell discovery (`/etc/passwd` / `$SHELL`), PTY behavior, and Linux external terminal / IDE launchers.
  - Cross-platform config/data directory paths and `orchestrator-daemon` systemd integration.
- Add Linux release build jobs to `.github/workflows/release.yml` (feeding into the auto-updater manifest) and document macOS + Linux build steps in `docs/`.

**Human Testing Checkpoint (Phase 4 Full Release Sign-Off):**
- [ ] Build and run `orchestrator-app` natively on Linux (verify UI, worktrees, ACP, diffs, embedded terminal, IDE/terminal openers).
- [ ] Build and run `orchestrator-daemon` on Linux (including via `systemd` service).
- [ ] Run end-to-end cross-OS remote control (e.g., macOS laptop controlling Linux daemon over Cloudflare Tunnel, and macOS laptop controlling desktop full app).
