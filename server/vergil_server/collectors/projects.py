"""3-tier project collector (git / bmad / ralph), deterministic 5-state machine, and safe stop actions."""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import psutil
import yaml

from vergil_server.config import VergilConfig

REMOTE_STOP_HEADER = "# VERGIL_REMOTE_STOP"
PID_TIME_TOLERANCE_SECONDS = 2.0
START_COOLDOWN_SECONDS = 5.0
LIVE_EVENT_LIMIT = 15
STOP_MD_PREVIEW_CHARS = 300
RUNNER_LOG_REL_PATH = ".verify/ralph/vergil-runner.log"

_BMAD_COMMON_PATHS = (
    Path("sprint-status.yaml"),
    Path("_bmad-output/implementation-artifacts/sprint-status.yaml"),
    Path("docs/sprint-status.yaml"),
    Path(".bmad/sprint-status.yaml"),
)

_STORY_ID_RE = re.compile(r"^(\d+-\d+[a-z]?)(?:[-_].*)?$", re.IGNORECASE)
_ISO_FRAC_RE = re.compile(r"(\d{2}:\d{2}:\d{2})\.(\d+)")


class InvalidSlugError(ValueError):
    """Raised when a project slug contains invalid or traversal characters."""


class ProjectNotFoundError(LookupError):
    """Raised when a project slug does not exist in the scanned watch_roots whitelist."""


class StopActionError(Exception):
    """Raised when a remote stop action cannot be performed."""

    def __init__(self, status_code: int, error: str, detail: str) -> None:
        super().__init__(detail)
        self.status_code = status_code
        self.error = error
        self.detail = detail


class StartActionError(Exception):
    """Raised when a remote start action cannot be performed."""

    def __init__(self, status_code: int, error: str, detail: str) -> None:
        super().__init__(detail)
        self.status_code = status_code
        self.error = error
        self.detail = detail


@dataclass(frozen=True)
class DiscoveredProject:
    slug: str
    name: str
    path: Path
    root: Path
    has_git: bool
    bmad_file: Path | None
    ralph_dir: Path | None

    @property
    def tier(self) -> str:
        if self.ralph_dir is not None:
            return "ralph"
        if self.bmad_file is not None:
            return "bmad"
        return "git"


@dataclass
class _GitCacheEntry:
    meta_sig: tuple[tuple[str, int, int], ...]
    scanned_at: float
    data: dict[str, Any]


@dataclass
class _BmadCacheEntry:
    mtime_ns: int
    size: int
    data: dict[str, Any]


def local_now() -> datetime:
    return datetime.now().astimezone()


def iso_now() -> str:
    return local_now().isoformat(timespec="seconds")


def parse_timestamp(value: Any) -> datetime | None:
    """Parse ISO-8601 string or epoch float/int into a timezone-aware datetime."""
    if value is None or isinstance(value, bool):
        return None
    if isinstance(value, (int, float)):
        try:
            return datetime.fromtimestamp(float(value), tz=timezone.utc).astimezone()
        except (OSError, OverflowError, ValueError):
            return None
    if isinstance(value, str):
        text = value.strip()
        if not text:
            return None
        if text.endswith(("Z", "z")):
            text = text[:-1] + "+00:00"
        text = _ISO_FRAC_RE.sub(
            lambda m: f"{m.group(1)}.{m.group(2)[:6].ljust(6, '0')}",
            text,
            count=1,
        )
        try:
            dt = datetime.fromisoformat(text)
            if dt.tzinfo is None:
                dt = dt.replace(tzinfo=local_now().tzinfo)
            return dt.astimezone()
        except ValueError:
            return None
    return None


def _is_within_root(candidate: Path, root: Path) -> bool:
    try:
        resolved_candidate = candidate.resolve(strict=False)
        resolved_root = root.resolve(strict=False)
        return resolved_candidate.is_relative_to(resolved_root)
    except (OSError, ValueError):
        return False


def _validate_slug_syntax(slug: str) -> None:
    if (
        not slug
        or slug in (".", "..")
        or "/" in slug
        or "\\" in slug
        or ".." in slug
        or "\x00" in slug
    ):
        raise InvalidSlugError(f"Invalid project slug: {slug!r}")


def _find_sprint_status(project_dir: Path, ignore_dirs: set[str]) -> Path | None:
    for rel in _BMAD_COMMON_PATHS:
        candidate = project_dir / rel
        if candidate.is_file() and _is_within_root(candidate, project_dir):
            return candidate

    # Shallow bounded walk (max depth 3) skipping ignored directories
    root_depth = len(project_dir.parts)
    for current_root, dirs, files in os.walk(project_dir):
        current_path = Path(current_root)
        depth = len(current_path.parts) - root_depth
        if "sprint-status.yaml" in files:
            candidate = current_path / "sprint-status.yaml"
            if _is_within_root(candidate, project_dir):
                return candidate
        if depth >= 3:
            dirs[:] = []
            continue
        dirs[:] = [
            d for d in dirs if d not in ignore_dirs and not d.startswith(".")
        ]
    return None


def _read_json_safe(path: Path) -> dict[str, Any]:
    if not path.is_file():
        return {}
    try:
        raw = json.loads(path.read_text(encoding="utf-8-sig"))
        return raw if isinstance(raw, dict) else {}
    except Exception:
        return {}


def _check_pid_alive(
    pid: Any,
    recorded_start: Any,
    process_factory: Callable[[int], Any] = psutil.Process,
) -> tuple[int | None, bool, str | None]:
    """Verify PID is live and matches recorded start time to guard against PID reuse."""
    if isinstance(pid, bool) or not isinstance(pid, int) or pid <= 0:
        return None, False, None

    expected_dt = parse_timestamp(recorded_start)
    expected_iso = expected_dt.isoformat(timespec="seconds") if expected_dt else None

    try:
        proc = process_factory(pid)
        if not proc.is_running():
            return pid, False, expected_iso
        try:
            if proc.status() == psutil.STATUS_ZOMBIE:
                return pid, False, expected_iso
        except Exception:
            pass
        actual_create_time = float(proc.create_time())
    except (psutil.NoSuchProcess, psutil.AccessDenied, psutil.ZombieProcess, OSError):
        return pid, False, expected_iso

    actual_dt = datetime.fromtimestamp(actual_create_time, tz=timezone.utc).astimezone()
    actual_iso = actual_dt.isoformat(timespec="seconds")

    if expected_dt is not None:
        expected_ts = expected_dt.timestamp()
        if abs(actual_create_time - expected_ts) > PID_TIME_TOLERANCE_SECONDS:
            # PID has been reused by a different process
            return pid, False, expected_iso
        return pid, True, expected_iso

    # No recorded start timestamp -> cannot guarantee identity; report actual start time
    return pid, True, actual_iso


def _extract_short_story_id(raw_key: str) -> str:
    match = _STORY_ID_RE.match(raw_key.strip())
    if match:
        return match.group(1)
    return raw_key.strip()


def _parse_bmad_yaml(path: Path) -> dict[str, Any]:
    raw_data = yaml.safe_load(path.read_text(encoding="utf-8-sig"))
    if not isinstance(raw_data, dict):
        return {
            "done": 0,
            "review": 0,
            "in_progress": 0,
            "backlog": 0,
            "total": 0,
            "next_story": None,
        }

    done = 0
    review = 0
    in_progress = 0
    backlog = 0
    explicit_next = raw_data.get("next_story")
    inferred_next: str | None = None

    items: list[tuple[str, str]] = []
    dev_status = raw_data.get("development_status")
    if isinstance(dev_status, dict):
        for key, val in dev_status.items():
            key_str = str(key).strip()
            low = key_str.lower()
            if low.startswith("epic-") or low.endswith("-retrospective"):
                continue
            status_str = val.get("status", "") if isinstance(val, dict) else str(val or "")
            items.append((key_str, status_str.strip().lower()))
    elif isinstance(raw_data.get("stories"), list):
        for entry in raw_data["stories"]:
            if not isinstance(entry, dict):
                continue
            key_str = str(entry.get("id") or entry.get("key") or entry.get("story") or "").strip()
            status_str = str(entry.get("status") or "").strip().lower()
            if key_str:
                items.append((key_str, status_str))

    for key_str, status in items:
        if status in {"done", "completed", "complete"}:
            done += 1
        elif status in {"review", "in-review", "in_review"}:
            review += 1
        elif status in {"in-progress", "in_progress", "active", "wip", "running"}:
            in_progress += 1
        else:
            backlog += 1
            if inferred_next is None:
                inferred_next = _extract_short_story_id(key_str)

    total = done + review + in_progress + backlog
    next_story = str(explicit_next).strip() if explicit_next else inferred_next
    return {
        "done": done,
        "review": review,
        "in_progress": in_progress,
        "backlog": backlog,
        "total": total,
        "next_story": next_story,
    }


def _distill_run_event(obj: dict[str, Any]) -> dict[str, str] | None:
    ts = parse_timestamp(
        obj.get("time") or obj.get("timestamp") or obj.get("created_at") or obj.get("at")
    )
    time_str = ts.strftime("%H:%M") if ts else "--:--"

    kind_raw = str(obj.get("kind") or obj.get("type") or "event").strip().lower()
    if "tool" in kind_raw:
        kind = "tool"
    elif "err" in kind_raw or "fail" in kind_raw:
        kind = "error"
    elif "story" in kind_raw or "step" in kind_raw or "phase" in kind_raw:
        kind = "step"
    elif "quota" in kind_raw:
        kind = "quota"
    else:
        kind = kind_raw[:20] or "event"

    text = obj.get("text") or obj.get("message") or obj.get("summary")
    if not text:
        tool_name = obj.get("tool") or obj.get("name") or obj.get("command")
        status = obj.get("status") or obj.get("result")
        if tool_name and status:
            text = f"{tool_name} ({status})"
        elif tool_name:
            text = str(tool_name)
        elif obj.get("content"):
            text = str(obj["content"])
        else:
            return None

    clean_text = " ".join(str(text).split())
    if len(clean_text) > 140:
        clean_text = clean_text[:137] + "..."
    return {"time": time_str, "kind": kind, "text": clean_text}


def _read_tail_events(ralph_dir: Path, limit: int = LIVE_EVENT_LIMIT) -> tuple[list[dict[str, str]], datetime | None]:
    runs_dir = ralph_dir / "runs"
    if not runs_dir.is_dir():
        return [], None

    jsonl_files: list[tuple[int, Path]] = []
    try:
        for entry in runs_dir.iterdir():
            if entry.is_file() and entry.suffix == ".jsonl":
                try:
                    jsonl_files.append((entry.stat().st_mtime_ns, entry))
                except OSError:
                    continue
    except OSError:
        return [], None

    if not jsonl_files:
        return [], None

    jsonl_files.sort(key=lambda pair: pair[0], reverse=True)
    newest_mtime_ns, newest_file = jsonl_files[0]
    newest_dt = datetime.fromtimestamp(newest_mtime_ns / 1_000_000_000, tz=timezone.utc).astimezone()

    events: list[dict[str, str]] = []
    try:
        with newest_file.open("r", encoding="utf-8-sig", errors="replace") as fh:
            lines = fh.readlines()
    except OSError:
        return [], newest_dt

    for line in lines:
        stripped = line.strip()
        if not stripped:
            continue
        try:
            obj = json.loads(stripped)
        except Exception:
            continue
        if not isinstance(obj, dict):
            continue
        distilled = _distill_run_event(obj)
        if distilled is not None:
            events.append(distilled)

    return events[-limit:], newest_dt


def _first_non_empty_line(content: str) -> str:
    for line in content.splitlines():
        stripped = line.strip()
        if stripped:
            return stripped
    return ""


def _inspect_stop_md(ralph_dir: Path) -> tuple[bool, bool, str | None]:
    stop_md = ralph_dir / "STOP.md"
    if not stop_md.is_file():
        return False, False, None
    try:
        content = stop_md.read_text(encoding="utf-8-sig", errors="replace")
    except OSError:
        return True, False, None

    first_line = _first_non_empty_line(content)
    is_remote = first_line == REMOTE_STOP_HEADER
    preview = content.strip()[:STOP_MD_PREVIEW_CHARS]
    return True, is_remote, preview or ""


def _resolve_git_meta_signature(project_dir: Path) -> tuple[tuple[str, int, int], ...]:
    git_entry = project_dir / ".git"
    git_dir = git_entry
    if git_entry.is_file():
        try:
            line = git_entry.read_text(encoding="utf-8", errors="replace").strip()
            if line.lower().startswith("gitdir:"):
                rel_dir = line.split(":", 1)[1].strip()
                git_dir = (project_dir / rel_dir).resolve(strict=False)
        except OSError:
            pass

    watched = [git_dir / "HEAD", git_dir / "index", git_dir / "packed-refs"]
    head_file = git_dir / "HEAD"
    if head_file.is_file():
        try:
            head_text = head_file.read_text(encoding="utf-8", errors="replace").strip()
            if head_text.startswith("ref:"):
                ref_rel = head_text.split(":", 1)[1].strip()
                watched.append(git_dir / ref_rel)
        except OSError:
            pass

    sig: list[tuple[str, int, int]] = []
    for p in watched:
        try:
            st = p.stat()
            sig.append((p.name, st.st_mtime_ns, st.st_size))
        except OSError:
            sig.append((p.name, 0, 0))
    return tuple(sig)


def _run_git(project_dir: Path, args: list[str]) -> str | None:
    try:
        proc = subprocess.run(
            ["git", "-C", str(project_dir), *args],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=5,
            check=False,
        )
        if proc.returncode != 0:
            return None
        return proc.stdout
    except (OSError, subprocess.SubprocessError):
        return None


def _kill_process_tree(
    pid: int,
    platform: str | None = None,
    runner: Callable[..., Any] = subprocess.run,
    process_factory: Callable[[int], Any] = psutil.Process,
) -> None:
    plat = platform or sys.platform
    if plat == "win32":
        result = runner(
            ["taskkill", "/PID", str(pid), "/T", "/F"],
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )
        if result.returncode != 0:
            stderr = (result.stderr or result.stdout or "").strip()
            raise StopActionError(
                500,
                "force_kill_failed",
                f"taskkill failed for PID {pid}: {stderr}",
            )
        return

    try:
        parent = process_factory(pid)
        children = parent.children(recursive=True)
        for child in children:
            try:
                child.terminate()
            except psutil.Error:
                pass
        parent.terminate()
        _, alive = psutil.wait_procs([*children, parent], timeout=3)
        for proc in alive:
            try:
                proc.kill()
            except psutil.Error:
                pass
    except psutil.NoSuchProcess:
        return
    except Exception as exc:
        raise StopActionError(
            500,
            "force_kill_failed",
            f"Failed to terminate process tree {pid}: {exc}",
        ) from exc


class ProjectCollector:
    """Discovers projects under watch_roots and collects tier-specific telemetry."""

    def __init__(
        self,
        config: VergilConfig,
        clock: Callable[[], float] = time.monotonic,
        now_fn: Callable[[], datetime] = local_now,
        process_factory: Callable[[int], Any] = psutil.Process,
        git_runner: Callable[[Path, list[str]], str | None] = _run_git,
        kill_fn: Callable[[int], None] | None = None,
        popen_fn: Callable[..., Any] = subprocess.Popen,
        platform: str | None = None,
    ) -> None:
        self._config = config
        self._clock = clock
        self._now_fn = now_fn
        self._process_factory = process_factory
        self._git_runner = git_runner
        self._kill_fn = kill_fn or (
            lambda pid: _kill_process_tree(pid, process_factory=process_factory)
        )
        self._popen_fn = popen_fn
        self._platform = platform or sys.platform

        self._discovered: dict[str, DiscoveredProject] = {}
        self._last_scan_at: float = -1.0
        self._git_cache: dict[Path, _GitCacheEntry] = {}
        self._bmad_cache: dict[Path, _BmadCacheEntry] = {}
        self._start_lock = threading.Lock()
        self._last_start_times: dict[str, float] = {}

    def scan(self, force: bool = False) -> dict[str, DiscoveredProject]:
        """Scan watch_roots and build the strict {slug: DiscoveredProject} whitelist."""
        now = self._clock()
        ttl = self._config.cache_ttl_seconds.project_scan
        if not force and self._last_scan_at >= 0 and (now - self._last_scan_at) < ttl:
            return dict(self._discovered)

        ignore = set(self._config.ignore_dirs)
        modules = self._config.modules
        discovered: dict[str, DiscoveredProject] = {}

        for root in self._config.watch_roots:
            resolved_root = root.resolve(strict=False)
            if not resolved_root.is_dir():
                continue
            try:
                entries = sorted(resolved_root.iterdir(), key=lambda p: p.name.lower())
            except OSError:
                continue

            for entry in entries:
                if entry.name in ignore or entry.name.startswith("."):
                    continue
                if not entry.is_dir():
                    continue
                resolved_entry = entry.resolve(strict=False)
                if not _is_within_root(resolved_entry, resolved_root):
                    continue

                has_git = modules.git and (resolved_entry / ".git").exists()
                bmad_file = (
                    _find_sprint_status(resolved_entry, ignore)
                    if modules.bmad
                    else None
                )
                ralph_candidate = resolved_entry / ".verify" / "ralph"
                ralph_dir = (
                    ralph_candidate
                    if (
                        modules.ralph
                        and ralph_candidate.is_dir()
                        and _is_within_root(ralph_candidate, resolved_entry)
                    )
                    else None
                )

                if not (has_git or bmad_file or ralph_dir):
                    continue

                base_slug = entry.name
                slug = base_slug
                suffix = 2
                while slug in discovered:
                    slug = f"{base_slug}-{suffix}"
                    suffix += 1

                discovered[slug] = DiscoveredProject(
                    slug=slug,
                    name=entry.name,
                    path=resolved_entry,
                    root=resolved_root,
                    has_git=has_git,
                    bmad_file=bmad_file,
                    ralph_dir=ralph_dir,
                )

        self._discovered = discovered
        self._last_scan_at = now
        return dict(discovered)

    def resolve_project(self, slug: str) -> DiscoveredProject:
        """Resolve {slug} strictly against scanned watch_roots whitelist."""
        _validate_slug_syntax(slug)
        projects = self.scan()
        proj = projects.get(slug)
        if proj is None:
            # Refresh once in case a project was recently added
            projects = self.scan(force=True)
            proj = projects.get(slug)
        if proj is None:
            raise ProjectNotFoundError(f"Project not found: {slug}")
        if not _is_within_root(proj.path, proj.root):
            raise InvalidSlugError(f"Resolved path escapes watch_root for slug: {slug}")
        return proj

    def _collect_git(self, proj: DiscoveredProject) -> dict[str, Any] | None:
        if not proj.has_git:
            return None

        now = self._clock()
        ttl = self._config.cache_ttl_seconds.project_scan
        sig = _resolve_git_meta_signature(proj.path)
        cached = self._git_cache.get(proj.path)
        if cached is not None and cached.meta_sig == sig and (now - cached.scanned_at) < ttl:
            return cached.data

        branch_out = self._git_runner(proj.path, ["rev-parse", "--abbrev-ref", "HEAD"])
        branch = branch_out.strip() if branch_out else None
        if branch == "HEAD":
            short_out = self._git_runner(proj.path, ["rev-parse", "--short", "HEAD"])
            branch = short_out.strip() if short_out else "HEAD"

        status_out = self._git_runner(proj.path, ["status", "--porcelain"])
        dirty_count = (
            sum(1 for line in status_out.splitlines() if line.strip())
            if status_out is not None
            else 0
        )

        log_out = self._git_runner(
            proj.path, ["log", "-n", "5", "--format=%h%x1f%s%x1f%aI"]
        )
        commits: list[dict[str, str]] = []
        if log_out:
            for line in log_out.splitlines():
                parts = line.split("\x1f")
                if len(parts) == 3:
                    commits.append(
                        {
                            "hash": parts[0].strip(),
                            "message": parts[1].strip(),
                            "at": parts[2].strip(),
                        }
                    )

        data = {
            "branch": branch,
            "dirty_count": dirty_count,
            "commits": commits,
        }
        self._git_cache[proj.path] = _GitCacheEntry(
            meta_sig=sig, scanned_at=now, data=data
        )
        return data

    def _collect_bmad(self, proj: DiscoveredProject) -> dict[str, Any] | None:
        if proj.bmad_file is None or not proj.bmad_file.is_file():
            return None
        try:
            st = proj.bmad_file.stat()
        except OSError:
            return None

        cached = self._bmad_cache.get(proj.bmad_file)
        if cached is not None and cached.mtime_ns == st.st_mtime_ns and cached.size == st.st_size:
            return cached.data

        try:
            data = _parse_bmad_yaml(proj.bmad_file)
        except Exception:
            return None

        self._bmad_cache[proj.bmad_file] = _BmadCacheEntry(
            mtime_ns=st.st_mtime_ns, size=st.st_size, data=data
        )
        return data

    def _collect_ralph(
        self, proj: DiscoveredProject
    ) -> tuple[str, dict[str, Any] | None, list[dict[str, str]], datetime | None]:
        if proj.ralph_dir is None or not proj.ralph_dir.is_dir():
            return "IDLE", None, [], None

        watch_state = _read_json_safe(proj.ralph_dir / "watch-state.json")
        latest = _read_json_safe(proj.ralph_dir / "latest.json")
        stop_exists, stop_remote, stop_preview = _inspect_stop_md(proj.ralph_dir)
        live_events, run_mtime_dt = _read_tail_events(proj.ralph_dir)

        recorded_pid = watch_state.get("pid")
        recorded_start = (
            watch_state.get("pid_started_at")
            or watch_state.get("pid_create_time")
            or watch_state.get("started_at")
            or watch_state.get("create_time")
        )
        pid, pid_alive, pid_started_iso = _check_pid_alive(
            recorded_pid, recorded_start, process_factory=self._process_factory
        )

        active_story = (
            watch_state.get("active_story")
            or watch_state.get("story")
            or latest.get("active_story")
            or latest.get("story")
        )
        if active_story is not None:
            active_story = str(active_story)

        quota_reset_raw = watch_state.get("quota_reset") or latest.get("quota_reset")
        quota_reset_dt = parse_timestamp(quota_reset_raw)
        now_dt = self._now_fn()
        quota_reset_future = quota_reset_dt is not None and quota_reset_dt > now_dt
        quota_reset_iso = (
            quota_reset_dt.isoformat(timespec="seconds")
            if quota_reset_dt is not None
            else (str(quota_reset_raw) if quota_reset_raw else None)
        )

        raw_ws_state = str(
            watch_state.get("state") or watch_state.get("status") or ""
        ).strip().upper()
        raw_latest_state = str(
            latest.get("state") or latest.get("status") or latest.get("outcome") or ""
        ).strip().upper()

        is_quota_wait = quota_reset_future or (
            raw_ws_state == "QUOTA_WAIT" and (quota_reset_dt is None or quota_reset_future)
        ) or (
            raw_latest_state == "QUOTA_WAIT" and (quota_reset_dt is None or quota_reset_future)
        )

        is_blocked = (
            bool(watch_state.get("blocked"))
            or bool(latest.get("blocked"))
            or raw_ws_state in {"BLOCKED", "ERROR", "FAILED"}
            or raw_latest_state in {"BLOCKED", "ERROR", "FAILED"}
            or (stop_exists and not stop_remote)
        )

        # Deterministic 5-state machine: RUNNING | STOPPING | QUOTA_WAIT | BLOCKED | IDLE
        if pid_alive:
            if stop_exists:
                state = "STOPPING"
            elif is_quota_wait:
                state = "QUOTA_WAIT"
            else:
                state = "RUNNING"
        else:
            if is_quota_wait:
                state = "QUOTA_WAIT"
            elif is_blocked:
                state = "BLOCKED"
            else:
                state = "IDLE"

        # Compute last_activity_at across ralph signals
        candidates = [
            parse_timestamp(watch_state.get("last_activity_at")),
            parse_timestamp(watch_state.get("updated_at")),
            parse_timestamp(latest.get("last_activity_at")),
            parse_timestamp(latest.get("updated_at")),
            parse_timestamp(latest.get("timestamp")),
            run_mtime_dt,
        ]
        valid_dts = [dt for dt in candidates if dt is not None]
        last_activity_dt = max(valid_dts) if valid_dts else None
        last_activity_iso = (
            last_activity_dt.isoformat(timespec="seconds") if last_activity_dt else None
        )

        runner = {
            "pid": pid,
            "pid_alive": pid_alive,
            "pid_started_at": pid_started_iso,
            "active_story": active_story,
            "quota_reset": quota_reset_iso,
            "last_activity_at": last_activity_iso,
            "stop_md_exists": stop_exists,
            "stop_md_remote": stop_remote,
            "stop_md_preview": stop_preview,
        }
        return state, runner, live_events, last_activity_dt

    def list_overview(self) -> list[dict[str, Any]]:
        """Build the projects[] payload for GET /api/v1/overview."""
        projects = self.scan()
        results: list[dict[str, Any]] = []

        for proj in projects.values():
            git_data = self._collect_git(proj)
            bmad_data = self._collect_bmad(proj)
            state, runner, _, ralph_activity_dt = self._collect_ralph(proj)

            commit_dt = (
                parse_timestamp(git_data["commits"][0]["at"])
                if git_data and git_data.get("commits")
                else None
            )
            activity_dts = [dt for dt in (ralph_activity_dt, commit_dt) if dt is not None]
            last_activity = (
                max(activity_dts).isoformat(timespec="seconds") if activity_dts else None
            )

            results.append(
                {
                    "slug": proj.slug,
                    "name": proj.name,
                    "tier": proj.tier,
                    "state": state,
                    "branch": git_data["branch"] if git_data else None,
                    "dirty_count": git_data["dirty_count"] if git_data else 0,
                    "active_story": runner["active_story"] if runner else None,
                    "bmad_done": bmad_data["done"] if bmad_data else None,
                    "bmad_total": bmad_data["total"] if bmad_data else None,
                    "last_activity_at": last_activity,
                }
            )

        return results

    def get_detail(self, slug: str) -> dict[str, Any]:
        """Build payload for GET /api/v1/projects/{slug}."""
        proj = self.resolve_project(slug)
        git_data = self._collect_git(proj)
        bmad_data = self._collect_bmad(proj)
        state, runner, live_events, _ = self._collect_ralph(proj)

        pid_alive = bool(runner and runner.get("pid_alive"))
        stop_exists, stop_remote, _ = _inspect_stop_md(proj.path / ".verify" / "ralph")
        has_non_vergil_stop = stop_exists and not stop_remote
        can_start = (
            self._config.security.allow_remote_start
            and proj.slug in self._config.project_runners
            and not pid_alive
            and not has_non_vergil_stop
        )

        return {
            "slug": proj.slug,
            "name": proj.name,
            "tier": proj.tier,
            "state": state,
            "allow_remote_stop": self._config.server.allow_remote_stop,
            "can_start": can_start,
            "runner": runner,
            "bmad": bmad_data,
            "live_events": live_events,
            "git": git_data,
        }

    def execute_start(self, slug: str) -> dict[str, Any]:
        """Launch a strictly whitelisted project runner detached without accepting any HTTP body."""
        _validate_slug_syntax(slug)

        if not self._config.security.allow_remote_start:
            raise StartActionError(
                403,
                "remote_start_disabled",
                "Remote start is disabled in server configuration",
            )

        proj = self.resolve_project(slug)
        runner_cfg = self._config.project_runners.get(proj.slug)
        if runner_cfg is None:
            raise StartActionError(
                403,
                "runner_not_configured",
                f"No whitelisted runner configured for project '{proj.slug}'",
            )

        command_list = runner_cfg.command
        if (
            not isinstance(command_list, list)
            or not command_list
            or not all(isinstance(arg, str) and arg.strip() != "" for arg in command_list)
        ):
            raise StartActionError(
                403,
                "invalid_runner_command",
                f"Runner command for '{proj.slug}' must be a non-empty list of strings",
            )

        resolved_proj = proj.path.resolve(strict=False)
        resolved_root = proj.root.resolve(strict=False)
        if not resolved_proj.is_relative_to(resolved_root):
            raise InvalidSlugError(f"Resolved path escapes watch_root for slug: {slug}")

        if runner_cfg.cwd:
            raw_cwd = Path(os.path.expandvars(runner_cfg.cwd)).expanduser()
            candidate_cwd = raw_cwd if raw_cwd.is_absolute() else (resolved_proj / raw_cwd)
            resolved_cwd = candidate_cwd.resolve(strict=False)
            if not (
                resolved_cwd.is_relative_to(resolved_proj)
                and resolved_cwd.is_relative_to(resolved_root)
            ):
                raise StartActionError(
                    403,
                    "invalid_runner_cwd",
                    "Configured runner cwd escapes project boundary",
                )
        else:
            resolved_cwd = resolved_proj

        if not resolved_cwd.is_dir():
            raise StartActionError(
                400,
                "runner_cwd_not_found",
                f"Runner working directory does not exist: {resolved_cwd}",
            )

        ralph_dir = resolved_proj / ".verify" / "ralph"
        if not _is_within_root(ralph_dir, resolved_root):
            raise InvalidSlugError("Ralph directory escapes watch_root")

        stop_md = ralph_dir / "STOP.md"
        log_path = ralph_dir / "vergil-runner.log"
        if not _is_within_root(stop_md, resolved_root) or not _is_within_root(log_path, resolved_root):
            raise InvalidSlugError("Runner control/log path escapes watch_root")

        with self._start_lock:
            now_mono = self._clock()
            last_started = self._last_start_times.get(proj.slug)
            if (
                last_started is not None
                and (now_mono - last_started) < START_COOLDOWN_SECONDS
            ):
                raise StartActionError(
                    409,
                    "start_cooldown",
                    "Project was started recently; please wait a few seconds before retrying",
                )

            watch_state = _read_json_safe(ralph_dir / "watch-state.json")
            recorded_pid = watch_state.get("pid")
            recorded_start = (
                watch_state.get("pid_started_at")
                or watch_state.get("pid_create_time")
                or watch_state.get("started_at")
                or watch_state.get("create_time")
            )
            _, pid_alive, _ = _check_pid_alive(
                recorded_pid, recorded_start, process_factory=self._process_factory
            )
            if pid_alive:
                raise StartActionError(
                    409,
                    "runner_already_running",
                    f"Runner for project '{proj.slug}' is already running",
                )

            if stop_md.is_file():
                try:
                    content = stop_md.read_text(encoding="utf-8-sig", errors="replace")
                except OSError as exc:
                    raise StartActionError(
                        500, "stop_md_read_failed", f"Could not read STOP.md: {exc}"
                    ) from exc

                if _first_non_empty_line(content) != REMOTE_STOP_HEADER:
                    raise StartActionError(
                        409,
                        "stop_md_blocked",
                        "Refusing to start: STOP.md exists and is not a Vergil remote stop file",
                    )
                stop_md.unlink()

            log_path.parent.mkdir(parents=True, exist_ok=True)
            popen_kwargs: dict[str, Any] = {
                "cwd": str(resolved_cwd),
                "shell": False,
                "stderr": subprocess.STDOUT,
                "stdin": subprocess.DEVNULL,
                "close_fds": True,
            }
            if self._platform == "win32":
                creationflags = (
                    getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0x00000200)
                    | getattr(subprocess, "DETACHED_PROCESS", 0x00000008)
                )
                popen_kwargs["creationflags"] = creationflags
            else:
                popen_kwargs["start_new_session"] = True

            try:
                with log_path.open("ab") as log_file:
                    popen_kwargs["stdout"] = log_file
                    proc = self._popen_fn(list(command_list), **popen_kwargs)
            except OSError as exc:
                raise StartActionError(
                    500,
                    "runner_launch_failed",
                    f"Failed to launch runner for '{proj.slug}': {exc}",
                ) from exc

            self._last_start_times[proj.slug] = now_mono
            return {
                "ok": True,
                "slug": proj.slug,
                "pid": proc.pid,
                "log_path": RUNNER_LOG_REL_PATH,
            }

    def execute_stop(
        self, slug: str, mode: str, confirm_slug: str | None = None
    ) -> dict[str, Any]:
        """Execute graceful / cancel_graceful / force stop action safely."""
        if not self._config.server.allow_remote_stop:
            raise StopActionError(
                403,
                "remote_stop_disabled",
                "Remote stop actions are disabled in server configuration",
            )

        proj = self.resolve_project(slug)
        if proj.ralph_dir is None or not proj.ralph_dir.is_dir():
            raise StopActionError(
                400,
                "not_a_ralph_project",
                f"Project '{proj.slug}' does not have a .verify/ralph directory",
            )

        stop_md = proj.ralph_dir / "STOP.md"
        if not _is_within_root(stop_md, proj.root):
            raise InvalidSlugError("STOP.md path escapes watch_root")

        if mode == "graceful":
            if stop_md.is_file():
                # Never overwrite an existing manual STOP.md
                state, _, _, _ = self._collect_ralph(proj)
                return {
                    "ok": True,
                    "mode": "graceful",
                    "new_state": state,
                    "detail": "STOP.md already exists",
                }
            timestamp = self._now_fn().isoformat(timespec="seconds")
            stop_md.write_text(
                f"{REMOTE_STOP_HEADER}\nRequested remotely via Vergil at {timestamp}\n",
                encoding="utf-8",
            )
            state, _, _, _ = self._collect_ralph(proj)
            return {
                "ok": True,
                "mode": "graceful",
                "new_state": state,
                "detail": "STOP.md created",
            }

        if mode == "cancel_graceful":
            if not stop_md.is_file():
                state, _, _, _ = self._collect_ralph(proj)
                return {
                    "ok": True,
                    "mode": "cancel_graceful",
                    "new_state": state,
                    "detail": "STOP.md not present",
                }
            try:
                content = stop_md.read_text(encoding="utf-8-sig", errors="replace")
            except OSError as exc:
                raise StopActionError(
                    500, "stop_md_read_failed", f"Could not read STOP.md: {exc}"
                ) from exc

            first_line = _first_non_empty_line(content)
            if first_line != REMOTE_STOP_HEADER:
                raise StopActionError(
                    409,
                    "stop_md_not_remote",
                    "Refusing to delete STOP.md because line 1 is not # VERGIL_REMOTE_STOP",
                )
            stop_md.unlink()
            state, _, _, _ = self._collect_ralph(proj)
            return {
                "ok": True,
                "mode": "cancel_graceful",
                "new_state": state,
                "detail": "STOP.md removed",
            }

        if mode == "force":
            if not confirm_slug or confirm_slug != proj.slug:
                raise StopActionError(
                    400,
                    "confirm_slug_mismatch",
                    "confirm_slug must exactly match project slug for force stop",
                )

            watch_state = _read_json_safe(proj.ralph_dir / "watch-state.json")
            recorded_pid = watch_state.get("pid")
            recorded_start = (
                watch_state.get("pid_started_at")
                or watch_state.get("pid_create_time")
                or watch_state.get("started_at")
                or watch_state.get("create_time")
            )
            if recorded_start is None:
                raise StopActionError(
                    409,
                    "missing_pid_start_time",
                    "Refusing force stop: watch-state.json does not include pid_started_at",
                )

            pid, pid_alive, _ = _check_pid_alive(
                recorded_pid, recorded_start, process_factory=self._process_factory
            )
            if pid is None or not pid_alive:
                raise StopActionError(
                    409,
                    "runner_not_alive",
                    "Runner process is not alive or PID start time does not match",
                )

            self._kill_fn(pid)
            state, _, _, _ = self._collect_ralph(proj)
            return {
                "ok": True,
                "mode": "force",
                "new_state": state,
                "detail": f"Process tree {pid} terminated",
            }

        raise StopActionError(
            400,
            "invalid_mode",
            f"Unsupported stop mode: {mode!r}",
        )
