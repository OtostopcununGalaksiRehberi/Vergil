<div align="center">

<img src="docs/assets/vergil-logo.svg" alt="Vergil" width="84" height="84" />

# Vergil

**Zero-config P2P monitor and safe remote controller for local AI coding agents, built with pure Rust + Tauri 2, `iroh` QUIC P2P, and native Android Jetpack Compose.**

**English** | [Türkçe](README.tr.md)

[![GitHub Release](https://img.shields.io/github/v/release/OtostopcununGalaksiRehberi/Vergil?style=flat-square)](https://github.com/OtostopcununGalaksiRehberi/Vergil/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg?style=flat-square)](LICENSE)
[![Desktop: Tauri 2 + Rust](https://img.shields.io/badge/Desktop-Tauri%202%20%2B%20Rust-orange?style=flat-square)](#desktop-desktopsrc-tauri)
[![Android: Kotlin + Compose + UniFFI](https://img.shields.io/badge/Android-Kotlin%20%2B%20Compose%20%2B%20UniFFI-3DDC84?style=flat-square)](#android-android)
[![Transport: iroh QUIC P2P (Ed25519)](https://img.shields.io/badge/Transport-iroh%20QUIC%20P2P%20(Ed25519)-2ea44f?style=flat-square)](SECURITY.md)

</div>

---

## Architecture

Zero accounts, zero VPN setup, zero port forwarding, zero exposed HTTP ports. Desktop and Android authenticate each other directly with persistent **Ed25519** keys over end-to-end encrypted **`iroh` QUIC P2P** (`vergil/rpc/3`), using direct LAN/UDP hole-punching with automatic encrypted **n0 relay** fallback.

```mermaid
flowchart LR
    A["Local Projects & AI Agents<br/>(6 Built-in AgentAdapters + .vergil.yaml)"] --> B["Vergil Desktop<br/>(Tauri 2 + Rust + iroh P2P Node)"]
    B <-->|"Mutually Authenticated Ed25519 QUIC<br/>Direct UDP / Encrypted n0 Relay"| C["Android App + 4x2 Glance Widget<br/>(Kotlin Compose + UniFFI Rust Core)"]
```

## Key Features (v3.1)

| Area | Capabilities |
| :--- | :--- |
| **Pure Rust + Tauri 2 Desktop & Live `Projeler` Tab** | Single-binary desktop console (`vergil.exe`) with zero Python/Node runtime dependencies, left-rail navigation console, live **`Projeler`** tab backed by a shared state cache, live `vergil-runner.log` tail + event stream, local Start/Stop controls, 3 tactile permission switches (`Log Akışı`, `Başlatma İzni`, `Durdurma İzni`), single-instance lock, optional startup on login, and system tray mode with **zero background scanning overhead** while minimized to tray. |
| **Smart Project Discovery & `AgentAdapter` Engine** | Direct single-project folder support in `watch_roots` (`+ Klasör Seç`), manifest-first project discovery (`.vergil.yaml`, `Cargo.toml`, `package.json`, etc.) before `.git`, instant per-folder project counts, and 6 built-in passive `AgentAdapter` modules in strict priority order: **`VergilYaml`**, **`Claude Code`**, **`Antigravity`**, **`Codex CLI`**, **`Cline / Roo Code`**, and **`Generic CLI`** (`opencode`, `aider`, `goose`, `gemini` + 300s file-activity fallback). |
| **Zero-Config P2P QR Pairing & Revocation** | 2-minute single-use SVG QR pairing (`pair_token` verified in constant time) establishes mutual Ed25519 trust between Desktop and Android. Paired devices appear in the console and can be revoked in one click. |
| **SHA-256 Approved `.vergil.yaml`, PID Stop & Idempotent Setup** | Optional `.vergil.yaml` declarative metadata and `start_cmd` (`argv` arrays only, shell wrappers rejected, project-scoped `cwd`). Remote start stays fail-closed until the user approves the command's canonical **SHA-256** fingerprint on desktop. `stop_cmd` is unsupported/ignored; stopping uses OS PID + start-time verification via `.vergil/managed-runner.json`. Includes an idempotent, state-aware two-branch AI agent setup flow in **[AGENT_SETUP.md](AGENT_SETUP.md)** (and the desktop's one-click **"Ajan Kurulum Promptunu Kopyala"** button). |
| **Quotas & Local Token Stats (5 Agents + DeepSeek)** | Antigravity quota bars and automatic machine-wide local token statistics (`7d`, `30d`, `all`) across **5 coding agents** — **Antigravity**, **Claude Code**, **Codex CLI**, **Cline** (Desktop SQLite + VS Code), and **OpenCode** (`opencode.db` SQLite) — plus DeepSeek API balance & `usage_ledger_paths` tracking (only agents with recorded usage are shown). |
| **Native Android P2P Client & 4x2 Widget** | Pure P2P Jetpack Compose app (`vergil.apk`) powered by `vergil-mobile-ffi` (UniFFI + `iroh`), 1-scan QR pairing, and a 4x2 Glance home screen widget for at-a-glance project states and quotas. |

---

## Security Highlights

Vergil v3.1 is **zero-exposure** and **fail-closed** by design (full specification in [SECURITY.md](SECURITY.md)):

1. **Mutually Authenticated `iroh` QUIC P2P:** Every connection uses Ed25519 peer identities (`vergil/rpc/3` ALPN) with end-to-end TLS 1.3 encryption even when traversing n0 relays. No HTTP server or public port is opened.
2. **120s Single-Use Pairing & Instant Drop:** Unauthorized peers are closed immediately (`401 UNAUTHORIZED`) before a single RPC byte is read. Pairing tokens live strictly in memory for 120 seconds, are checked via `subtle::ConstantTimeEq`, and are consumed on first use.
3. **Bounded RPC Framing:** Length-prefixed frames enforce a strict `16 KiB` request cap and `2 MiB` response cap prior to buffer allocation.
4. **SHA-256 & TOCTOU-Protected Command Execution:** `.vergil.yaml` `start_cmd` rejects shell wrappers (`sh -c`, `cmd /C`, `powershell -Command`), restricts `cwd` inside the project root, ignores `stop_cmd`, and requires desktop SHA-256 approval stored outside the repo (`approved_commands.json`).
5. **Privacy Lock & Zero Secrets in Logs:** Disabling `security.allow_remote_logs` strips live event previews before serialization. Private keys, pairing tokens, and API keys are never written to `~/.vergil/server.log`.

---

## Quick Start (Prebuilt Releases)

No accounts, no third-party VPN apps, no port forwarding, and no code compilation required.

### 1. Windows Desktop (`vergil.exe`)

1. Download the latest **`vergil.exe`** from [**GitHub Releases**](https://github.com/OtostopcununGalaksiRehberi/Vergil/releases/latest) and place it in a permanent folder (e.g. `C:\Tools\Vergil\`).
2. Launch **`vergil.exe`**. The P2P node starts automatically in the background:
   - Click **`+ Klasör Seç`** to add a workspace root or a single project folder directly (with instant per-folder project counts).
   - Click **`Eşleştirme QR'ı Üret (2 dk)`** in the right focus panel to generate a single-use pairing QR code.
   - *(Optional)* Click **`Ajan Kurulum Promptunu Kopyala`** or point any AI coding agent to [`AGENT_SETUP.md`](AGENT_SETUP.md) for the idempotent, state-aware setup flow.
3. Closing the window minimizes Vergil to the **system tray** while keeping the P2P node active. Use the **Ayarlar** tab to manage remote permissions, `.vergil.yaml` SHA-256 command approvals, DeepSeek thresholds, and Windows autostart.

#### Windows SmartScreen Note

`vergil.exe` is an open-source binary without a paid code-signing certificate. On first launch, Windows Defender SmartScreen may display *"Windows protected your PC"*:

1. Click **More info**.
2. Click **Run anyway**.

Verify download integrity against `SHA256SUMS.txt` from the release page:

```powershell
Get-FileHash .\vergil.exe -Algorithm SHA256
```

### 2. Android App (`vergil.apk`) & 4x2 Widget

1. Install **`vergil.apk`** from [**GitHub Releases**](https://github.com/OtostopcununGalaksiRehberi/Vergil/releases/latest).
2. Open Vergil → tap **Pair with QR** (or **Settings → Scan QR**) and scan the 2-minute QR code shown on your desktop.
3. Long-press your home screen → **Widgets → Vergil (4x2)** to add the live P2P dashboard widget.

#### Android Battery Optimization Note

For reliable background widget updates, exempt Vergil from aggressive battery restrictions:

- **HyperOS / MIUI (Xiaomi, Redmi, POCO):** *Settings → Apps → Manage apps → Vergil* → **Battery saver → No restrictions**, and enable **Autostart**.
- **Stock Android / Samsung / Pixel:** *App info → Battery* → **Unrestricted**.

---

## Optional Agent Integration (`.vergil.yaml`)

Zero-config passive monitoring and local token stats for all 5 agents work out of the box. For idempotent AI agent setup (automatically detecting fresh vs. existing installations), custom project metrics, or desktop-approved `start_cmd` definitions, see the machine-readable specification in **[`AGENT_SETUP.md`](AGENT_SETUP.md)** and configuration options in **[`config.example.yaml`](config.example.yaml)**.

---

## Build from Source

### Desktop (`desktop/src-tauri/`)

Requirements: **Rust (stable)**, **Cargo**, Tauri 2 OS prerequisites, and **Node.js** (for UI syntax validation).

```powershell
# UI syntax check
node --check desktop/ui/app.js

# Workspace tests, Clippy lints, and desktop release binary
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p vergil-desktop
```

Output binary: `target/release/vergil.exe`.

> **Configuration Resolution Order:** Explicit path → `VERGIL_CONFIG` env var → `./config.yaml` (if present in working directory) → `~/.vergil/config.yaml`.

### Android (`android/`) & Mobile FFI (`crates/vergil-mobile-ffi/`)

Requirements: **JDK 17**, **Android SDK** (`compileSdk = 35`), **Android NDK**, and **`cargo-ndk`** (`aarch64-linux-android` Rust target).

```powershell
# Build Rust UniFFI P2P library for arm64-v8a
cargo ndk -t arm64-v8a -o android/app/src/main/jniLibs build --release -p vergil-mobile-ffi

# Run Android unit tests and assemble APK
cd android
.\gradlew.bat :app:testDebugUnitTest :app:assembleDebug --no-daemon
```

Optional release signing environment variables: `VERGIL_KEYSTORE_PATH`, `VERGIL_KEYSTORE_PASSWORD`, `VERGIL_KEY_ALIAS`, `VERGIL_KEY_PASSWORD`.

---

## Documentation & Community

- **Agent Setup Spec:** [AGENT_SETUP.md](AGENT_SETUP.md)
- **Example Config:** [config.example.yaml](config.example.yaml)
- **Security Policy:** [SECURITY.md](SECURITY.md)
- **Contributing Guide:** [CONTRIBUTING.md](CONTRIBUTING.md)
- **License:** [MIT License](LICENSE)
