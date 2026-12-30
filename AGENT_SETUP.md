# Vergil v3.1 — Agent-Native Setup Specification

Concise machine-readable setup specification for AI coding agents (**Antigravity**, **Claude Code**, **Codex CLI**, **Cline**, **OpenCode**, and similar CLI/IDE agents) integrating with **Vergil v3.1**.

---

## 1. State-Aware, Idempotent Setup Flow

When a user asks you to **"setup Vergil"** / **"Vergil'i kur"**, follow this exact two-branch flow so existing installations are never disrupted.

### Step 0 — Detect Existing Installation

Check whether Vergil is already installed on the machine:
- Does `vergil.exe` exist (on `PATH` or in an existing install folder), **OR**
- Does `~/.vergil/config.yaml` exist?

- If **NEITHER** exists -> follow **Branch A**, then proceed to **Branch B**.
- If **EITHER** exists -> **skip fresh installation completely** and go straight to **Branch B**.

### Branch A — First-Time Install (Vergil NOT Installed)

1. Download the latest `vergil.exe` (and `vergil.apk` if the user also wants Android) from [**GitHub Releases**](https://github.com/OtostopcununGalaksiRehberi/Vergil/releases/latest) and place `vergil.exe` in a permanent folder (e.g. `C:\Tools\Vergil\`).
2. Create an initial `~/.vergil/config.yaml` (use [`config.example.yaml`](config.example.yaml) as the baseline).
3. Proceed immediately to **Branch B** to register the current project.

### Branch B — Register Current Project (Vergil Already Installed)

> **PRESERVATION RULE:** NEVER overwrite, clear, or modify existing `~/.vergil/p2p_state.json`, `~/.vergil/approved_commands.json`, or existing entries in `watch_roots`.

1. **Add project path to `watch_roots` (idempotent):**
   - Add the current project directory (or its parent workspace directory — **v3.1 natively supports adding a single project directory directly**) to `watch_roots` in `~/.vergil/config.yaml`.
   - If the path (or an already-registered parent folder) is already in `watch_roots`, do **not** duplicate it.
2. **Create or update `<project-root>/.vergil.yaml`:**
   - Write concise declarative metadata (`agent`, `task`, `status`, and optionally up to 4 `metrics`).
3. **`start_cmd` rule (no fabricated commands):**
   - Add `start_cmd` (as a YAML `argv` array) and project-relative `cwd` **ONLY** if the project has a genuine autonomous runner or long-running task.
   - **NEVER** invent a one-shot test or build command (`cargo test`, `npm test`, `pytest`, etc.) just to populate `start_cmd`. If unsure whether a real runner exists, leave `start_cmd` omitted and ask the user.
4. **`stop` & security boundaries:**
   - **NEVER** write `stop_cmd` (or `runner.stop_cmd`) into `.vergil.yaml` — Vergil ignores it for security.
   - **NEVER** install external stop scripts or wrappers into the project — Vergil stops managed processes via `.vergil/managed-runner.json` using OS PID + process start-time verification. *(Only if the user already maintains a custom loop script may you suggest an optional `STOP.md` check inside their own loop.)*
   - **NEVER** edit `~/.vergil/approved_commands.json`. Tell the user to review and approve the `start_cmd` SHA-256 fingerprint in **Vergil Desktop -> Ayarlar (Settings) -> Proje Komut Onayları (.vergil.yaml)**.
5. **Token & stats tracking rule (zero per-project scripts):**
   - Token statistics for all 5 supported agents (**Antigravity**, **Claude Code**, **Codex CLI**, **Cline Desktop/VS Code**, and **OpenCode**) are collected automatically and machine-wide by Vergil from their global local data directories.
   - **NEVER** create per-project stats scripts, hooks, or CLI wrappers.
   - *(Exception)* Only if the user runs a custom DeepSeek API script with a JSONL usage ledger, you may add its path to `deepseek.usage_ledger_paths` in `~/.vergil/config.yaml`.

---

## 2. Zero-Config Passive Detection

Creating `.vergil.yaml` or `.vergil/state.json` is **optional**. Vergil automatically discovers projects under `watch_roots` (supporting both workspace folders and direct single-project folders, checking project manifests like `.vergil.yaml`, `Cargo.toml`, and `package.json` before `.git`) and monitors them using 6 built-in `AgentAdapter` modules in strict priority order:

| Priority | Adapter | Signal Sources |
| :--- | :--- | :--- |
| `100` | `VergilYamlAdapter` | `.vergil.yaml` or `.vergil/state.json` (read-only declarative metadata) |
| `85` | `ClaudeCodeAdapter` | Live `claude` CLI process + bounded 64 KiB tail of `~/.claude/projects/` JSONL |
| `80` | `AntigravityAdapter` | Live `agy` CLI process + Antigravity session metadata |
| `75` | `CodexCliAdapter` | Live `codex` CLI process + bounded head/tail of `~/.codex/sessions/` JSONL |
| `65` | `IdeExtensionAgentAdapter` | **Cline** (Desktop + VS Code) and **Roo Code** task histories |
| `50` | `GenericCliAdapter` | Live CLI agents (`opencode`, `aider`, `goose`, `gemini`) + 300s file-activity fallback |

---

## 3. Project Root `.vergil.yaml` Schema

Place `.vergil.yaml` at the project root. File size limit: **64 KiB** (UTF-8; symlinks escaping the project root are rejected).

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
    value: "6D"
    tone: "accent"

# Optional: include ONLY if this project has a real autonomous runner or long-running task.
# Never put one-shot test/build commands (e.g. cargo test, npm test) here.
# start_cmd: ["python", "scripts/autonomous_runner.py"]
# cwd: "."
```

### Field Reference

| Field | Type | Constraints |
| :--- | :--- | :--- |
| `agent` | `string` | Optional. Short agent name (e.g. `"antigravity"`, `"claude"`, `"codex"`, `"cline"`, `"opencode"`). |
| `task` | `string` | Optional. Concise active task or story label. |
| `status` | `string` | Optional. One of `RUNNING`, `STOPPING`, `QUOTA_WAIT`, `BLOCKED`, `ACTIVE`, `IDLE`. |
| `model` | `string` | Optional. Short model name (truncated to 32 chars). |
| `metrics` | `list` (max 4) | Optional. Up to **4** concise items (`key`, `label`, `value`, optional `tone`). Items beyond 4 are truncated. `key`/`label` max 32 chars, `value` max 48 chars. |
| `metrics[].tone` | `string` | Optional. Strictly one of: `ok`, `warn`, `danger`, `accent`, `muted`. Unknown tones are ignored. |
| `start_cmd` | `list[string]` | Optional. Direct `argv` array for a real runner/long-running task only (also accepted under `runner.start_cmd`). See Section 4. |
| `cwd` | `string` \| `null` | Optional. Project-relative working directory (also accepted under `runner.cwd`). Omit or `"."` for project root. |

---

## 4. Safe `start_cmd` Rules & Fail-Closed Execution

Vergil enforces strict fail-closed execution boundaries on `.vergil.yaml`:

1. **`argv` Array Only:** `start_cmd` MUST be a non-empty YAML list of strings (`["program", "arg1", "arg2"]`). Plain command strings are rejected.
2. **No Shell Wrappers:** Invocations using shell command flags are strictly rejected:
   - POSIX shells: `sh -c`, `bash -c`, `zsh -c`, `dash -c`, `fish -c`, `--command`
   - Windows shells: `cmd /C`, `cmd /K`, `powershell -Command`, `pwsh -Command`, `-EncodedCommand`, `-ec`
3. **Project-Scoped `cwd`:** `cwd` MUST stay strictly inside the project root. Parent traversal (`..`), home expansion (`~`), external absolute paths, and escaping symlinks are rejected.
4. **No `stop_cmd`:** Any `stop_cmd` or `runner.stop_cmd` field is **unsupported and silently ignored**. Stopping an active runner is performed strictly via `.vergil/managed-runner.json` OS PID + process start-time verification.
5. **SHA-256 Desktop Approval Required:** Adding `start_cmd` to `.vergil.yaml` never permits execution by itself. The user must:
   - Enable **Başlatma İzni** (`security.allow_remote_start: true`) for remote triggers, and
   - Explicitly review and approve the command's canonical **SHA-256 fingerprint** (`project_dir + start_cmd + cwd`) inside Vergil Desktop (**Ayarlar -> Proje Komut Onayları (.vergil.yaml)**).
   - Approvals live exclusively in `~/.vergil/approved_commands.json` (never edited by agents, never stored inside the repo).
   - Any single-character change to `start_cmd` or `cwd` changes the SHA-256 hash and invalidates approval until re-approved on desktop.

---

## 5. Optional Runtime `.vergil/state.json`

For live scripts or autonomous loops that report real-time progress without modifying `.vergil.yaml`, write atomic JSON updates to `<project-root>/.vergil/state.json` (max 64 KiB, typically gitignored). Do not manually edit `<project-root>/.vergil/managed-runner.json` — it is owned by Vergil Desktop.

```json
{
  "state": "RUNNING",
  "agent": "codex",
  "active_task": "Refactor protocol framing",
  "progress": {
    "done": 3,
    "total": 5
  },
  "updated_at": "2026-12-30T12:00:00Z"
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

## 6. Agent Integration Checklist

When asked to set up Vergil for a project:
- [ ] Run **Step 0** first: if `vergil.exe` or `~/.vergil/config.yaml` already exists, skip Branch A and run only **Branch B**.
- [ ] Preserve existing `~/.vergil/p2p_state.json`, `~/.vergil/approved_commands.json`, and existing `watch_roots` entries untouched.
- [ ] Add the current project (or parent workspace) path to `watch_roots` only if not already covered.
- [ ] Keep `.vergil.yaml` minimal, valid YAML, under 64 KiB, with at most 4 short `metrics` items (`ok | warn | danger | accent | muted`).
- [ ] Add `start_cmd` (direct `argv` array, no shell wrappers, project-relative `cwd`) **only** for a real autonomous runner or long-running task; never invent one-shot test/build commands.
- [ ] Never write `stop_cmd`, never install external stop scripts or per-project stats wrappers, and never commit secrets, API keys, or personal paths.
- [ ] If `start_cmd` was added, remind the user to approve its SHA-256 fingerprint in **Vergil Desktop -> Ayarlar**.
