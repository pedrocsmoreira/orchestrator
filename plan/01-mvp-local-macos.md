# Phase 1: The Local App (macOS MVP)

**Goal:** Build the complete local macOS desktop application on Rust + raw GPUI — step by step, with a concrete **Human Testing Checkpoint** after every step before moving forward.

---

## Step 1.1: Cargo Workspace & Runnable Raw GPUI Shell

**Goal:** Establish the Cargo workspace architecture and launch a working raw GPUI desktop window with the core layout skeleton.

**Deliverables:**
- Initialize Cargo workspace with the core crate boundaries:
  - `crates/orchestrator-protocol` (shared domain types + `HostClient` async trait so the UI never couples to local-only code)
  - `crates/orchestrator-host` (in-process local host skeleton)
  - `crates/orchestrator-app` (raw GPUI desktop app)
- Set up raw GPUI theme tokens (colors, spacing, typography) and foundational primitives: button, text input, scrollable container, tabs, badges, collapsible drawer, and split layout.
- Build the main shell layout with placeholder views:
  - Left: Multi-agent sidebar
  - Center: Agent workspace / chat area
  - Right: Diff review panel (collapsible)
  - Bottom: Embedded terminal drawer (collapsible)

**Human Testing Checkpoint:**
- [ ] `cargo run -p orchestrator-app` builds cleanly and opens a native macOS window.
- [ ] Sidebar, center pane, diff panel, and bottom drawer render cleanly and toggle/resize smoothly.
- [ ] Basic text input, buttons, and keyboard focus work without glitches.

---

## Step 1.2: Config Store & Config UI

**Goal:** Persist user preferences in a TOML config file and expose them through a dedicated Config UI from the start.

**Deliverables:**
- TOML config loader/saver in `orchestrator-host` (stored in the standard OS config directory).
- Schema covering:
  - **ACP Harnesses:** list of named harnesses (executable path, args, env vars), with an **Antigravity CLI** preset ready to configure.
  - **Worktrees:** base managed directory (default `<app-home>/worktrees`) + branch prefix.
  - **External Tools:** preferred IDE/editor command (Antigravity, Zed, VS Code, Cursor, or custom) and external terminal app (Terminal.app, Ghostty, iTerm2, Kitty, WezTerm, Alacritty, or custom).
  - **Defaults:** default permission mode (`Plan` / `Edit` / `Auto`) and optional shell override (defaults to machine `$SHELL`).
- **Config UI** screen/modal in raw GPUI with tabbed sections and instant save/validation feedback.

**Human Testing Checkpoint:**
- [ ] Open the Config UI from the app header/sidebar.
- [ ] Configure the Antigravity CLI harness, preferred IDE, and preferred external terminal.
- [ ] Quit and relaunch the app — verify all settings persist and reload accurately from disk.

---

## Step 1.3: Git Worktrees, Multi-Agent Sidebar & IDE / External Terminal Launchers

**Goal:** Add local Git repositories, spin up isolated T3Code-style worktrees per agent, and open any worktree directly in an IDE or external terminal.

**Deliverables:**
- Add `crates/orchestrator-git` using the system `git` CLI (`tokio::process`):
  - Register/validate local Git repositories (detect repo root, name, default branch).
  - Provision isolated worktrees under `<worktree-root>/<repo>/<branch>` on a fresh branch (with optional per-project path override).
  - List worktrees, check dirty status, and cleanly remove worktrees/branches.
- Wire the **Multi-Agent Sidebar** to real projects & agent worktrees (`+ Add Repo`, `+ New Agent`, delete/archive worktree).
- Wire header quick actions on the active agent worktree:
  - **Open in IDE** (`<editor-cmd> <worktree-path>`)
  - **Open in External Terminal** (launches configured macOS terminal directly in `<worktree-path>`)

**Human Testing Checkpoint:**
- [ ] Add a real local Git repository in the sidebar.
- [ ] Create 2 separate agents on that repo; verify 2 isolated worktree folders and branches are created cleanly without touching the main checkout.
- [ ] Click **Open in IDE** on Agent 1 — confirm your configured IDE opens directly in Agent 1's worktree.
- [ ] Click **Open in External Terminal** on Agent 2 — confirm your configured terminal opens directly in Agent 2's worktree.
- [ ] Delete one agent/worktree and verify both the worktree directory and Git worktree registration are cleaned up.

---

## Step 1.4: ACP Integration (Antigravity CLI) & Streaming Chat

**Goal:** Connect Orchestrator to real ACP harnesses using the official `agent-client-protocol` Rust crate and run interactive agent turns inside a worktree.

**Deliverables:**
- Add `crates/orchestrator-acp` built on `agent-client-protocol` over `tokio` child stdio:
  - Spawn the configured ACP harness inside the agent's worktree `cwd`.
  - Perform `initialize` and `session/new`, track `sessionId`.
  - Dispatch `session/prompt`, stream `session/update` notifications (assistant text, thoughts, tool calls, status), and support cancelling an in-flight turn.
  - Add unit/integration tests with a mock ACP server for reliable automated testing.
- Build the **Agent Conversation View** in the center GPUI pane:
  - Prompt composer (multi-line input, send shortcut, stop/cancel button).
  - Live streaming message list with assistant output, collapsible thinking/tool call cards, and error display.

**Human Testing Checkpoint:**
- [ ] Start a session using **Antigravity CLI** inside an agent's worktree.
- [ ] Send a prompt (e.g., ask it to inspect the repo and summarize files) and watch streaming responses and tool calls render live.
- [ ] Send a follow-up prompt in the same session to verify context continuity.
- [ ] Trigger a longer prompt and click **Stop/Cancel** to verify clean cancellation without hanging the subprocess.

---

## Step 1.5: Permission Modes (Plan / Edit / Auto)

**Goal:** Implement the 3-mode permission system mapped cleanly onto ACP's `session/request_permission`.

**Deliverables:**
- Implement permission policy routing in `orchestrator-acp`:
  - **Plan:** Automatically rejects mutating/edit permission requests (read-only mode).
  - **Edit:** Pauses tool execution and forwards the permission request to the GPUI client.
  - **Auto:** Automatically approves permission requests.
- UI updates in `orchestrator-app`:
  - Mode selector pill/dropdown (**Plan / Edit / Auto**) in the session composer bar.
  - Inline **Permission Approval Card** in the chat stream (showing requested action/tool details + **Allow** / **Reject** buttons).
  - Sidebar attention badge when a background agent is waiting for approval.

**Human Testing Checkpoint:**
- [ ] In **Plan** mode, ask the agent to modify a file — verify edits are blocked cleanly and the agent responds accordingly.
- [ ] Switch to **Edit** mode and ask the agent to edit a file — verify an inline approval card appears, test **Reject** first, then retry and test **Allow**.
- [ ] Switch to **Auto** mode and ask for another small edit — verify it completes without prompting.
- [ ] Trigger a permission request in a background agent and verify the sidebar highlights that it needs attention.

---

## Step 1.6: Turn & Branch Diff Review Panel + Git Actions

**Goal:** Deliver the T3Code-style Diff Review experience with both Turn Diffs and Branch Diffs plus basic Git actions.

**Deliverables:**
- Extend `orchestrator-git`:
  - Lightweight pre-turn and post-turn checkpoints using hidden Git trees/refs (no heavy file duplication).
  - Compute **Turn Diff** (between pre-turn and post-turn refs) and **Branch Diff** (full changes against the worktree's base branch + working tree).
  - Parse unified diffs into structured file/hunk/line models.
  - Git actions: revert individual file, stage all / commit with message, and push branch.
- Build the **Diff Review Panel** in raw GPUI:
  - Toggle between **Turn Diff** (with turn selector) and **Branch Diff**.
  - Changed files list with `+added / -removed` stats and file status badges.
  - Scrollable unified line-by-line diff viewer with line numbers and syntax/diff coloring.
  - Commit message input + **Commit**, **Push**, and **Revert File** actions.

**Human Testing Checkpoint:**
- [ ] Have an agent make changes across **2 separate turns** in a worktree.
- [ ] Inspect **Turn Diff** for Turn 1 and Turn 2 — verify each shows only that turn's edits.
- [ ] Switch to **Branch Diff** — verify it shows the combined diff across both turns.
- [ ] Test **Revert File** on a changed file and confirm it disappears from the diff.
- [ ] Commit the remaining changes from the Diff Review panel and verify `git log` / `git status` in the worktree matches.

---

## Step 1.7: Embedded Terminal (Machine Default Shell)

**Goal:** Render a fast, usable embedded terminal inside GPUI that spawns the user's real default login shell (`zsh`, etc.) in the active agent's worktree.

**Deliverables:**
- Add `crates/orchestrator-pty` using `alacritty_terminal` + `portable-pty`:
  - Detect and spawn the user's default login shell (`$SHELL` / login flag, or Config UI override) with `cwd` set to the agent's worktree.
  - Support PTY input/output streaming, terminal resize, scrollback buffer, and clean teardown.
- Build a raw GPUI **Terminal Canvas** inside the bottom drawer:
  - Render grid cells, foreground/background ANSI + truecolor attributes, cursor, text selection, and clipboard copy/paste.
  - Support multiple terminal tabs per agent worktree; switching agents switches to that agent's terminal(s).

**Human Testing Checkpoint:**
- [ ] Open the embedded terminal drawer on an agent worktree — verify your default `zsh` prompt, aliases, and PATH load just like your normal terminal.
- [ ] Verify `pwd` matches the active agent's worktree directory.
- [ ] Run everyday commands (`git status`, `cargo --version`, colored output, interactive TUI or pager), test copy/paste, and resize the drawer.
- [ ] Switch to a second agent worktree and verify it maintains its own separate shell session in its own directory.

---

## Step 1.8: SQLite Persistence & Parallel Multi-Agent Polish

**Goal:** Persist sessions, messages, and checkpoints across restarts and polish running multiple parallel agents locally.

**Deliverables:**
- Add SQLite persistence (`rusqlite`) inside `orchestrator-host`:
  - Persist registered repositories, agent sessions, worktree mappings, conversation turns/messages, checkpoint refs, and active permission modes.
  - Reconcile stored worktrees with on-disk Git state on startup (gracefully handling manually deleted worktrees).
- Parallel multi-agent UX polish:
  - Live per-agent status indicators in the sidebar (`Idle`, `Running`, `Awaiting Permission`, `Error`).
  - Smooth switching between active streaming agents without dropping events.
  - Clean error states when a harness binary is missing or exits unexpectedly.

**Human Testing Checkpoint (Phase 1 MVP Sign-Off):**
- [ ] Launch **2+ Antigravity CLI agents in parallel** on the same repository in separate worktrees.
- [ ] Interact with both simultaneously (prompts, permission modes, diff review, embedded terminal, IDE opening).
- [ ] Quit and reopen the app — verify all repos, agents, conversation histories, and diff checkpoints restore cleanly.
- [ ] Confirm Phase 1 feels solid enough to start Phase 2 (Daemon & Remote).
