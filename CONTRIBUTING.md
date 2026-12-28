# Contributing to Vergil

Thank you for your interest in contributing to Vergil! This guide covers prerequisites, coding conventions, security/privacy rules, and mandatory verification checks.

## Prerequisites

- **Desktop (`desktop/src-tauri/`, `desktop/ui/`):**
  - Rust (stable) and Cargo
  - Tauri 2 OS prerequisites (on Windows: WebView2 Runtime and MSVC C++ Build Tools)
  - Node.js (for `desktop/ui/app.js` syntax checking)
- **Android (`android/`):**
  - JDK 17 (Temurin or compatible)
  - Android SDK (`compileSdk = 35`)

## Branch & Commit Conventions

1. Create a focused branch from `main`:
   - `feat/<short-topic>` for new features
   - `fix/<short-topic>` for bug fixes
   - `docs/<short-topic>` for documentation updates
   - `refactor/<short-topic>` or `test/<short-topic>` for internal improvements
2. Use concise [Conventional Commits](https://www.conventionalcommits.org/) messages (e.g., `feat: add configurable usage_ledger_paths`, `fix: guard port ownership before Tailscale serve`, `docs: clarify stealth 404 behavior`).
3. Keep pull requests small, well-scoped, and accompanied by unit tests for any behavioral change.

## Security & Public-Repository Hygiene Rules

All contributions must uphold these non-negotiable standards:

- **Safe Desktop UI Rendering (`textContent`-only):** Never render dynamic or untrusted values using `innerHTML` or unsanitized HTML templates in `desktop/ui/`. Use `textContent` and explicit DOM APIs.
- **No Personal Data or Secrets:** Never commit real names, personal email addresses, local usernames or paths, real Tailscale domains, Bearer tokens, API keys, or private project names in source code, tests, fixtures, or documentation.
  - Use generic placeholders only: `C:\Users\dev\...`, `your-pc.tailXXXX.ts.net`, `demo-app`.
- **No Hardcoded Personal Workflow Paths:** Do not hardcode user-specific or machine-specific paths in production code; expose general configuration options (such as `watch_roots` and `deepseek.usage_ledger_paths`) instead.
- **Ignored Sensitive Files:** Never commit `config.yaml`, `.env*`, or signing material (`*.jks`, `*.keystore`, `*.key`).
- **Fail-Closed Defaults:** Any new remote action, network exposure, or external command must remain fail-closed and preserve existing security boundaries documented in [SECURITY.md](SECURITY.md).

## Mandatory Verification Commands

Run all applicable checks locally before opening a pull request:

```powershell
# 1. Desktop UI JavaScript syntax check
node --check desktop/ui/app.js

# 2. Rust unit & integration test suite
cd desktop/src-tauri
cargo test

# 3. Rust Clippy lints (zero warnings required)
cargo clippy --all-targets -- -D warnings

# 4. Android unit tests (use ./gradlew on Linux/macOS)
cd ../../android
.\gradlew.bat :app:testDebugUnitTest --no-daemon
```

If you modify API schemas or endpoint behavior, update [docs/api-v1.md](docs/api-v1.md) and matching desktop/Android serialization tests in the same PR.
