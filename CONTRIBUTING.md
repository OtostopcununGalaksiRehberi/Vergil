# Contributing to Vergil

Thank you for your interest in contributing to Vergil! This guide covers prerequisites, coding conventions, security/privacy rules, and mandatory verification checks.

## Prerequisites

- **Rust Workspace (`crates/vergil-protocol/`, `crates/vergil-mobile-ffi/`, `desktop/src-tauri/`, `desktop/ui/`):**
  - Rust (stable) and Cargo
  - Tauri 2 OS prerequisites (on Windows: WebView2 Runtime and MSVC C++ Build Tools)
  - Node.js (for `desktop/ui/app.js` syntax checking)
- **Android & Mobile FFI (`android/`, `crates/vergil-mobile-ffi/`):**
  - JDK 17 (Temurin or compatible)
  - Android SDK (`compileSdk = 35`) and Android NDK
  - `cargo-ndk` with the `aarch64-linux-android` Rust target

## Branch & Commit Conventions

1. Create a focused branch from `main`:
   - `feat/<short-topic>` for new features
   - `fix/<short-topic>` for bug fixes
   - `docs/<short-topic>` for documentation updates
   - `refactor/<short-topic>` or `test/<short-topic>` for internal improvements
2. Use concise [Conventional Commits](https://www.conventionalcommits.org/) messages (e.g., `feat: add Codex CLI AgentAdapter`, `fix: enforce TOCTOU SHA-256 check on command approval`, `docs: update P2P pairing security guide`).
3. Keep pull requests small, well-scoped, and accompanied by unit tests for any behavioral change.

## Security & Public-Repository Hygiene Rules

All contributions must uphold these non-negotiable standards:

- **Safe Desktop UI Rendering (`textContent`-only):** Never render dynamic or untrusted values using `innerHTML`, `outerHTML`, or `insertAdjacentHTML` in `desktop/ui/`. Use `textContent` and explicit DOM APIs.
- **No Personal Data or Secrets:** Never commit real names, personal email addresses, local usernames or paths, Ed25519 private keys, `p2p_state.json`, pairing QR tokens, API keys, or private project names in source code, tests, fixtures, or documentation.
  - Use generic placeholders only: `C:\Users\dev\...`, `demo-app`.
- **No Hardcoded Personal Workflow Paths:** Do not hardcode user-specific or machine-specific paths in production code; expose general configuration options (such as `watch_roots` and `deepseek.usage_ledger_paths`) instead.
- **Ignored Sensitive Files:** Never commit `config.yaml`, `p2p_state.json`, `approved_commands.json`, `.env*`, or signing material (`*.jks`, `*.keystore`, `*.key`).
- **Fail-Closed Defaults:** Any new remote action, P2P RPC message, or command execution path must remain fail-closed and preserve existing security boundaries documented in [SECURITY.md](SECURITY.md).

## Mandatory Verification Commands

Run all applicable checks locally before opening a pull request:

```powershell
# 1. Desktop UI JavaScript syntax check
node --check desktop/ui/app.js

# 2. Rust workspace unit & integration tests
cargo test --workspace

# 3. Rust workspace Clippy lints (zero warnings required)
cargo clippy --workspace --all-targets -- -D warnings

# 4. Android native P2P library build
cargo ndk -t arm64-v8a -o android/app/src/main/jniLibs build --release -p vergil-mobile-ffi

# 5. Android unit tests (use ./gradlew on Linux/macOS)
cd android
.\gradlew.bat :app:testDebugUnitTest --no-daemon
```

If you modify `.vergil.yaml` schema or `AgentAdapter` behavior, update [AGENT_SETUP.md](AGENT_SETUP.md) and matching desktop/protocol/Android serialization tests in the same PR.
