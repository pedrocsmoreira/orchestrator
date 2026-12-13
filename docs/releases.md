# Releases & CI/CD

Orchestrator uses automated Semantic Versioning and GitHub Releases triggered whenever a pull request is merged into the protected `main` branch.

---

## Workflows

| Workflow | File | Trigger | Purpose |
|---|---|---|---|
| **CI** | `.github/workflows/ci.yml` | PRs & pushes to `main` | Runs release-script unit tests, `cargo test --workspace`, and `cargo build -p orchestrator-app` on macOS Apple Silicon (`macos-14`). |
| **Release** | `.github/workflows/release.yml` | PR merges to `main` & manual `workflow_dispatch` | Computes the next SemVer version, builds & packages `Orchestrator.app` into a `.dmg`, generates `SHA256SUMS.txt`, and publishes a GitHub Release. |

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

### First Release Bootstrap

If no `v*` tag exists in the repository yet, the first qualifying merge to `main` publishes **`v0.1.0`** (reading the initial base version from `[workspace.package].version` in `Cargo.toml`).

---

## Locking Branch `main` (Recommended GitHub Ruleset)

The release workflow never pushes commits back to `main`—it tags `GITHUB_SHA` and creates the GitHub Release via the Releases API using the default `GITHUB_TOKEN`.

Recommended settings in **GitHub → Settings → Branches / Rulesets** for `main`:
- Require a pull request before merging (no direct pushes to `main`).
- Require status checks to pass before merging: select **`Test & Build (macOS)`**.
- *(Optional)* Enable **Squash and merge** with Conventional Commit PR titles for an ultra-clean linear history.

---

## Packaging & Future Platforms

- **Current (macOS Apple Silicon):** `scripts/package_macos_dmg.sh` builds a standard `Orchestrator.app` bundle (with dynamic `CFBundleShortVersionString` / `CFBundleVersion` in `Info.plist`) and packages `Orchestrator-vX.Y.Z-macos-arm64.dmg` with an `/Applications` drag-and-drop link plus `SHA256SUMS.txt`.
- **Unsigned macOS Note:** Until Apple Developer ID signing & notarization secrets are configured, run `xattr -cr /Applications/Orchestrator.app` once after dragging to Applications.
- **Phase 3 Expansion:** Adding Intel macOS (`x86_64-apple-darwin`) and Linux (`orchestrator-app` + headless `orchestrator-daemon`) simply adds parallel build jobs feeding into the existing `publish` job.
