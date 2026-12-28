# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :--- |
| `2.x` | :white_check_mark: Yes |
| `< 2.0` | :x: No |

## Security Architecture Summary

Vergil is designed to monitor and control local development workflows while minimizing network attack surface and failing closed by default:

- **Private Network Recommended (`tailscale serve`):** The default and recommended deployment keeps Vergil inside your private Tailscale tailnet over HTTPS so it is never exposed to the public internet. Tailscale Funnel is strictly opt-in behind explicit user confirmation.
- **Secret URL Path Prefix (`server.path_prefix`):** First-run configuration generates a CSPRNG `/v/<32-hex>` path prefix nesting every `/api/v1/*` route. Rotating credentials regenerates both the Bearer token and the path prefix together.
- **Stealth `404` Mode (`server.stealth_mode: true`):** Enabled by default. Unauthorized requests, invalid tokens, rate-limited clients, unknown routes, and unsupported methods return an empty `404 Not Found` response with hardening headers (`X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, `Cache-Control: no-store`, `X-Robots-Tag: noindex, nofollow`). No public OpenAPI/Swagger/ReDoc routes are exposed.
- **Safe Port Range & Ownership Guard:** Only non-privileged ports (`1024–49151`) are accepted. Tailscale Serve/Funnel IPC actions verify that Vergil's HTTP server actively owns the target port and automatically migrate or disable stale rules when the port changes.
- **Authentication, Loopback-Only XFF & Rate Limiting:** Every HTTP endpoint (including `/api/v1/health`) requires a 256-bit Bearer token verified in constant time (`subtle`). Behind a loopback reverse proxy, the client IP is read strictly from the **rightmost** `X-Forwarded-For` entry to prevent header spoofing; non-loopback peers cannot spoof `X-Forwarded-For`. Requests are bounded by a per-IP lockout rate limiter, concurrency limits, and a `16 KiB` body size limit.
- **Fail-Closed Remote Execution:** Remote start is disabled by default (`security.allow_remote_start: false`) and only executes strictly whitelisted `project_runners` argument arrays (`shell=False`) within project root boundaries. Force stop requires matching `confirm_slug` plus live PID and process start-time verification.
- **Zero Secrets in Logs & Local-Only Control Plane:** Auth tokens, API keys, and sensitive command parameters are never written to logs (`~/.vergil/server.log`) or exposed over HTTP. Configuration editing, token regeneration, QR generation, and Tailscale controls are local-only Tauri IPC commands. External browser launches are restricted to `https://tailscale.com/` and `https://login.tailscale.com/`.

## Reporting a Vulnerability

Please **do not** report security vulnerabilities through public GitHub issues, discussions, or pull requests.

Instead, report vulnerabilities privately through GitHub's Private Vulnerability Reporting workflow:

1. Navigate to the repository's **Security → Advisories** tab.
2. Click **Report a vulnerability** (or open directly at <https://github.com/OtostopcununGalaksiRehberi/Vergil/security/advisories/new>).
3. Include a clear description of the issue, affected version, reproduction steps or proof of concept, and potential impact.

Please remove any real Bearer tokens, secret path prefixes, API keys, or personal Tailscale hostnames before submitting reports or logs. We aim to acknowledge reports promptly and coordinate a fix and disclosure timeline with the reporter.
