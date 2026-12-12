# Remote Machines & Cloudflare Tunnels

Orchestrator is designed so local and remote machines share the exact same **Host Runtime** (`orchestrator-host`), whether a remote machine runs the headless `orchestrator-daemon` or the full GPUI desktop app.

## 1. Unified Host Model

- Both `orchestrator-app` and `orchestrator-daemon` embed `orchestrator-host`.
- **Local client calls:** `orchestrator-app` talks to its local `orchestrator-host` directly in-process via a shared `HostClient` trait.
- **Remote client calls:** `orchestrator-app` connects to a remote `orchestrator-host` over **WebSocket** (`wss://...`) implementing the exact same `HostClient` trait.
- **No Desktop UI Mirroring:** A remote machine running the full GPUI app serves remote clients directly through its embedded host service without mirroring the remote session onto its local screen.

## 2. Host Listener & Security

- When remote access is enabled, `orchestrator-host` binds a local HTTP/WebSocket listener on loopback only (e.g., `127.0.0.1:7742` — configurable in the Config UI).
- **Authentication:** Every WebSocket upgrade requires authentication (bearer token generated/managed in Config UI, plus optional Cloudflare Access / Zero Trust service token headers).
- **Multiplexed Streams over WebSocket:**
  - Control RPC (workspaces, worktrees, Git status/diffs, commits, config)
  - ACP session streams (prompts, streaming `session/update` events, permission requests/responses)
  - Embedded terminal PTY streams (keystrokes in, ANSI bytes out, resize events)

## 3. Cloudflare Tunnel Modes (Configurable in Config UI)

Users choose how a host exposes itself in **Settings → Remote / Tunnel**:

### Mode A: Local Only (Disabled)
- No tunnel started; host only serves local in-process requests.

### Mode B: Managed Cloudflare Tunnel
- User enters a Cloudflare Tunnel token (or points to a dedicated Orchestrator tunnel config file) in the Config UI.
- `orchestrator-host` spawns and supervises an **isolated** child process (`cloudflared tunnel run --token <token>` or `--config <isolated-path>`) targeting `http://127.0.0.1:<port>`.
- **Zero conflict with existing tunnels:** Never modifies `/etc/cloudflared`, system launchd/systemd services, or any other `cloudflared` instances running on the same machine or network.

### Mode C: Bring Your Own Tunnel (Existing `cloudflared`)
- Orchestrator binds `127.0.0.1:<port>` and displays the exact ingress target (`http://localhost:<port>`) in the Config UI.
- Users who already run a `cloudflared` tunnel on that machine simply add an ingress rule pointing a hostname (e.g., `desktop-orch.example.com`) to `http://localhost:<port>`.

## 4. Client Connection & Remote IDE Support

- On a client machine (e.g., a laptop), the user adds remote machines in the Config UI by providing:
  - Display name (e.g., `Home Desktop`, `Linux Dev Box`)
  - Tunnel WebSocket URL (`wss://desktop-orch.example.com`)
  - Auth token (and optional Cloudflare Access headers)
  - Optional SSH host alias (e.g., `home-desktop`) to enable **"Open Remote Worktree in IDE"** for editors with Remote SSH support.
