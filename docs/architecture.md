# Architecture & Core Requirements

This document captures the product requirements, system topology, technical stack, and crate architecture for Orchestrator.

## 1. Core UX & Orchestration Features

- **UI Framework:** Built directly on **raw `gpui`** (no third-party GPUI component library), giving full control over custom widgets, theming, performance, and GPUI upgrades.
- **Worktree per Agent (Mandatory — T3Code Style):** Each agent session runs in an isolated Git worktree on an auto-created branch, stored under a central managed directory (e.g., `<app-home>/worktrees/<repo>/<branch>`) with optional per-project path overrides.
- **Open Worktree in IDE / Editor:** One-click action to open any agent's worktree directly in the user's configured IDE/editor (e.g., Antigravity, Zed, VS Code, Cursor, Neovim, or a custom CLI command).
  - *Local machines:* Launches `<editor-cmd> <worktree-path>` directly.
  - *Remote machines:* Optional per-machine SSH host mapping so SSH-capable editors can open the remote worktree directly.
- **Multi-Agent Sidebar:** Sidebar for managing, switching between, and monitoring active agents/sessions across workspaces and machines.
- **Diff Review (Mandatory — T3Code Style):** Built-in diff review supporting both **turn diffs** (incremental changes per agent turn) and **branch diffs** (aggregate changes across the worktree), backed by lightweight Git refs/trees, with a file tree, line-by-line diff view, and Git actions (commit/push/PR).
- **Embedded Terminal + External Terminal (Mandatory):**
  - Integrated terminal pane inside GPUI powered by `alacritty_terminal` + `portable-pty`, automatically spawning **each machine's default login shell** (`$SHELL`, e.g. `zsh`, `fish`, `bash`) so users keep their local/remote `.zshrc`, prompts, aliases, and PATH customizations.
  - Optional **"Open in External Terminal"** action (configurable in Config UI: Terminal.app, Ghostty, iTerm2, Kitty, WezTerm, Alacritty, etc.) opening directly in the agent's worktree.
- **Configuration UI (Included from Start):** Dedicated settings/configuration UI (inspired by T3Code) for managing ACP harnesses, workspaces, editors/terminals, permission defaults, and remote tunnel settings.
- **Permission Modes:** Simple, clear execution modes per session (names subject to refinement):
  - **Plan:** Read-only; no file edits allowed.
  - **Edit:** Asks for user permission before performing edits/actions.
  - **Auto:** Automatically approves actions without prompting.

## 2. Deployment Modes & Remote Topology

Orchestrator supports both a **full desktop app** and a **headless daemon**, built on a single shared **Host Runtime** so any machine can be controlled remotely over **Cloudflare Tunnels**:

- **Headless Daemon Mode:** Runs on remote coding machines (e.g., cloud VMs, Linux servers) without a GUI.
- **Full App Mode (Local + Host):** Runs the GPUI desktop app and embeds the exact same Host Runtime.
- **App-to-App & App-to-Daemon Remote Control:** A client machine (e.g., a laptop running the GPUI app) can remotely control:
  1. Remote machines running the **headless daemon**, and
  2. Remote machines running the **full GPUI app** (e.g., laptop controlling a desktop workstation running the full app).
- **No Remote UI Mirroring Needed:** When controlling a remote machine running the full app, the remote host executes agents/terminals and serves the remote client directly without needing to mirror live UI updates onto the remote machine's physical display.

```text
[Laptop: GPUI App]
   ├── In-process Host Runtime ──▶ Local Worktrees, PTYs, & ACP Harness(es)
   ├── Cloudflare Tunnel (WS)  ──▶ [Remote Server: Daemon]  ──▶ Remote ACP Harness(es)
   └── Cloudflare Tunnel (WS)  ──▶ [Desktop: Full GPUI App] ──▶ Remote ACP Harness(es)
                                   (embeds same Host Runtime)
```

See [Remote Machines & Cloudflare Tunnels](./remote-and-tunnels.md) for tunnel modes and transport details.

## 3. Role of ACP (Agent Client Protocol)

ACP serves strictly as the **communication layer** between Orchestrator and agent harnesses:

- **Harness-agnostic:** Built on the official Rust `agent-client-protocol` crate so any ACP-compliant harness plugs in without custom harness code.
- **Initial Reference Harness:** Start development and testing against **Antigravity CLI**, while remaining strictly standard ACP.
- **Local execution:** The local Host Runtime spawns and speaks ACP (stdio JSON-RPC) directly to the local ACP harness.
- **Remote execution:** When working on a remote machine, the client routes ACP session traffic over the host WebSocket connection to the ACP harness running on that specific remote machine.

See [ACP Integration](./acp.md) for protocol lifecycle and permission mapping.

## 4. Technical Stack & Cargo Workspace Layout

### Core Stack

| Layer | Choice | Rationale |
| --- | --- | --- |
| Desktop UI | Raw `gpui` | GPU-accelerated native Rust UI; full control over custom components & upgrades |
| Async Runtime | `tokio` | Standard async I/O for subprocesses, WebSockets, PTYs, and Git commands |
| ACP SDK | `agent-client-protocol` | Official Rust ACP crate (used by Zed) |
| Terminal Emulation | `alacritty_terminal` + `portable-pty` | Battle-tested VT100/ANSI state machine + cross-platform PTY (same engine Zed uses) |
| Git Operations | System `git` CLI (`tokio::process`) | Full compatibility with Git worktrees, hooks, SSH keys, GPG signing, and user config |
| Persistence | `rusqlite` (SQLite) + TOML config | Lightweight local session/turn history & remote profiles; human-readable config edited via Config UI |
| Remote Transport | WebSockets (`axum` / `tokio-tungstenite`) | Native support over Cloudflare Tunnels + clean multiplexing of ACP, diff, and PTY streams |

### Cargo Workspace Crates

```text
orchestrator/
├── Cargo.toml                  # Workspace root
└── crates/
    ├── orchestrator-protocol/  # Shared Host <-> Client RPC & streaming message types
    ├── orchestrator-acp/       # Standard ACP client wrapper, harness spawner, permission router
    ├── orchestrator-git/       # Worktree lifecycle, hidden checkpoint refs, turn/branch diffs, Git actions
    ├── orchestrator-pty/       # Cross-platform PTY & alacritty_terminal session manager
    ├── orchestrator-host/      # Unified Host Runtime (state, SQLite, config, WS server, cloudflared supervisor)
    ├── orchestrator-daemon/    # Thin headless binary hosting orchestrator-host
    └── orchestrator-app/       # Raw GPUI desktop application (embeds orchestrator-host + connects to remote hosts)
```

## 5. Target Platforms & Phased Scope

- **Phase 1 (Local MVP — Complete):** Local-only features on **macOS** — worktrees, ACP sessions (with Antigravity CLI), Plan/Edit/Auto permissions, turn/branch diff review, embedded terminal (default shell), Open in IDE / External Terminal, SQLite persistence, and Config UI.
- **Phase 2 (Usability & First-Boot — Complete):** First-boot onboarding wizard, environment auto-detection & live ACP test, Workspace Home, rich Markdown chat, multi-line composer, `⌘K` Command Palette, session renaming, native notifications, and standard ACP Model & Effort selection.
- **Phase 3 (Automatic Updates):** GitHub Releases–backed update feed (`latest.json`), signed archive verification, in-app **Updates** settings (Automatic / Notify Only / Off), and safe background download + restart-to-apply flow.
- **Phase 4 (Remote, Daemon & Linux):** Remote machines over Cloudflare Tunnels (Managed + Bring-Your-Own), headless `orchestrator-daemon`, App-to-App remote control, and **Linux** support alongside macOS.
