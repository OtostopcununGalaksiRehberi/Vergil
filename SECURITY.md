# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :--- |
| `3.x` | :white_check_mark: Yes |
| `< 3.0` | :x: No |

## Security Architecture Summary (v3.0)

Vergil v3.0 is designed around a **zero-port-exposure**, **mutually authenticated P2P**, and **fail-closed** security model:

- **Mutually Authenticated `iroh` QUIC P2P Transport:** Desktop and mobile nodes authenticate each other using persistent 32-byte **Ed25519** identities (`p2p_state.json`) over QUIC (`vergil/rpc/3` ALPN) with end-to-end TLS 1.3 encryption. Direct UDP/LAN paths are preferred; when traversing **n0 relays**, traffic remains end-to-end encrypted and relays cannot inspect or forge RPC payloads. Vergil exposes zero HTTP servers and zero open listening TCP ports.
- **120-Second Single-Use Pairing Token (`subtle::ConstantTimeEq`):** Pairing QR codes carry an ephemeral 256-bit `pair_token` kept strictly in memory (never written to disk) with a `120`-second TTL. Incoming pairing tokens are verified in constant time via `subtle::ConstantTimeEq` and invalidated immediately on first successful pairing or expiration.
- **Pre-RPC Unauthorized Peer Rejection & Instant Revocation:** Every incoming QUIC connection is identified cryptographically by `conn.remote_id()`. Unauthorized peers are dropped immediately with QUIC application close code `401` (`UNAUTHORIZED`) before a single RPC frame byte is read (unless an active pairing window is open, in which case only a single `Pair` frame is accepted within a strict 10-second stream timeout). Any authorized mobile peer can be revoked in one click from Vergil Desktop.
- **Strict Length-Prefixed Frame Bounds:** The shared `vergil-protocol` framing layer validates the big-endian `u32` payload length prior to allocating memory, rejecting empty frames and enforcing hard limits of **`16 KiB`** for incoming RPC requests (`MAX_REQUEST_FRAME_BYTES`) and **`2 MiB`** for outgoing RPC responses (`MAX_RESPONSE_FRAME_BYTES`).
- **SHA-256 + TOCTOU-Protected Desktop Command Approval (`.vergil.yaml`):** Remote start is disabled by default (`security.allow_remote_start: false`). Any `.vergil.yaml` `start_cmd` must be a non-empty `argv` array (raw shell strings and shell wrappers such as `sh -c`, `bash -c`, `cmd /C`, `cmd /K`, `powershell -Command`, and `pwsh -EncodedCommand` are rejected), and optional `cwd` must stay strictly inside the project root (`..`, `~`, external paths, and escaping symlinks are rejected). Commands cannot run until explicitly approved on desktop against their canonical **SHA-256** fingerprint (`(project_dir, command, cwd)`), checked in constant time (`expected_sha256`) at approval time to prevent TOCTOU tampering. Approvals are persisted atomically in the user's Vergil config directory (`approved_commands.json`), never inside project repositories; any single-character edit invalidates approval immediately.
- **No `stop_cmd` & OS PID-Verified Stopping:** Any `stop_cmd` field in `.vergil.yaml` is unsupported and unconditionally ignored. Stopping an active agent is gated by `security.allow_remote_stop`, verifies the live OS PID and process start time before signaling, and requires an explicit matching `confirm_slug` for force-stop actions.
- **Remote Log Privacy Lock (`security.allow_remote_logs`):** When disabled from Vergil Desktop, all adapter live-event and log previews are cleared before serialization so sensitive terminal/tool activity never leaves the host.
- **Local-Only Tauri IPC & Zero Secrets in Logs:** Configuration edits, folder selection, QR issuance, peer revocation, and command approvals are strictly local Tauri IPC commands. Private Ed25519 keys, pairing tokens, API keys, and sensitive command parameters are never written to logs (`~/.vergil/server.log`) or exposed over RPC.

## Reporting a Vulnerability

Please **do not** report security vulnerabilities through public GitHub issues, discussions, or pull requests.

Instead, report vulnerabilities privately through GitHub's Private Vulnerability Reporting workflow:

1. Navigate to the repository's **Security → Advisories** tab.
2. Click **Report a vulnerability** (or open directly at <https://github.com/OtostopcununGalaksiRehberi/Vergil/security/advisories/new>).
3. Include a clear description of the issue, affected version, reproduction steps or proof of concept, and potential impact.

Please redact any Ed25519 secret keys, `p2p_state.json` contents, active pairing QR tokens, API keys, or personal local paths before submitting reports or logs. We aim to acknowledge reports promptly and coordinate a fix and disclosure timeline with the reporter.
