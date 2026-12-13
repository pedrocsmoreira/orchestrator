# Phase 2: App Usability & First-Boot Experience

**Goal:** Turn the Phase 1 local MVP into a polished, welcoming, daily-driver desktop app—introducing a guided **First-Boot Setup Wizard**, a clean **Workspace Home** screen, rich **Markdown chat & multi-line composer**, **Command Palette (`⌘K`)**, session renaming, and native notifications—step by step with a **Human Testing Checkpoint** after each step.

---

## Step 2.1: Environment Auto-Detection & Live ACP Connection Test

**Goal:** Give the host runtime real environment auto-detection (installed ACP CLIs, IDEs, terminals) and a live ACP `initialize` connection tester so both First-Boot Onboarding and Settings can verify setups reliably.

**Deliverables:**
- Add `onboarding_completed: bool` (defaults to `false`) and `notifications_enabled: bool` (defaults to `true`) to `AppConfig` in `orchestrator-protocol`.
- Add `DetectedEnvironment` types (`DetectedHarness`, `DetectedTool`, `HarnessTestResult`) and `HostClient` methods (`detect_environment`, `test_harness`).
- Implement `orchestrator_acp::test_harness_connection(&HarnessConfig)` with an 8-second timeout:
  - Spawns the configured ACP harness, runs a real ACP v1 `initialize` handshake, returns agent name/version + protocol version, and cleanly terminates the subprocess (plus unit tests against an in-memory mock ACP server).
- Implement `detect_environment` in `orchestrator-host`:
  - Probes installed ACP CLIs (`agy`, `claude-code-acp`, `codex-acp`), macOS IDEs (`Antigravity`, `Zed`, `VS Code`, `Cursor`), and external terminals (`Terminal`, `Ghostty`, `iTerm2`, `Kitty`, `WezTerm`, `Alacritty`).
- Add a **"Test Connection"** button directly inside **Settings → ACP Harnesses** showing live pass/fail feedback.

**Human Testing Checkpoint:**
- [ ] Open **Settings → ACP Harnesses** and click **Test Connection** on **Antigravity CLI (`agy acp`)** — verify it runs a real handshake and shows a green success status with the reported agent name/version.
- [ ] Temporarily test an invalid command (e.g., `nonexistent-acp-bin`) — verify a clear red failure message appears cleanly without freezing the UI.

---

## Step 2.2: First-Boot Onboarding Wizard (4-Screen Flow)

**Goal:** Replace jumping straight into an empty chat on first install with a guided 4-screen setup wizard that configures the user's ACP provider, tools, defaults, and optional first repository.

**Deliverables:**
- Show full-window **Onboarding Wizard** (`crates/orchestrator-app/src/onboarding.rs`) automatically on launch when `!config.onboarding_completed`:
  1. **Welcome:** Clean branded intro with **"Get Started"**.
  2. **ACP Provider:** Lists auto-detected ACP harnesses (`Installed` badge, pre-selecting Antigravity CLI if present) + Custom ACP option, editable command/args, and live **"Test Connection"** button.
  3. **Workspace & Tools:** Auto-detected IDE & external terminal chips (highlighting installed apps), managed worktree directory (with native **Browse…** picker), and default permission mode (`Plan` / `Edit` / `Auto`).
  4. **First Repository (Optional):** Native **Browse…** folder picker to register your first Git repo (or **Skip for now**), then **"Finish & Open Orchestrator"** saving `onboarding_completed = true` to `config.toml`.
- Add a **"Re-run Setup Wizard"** button in **Settings → Defaults** so users can revisit onboarding anytime.

**Human Testing Checkpoint:**
- [ ] Click **Re-run Setup Wizard** in Settings (or set `onboarding_completed = false` in `config.toml` and relaunch).
- [ ] Walk through all 4 screens: verify installed ACP harnesses, IDEs, and terminals are accurately detected; click **Test Connection** on Screen 2; configure tools on Screen 3; add or skip a repository on Screen 4.
- [ ] Finish setup, quit (`⌘Q`), and relaunch — confirm the app now opens directly into the main workspace with your chosen settings persisted.

---

## Step 2.3: Clean Workspace Home Screen (No-Selection State)

**Goal:** Eliminate the dead composer, empty terminal drawer, and empty diff panel when no agent worktree is active, replacing them with a focused Workspace Home landing view.

**Deliverables:**
- When `active_session_id.is_none()`, hide the center prompt composer, bottom terminal drawer, and right diff panel, and render a clean **Workspace Home** view:
  - Header quick actions: **+ Add Repository** and **+ New Agent**.
  - Project cards displaying each registered repository, its default branch, existing agent worktrees (click any to open immediately), and a per-repo **+ New Agent** action.
  - Helpful empty-state onboarding card if no repositories are registered yet.
- Clicking **Orchestrator** in the top bar returns to Workspace Home anytime.

**Human Testing Checkpoint:**
- [ ] Click **Orchestrator** in the top header (or open the app with no active agent selected) — confirm the dead composer, terminal drawer, and diff panel cleanly disappear in favor of the Workspace Home view.
- [ ] Click an existing agent card from Workspace Home — verify it opens directly into that agent's chat, diff, and terminal workspace.
- [ ] Create a new agent worktree directly from a repo card on Workspace Home.

---

## Step 2.4: Rich Markdown Chat Rendering & Smart Auto-Scroll

**Goal:** Make assistant responses effortless to read and copy by rendering structured Markdown in raw GPUI and auto-scrolling smoothly during streaming.

**Deliverables:**
- Build a raw GPUI Markdown renderer (`crates/orchestrator-app/src/ui/markdown.rs`) with unit tests:
  - Headings (`#`, `##`, `###`), paragraphs, bullet & numbered lists, blockquotes.
  - Inline styling (`**bold**`, `*italic*`, `` `inline code` ``).
  - Fenced code blocks (` ```lang ... ``` `) rendered in monospace on a dark code surface with language label and a 1-click **Copy** button (`Copied ✓` feedback).
- Wire `ScrollHandle`-based **smart auto-scroll** on the conversation list:
  - Automatically scrolls to the newest content when sending a message or receiving streaming tokens.
  - Pauses auto-scroll if the user manually scrolls up to inspect earlier messages, resuming once scrolled back to the bottom.

**Human Testing Checkpoint:**
- [ ] Ask Antigravity CLI a prompt that produces headings, bullet lists, inline code, and a fenced code block (e.g., `"Explain this repo's architecture with headings, bullet points, and a short Rust example"`).
- [ ] Verify clean visual hierarchy and test the **Copy** button on a fenced code block (paste somewhere to verify exact clipboard contents).
- [ ] Send a longer prompt and verify the chat auto-scrolls smoothly as tokens stream, and stops forcing you down if you scroll up mid-stream.

---

## Step 2.5: Multi-Line Prompt Composer (`Shift+Enter` & Auto-Grow)

**Goal:** Upgrade the prompt composer from single-line to a comfortable multi-line editor that supports `Shift+Enter` newlines, multi-line paste, and smooth auto-growth.

**Deliverables:**
- Build multi-line support for the composer (`crates/orchestrator-app/src/ui/text_area.rs` or multi-line mode on `TextInput`):
  - `Enter` sends the prompt; `Shift+Enter` inserts a newline (`\n`).
  - Auto-grows vertically from 1 line up to ~6 lines (`~140px`), then scrolls internally.
  - Full editing support: `Up`/`Down`/`Left`/`Right` navigation, `Shift` selection across lines, `Home`/`End`, mouse click/drag positioning across lines, and multi-line clipboard copy/paste preserving newlines.
- Ensure right-aligned user bubbles preserve line breaks cleanly when rendering multi-line prompts.

**Human Testing Checkpoint:**
- [ ] Type a 3-line prompt using `Shift+Enter` and verify the composer box grows smoothly without shifting layout awkwardly.
- [ ] Paste a 10-line code snippet into the composer — confirm newlines are preserved, the box caps at max height and scrolls cleanly, and arrow keys move across lines accurately.
- [ ] Press `Enter` to send and verify the multi-line message renders cleanly in the right-aligned blue bubble and is received properly by the ACP agent.

---

## Step 2.6: Command Palette (`⌘K`), Session Renaming & Native Notifications

**Goal:** Add fast keyboard-first navigation, clean session organization, and native macOS notifications so parallel background agents never go unnoticed.

**Deliverables:**
- **Command Palette (`⌘K`):** Centered modal with live fuzzy filtering and full keyboard navigation (`↑`/`↓`/`Enter`/`Esc`) covering:
  - Jump to any agent worktree or Workspace Home
  - Create New Agent, Add Repository, Rename Active Agent
  - Open in IDE, Open in External Terminal, Toggle Sidebar / Diff / Terminal, Switch Permission Mode, Open Settings
- **Session Renaming:** Rename action (via sidebar context/button or `⌘K`) persisted directly to SQLite (`update_session_name` on `HostClient` & `Database`).
- **Native macOS Notifications:** Fire native OS notifications (when the app is unfocused or for background agents, controllable via `notifications_enabled` in Settings → Defaults) when:
  - An agent **needs permission approval** (`Edit` mode), or
  - An agent **completes a turn**.

**Human Testing Checkpoint (Phase 2 Sign-Off):**
- [ ] Press `⌘K`, filter by typing a few characters, navigate with `↑`/`↓`, and trigger actions (switch agent, toggle diff, open settings) purely via keyboard.
- [ ] Rename an active agent session, quit (`⌘Q`), and relaunch — verify the new name persisted in SQLite.
- [ ] Trigger a prompt in `Edit` mode, switch focus to another macOS app, and confirm a native macOS notification arrives when approval is needed or the turn finishes (and verify disabling notifications in Settings silences them).

---

## Step 2.7: Standard ACP Model & Config Option Selection

**Goal:** Let users pick which AI model (and optional reasoning/thought level) each agent session uses via standard ACP v1 `SessionConfigOption`s—with zero harness-specific code.

**Deliverables:**
- Add `SessionSelectOption`, `SessionConfigChoice`, `SessionConfigCategory`, and `HostClient::{connect_session, list_session_config_options, set_session_config_option}` in `orchestrator-protocol`, plus `model_id` / `model_name` on `AgentSessionSummary`.
- Read `NewSessionResponse.config_options` and `SessionUpdate::ConfigOptionUpdate` in `orchestrator-acp`, send `SetSessionConfigOptionRequest` on live switches, and automatically restore any saved `model_id` upon session startup (with in-memory mock ACP tests).
- Persist per-session `model_id` / `model_name` in SQLite (`orchestrator-host`) and eagerly connect the ACP session when selecting an agent worktree so available models populate before the first prompt.
- Add a compact **Model `<select>` dropdown** (plus **Thought Level** dropdown when advertised by the harness) inside the composer bar next to the Permission selector, and add **Switch Model** commands to `⌘K`.

**Human Testing Checkpoint:**
- [ ] Select an agent worktree and wait ~1s for ACP session warm-up — verify the **Model** selector in the composer bar populates with the models advertised by Antigravity CLI (`agy acp`).
- [ ] Switch models via the composer dropdown (or `⌘K`), send a prompt, quit (`⌘Q`), and relaunch — verify your chosen model persisted and re-applies cleanly.
