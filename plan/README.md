# Orchestrator — Coding Plan

## Overview

A native desktop agent orchestrator built with **Rust** and **raw GPUI**, inspired by **T3Code** and **Orca**.

Development is split into **4 Phases**, and each phase is broken down into small, sequential **Steps**. Every step ends with a **Human Testing Checkpoint** so we verify real behavior by hand before moving to the next step.

## Core Pillars

1. **Native Desktop UI (Rust + raw GPUI)** — Multi-agent sidebar, ACP conversation stream, T3Code-style turn/branch diff review, embedded terminal (machine's default shell), Open in IDE / External Terminal, First-Boot onboarding, and Config UI.
2. **ACP (Agent Client Protocol) Support** — Official `agent-client-protocol` Rust crate, starting with **Antigravity CLI** and supporting any ACP harness via Config UI.
3. **Remote Coding Machines (Cloudflare Tunnels)** — Unified Host Runtime embedded in both the full GPUI app and a headless daemon, supporting Managed isolated `cloudflared` and Bring-Your-Own Tunnel modes.

## Documentation

- [Architecture & Core Requirements](../docs/architecture.md)
- [ACP Integration](../docs/acp.md)
- [Remote Machines & Cloudflare Tunnels](../docs/remote-and-tunnels.md)

## Phases & Step Index

### [Phase 1: The Local App (macOS MVP)](./01-mvp-local-macos.md) *(Complete)*
1. **Step 1.1:** Cargo Workspace & Runnable Raw GPUI Shell
2. **Step 1.2:** Config Store & Config UI
3. **Step 1.3:** Git Worktrees, Multi-Agent Sidebar & IDE / External Terminal Launchers
4. **Step 1.4:** ACP Integration (Antigravity CLI) & Streaming Chat
5. **Step 1.5:** Permission Modes (Plan / Edit / Auto)
6. **Step 1.6:** Turn & Branch Diff Review Panel + Git Actions
7. **Step 1.7:** Embedded Terminal (Machine Default Shell)
8. **Step 1.8:** SQLite Persistence & Parallel Multi-Agent Polish

### [Phase 2: App Usability & First-Boot Experience](./02-usability-and-onboarding.md) *(Complete)*
1. **Step 2.1:** Environment Auto-Detection & Live ACP Connection Test
2. **Step 2.2:** First-Boot Onboarding Wizard (4-Screen Flow)
3. **Step 2.3:** Clean Workspace Home Screen (No-Selection State)
4. **Step 2.4:** Rich Markdown Chat Rendering & Smart Auto-Scroll
5. **Step 2.5:** Multi-Line Prompt Composer (`Shift+Enter` & Auto-Grow)
6. **Step 2.6:** Command Palette (`⌘K`), Session Renaming & Native Notifications
7. **Step 2.7:** Standard ACP Model & Effort Selection

### [Phase 3: Automatic Updates](./03-auto-updates.md) *(Complete)*
1. **Step 3.1:** Version Stamping, Update Config & `crates/orchestrator-updater` Core
2. **Step 3.2:** Streaming Downloader, Staging & Atomic macOS `.app` Swap Helper
3. **Step 3.3:** Boot-Time Auto-Update Flow, Top-Right Update Icon, Settings Tab & `⌘K`
4. **Step 3.4:** CI/CD `.app.tar.gz` Packaging, Ed25519 Signing & `latest.json` Publishing

### [Phase 4: Daemon, Remote Connections & Linux](./04-remote-and-linux.md) *(Planned)*
1. **Step 4.1:** Unified Host WebSocket Server & Remote Client (Localhost Loopback Test)
2. **Step 4.2:** Headless `orchestrator-daemon` Binary
3. **Step 4.3:** Cloudflare Tunnels (Managed & Bring-Your-Own in Config UI) + App-to-App Control
4. **Step 4.4:** Multi-Machine Sidebar UX & Remote IDE Opening
5. **Step 4.5:** Linux Cross-Platform Support & Release Hardening
