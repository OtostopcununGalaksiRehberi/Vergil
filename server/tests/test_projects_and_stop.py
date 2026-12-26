"""Tests for 3-tier project detection, 5-state machine, and safe remote stop actions."""

from __future__ import annotations

import json
import subprocess
from datetime import datetime, timedelta, timezone
from pathlib import Path
from types import SimpleNamespace

import psutil
import pytest

from vergil_server.collectors.projects import (
    REMOTE_STOP_HEADER,
    ProjectCollector,
    StopActionError,
    _kill_process_tree,
)
from vergil_server.config import ServerConfig, VergilConfig


class FakeProcess:
    def __init__(self, pid: int, create_time: float, alive: bool = True) -> None:
        self.pid = pid
        self._create_time = create_time
        self._alive = alive

    def is_running(self) -> bool:
        return self._alive

    def status(self) -> str:
        return psutil.STATUS_RUNNING

    def create_time(self) -> float:
        return self._create_time


def _make_project_tree(tmp_path: Path) -> tuple[VergilConfig, Path]:
    root = tmp_path / "workspace"
    root.mkdir()

    # 1. git-only project
    git_proj = root / "git_only"
    git_proj.mkdir()
    (git_proj / ".git").mkdir()

    # 2. bmad project
    bmad_proj = root / "bmad_app"
    bmad_proj.mkdir()
    (bmad_proj / ".git").mkdir()
    (bmad_proj / "sprint-status.yaml").write_text(
        """
development_status:
  epic-1: in-progress
  1-1a-init: done
  1-1b-auth: done
  1-2a-api: review
  1-2b-ui: in-progress
  1-3a-cli: ready-for-dev
  1-3b-docs: backlog
  epic-1-retrospective: optional
""",
        encoding="utf-8",
    )

    # 3. ralph project
    ralph_proj = root / "ralph_proj"
    ralph_proj.mkdir()
    (ralph_proj / ".git").mkdir()
    (ralph_proj / "sprint-status.yaml").write_text(
        """
development_status:
  2-1a-core: done
  2-2b-subtitles: in-progress
  2-3a-export: backlog
""",
        encoding="utf-8",
    )
    ralph_dir = ralph_proj / ".verify" / "ralph"
    (ralph_dir / "runs").mkdir(parents=True)

    # 4. ignored & non-project directories
    ignored = root / "node_modules"
    ignored.mkdir()
    (ignored / ".git").mkdir()
    plain = root / "notes_dir"
    plain.mkdir()

    cfg = VergilConfig(
        server=ServerConfig(auth_token="b" * 64, allow_remote_stop=True),
        watch_roots=[root],
    )
    return cfg, root


def _fake_git_runner(calls: list[list[str]]):
    def runner(project_dir: Path, args: list[str]) -> str | None:
        calls.append(args)
        if args[:2] == ["rev-parse", "--abbrev-ref"]:
            return "feat/epic-2\n"
        if args[:2] == ["status", "--porcelain"]:
            return " M src/main.py\n?? new.txt\n"
        if args[0] == "log":
            return (
                "76773cc\x1ffeat(2-2a): add feature\x1f2026-12-26T11:30:00+03:00\n"
                "1234567\x1fchore: init\x1f2026-12-25T10:00:00+03:00\n"
            )
        return ""

    return runner


def test_three_tier_detection_and_git_mtime_cache(tmp_path: Path):
    cfg, _ = _make_project_tree(tmp_path)
    git_calls: list[list[str]] = []
    clock_val = [100.0]

    collector = ProjectCollector(
        cfg,
        clock=lambda: clock_val[0],
        git_runner=_fake_git_runner(git_calls),
    )
    overview = collector.list_overview()
    by_slug = {p["slug"]: p for p in overview}

    assert set(by_slug.keys()) == {"git_only", "bmad_app", "ralph_proj"}
    assert by_slug["git_only"]["tier"] == "git"
    assert by_slug["bmad_app"]["tier"] == "bmad"
    assert by_slug["ralph_proj"]["tier"] == "ralph"

    # BMAD counts
    bmad_detail = collector.get_detail("bmad_app")
    assert bmad_detail["bmad"] == {
        "done": 2,
        "review": 1,
        "in_progress": 1,
        "backlog": 2,
        "total": 6,
        "next_story": "1-3a",
    }

    # Git mtime cache avoids re-spawning git within TTL when metadata hasn't changed
    calls_after_first = len(git_calls)
    collector.list_overview()
    assert len(git_calls) == calls_after_first


def test_five_state_machine_and_live_events(tmp_path: Path):
    cfg, root = _make_project_tree(tmp_path)
    ralph_dir = root / "ralph_proj" / ".verify" / "ralph"
    now_dt = datetime(2026, 12, 26, 18, 0, 0, tzinfo=timezone.utc)
    proc_start = now_dt - timedelta(minutes=30)

    # Write 18 events + 1 corrupt trailing line -> tail 15 distilled events
    run_file = ralph_dir / "runs" / "run-001.jsonl"
    lines = [
        json.dumps(
            {
                "timestamp": (now_dt - timedelta(minutes=20 - i)).isoformat(),
                "kind": "tool",
                "tool": f"pytest-{i}",
                "status": "ok",
            }
        )
        for i in range(18)
    ]
    lines.append('{"timestamp": "2026-12-26T18:00:00Z", "broken": ')  # partial corrupt line
    run_file.write_text("\n".join(lines), encoding="utf-8")

    alive_map: dict[int, FakeProcess] = {
        4242: FakeProcess(4242, proc_start.timestamp(), alive=True)
    }

    def fake_proc(pid: int):
        if pid not in alive_map:
            raise psutil.NoSuchProcess(pid)
        return alive_map[pid]

    collector = ProjectCollector(
        cfg,
        now_fn=lambda: now_dt,
        process_factory=fake_proc,
        git_runner=_fake_git_runner([]),
    )

    # 1. RUNNING
    (ralph_dir / "watch-state.json").write_text(
        json.dumps(
            {
                "pid": 4242,
                "pid_started_at": proc_start.isoformat(),
                "active_story": "2-2b",
                "last_activity_at": now_dt.isoformat(),
            }
        ),
        encoding="utf-8",
    )
    detail = collector.get_detail("ralph_proj")
    assert detail["state"] == "RUNNING"
    assert detail["runner"]["pid_alive"] is True
    assert len(detail["live_events"]) == 15
    assert detail["live_events"][-1]["text"] == "pytest-17 (ok)"

    # 2. STOPPING (live PID + STOP.md)
    (ralph_dir / "STOP.md").write_text(f"{REMOTE_STOP_HEADER}\nstop now\n", encoding="utf-8")
    assert collector.get_detail("ralph_proj")["state"] == "STOPPING"
    (ralph_dir / "STOP.md").unlink()

    # 3. QUOTA_WAIT (future quota_reset)
    (ralph_dir / "watch-state.json").write_text(
        json.dumps(
            {
                "pid": 4242,
                "pid_started_at": proc_start.isoformat(),
                "quota_reset": (now_dt + timedelta(minutes=45)).isoformat(),
            }
        ),
        encoding="utf-8",
    )
    assert collector.get_detail("ralph_proj")["state"] == "QUOTA_WAIT"

    # 4. BLOCKED (PID dead / reused with wrong start time + blocked latest.json)
    alive_map[4242] = FakeProcess(4242, (proc_start + timedelta(hours=2)).timestamp(), alive=True)
    (ralph_dir / "watch-state.json").write_text(
        json.dumps({"pid": 4242, "pid_started_at": proc_start.isoformat()}),
        encoding="utf-8",
    )
    (ralph_dir / "latest.json").write_text(
        json.dumps({"status": "blocked", "active_story": "2-2b"}),
        encoding="utf-8",
    )
    detail_blocked = collector.get_detail("ralph_proj")
    assert detail_blocked["runner"]["pid_alive"] is False  # PID reuse rejected!
    assert detail_blocked["state"] == "BLOCKED"

    # 5. IDLE
    (ralph_dir / "latest.json").write_text(json.dumps({"status": "done"}), encoding="utf-8")
    assert collector.get_detail("ralph_proj")["state"] == "IDLE"


def test_cancel_graceful_safety_and_force_kill_checks(tmp_path: Path):
    cfg, root = _make_project_tree(tmp_path)
    ralph_dir = root / "ralph_proj" / ".verify" / "ralph"
    now_dt = datetime(2026, 12, 26, 18, 0, 0, tzinfo=timezone.utc)
    proc_start = now_dt - timedelta(minutes=10)

    alive_state = {"alive": True, "killed_pids": []}

    def fake_proc(pid: int):
        if pid == 9001 and alive_state["alive"]:
            return FakeProcess(9001, proc_start.timestamp(), alive=True)
        raise psutil.NoSuchProcess(pid)

    def fake_kill(pid: int) -> None:
        alive_state["killed_pids"].append(pid)
        alive_state["alive"] = False

    (ralph_dir / "watch-state.json").write_text(
        json.dumps({"pid": 9001, "pid_started_at": proc_start.isoformat()}),
        encoding="utf-8",
    )

    collector = ProjectCollector(
        cfg,
        now_fn=lambda: now_dt,
        process_factory=fake_proc,
        git_runner=_fake_git_runner([]),
        kill_fn=fake_kill,
    )

    # Manual STOP.md without # VERGIL_REMOTE_STOP header MUST NOT be deleted by cancel_graceful
    stop_md = ralph_dir / "STOP.md"
    stop_md.write_text("# Manual stop reason\nDo not delete me\n", encoding="utf-8")

    # Graceful must not overwrite manual STOP.md either
    res_existing = collector.execute_stop("ralph_proj", "graceful")
    assert res_existing["ok"] is True
    assert stop_md.read_text(encoding="utf-8").startswith("# Manual stop reason")

    with pytest.raises(StopActionError) as exc_info:
        collector.execute_stop("ralph_proj", "cancel_graceful")
    assert exc_info.value.status_code == 409
    assert exc_info.value.error == "stop_md_not_remote"
    assert stop_md.is_file()  # Still untouched!

    # Now remove manual file and test normal remote graceful -> cancel_graceful cycle
    stop_md.unlink()
    res_g = collector.execute_stop("ralph_proj", "graceful")
    assert res_g["ok"] is True
    assert res_g["new_state"] == "STOPPING"
    assert stop_md.read_text(encoding="utf-8").splitlines()[0] == REMOTE_STOP_HEADER

    res_c = collector.execute_stop("ralph_proj", "cancel_graceful")
    assert res_c["ok"] is True
    assert res_c["new_state"] == "RUNNING"
    assert not stop_md.exists()

    # Force stop requires exact confirm_slug
    with pytest.raises(StopActionError) as mismatch_exc:
        collector.execute_stop("ralph_proj", "force", confirm_slug="wrong_slug")
    assert mismatch_exc.value.status_code == 400

    # Force stop succeeds when confirm_slug + PID + start time match
    res_f = collector.execute_stop("ralph_proj", "force", confirm_slug="ralph_proj")
    assert res_f["ok"] is True
    assert res_f["new_state"] == "IDLE"
    assert alive_state["killed_pids"] == [9001]

    # Respects allow_remote_stop = False
    cfg.server.allow_remote_stop = False
    with pytest.raises(StopActionError) as disabled_exc:
        collector.execute_stop("ralph_proj", "graceful")
    assert disabled_exc.value.status_code == 403


def test_windows_force_kill_uses_taskkill():
    called: list[list[str]] = []

    def fake_run(cmd, **kwargs):
        called.append(cmd)
        return SimpleNamespace(returncode=0, stdout="SUCCESS", stderr="")

    _kill_process_tree(12345, platform="win32", runner=fake_run)
    assert called == [["taskkill", "/PID", "12345", "/T", "/F"]]
