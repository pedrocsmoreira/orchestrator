# Phase 3: Automatic Updates (GitHub-Backed)

**Status:** *Architecture Analysis — awaiting design decisions before locking step breakdown. Full analysis & open questions live in [docs/auto-updates.md](../docs/auto-updates.md).*

**Goal:** Serve, verify, and apply application updates directly via GitHub Releases infrastructure with zero custom backend servers, controllable via an in-app **Updates** setting.

---

## Architectural Analysis

### 1. Update Feed Hosting on GitHub
- **Recommended: `latest.json` asset attached to every GitHub Release**
  - Fetched from `https://github.com/<owner>/<repo>/releases/latest/download/latest.json`.
  - Served via GitHub's global CDN with **no 60 req/hr GitHub REST API rate limit** (crucial for shared office networks) and zero extra servers.
  - Contains `version`, `tag`, `pub_date`, Markdown `notes`, and per-platform archive metadata (`url`, `sha256`, optional `signature`).
- **Important Build-Time Version Detail (Locked `main`):**
  - Because `main` is locked and `Cargo.toml` stays at `0.1.0`, `release.yml` must stamp the computed version into the compiled binary at build time (e.g. `ORCHESTRATOR_VERSION=0.3.0`, read via `option_env!("ORCHESTRATOR_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))`). Otherwise installed binaries would perpetually think they are `0.1.0` and loop-update.

### 2. Update Installation Strategy
- **Option A — Custom Rust In-App Updater (`crates/orchestrator-updater`) + Tarball `.app` Swap *(Recommended)*:**
  - `release.yml` ships both `.dmg` (human first-time install) and `Orchestrator-vX.Y.Z-macos-arm64.app.tar.gz` (fast auto-update archive).
  - Downloads archive in background → verifies SHA-256 + Ed25519 signature → prompts **"Restart to Update"** (never force-restarting while ACP agents are running) → spawns detached swap helper that replaces `Orchestrator.app` atomically and relaunches via `open -n`.
  - Reuses the exact same Rust updater architecture for Linux in Phase 4.
  - Safely detects dev builds (`cargo run`) and non-writable install paths (falling back to opening the `.dmg` / GitHub Release page).
- **Option B — Notify + Download `.dmg` (Manual Drag):**
  - Checks `latest.json`, shows in-app update banner + changelog, and downloads/opens the `.dmg` for manual replacement. Simpler, zero file-swap edge cases, less seamless.
- **Option C — Sparkle Framework (macOS-only):**
  - Requires Apple Developer signing + Objective-C FFI bundling, and does not cover Linux.

### 3. Security & Integrity
- **Ed25519 Signature Verification:** Generate an Ed25519 keypair once; embed the public key in `orchestrator-updater` and store the private key in GitHub Actions secret `UPDATER_SIGNING_KEY`. Every archive is signed in CI and verified before extracting/replacing binaries.
- **Public vs. Private Repo:** Public GitHub Releases work with zero tokens. Private repos require an optional GitHub token (or moving the manifest/artifacts to a public release mirror repo).

### 4. In-App Settings & UX
- Persisted in `config.toml` under `updates.mode`:
  - **Automatic** — background check + download + non-intrusive *"Update vX.Y.Z Ready — Restart"* header badge.
  - **Notify Only** — checks automatically and shows *"vX.Y.Z Available"*, downloading only when clicked.
  - **Off (Manual)** — only checks when the user clicks **Check for Updates** in **Settings → Updates** or `⌘K`.
- Dedicated **Settings → Updates** tab showing current version, update mode selector, **Check for Updates** button, rendered Markdown release notes, and download/restart progress.
