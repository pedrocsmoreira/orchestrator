# Automatic Updates Architecture & Analysis

This document captures the technical analysis, trade-offs, security model, and open design decisions for **Phase 3 (Automatic Updates)**, powered entirely by GitHub Releases infrastructure with no custom update servers.

---

## 1. Serving Updates via GitHub Infrastructure

GitHub Releases + GitHub's global CDN can serve update metadata and binaries directly without any custom backend:

### Recommended Feed: Static `latest.json` Release Asset

Every release published by `.github/workflows/release.yml` attaches a small `latest.json` manifest asset. Clients fetch it from GitHub's stable redirect URL:

```text
https://github.com/<owner>/<repo>/releases/latest/download/latest.json
```

**Why `latest.json` over the GitHub REST API (`/repos/<owner>/<repo>/releases/latest`):**
- **No 60 req/hr IP rate limit:** Unauthenticated GitHub REST API calls are rate-limited to 60 requests/hour per IP (breaking teams behind shared office NAT/VPNs). `releases/latest/download/latest.json` is served via GitHub's CDN with no API rate limit.
- **Clean multi-platform schema:** One compact JSON file describes every supported target (`macos-arm64`, later `macos-x86_64` and `linux-x86_64`), checksums, cryptographic signatures, and Markdown release notes.

### Example `latest.json` Manifest Schema

```json
{
  "version": "0.3.0",
  "tag": "v0.3.0",
  "pub_date": "2026-12-15T10:00:00Z",
  "notes": "### Features\n- ...\n",
  "platforms": {
    "macos-arm64": {
      "url": "https://github.com/<owner>/<repo>/releases/download/v0.3.0/Orchestrator-v0.3.0-macos-arm64.app.tar.gz",
      "dmg_url": "https://github.com/<owner>/<repo>/releases/download/v0.3.0/Orchestrator-v0.3.0-macos-arm64.dmg",
      "sha256": "<hex-sha256>",
      "signature": "<base64-ed25519-sig>"
    }
  }
}
```

### Public vs. Private Repository Implications
- **Public repository:** `releases/latest/download/latest.json` and release assets download without authentication.
- **Private repository:** Unauthenticated CDN downloads return `404`. Supporting a private repo requires either an optional user-supplied GitHub token in Settings or mirroring compiled releases + `latest.json` to a public releases-only repository.

---

## 2. Build-Time Version Injection (Locked `main` Requirement)

Because branch `main` is locked and `release.yml` never pushes a `Cargo.toml` version bump commit back to `main`, `Cargo.toml` remains at `0.1.0`.

To ensure installed release binaries know their real version (and never loop-update against `0.1.0`):
- `release.yml` sets `ORCHESTRATOR_VERSION=${{ needs.plan.outputs.version }}` during `cargo build --release`.
- Rust code resolves the running app version via:
  ```rust
  pub const APP_VERSION: &str = match option_env!("ORCHESTRATOR_VERSION") {
      Some(v) => v,
      None => env!("CARGO_PKG_VERSION"),
  };
  ```
- Local `cargo run` builds naturally report as dev builds (or `0.1.0-dev`).

---

## 3. Update Installation Approaches

| Approach | How It Works | Pros | Cons |
| --- | --- | --- | --- |
| **A. Custom Rust In-App Updater (`crates/orchestrator-updater`)** *(Recommended)* | `release.yml` ships both `.dmg` (first-time human install) and `.app.tar.gz` (fast auto-update archive). App downloads in background, verifies SHA-256 + Ed25519 signature, then on user-confirmed **Restart to Update**, atomically swaps `Orchestrator.app` and relaunches via `open -n`. | Pure Rust, zero Objective-C/FFI, reuses the exact same updater crate for **Linux in Phase 4**, works smoothly even while unsigned (HTTPS downloads from Rust do not receive browser quarantine flags), gracefully falls back to `.dmg` if `/Applications` is not writable or running via `cargo run`. | Requires careful atomic swap & backup-rollback handling during extraction/replacement. |
| **B. Notify + Download `.dmg`** | Checks `latest.json`, displays release notes in-app, downloads and opens the `.dmg` for manual drag-to-Applications. | Simplest; zero self-replacement edge cases. | Not truly automatic—requires manual drag-and-drop every release. |
| **C. Sparkle Framework** | Native macOS Objective-C update framework driven by `appcast.xml`. | Mature macOS UX. | macOS-only (still need a separate Linux updater in Phase 4), requires Apple Developer signing and Objective-C FFI bundling. |

---

## 4. Security & Safety Guardrails

### Cryptographic Verification (Ed25519)
Never auto-replace an executable verified only by a SHA-256 hash inside the same manifest.
1. Generate an **Ed25519** keypair once.
2. Embed the **public key** in `crates/orchestrator-updater`.
3. Store the **private key** as a GitHub Actions secret (`UPDATER_SIGNING_KEY`).
4. `release.yml` signs every release archive before writing `latest.json`.
5. The app verifies both SHA-256 and the Ed25519 signature of the downloaded archive **before** extracting or modifying the installed bundle.

### Protecting Active Agent Sessions
- **Never force-restart while agents are running.**
- In **Automatic** mode, Orchestrator checks in the background (delayed ~5s after launch + periodic 6-hour interval), downloads and verifies the update quietly, and surfaces a non-intrusive **"Update vX.Y.Z Ready — Restart"** pill in the header.
- Clicking **Restart to Update** warns if any ACP agent session is currently `Running` or awaiting permission approval so no work is interrupted unexpectedly.

### Dev-Build & Permission Safety
- When launched outside a `.app` bundle (e.g., `cargo run -p orchestrator-app`), update checks and release-notes preview still work for testing, while installing detects dev mode and refuses to overwrite files.
- If the installed `.app` path is not writable by the current user, the updater falls back cleanly to opening the downloaded `.dmg` or GitHub Release page.

---

## 5. In-App Settings & User Experience

Persisted in `config.toml` under `[updates]`:

```toml
[updates]
mode = "automatic" # "automatic" | "notify_only" | "manual"
```

### Dedicated **Settings → Updates** Tab
- **Current Version:** Displays `vX.Y.Z (arm64)` (or `0.1.0-dev`).
- **Update Mode:**
  - **Automatic:** Check automatically, download & verify in background, prompt to restart when ready.
  - **Notify Only:** Check automatically and show a subtle header badge when a new version is available; download only when requested.
  - **Manual (Off):** Never make background update network requests; only check when the user clicks **Check for Updates**.
- **Interactive Controls:**
  - **Check for Updates** button (also exposed in `⌘K` Command Palette).
  - Live status feedback (*Up to date*, *Checking…*, *Downloading 64%…*, *Ready to restart*).
  - Rendered Markdown release notes (reusing our existing raw GPUI Markdown renderer) for the available version.
  - **Download & Install** / **Restart to Update** action buttons.

---

## 6. Open Design Decisions (To Review Before Phase 3 Implementation)

1. **Repository visibility:** Will the GitHub repository (or a dedicated releases-only mirror repo) be **public** or **private**?
2. **Install behavior:** Proceed with **Option A** (in-app atomic `.app` swap + restart, with `.dmg` fallback) or **Option B** (notify + download `.dmg`)?
3. **Ed25519 signing:** Include Ed25519 signature verification from the start (requires generating one keypair and adding `UPDATER_SIGNING_KEY` to GitHub Actions secrets)?
4. **Release channels:** Single `stable` channel for now, or plan for a `beta`/pre-release channel toggle?
