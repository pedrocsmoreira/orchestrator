# Releases & CI/CD

Orchestrator uses automated Semantic Versioning, Ed25519-signed auto-update archives, and GitHub Releases triggered whenever a pull request is merged into the protected `main` branch.

---

## Workflows

| Workflow | File | Trigger | Purpose |
|---|---|---|---|
| **CI** | `.github/workflows/ci.yml` | PRs & pushes to `main` | Runs release-script unit tests, `cargo test --workspace`, and `cargo build -p orchestrator-app` on macOS Apple Silicon (`macos-15`). |
| **Release** | `.github/workflows/release.yml` | PR merges to `main` & manual `workflow_dispatch` | Computes the next SemVer version, stamps `ORCHESTRATOR_VERSION`, packages `Orchestrator.app` into both `.dmg` and `.app.tar.gz`, signs the tarball with Ed25519 to produce `latest.json`, self-verifies against the compiled-in public key, and publishes a GitHub Release. |

---

## Release Assets Published Per Tag

Every GitHub Release attaches:
1. `Orchestrator-vX.Y.Z-macos-arm64.dmg` — Human first-time drag-to-Applications installer.
2. `Orchestrator-vX.Y.Z-macos-arm64.app.tar.gz` — Fast auto-update bundle archive consumed by `orchestrator-updater`.
3. `SHA256SUMS.txt` — SHA-256 digests covering both `.dmg` and `.app.tar.gz`.
4. `latest.json` — Signed update feed manifest served at `https://github.com/pedrocsmoreira/orchestrator/releases/latest/download/latest.json`.

---

## Required GitHub Actions Secret (`UPDATER_SIGNING_KEY`)

To enable signed auto-updates in `.github/workflows/release.yml`:

1. Open **GitHub → Settings → Secrets and variables → Actions → New repository secret**.
2. Name: **`UPDATER_SIGNING_KEY`**
3. Value: the base64-encoded 32-byte Ed25519 private key paired with `PRODUCTION_PUBLIC_KEY_BASE64` in `crates/orchestrator-updater/src/crypto.rs`.

During every release build, CI runs:
```bash
./target/release/updater-sign verify \
  --file "dist/${TARBALL_NAME}" \
  --manifest "dist/latest.json" \
  --platform "macos-arm64" \
  --embedded
```
If `UPDATER_SIGNING_KEY` is missing or does not match the compiled-in public key, the workflow fails immediately before publishing.

### Rotating the Signing Keypair

If you ever need to rotate keys:
```bash
cargo run -p orchestrator-updater --bin updater-sign -- keygen
```
- Update `PRODUCTION_PUBLIC_KEY_BASE64` in `crates/orchestrator-updater/src/crypto.rs` with the new `PUBLIC_KEY` and merge via PR.
- Update the `UPDATER_SIGNING_KEY` GitHub Actions secret with the new private key (**never** commit the private key to git).

---

## Versioning Rules (0.x.y → 1.x.y)

When a PR merges into `main`, `scripts/next_version.py` scans **all commits between the last `v*` tag and `HEAD`** and applies **one single version bump** for the entire PR (even when a PR contains multiple commits).

### Priority Order

1. **Manual override (`workflow_dispatch`):** Choose `patch`, `minor`, `major`, or an explicit version (e.g. `1.0.0`).
2. **Optional PR labels (on the merged PR):**
   - `release:skip` — Do not publish a release for this PR.
   - `release:major` — Bump Major (`0.x.y` → `1.0.0`, or `1.x.y` → `2.0.0`).
   - `release:minor` — Bump Minor (`0.X.0`).
   - `release:patch` — Bump Patch (`0.x.Y`).
3. **Automatic Conventional Commits (default — no labels needed):**
   - Any `feat:` / `feat(scope):` commit → **Minor** (`0.X.0`).
   - Any breaking change (`!:` or `BREAKING CHANGE:` footer) → **Minor** while in `0.x.y`, **Major** once `>= 1.0.0`.
   - Otherwise, any `fix:`, `perf:`, `refactor:`, or `style:` commit → **Patch** (`0.x.Y`).
   - Otherwise (`docs:`, `chore:`, `ci:`, `test:`, `build:` only) → **Skip release** (no macOS runner minutes spent).

### Build-Time Version Stamping (Locked `main`)

Because `main` is locked and `Cargo.toml` stays at `0.1.0`, `release.yml` passes `ORCHESTRATOR_VERSION=${{ needs.plan.outputs.version }}` to `cargo build --release -p orchestrator-app`. The compiled binary reads `option_env!("ORCHESTRATOR_VERSION")` so installed releases always know their real version and never loop-update.

---

## Locking Branch `main` (Recommended GitHub Ruleset)

The release workflow never pushes commits back to `main`—it tags `GITHUB_SHA` and creates the GitHub Release via the Releases API using the default `GITHUB_TOKEN`.

Recommended settings in **GitHub → Settings → Branches / Rulesets** for `main`:
- Require a pull request before merging (no direct pushes to `main`).
- Require status checks to pass before merging: select **`Test & Build (macOS)`**.
- *(Optional)* Enable **Squash and merge** with Conventional Commit PR titles for an ultra-clean linear history.

---

## Packaging & Future Platforms

- **Current (macOS Apple Silicon):** `scripts/package_macos_dmg.sh` builds a standard `Orchestrator.app` bundle (with dynamic `CFBundleShortVersionString` / `CFBundleVersion` in `Info.plist`), packages `Orchestrator-vX.Y.Z-macos-arm64.app.tar.gz` and `Orchestrator-vX.Y.Z-macos-arm64.dmg`, and writes `SHA256SUMS.txt`.
- **Unsigned macOS Note:** Until Apple Developer ID signing & notarization secrets are configured, run `xattr -cr /Applications/Orchestrator.app` once after dragging from the `.dmg` to `/Applications`. Subsequent in-app auto-updates download via Rust directly (no browser quarantine flag) and strip quarantine attributes automatically.
- **Phase 4 Expansion:** Adding Intel macOS (`x86_64-apple-darwin`) and Linux (`orchestrator-app` + headless `orchestrator-daemon`) adds parallel build jobs whose assets and platform entries feed into `latest.json` and the `publish` job.
