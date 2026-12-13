# Automatic Updates Architecture & Specification

This document defines the finalized technical architecture, security model, and UX flow for **Phase 3 (Automatic Updates)**, powered entirely by GitHub Releases infrastructure with no custom update servers.

---

## 1. Finalized Design Decisions

| Decision | Choice | Rationale |
| --- | --- | --- |
| **Repository visibility** | **Public** (`pedrocsmoreira/orchestrator`) | `releases/latest/download/latest.json` and release assets download over GitHub's global CDN with zero tokens and no 60 req/hr API rate limit. |
| **Install strategy** | **Custom Rust Updater (`crates/orchestrator-updater`)** with `.app.tar.gz` atomic swap + `.dmg` fallback | Pure Rust (zero Objective-C/FFI), reuses the exact same crate for **Linux in Phase 4**, avoids browser `com.apple.quarantine` flags on unsigned macOS builds, and falls back gracefully when a bundle is read-only or translocated. |
| **Cryptographic verification** | **SHA-256 + Ed25519 signature verification** from day one | Embedded public key in `orchestrator-updater`; private key stored in GitHub Actions secret `UPDATER_SIGNING_KEY`. Never extracts or swaps unverified archives. |
| **Release channel** | **Stable-only** | `releases/latest/download/latest.json` automatically ignores GitHub pre-releases, keeping CI and UX clean. |
| **Settings model** | **Simple on/off toggle (`updates.auto_update`)** | Always checks on boot; **ON** automatically downloads and updates, **OFF** detects the update and shows a top-right header update icon. |
| **Boot-time auto-update** | **Auto-download & restart immediately on boot if idle** | If no agent sessions are active when verification completes on boot, immediately swap and relaunch; if an agent becomes active mid-download (or during a periodic background check), stage the update and show the top-right **Restart to Update** icon instead. |

---

## 2. Serving Updates via GitHub Infrastructure

Every release published by `.github/workflows/release.yml` attaches a compact `latest.json` manifest asset alongside the `.dmg` (human first-time installer) and `.app.tar.gz` (fast in-app auto-update archive).

Clients fetch the feed from GitHub's stable CDN redirect URL:

```text
https://github.com/pedrocsmoreira/orchestrator/releases/latest/download/latest.json
```

### `latest.json` Manifest Schema

```json
{
  "version": "0.3.0",
  "tag": "v0.3.0",
  "pub_date": "2026-12-15T10:00:00Z",
  "notes": "### Features\n- ...\n",
  "platforms": {
    "macos-arm64": {
      "url": "https://github.com/pedrocsmoreira/orchestrator/releases/download/v0.3.0/Orchestrator-v0.3.0-macos-arm64.app.tar.gz",
      "dmg_url": "https://github.com/pedrocsmoreira/orchestrator/releases/download/v0.3.0/Orchestrator-v0.3.0-macos-arm64.dmg",
      "sha256": "<hex-sha256>",
      "signature": "<base64-ed25519-sig>"
    }
  }
}
```

- Uses `reqwest` with `rustls-tls` + `stream` (fits our existing `tokio` runtime, follows GitHub's 302 CDN redirects cleanly, streams download progress, and avoids system OpenSSL dependencies for Phase 4 Linux builds).
- Additional targets (`macos-x86_64`, `linux-x86_64`) simply add entries under `platforms`.

---

## 3. Build-Time Version Stamping (Locked `main` Requirement)

Because branch `main` is locked and `release.yml` never pushes a `Cargo.toml` version bump commit back to `main`, `Cargo.toml` remains at `0.1.0`.

To ensure installed release binaries know their real version (and never loop-update against `0.1.0`):
- `release.yml` sets `ORCHESTRATOR_VERSION=${{ needs.plan.outputs.version }}` during `cargo build --release`.
- Rust code exposes `APP_VERSION` and `IS_DEV_BUILD`:
  ```rust
  pub const APP_VERSION: &str = match option_env!("ORCHESTRATOR_VERSION") {
      Some(v) => v,
      None => env!("CARGO_PKG_VERSION"),
  };

  pub const IS_DEV_BUILD: bool = option_env!("ORCHESTRATOR_VERSION").is_none();
  ```
- Local `cargo run` builds naturally report as dev builds (e.g. `0.1.0-dev`).

---

## 4. Security, Signing & Local Testing Guardrails

### Ed25519 Signature Verification
1. Generate an **Ed25519** keypair once via a companion binary in `crates/orchestrator-updater` (so signing in CI and verifying in-app use the exact same `ed25519-dalek` format with zero drift).
2. Embed the **public key** directly in `crates/orchestrator-updater`.
3. Store the **private key** only in GitHub Actions secret `UPDATER_SIGNING_KEY` (never committed to git).
4. `release.yml` computes the archive's SHA-256 digest and Ed25519 signature over the archive bytes before writing `latest.json`.
5. The updater verifies **both** SHA-256 and the Ed25519 signature of the downloaded `.app.tar.gz` **before** extracting or touching any installed files.

### Local Testing Overrides (Debug Builds Only)
To make Human Testing Checkpoints fast and deterministic without publishing real GitHub Releases:
- In debug builds (`cfg!(debug_assertions)`), allow optional env var overrides:
  - `ORCHESTRATOR_UPDATE_FEED_URL` — point at a local mock HTTP server (`http://127.0.0.1:<port>/latest.json`).
  - `ORCHESTRATOR_UPDATE_PUBLIC_KEY` — verify against an ephemeral local test keypair.
  - `ORCHESTRATOR_UPDATE_CURRENT_VERSION` — simulate an older installed version.
- In release builds (`!cfg!(debug_assertions)`), the compiled-in production feed URL, public key, and `APP_VERSION` are strictly pinned and cannot be overridden by environment variables.

---

## 5. Boot-Time Flow, Install Safety & Atomic `.app` Swap

### Boot-Time & Background Lifecycle
1. **Always check on boot:** Immediately after the app initializes, kick off a non-blocking update check against `latest.json` (plus a periodic background re-check every 6 hours while running). Network/offline errors fail quietly without slowing startup or popping up error dialogs.
2. **When `updates.auto_update == true` (default):**
   - If a newer version is found on boot, automatically download and verify the `.app.tar.gz` archive into `~/.orchestrator/updates/<version>/` while showing subtle progress on the top-right header indicator.
   - Once verified:
     - **Idle on boot (no `Running` or `AwaitingPermission` agent sessions) + writable `.app` bundle:** gracefully shut down background resources, flush SQLite, spawn the detached swap-and-relaunch helper, and exit so Orchestrator relaunches straight into the new version.
     - **Active agent session (started mid-download, or discovered during a 6-hour periodic check):** never interrupt running work—keep the verified bundle staged and switch the top-right update icon to its **Ready to Restart** state.
3. **When `updates.auto_update == false`:**
   - Still check `latest.json` on boot (and periodically).
   - Do **not** download or swap automatically.
   - Surface a dedicated **update icon button in the top-right header** (right next to the Settings gear icon in `shell.rs`) with an accent notification dot and tooltip `"Update Available: vX.Y.Z"`.
   - Clicking the icon opens **Settings → Updates** so the user can review release notes and click **Update Now**.

### Atomic macOS `.app` Swap & Fallbacks
Before modifying any files, inspect `std::env::current_exe()` to classify the install target:
- **Writable `.app` bundle** (e.g., `/Applications/Orchestrator.app` or `~/Applications/Orchestrator.app`):
  1. Extract the verified `.app.tar.gz` into a staging directory (`~/.orchestrator/updates/<version>/staged/Orchestrator.app`) and confirm the extracted bundle structure (`Contents/MacOS/orchestrator-app` & `Info.plist`).
  2. Cleanly terminate ACP subprocesses / PTYs and flush SQLite.
  3. Spawn a detached swap helper process (`std::process::Command` detached from parent) passing parent PID, target `.app` path, and staged `.app` path:
     - Wait for parent PID to exit (with timeout).
     - Atomically move `Orchestrator.app` → `Orchestrator.app.bak`.
     - Move staged `Orchestrator.app` into the target path.
     - If replacement fails, roll back `Orchestrator.app.bak` → `Orchestrator.app`.
     - Remove backup and relaunch via `open -n <target_app_path>`.
- **Dev build** (launched outside a `.app` bundle, e.g., `cargo run -p orchestrator-app`):
  - Update check, download, SHA-256 + Ed25519 verification, and release-notes preview all run normally for testing, while apply detects dev mode and refuses to overwrite workspace files (showing a clear dev-build message).
- **Read-only or App Translocated bundle** (e.g., running directly from a mounted `/Volumes/Orchestrator` DMG or `/private/var/folders/.../AppTranslocation/...`):
  - Never attempt an in-place swap; fall back cleanly to downloading/opening `dmg_url` (or the GitHub Release page) with a clear explanation.

---

## 6. In-App Settings & Header UX

Persisted in `config.toml` under `[updates]`:

```toml
[updates]
auto_update = true
```

### Top-Right Header Update Icon (`shell.rs` + `icons.rs`)
Placed directly to the left of the Settings gear button in the top-right header bar, hidden when up to date:
- **Update Available (`auto_update = false`):** Crisp update/download SVG icon with an accent notification dot and tooltip `"Update Available: vX.Y.Z"` — clicking opens **Settings → Updates**.
- **Downloading / Verifying:** Subtle progress indicator (`vX.Y.Z • 64%`) with tooltip showing current progress.
- **Ready to Restart (staged while agents were active):** Highlighted icon/pill (`Restart to Update`) — clicking confirms if any agents are still running/awaiting approval, then triggers swap + relaunch.

### Dedicated **Settings → Updates** Tab (`settings.rs`)
- **Current Version:** Displays `vX.Y.Z (macos-arm64)` (or `0.1.0-dev` in local dev builds).
- **Automatic Updates Toggle:** Simple ON/OFF toggle persisted to `config.toml` (`updates.auto_update`), with concise helper text explaining boot-time auto-update vs. top-right notification icon behavior.
- **Interactive Controls:**
  - **Check for Updates** button (also exposed in the `⌘K` Command Palette).
  - Live status feedback (*Up to date*, *Checking…*, *Update vX.Y.Z available*, *Downloading 64%…*, *Verifying…*, *Ready to restart*, or clear error / fallback status).
  - Rendered Markdown release notes (reusing `crates/orchestrator-app/src/ui/markdown.rs`) for the available version.
  - Primary action button (**Update Now** / **Restart to Update** / **Open DMG** fallback).
