# ACP (Agent Client Protocol) Integration

Orchestrator uses the **Agent Client Protocol (ACP)** strictly as the communication layer between the orchestrator host and any coding agent harness.

## 1. Crate & Transport

- **SDK:** Built on the official Rust [`agent-client-protocol`](https://crates.io/crates/agent-client-protocol) crate (`orchestrator-acp` wraps it with Orchestrator's session management and permission policy).
- **Wire Transport:** Newline-delimited **JSON-RPC 2.0 over stdio** (`stdin`/`stdout`) between the Host Runtime and the spawned agent harness subprocess.
- **Working Directory (`cwd`):** Every ACP session is initialized with `cwd` set to that agent's dedicated Git worktree path.

## 2. Harness Configuration (Config UI)

Harnesses are configured via the Config UI (backed by the TOML config file) with no harness-specific code paths:

- **Name & ID** (e.g., `Antigravity CLI`)
- **Executable Command & Arguments** (e.g., binary path + ACP flags)
- **Environment Variables** (optional per-harness overrides)
- **Default Permission Mode** (`Plan`, `Edit`, or `Auto`)

Development and MVP testing start with **Antigravity CLI** as the primary reference harness while verifying strict ACP compliance so any other ACP harness (Claude Code, Codex, Gemini CLI, OpenCode, etc.) can be added purely via configuration.

## 3. Session Lifecycle

1. **Spawn & Initialize:** Host spawns the configured ACP harness subprocess inside the agent's worktree and performs ACP `initialize` handshake.
2. **Create Session (`session/new`):** Passes the worktree `cwd` (and any configured MCP servers/options) and records the returned `sessionId`.
3. **Turn Checkpoint (Pre-Prompt):** Before dispatching a user prompt, `orchestrator-git` captures a lightweight hidden Git tree/ref snapshot of the worktree so the turn diff can be computed cleanly.
4. **Prompt & Stream (`session/prompt` + `session/update`):**
   - Client sends prompt content blocks.
   - Harness streams incremental `session/update` notifications (assistant text, thoughts, tool calls, plans, status).
   - Host persists turn events to SQLite and streams them to the active GPUI client (in-process locally, or over WebSocket remotely).
5. **Turn Checkpoint (Post-Prompt):** When `session/prompt` resolves with a stop reason, `orchestrator-git` records the post-turn snapshot to power the Turn Diff view.
6. **Cancellation:** User stop/cancel sends ACP cancellation to abort the active turn cleanly.

## 4. Permission Modes (`session/request_permission`)

When an ACP harness invokes `session/request_permission` (Agent $\rightarrow$ Client), `orchestrator-acp` applies the session's active permission mode:

| Mode | Behavior |
| --- | --- |
| **Plan** | Automatically rejects any mutating tool/edit permission request (read-only operations only); surfaces clear status in the UI. |
| **Edit** | Forwards the permission request to the GPUI client and pauses until the user clicks **Allow** or **Reject** (with diff/command preview). |
| **Auto** | Automatically resolves permission requests with an allow option without interrupting the user. |

*(Mode labels can be refined later as UX evolves.)*
