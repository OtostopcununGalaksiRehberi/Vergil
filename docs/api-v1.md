# Vergil API v1 Contract

- Public docs disabled: FastAPI(docs_url=None, redoc_url=None, openapi_url=None)
- Auth: Every route (including /api/v1/health) requires Authorization: Bearer <token> verified via hmac.compare_digest.
- Errors: Unauthorized -> 401 {"error": "unauthorized"}, Rate-limited -> 429 {"error": "rate_limited", "retry_after_sec": 900}
- Enums:
  - tier: "git" | "bmad" | "ralph"
  - state: "RUNNING" | "STOPPING" | "QUOTA_WAIT" | "BLOCKED" | "IDLE"
  - severity: "ok" | "warn" | "danger"

## 1. GET /api/v1/health
~~~json
{
  "ok": true,
  "version": "1.0.0",
  "server_time": "2026-12-26T21:10:00+03:00",
  "allow_remote_stop": true
}
~~~

## 2. GET /api/v1/overview
~~~json
{
  "generated_at": "2026-12-26T21:10:00+03:00",
  "quotas": [
    {
      "id": "agy_gemini",
      "label": "Gemini",
      "kind": "dual_bar",
      "primary": { "tag": "5s", "percent": 78, "note": "14:20" },
      "secondary": { "tag": "Hf", "percent": 89, "note": "" },
      "value": null,
      "subtext": null,
      "severity": "ok",
      "stale": false,
      "widget_text": "Gem 5s: 78%  Hf: 89% | 14:20",
      "show_in_widget": true
    },
    {
      "id": "deepseek_api",
      "label": "DeepSeek",
      "kind": "metric",
      "primary": null,
      "secondary": null,
      "value": "$4.82 • Bugün -$0.14",
      "subtext": "Cache Hit %74 • 636K token",
      "severity": "ok",
      "stale": false,
      "widget_text": "DS: $4.82 • Hit %74",
      "show_in_widget": true
    }
  ],
  "projects": [
    {
      "slug": "UCB",
      "name": "UCB",
      "tier": "ralph",
      "state": "RUNNING",
      "branch": "feat/epic-2",
      "dirty_count": 4,
      "active_story": "2-2b",
      "bmad_done": 4,
      "bmad_total": 16,
      "last_activity_at": "2026-12-26T21:09:48+03:00"
    }
  ]
}
~~~

## 3. GET /api/v1/projects/{slug}
~~~json
{
  "slug": "UCB",
  "name": "UCB",
  "tier": "ralph",
  "state": "RUNNING",
  "allow_remote_stop": true,
  "can_start": false,
  "runner": {
    "pid": 14820,
    "pid_alive": true,
    "pid_started_at": "2026-12-26T18:02:11+03:00",
    "active_story": "2-2b",
    "quota_reset": null,
    "last_activity_at": "2026-12-26T21:09:48+03:00",
    "stop_md_exists": false,
    "stop_md_remote": false,
    "stop_md_preview": null
  },
  "bmad": {
    "done": 2,
    "review": 2,
    "in_progress": 1,
    "backlog": 11,
    "total": 16,
    "next_story": "2-3a"
  },
  "live_events": [
    { "time": "21:04", "kind": "tool", "text": "cargo test (ok)" }
  ],
  "git": {
    "branch": "feat/epic-2",
    "dirty_count": 4,
    "commits": [
      { "hash": "76773cc", "message": "feat(2-2a): manual subtitle delay", "at": "2026-12-26T11:30:00+03:00" }
    ]
  }
}
~~~

## 4. POST /api/v1/projects/{slug}/stop
- Request: {"mode": "graceful" | "cancel_graceful" | "force", "confirm_slug": "UCB"}
- graceful: writes # VERGIL_REMOTE_STOP header to <project>/.verify/ralph/STOP.md
- cancel_graceful: deletes STOP.md ONLY if line 1 is # VERGIL_REMOTE_STOP
- force: verifies confirm_slug == slug and live PID + pid_started_at match, then kills process tree (taskkill /PID <pid> /T /F on Windows)
- Response: {"ok": true, "mode": "graceful", "new_state": "STOPPING", "detail": "STOP.md created"}

## 5. POST /api/v1/projects/{slug}/start
- Fail-closed remote launch for strictly whitelisted `project_runners[slug]` entries when `security.allow_remote_start: true`.
- Request: accepts NO command, arguments, or paths from the HTTP body (empty body).
- Availability (`can_start` on `GET /api/v1/projects/{slug}`): `true` only when `security.allow_remote_start` is `true`, `slug` exists in `project_runners`, `pid_alive` is `false`, and there is no non-Vergil `STOP.md` blocker.
- Errors:
  - `403` if `security.allow_remote_start` is `false` or `slug` is not configured in `project_runners`.
  - `409` if `pid_alive` is `true`, if the same `slug` was started within the last 5 seconds (launch cooldown), or if `STOP.md` exists and its first non-empty line is NOT `# VERGIL_REMOTE_STOP`.
- Behavior: if `STOP.md` exists and its first non-empty line is `# VERGIL_REMOTE_STOP`, deletes it before launching; spawns the configured argv list detached (`shell=False`) with output appended to `<project>/.verify/ralph/vergil-runner.log`.
- Response:
~~~json
{
  "ok": true,
  "slug": "UCB",
  "pid": 15240,
  "log_path": ".verify/ralph/vergil-runner.log"
}
~~~

## 6. GET /api/v1/stats?range=7d|30d|all
~~~json
{
  "generated_at": "2026-12-26T21:10:00+03:00",
  "range": "all",
  "note": "Bu PC üzerindeki yerel kayıtlar",
  "cards": [
    {
      "id": "antigravity",
      "title": "ANTIGRAVITY",
      "badge": "48 oturum • Hit %78",
      "stale": false,
      "rows": [
        { "label": "Favori Model", "value": "gemini-4-neon-high", "emphasis": false },
        { "label": "Girdi (Uncached)", "value": "8.4M", "emphasis": false },
        { "label": "Cache Read", "value": "29.4M", "emphasis": false },
        { "label": "Çıktı (Output)", "value": "3.7M", "emphasis": false },
        { "label": "Read / Write", "value": "3.5x", "emphasis": false },
        { "label": "1M Çıktı / Okuma", "value": "10.2x", "emphasis": false },
        { "label": "Toplam", "value": "41.5M", "emphasis": true }
      ]
    },
    {
      "id": "deepseek_api",
      "title": "DEEPSEEK API",
      "badge": "$1.84 • Hit %74",
      "stale": false,
      "rows": [
        { "label": "Favori Model", "value": "deepseek-chat", "emphasis": false },
        { "label": "Girdi (Miss)", "value": "2.1M", "emphasis": false },
        { "label": "Cache Hit", "value": "11.3M", "emphasis": false },
        { "label": "Çıktı (Output)", "value": "1.4M", "emphasis": false },
        { "label": "Toplam", "value": "14.8M", "emphasis": true }
      ]
    }
  ]
}
~~~

## 7. QR Pairing Payload
~~~json
{"v":1,"app":"vergil","url":"https://your-pc.your-tailnet.ts.net","token":"<64-hex-chars>"}
~~~
