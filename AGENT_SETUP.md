# Vergil v3.0 — Agent-Native Setup Specification

Concise machine-readable guide for AI coding agents (**Claude Code**, **Antigravity**, **Codex**, **Cline**, **Roo Code**, and similar CLI/IDE agents) integrating with **Vergil v3.0**.

---

## 1. Zero-Config Passive Detection

Creating `.vergil.yaml` or `.vergil/state.json` is **optional**. Vergil automatically monitors every project under `watch_roots` using 6 built-in `AgentAdapter` modules in strict priority order:

| Priority | Adapter | Signal Sources |
| :--- | :--- | :--- |
| `100` | `VergilYamlAdapter` | `.vergil.yaml` or `.vergil/state.json` (read-only declarative metadata) |
| `85` | `ClaudeCodeAdapter` | Live `claude` CLI process + bounded 64 KiB tail of `~/.claude/projects/` JSONL |
| `80` | `AntigravityAdapter` | Live `agy` CLI process + Antigravity session metadata |
| `75` | `CodexCliAdapter` | Live `codex` CLI process + bounded head/tail of `~/.codex/sessions/` JSONL |
| `65` | `IdeExtensionAgentAdapter` | VS Code **Cline** and **Roo Code** task histories |
| `50` | `GenericCliAdapter` | Live CLI agents (`aider`, `opencode`, `goose`, `gemini`) + 300s file-activity fallback |

Only create `.vergil.yaml` if the user wants custom card metrics, explicit status/task metadata, or a desktop-approved remote `start_cmd`.

---

## 2. Optional Project Root `.vergil.yaml` Schema

Place `.vergil.yaml` at the project root. File size limit: **64 KiB** (UTF-8, symlinks escaping the project root are rejected).

```yaml
agent: "claude"
task: "Implement P2P sync tests"
status: "RUNNING"
model: "claude-sonnet-4"

metrics:
  - key: "tests"
    label: "Tests"
    value: "42/42"
    tone: "ok"
  - key: "phase"
    label: "Phase"
    value: "5B"
    tone: "accent"

start_cmd: ["cargo", "test", "--workspace"]
cwd: "."
```

### Field Reference

| Field | Type | Constraints |
| :--- | :--- | :--- |
| `agent` | `string` | Optional. Short agent name (e.g. `"claude"`, `"antigravity"`, `"codex"`, `"cline"`). |
| `task` | `string` | Optional. Concise active task or story label. |
| `status` | `string` | Optional. One of `RUNNING`, `STOPPING`, `QUOTA_WAIT`, `BLOCKED`, `ACTIVE`, `IDLE`. |
| `model` | `string` | Optional. Short model name (truncated to 32 chars). |
| `metrics` | `list` (max 4) | Optional. Up to **4** concise items (`key`, `label`, `value`, optional `tone`). Items beyond 4 are truncated. `key`/`label` max 32 chars, `value` max 48 chars. |
| `metrics[].tone` | `string` | Optional. Strictly one of: `ok`, `warn`, `danger`, `accent`, `muted`. Unknown tones are ignored. |
| `start_cmd` | `list[string]` | Optional. Direct `argv` array (also accepted under `runner.start_cmd`). See Section 3. |
| `cwd` | `string` \| `null` | Optional. Project-relative working directory (also accepted under `runner.cwd`). Omit or `"."` for project root. |

---

## 3. Safe `start_cmd` Rules & Fail-Closed Execution

Vergil enforces strict fail-closed execution boundaries on `.vergil.yaml`:

1. **`argv` Array Only:** `start_cmd` MUST be a non-empty YAML list of strings (`["program", "arg1", "arg2"]`). Plain command strings are rejected.
2. **No Shell Wrappers:** Invocations using shell command flags are strictly rejected:
   - POSIX shells: `sh -c`, `bash -c`, `zsh -c`, `dash -c`, `fish -c`, `--command`
   - Windows shells: `cmd /C`, `cmd /K`, `powershell -Command`, `pwsh -Command`, `-EncodedCommand`, `-ec`
3. **Project-Scoped `cwd`:** `cwd` MUST stay strictly inside the project root. Parent traversal (`..`), home expansion (`~`), external absolute paths, and escaping symlinks are rejected.
4. **No `stop_cmd`:** Any `stop_cmd` or `runner.stop_cmd` field is **unsupported and silently ignored**. Stopping an active process is performed strictly via OS PID verification (live PID + process start-time match).
5. **SHA-256 Desktop Approval Required:** Adding `start_cmd` to `.vergil.yaml` never allows remote execution by itself. The user must:
   - Enable **Başlatma İzni** (`security.allow_remote_start: true`), and
   - Explicitly review and approve the command's canonical **SHA-256 fingerprint** (`project_dir + start_cmd + cwd`) inside Vergil Desktop (**Settings -> Proje Komut Onayları (.vergil.yaml)**).
   - Approvals are stored locally in the user's Vergil config directory (`approved_commands.json`), never inside the project repo.
   - Any single-character modification to `start_cmd` or `cwd` changes the SHA-256 hash and immediately invalidates approval until re-approved on desktop.

---

## 4. Optional Runtime `.vergil/state.json`

For live scripts or autonomous loops that want to report real-time progress without modifying `.vergil.yaml`, write atomic JSON updates to `<project-root>/.vergil/state.json` (max 64 KiB, typically gitignored):

```json
{
  "state": "RUNNING",
  "agent": "codex",
  "active_task": "Refactor protocol framing",
  "progress": {
    "done": 3,
    "total": 5
  },
  "updated_at": "2026-12-28T20:15:00Z"
}
```

### Supported Fields

| Field | Type | Notes |
| :--- | :--- | :--- |
| `state` | `string` | `RUNNING`, `STOPPING`, `QUOTA_WAIT`, `BLOCKED`, `ACTIVE`, or `IDLE`. |
| `agent` | `string` | Agent identifier displayed on project cards. |
| `active_task` | `string` | Concise current task label (max 120 chars). |
| `progress` | `object` | `{ "done": <uint>, "total": <uint> }`. Displayed when `total > 0`. |
| `pid` | `uint32` | Optional live OS PID for status & verified OS stop. |
| `updated_at` | `string` | Optional RFC 3339 timestamp. |

---

## 5. Agent Integration Checklist

When asked to configure Vergil for a project:
- [ ] Keep `.vergil.yaml` minimal, valid YAML, and under 64 KiB.
- [ ] Emit at most 4 short `metrics` items using only `ok | warn | danger | accent | muted` tones.
- [ ] If adding `start_cmd`, use a direct `argv` array without any shell wrapper (`sh -c`, `cmd /C`, `powershell -Command`) and keep `cwd` inside the project root.
- [ ] Never include `stop_cmd`, secrets, API keys, tokens, or personal absolute paths.
- [ ] Remind the user to approve the `start_cmd` SHA-256 fingerprint in Vergil Desktop before using remote Start.
