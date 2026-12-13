# Orchestrator Documentation

This directory holds technical documentation, architecture notes, protocol references, and setup guides for the Orchestrator project.

## Documents

- [Architecture & Core Requirements](./architecture.md) — Core UX requirements, raw GPUI + Cargo workspace layout, unified App/Daemon topology, and platform targets.
- [ACP (Agent Client Protocol) Integration](./acp.md) — `agent-client-protocol` crate integration, session lifecycle, Antigravity CLI setup, and Plan/Edit/Auto permission modes.
- [Remote Machines & Cloudflare Tunnels](./remote-and-tunnels.md) — Unified Host Runtime, WebSocket RPC, security, and Managed vs. Bring-Your-Own Cloudflare Tunnel modes.
- [Releases & CI/CD](./releases.md) — GitHub Actions CI checks, automated SemVer calculation for multi-commit PRs on a locked `main` branch, and macOS `.dmg` packaging.
- [Automatic Updates Architecture & Analysis](./auto-updates.md) — GitHub Releases `latest.json` update feed, build-time version stamping, Ed25519 verification, macOS/Linux self-update options, and in-app Settings UX.

## Planned Sections

- GPUI design system & raw widget primitives guide
- Git worktree & checkpoint ref specification
- Development & build guide (macOS & Linux)
