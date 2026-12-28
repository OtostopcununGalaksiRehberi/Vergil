<div align="center">

<img src="docs/assets/vergil-logo.svg" alt="Vergil" width="84" height="84" />

# Vergil

**Zero-friction passive monitor and remote controller for local AI coding agents, built with pure Tauri 2 + Rust and native Android Jetpack Compose.**

**English** | [Türkçe](README.tr.md)

[![GitHub Release](https://img.shields.io/github/v/release/OtostopcununGalaksiRehberi/Vergil?style=flat-square)](https://github.com/OtostopcununGalaksiRehberi/Vergil/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg?style=flat-square)](LICENSE)
[![Desktop: Tauri 2 + Rust](https://img.shields.io/badge/Desktop-Tauri%202%20%2B%20Rust-orange?style=flat-square)](#desktop-desktopsrc-tauri)
[![Android: Kotlin + Compose](https://img.shields.io/badge/Android-Kotlin%20%2B%20Compose-3DDC84?style=flat-square)](#android-android)
[![Security: Tailscale Serve / Stealth 404](https://img.shields.io/badge/Security-Tailscale%20Serve%20%2F%20Stealth%20404-2ea44f?style=flat-square)](SECURITY.md)

</div>

---

## Architecture

```mermaid
flowchart LR
    A["Local Projects / CLI Agents / DeepSeek & Antigravity"] --> B["Vergil Desktop (Tauri 2 + Rust, 127.0.0.1:8787)"]
    B --> C["Tailscale Serve (Private) / Hardened Funnel"]
    C --> D["Android App + 4x2 Widget"]
```

## Key Features

| Area | Capabilities |
| :--- | :--- |
| **Pure Rust + Tauri 2 Desktop** | Single-binary desktop app (`vergil.exe`) with zero Python/Node runtime dependencies, system tray background mode, single-instance lock, optional startup on login, and a built-in local **Stats** tab. |
| **3-Layer Passive Detection** | Automatically tracks project activity in priority order: (1) `.vergil/state.json` & Ralph runner metadata, (2) live CLI agent process matching (`agy`, `claude`, `codex`, `aider`, `opencode`, `goose`, `gemini`) while excluding IDEs, and (3) bounded 300s file modification activity (`ACTIVE`). |
| **Universal Progress & Safe Control** | Unified progress detection (`sprint-status.yaml` BMAD → `.vergil/state.json` → `TASKS.md` / `TODO.md` / `PLAN.md`) paired with capability-driven remote **Start** (strict `project_runners` whitelist), **Graceful Stop** / **Cancel**, and double-confirmed **Force Stop**. |
| **Quotas & Usage Telemetry** | Antigravity quota bars & local session statistics (`7d`, `30d`, `all`), plus DeepSeek API balance tracking with configurable `usage_ledger_paths` discovery. |
| **Native Android Client & Widget** | Jetpack Compose app (`vergil.apk`) with 1-scan SVG QR pairing and a 4x2 Glance home screen widget for at-a-glance project states and quotas. |

---

## 5-Layer Security Design

Vergil is designed **private-first** and **fail-closed** (full details in [SECURITY.md](SECURITY.md)):

1. **Private-First Tailscale Access:** Defaults to **Tailscale Serve** (private tailnet only — never exposed to the public internet). **Hardened Tailscale Funnel** is available as an explicit opt-in alternative when you cannot run Tailscale on the phone.
2. **Secret URL Path Prefix (`/v/<32-hex>`):** Automatically generated via OS CSPRNG on first save; every `/api/v1/*` route is nested beneath it and rotated alongside the Bearer token on regeneration.
3. **Stealth `404` Mode (`server.stealth_mode: true`):** Unauthorized requests, locked-out clients, and invalid paths return an empty `404 Not Found` body with hardening headers (`nosniff`, `DENY`, `no-referrer`, `no-store`, `noindex, nofollow`) and zero public OpenAPI/Swagger routes.
4. **Safe Port Range & Ownership Guard:** Only non-privileged ports (`1024–49151`) are accepted. Tailscale Serve/Funnel commands strictly verify that Vergil actively owns the target port and automatically migrate or disable stale rules on port changes.
5. **Constant-Time Auth, Anti-Spoofing & Bounds:** Every endpoint (including `/api/v1/health`) requires a 256-bit Bearer token checked via `subtle` constant-time comparison, rightmost loopback-only `X-Forwarded-For` client IP extraction, a bounded per-IP failure lockout rate limiter, and a `16 KiB` request body cap.

---

## Quick Start (Prebuilt Releases)

No source checkout, runtime installation, or compilation is required.

### 1. Windows Desktop (`vergil.exe`)

1. Download the latest **`vergil.exe`** from [**GitHub Releases**](https://github.com/OtostopcununGalaksiRehberi/Vergil/releases/latest) and place it in a permanent folder (e.g. `C:\Tools\Vergil\`).
2. Launch **`vergil.exe`**. On first run, the dark-themed setup window opens automatically:
   - **Step 1 (`Setup & QR`):** Add your watched project folders and click **Quick Save** (automatically generates a 256-bit Bearer token and `/v/<32-hex>` secret path prefix).
   - **Step 2 (`Tailscale & Access Mode`):** Check Tailscale status and choose an access mode:
     - **Private Tailnet (`tailscale serve`) — Recommended Default:** Accessible only from your own Tailscale devices over HTTPS.
     - **Hardened Funnel (`tailscale funnel`) — Optional Alternative:** Public HTTPS behind the secret path prefix, Bearer token, rate limiter, and Stealth `404`.
   - **Step 3 (`Phone Pairing QR Code`):** Scan the inline SVG QR code from the Android app (URL format: `https://your-pc.tailXXXX.ts.net/v/<32-hex>`).
3. Closing the window minimizes Vergil to the **system tray** while keeping the local server running. Use the **Settings** tab for autostart and the top bar to open `~/.vergil/server.log`.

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
2. If using **Private Tailnet (`tailscale serve`)**, ensure the Tailscale app is connected to the same tailnet on your phone (not needed for Hardened Funnel).
3. Open Vergil → **Settings → Scan QR** (or **Pair with QR** on first launch) and scan the desktop QR code.
4. Long-press your home screen → **Widgets → Vergil (4x2)** to add the live dashboard widget.

#### Android Battery Optimization Note

For reliable background widget updates, exempt Vergil from aggressive battery restrictions:

- **HyperOS / MIUI (Xiaomi, Redmi, POCO):** *Settings → Apps → Manage apps → Vergil* → **Battery saver → No restrictions**, and enable **Autostart**.
- **Stock Android / Samsung / Pixel:** *App info → Battery* → **Unrestricted**.

---

## Optional Safe Remote Start (`project_runners`)

Remote project launching is **disabled by default** (`security.allow_remote_start: false`). To allow launching specific projects from your phone, add strictly whitelisted argv arrays (executed directly with `shell=False` — raw shell strings are rejected) to `~/.vergil/config.yaml`:

```yaml
security:
  allow_remote_start: true

project_runners:
  demo-app:
    command: ["powershell", "-NoProfile", "-File", "./scripts/run.ps1"]
    cwd: null
```

When `cwd` is `null`, the command runs inside the project's root directory. See [`config.example.yaml`](config.example.yaml) for all configuration options, including `deepseek.usage_ledger_paths`.

---

## Build from Source

### Desktop (`desktop/src-tauri/`)

Requirements: **Rust (stable)**, **Cargo**, Tauri 2 system prerequisites, and **Node.js** (for UI syntax validation).

```powershell
# UI syntax check
node --check desktop/ui/app.js

# Rust tests, Clippy lints, and release binary
cd desktop/src-tauri
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```

Output binary: `desktop/src-tauri/target/release/vergil.exe`.

> **Configuration Resolution Order:** Explicit path → `VERGIL_CONFIG` env var → `./config.yaml` (if present in working directory) → `~/.vergil/config.yaml`.

### Android (`android/`)

Requirements: **JDK 17** and **Android SDK** (`compileSdk = 35`).

```powershell
cd android
.\gradlew.bat :app:assembleDebug :app:testDebugUnitTest --no-daemon
```

Optional release signing environment variables: `VERGIL_KEYSTORE_PATH`, `VERGIL_KEYSTORE_PASSWORD`, `VERGIL_KEY_ALIAS`, `VERGIL_KEY_PASSWORD`.

---

## Documentation & Community

- **API Contract:** [docs/api-v1.md](docs/api-v1.md)
- **Security Policy:** [SECURITY.md](SECURITY.md)
- **Contributing Guide:** [CONTRIBUTING.md](CONTRIBUTING.md)
- **License:** [MIT License](LICENSE)
