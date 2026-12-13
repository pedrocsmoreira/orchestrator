# Phase 3: Automatic Updates (GitHub-Backed)

**Goal:** Serve, cryptographically verify, and apply application updates directly via GitHub Releases (`latest.json`) with zero custom backend servers—checking automatically on every boot, auto-updating cleanly when enabled (without interrupting active agents), and surfacing a top-right header update icon + **Settings → Updates** tab when disabled—step by step with a **Human Testing Checkpoint** after each step.

Full architectural specification lives in [docs/auto-updates.md](../docs/auto-updates.md).

---

## Step 3.1: Version Stamping, Update Config & `crates/orchestrator-updater` Core

**Goal:** Establish build-time version stamping, persist the `[updates]` setting, and build the pure-Rust `orchestrator-updater` crate with `latest.json` fetching, SemVer comparison, SHA-256 + Ed25519 verification, and a companion signing/keygen CLI.

**Deliverables:**
- Add `APP_VERSION` (`option_env!("ORCHESTRATOR_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))`), `IS_DEV_BUILD`, and `CURRENT_PLATFORM` (`macos-arm64`, etc.) constants in `orchestrator-protocol`.
- Add `UpdatesConfig { auto_update: bool }` (defaulting to `true`) under `AppConfig.updates` in `orchestrator-protocol`, persisted cleanly under `[updates]` in `config.toml` with backwards-compatible serde defaults.
- Add `UpdateManifest`, `PlatformAsset`, `UpdateInfo`, and `UpdateStatus` protocol types (`Idle`, `Checking`, `UpToDate`, `Available`, `Downloading`, `Verifying`, `ReadyToRestart`, `FallbackRequired`, `Error`).
- Create new workspace crate `crates/orchestrator-updater`:
  - `reqwest` (`rustls-tls`, `stream`) + `sha2` + `ed25519-dalek` + `base64` + `semver`.
  - Embedded production Ed25519 public key + default feed URL (`https://github.com/pedrocsmoreira/orchestrator/releases/latest/download/latest.json`).
  - Debug-only (`cfg!(debug_assertions)`) env var overrides (`ORCHESTRATOR_UPDATE_FEED_URL`, `ORCHESTRATOR_UPDATE_PUBLIC_KEY`, `ORCHESTRATOR_UPDATE_CURRENT_VERSION`) for deterministic local testing; strictly ignored in release builds.
  - Manifest fetch, strict SemVer comparison (`remote > current`), SHA-256 + Ed25519 verification helpers, and a small `updater-sign` binary (`keygen`, `sign`, `manifest`) so CI and local tests share the exact same crypto format.
  - Unit & integration tests against an in-process local HTTP server covering: up-to-date, newer version detected, redirect following, valid signature pass, tampered archive/bad signature rejection, and offline error handling.

**Human Testing Checkpoint:**
- [ ] Run `cargo test --workspace` — verify all `orchestrator-updater` unit and mock-server integration tests pass (including bad-signature rejection).
- [ ] Run the `updater-sign` CLI locally to generate a test Ed25519 keypair, sign a sample tarball, and verify `latest.json` generation & verification succeed cleanly.

---

## Step 3.2: Streaming Downloader, Staging & Atomic macOS `.app` Swap Helper

**Goal:** Implement resilient background downloading with progress reporting, cryptographic verification before extraction, install-target safety checks, and the detached macOS atomic `.app` swap-and-relaunch flow wired into `orchestrator-host`.

**Deliverables:**
- Implement streaming download in `crates/orchestrator-updater`:
  - Streams `.app.tar.gz` to `~/.orchestrator/updates/<version>/` (partial `.part` file renamed on completion) while emitting download progress (`bytes_downloaded`, `total_bytes`).
  - Verifies **both** SHA-256 and Ed25519 signature before extracting; deletes corrupt/unverified files immediately on failure.
  - Extracts the verified archive into `~/.orchestrator/updates/<version>/staged/Orchestrator.app` (using `flate2` + `tar`) and validates `Contents/MacOS/orchestrator-app` and `Contents/Info.plist`.
- Implement install-target detection (`InstallTarget`):
  - `WritableAppBundle(PathBuf)` — standard writable `.app` bundle (e.g., `/Applications/Orchestrator.app`).
  - `DevBuild` — running outside a `.app` bundle (`cargo run`).
  - `ReadOnlyOrTranslocated(PathBuf)` — running from a mounted DMG, `/private/var/folders/.../AppTranslocation/...`, or non-writable directory (triggers `.dmg` / release-page fallback).
- Implement detached macOS atomic swap helper:
  - Waits for parent PID to exit, moves `Orchestrator.app` → `Orchestrator.app.bak`, moves staged `Orchestrator.app` into place, rolls back `.bak` on failure, removes `.bak`, and relaunches via `open -n <bundle_path>`.
  - Includes unit/temp-directory tests verifying atomic replacement and automatic rollback if the swap fails.
- Wire an `UpdateManager` into `orchestrator-host` exposing `check_for_updates`, `download_update`, `apply_staged_update`, `open_fallback_download`, and an update-status subscription stream so the GPUI app stays cleanly decoupled.

**Human Testing Checkpoint:**
- [ ] Package a dummy local `v0.1.0` `Orchestrator.app` and a signed `v0.2.0` `.app.tar.gz` served by a tiny local HTTP server; verify streaming download, SHA-256 + Ed25519 verification, and staged extraction succeed in `~/.orchestrator/updates/0.2.0/`.
- [ ] Test the atomic swap helper against a temporary copy of `Orchestrator.app` in `/tmp` — verify the bundle is replaced cleanly, `Info.plist` updates to `0.2.0`, and relaunch fires cleanly (and verify running via `cargo run` safely detects `DevBuild` without touching files).

---

## Step 3.3: Boot-Time Auto-Update Flow, Top-Right Update Icon, Settings Tab & `⌘K`

**Goal:** Deliver the complete in-app update experience: silent check on every boot, automatic update & relaunch when `auto_update` is enabled and idle, a dedicated top-right header update icon when disabled (or staged while agents are active), and a full **Settings → Updates** tab.

**Deliverables:**
- **Boot-Time & Periodic Update Scheduler (`shell.rs`):**
  - Triggers a non-blocking update check immediately on app boot (and re-checks every 6 hours while running); offline/network failures stay silent on background checks.
  - **When `updates.auto_update == true`:** automatically begins downloading & verifying on boot; when ready:
    - If **no agent sessions are active** (`Running` or `AwaitingPermission`) and target is `WritableAppBundle`: cleanly shuts down ACP/PTY child processes, flushes SQLite, launches the detached swap helper, and exits so Orchestrator relaunches into the new version.
    - If **any agent session is active** (started mid-download or during a periodic check): never interrupts active work; keeps the update staged and transitions the top-right icon to **Ready to Restart**.
  - **When `updates.auto_update == false`:** detects the available update without downloading and surfaces the top-right update icon.
- **Top-Right Header Update Icon (`shell.rs` + `icons.rs`):**
  - Add a clean update SVG icon (`ICON_UPDATE`) in `crates/orchestrator-app/src/icons.rs`.
  - Render an update icon button right next to the Settings gear icon in the top-right header whenever an update is `Available`, `Downloading`/`Verifying`, or `ReadyToRestart`:
    - `Available`: icon with accent notification dot + tooltip `"Update Available: vX.Y.Z"` → opens **Settings → Updates**.
    - `Downloading` / `Verifying`: compact progress indicator (`vX.Y.Z • 64%`) → opens **Settings → Updates**.
    - `ReadyToRestart`: highlighted icon/pill (`Restart to Update`) → opens confirmation if agents are running, or triggers swap + relaunch.
- **Dedicated Settings → Updates Tab (`settings.rs`):**
  - Add `Updates` as the 5th tab in `SettingsView`.
  - Shows current version (`vX.Y.Z (macos-arm64)` or `0.1.0-dev`), the **Automatic Updates** ON/OFF toggle (persisted to `config.toml`), **Check for Updates** button, live status & progress bar, rendered Markdown release notes (reusing `ui/markdown.rs`), and primary action button (**Update Now** / **Restart to Update** / **Download DMG** fallback).
- **Command Palette (`⌘K`) & Active-Agent Guard:**
  - Add **Check for Updates** (and **Restart to Update** when staged) to `command_palette.rs`.
  - Show a clear confirmation modal if the user clicks **Restart to Update** while any ACP session is `Running` or `AwaitingPermission`.

**Human Testing Checkpoint:**
- [ ] **Auto-Update OFF flow:** Set **Automatic Updates** OFF in **Settings → Updates**, point `ORCHESTRATOR_UPDATE_FEED_URL` at a local mock `latest.json` advertising a newer version, and boot Orchestrator — verify no download starts automatically, the top-right update icon appears next to Settings with an accent dot, and clicking it opens **Settings → Updates** showing the rendered Markdown release notes and **Update Now** button.
- [ ] **Auto-Update ON (idle) flow:** Turn **Automatic Updates** ON and boot with a local signed `.app` bundle (or debug feed) — verify it checks on boot, downloads with progress, verifies the signature, and either triggers swap+relaunch (in `.app` bundle) or displays the safe dev-build guard (in `cargo run`).
- [ ] **Active-agent protection:** Start an ACP agent session while an update is downloading/staged — verify the app does **not** force-restart and instead shows the top-right **Restart to Update** indicator (and warns if clicked while the agent is still running).
- [ ] **Offline & `⌘K` check:** Disconnect or point at an unreachable URL on boot — verify startup is completely unaffected with no error spam; run **Check for Updates** via `⌘K` and verify clear inline error feedback in **Settings → Updates**.

---

## Step 3.4: CI/CD `.app.tar.gz` Packaging, Ed25519 Signing & `latest.json` Publishing

**Goal:** Wire the production release pipeline so every qualifying merge to `main` stamps the real version into the binary, packages both `.dmg` and `.app.tar.gz`, signs the auto-update archive with Ed25519, generates `latest.json`, and publishes everything to GitHub Releases.

**Deliverables:**
- Generate the production Ed25519 keypair:
  - Commit the production **public key** into `crates/orchestrator-updater`.
  - Document adding the **private key** to GitHub repository secret `UPDATER_SIGNING_KEY` in `docs/releases.md`.
- Update `scripts/package_macos_dmg.sh` (and/or add a small helper) to output both:
  - `Orchestrator-vX.Y.Z-macos-arm64.dmg` (human first-time installer)
  - `Orchestrator-vX.Y.Z-macos-arm64.app.tar.gz` (fast auto-update archive)
  - Combined `SHA256SUMS.txt` covering both artifacts.
- Update `.github/workflows/release.yml`:
  - Pass `ORCHESTRATOR_VERSION=${{ needs.plan.outputs.version }}` to `cargo build --release -p orchestrator-app`.
  - Build/run `updater-sign` in CI using `secrets.UPDATER_SIGNING_KEY` to sign the `.app.tar.gz` archive and emit `latest.json` containing `version`, `tag`, `pub_date`, Markdown release notes from `release_notes.md`, and `platforms["macos-arm64"]` (`url`, `dmg_url`, `sha256`, `signature`).
  - Upload `.dmg`, `.app.tar.gz`, `SHA256SUMS.txt`, and `latest.json` as GitHub Release assets.
- Update `docs/releases.md` with signing-key setup and end-to-end release verification instructions.

**Human Testing Checkpoint (Phase 3 Sign-Off):**
- [ ] Add `UPDATER_SIGNING_KEY` to GitHub repo secrets and trigger a release workflow on GitHub (`main` merge or `workflow_dispatch`) — verify the GitHub Release contains `.dmg`, `.app.tar.gz`, `SHA256SUMS.txt`, and `latest.json`, and that `https://github.com/pedrocsmoreira/orchestrator/releases/latest/download/latest.json` resolves cleanly with valid JSON + signature.
- [ ] Install an older release `Orchestrator.app` in `/Applications`, launch it with **Auto-Update OFF** — verify the top-right update icon appears and shows the live GitHub release notes in **Settings → Updates**.
- [ ] Enable **Auto-Update ON** (or click **Update Now**), watch it download, verify Ed25519 + SHA-256, atomically swap `/Applications/Orchestrator.app`, and relaunch into the new version (confirming the new version displays in **Settings → Updates** and reports *Up to date*).
