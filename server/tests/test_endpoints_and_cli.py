"""End-to-end tests for all 5 API v1 endpoints, config validation, and CLI commands."""

from __future__ import annotations

import argparse
import json
from datetime import datetime, timedelta, timezone
from pathlib import Path
from types import SimpleNamespace

import psutil
import pytest
from fastapi.testclient import TestClient

from vergil_server import __version__, cli
from vergil_server.app import create_app
from vergil_server.collectors.projects import ProjectCollector
from vergil_server.collectors.quotas import QuotaCollector
from vergil_server.collectors.stats import StatsCollector
from vergil_server.config import (
    AntigravityStatsConfig,
    ConfigError,
    DeepSeekConfig,
    ServerConfig,
    VergilConfig,
    load_config,
    parse_config,
)

TEST_TOKEN = "f" * 64


class _StubProc:
    def __init__(self, pid: int, create_time: float):
        self.pid = pid
        self._ct = create_time

    def is_running(self) -> bool:
        return True

    def status(self) -> str:
        return psutil.STATUS_RUNNING

    def create_time(self) -> float:
        return self._ct


def test_all_five_endpoints_match_api_v1_contract(tmp_path: Path):
    now_dt = datetime(2026, 12, 26, 21, 10, 0, tzinfo=timezone(timedelta(hours=3)))
    proc_start = now_dt - timedelta(hours=3)

    # Set up mocked project workspace
    root = tmp_path / "projects"
    proj = root / "UCB"
    ralph_dir = proj / ".verify" / "ralph"
    (ralph_dir / "runs").mkdir(parents=True)
    (proj / ".git").mkdir()
    (proj / "sprint-status.yaml").write_text(
        """
development_status:
  2-1a-init: done
  2-1b-core: done
  2-2a-sub: review
  2-2b-ui: in-progress
  2-3a-next: ready-for-dev
""",
        encoding="utf-8",
    )
    (ralph_dir / "watch-state.json").write_text(
        json.dumps(
            {
                "pid": 14820,
                "pid_started_at": proc_start.isoformat(),
                "active_story": "2-2b",
                "last_activity_at": (now_dt - timedelta(seconds=12)).isoformat(),
            }
        ),
        encoding="utf-8",
    )
    (ralph_dir / "runs" / "latest.jsonl").write_text(
        json.dumps(
            {
                "timestamp": (now_dt - timedelta(minutes=6)).isoformat(),
                "kind": "tool",
                "tool": "cargo test",
                "status": "ok",
            }
        )
        + "\n",
        encoding="utf-8",
    )

    # Set up mocked Antigravity transcript + DeepSeek ledger
    brain = tmp_path / "brain"
    logs_dir = brain / "session-abc" / ".system_generated" / "logs"
    logs_dir.mkdir(parents=True)
    (logs_dir / "transcript_full.jsonl").write_text(
        json.dumps(
            {
                "response_id": "r1",
                "step_index": 1,
                "created_at": now_dt.isoformat(),
                "model": "gemini-4-neon-high",
                "input_tokens": 100_000,
                "cache_read_tokens": 350_000,
                "output_tokens": 50_000,
            }
        )
        + "\n",
        encoding="utf-8",
    )

    ledger = tmp_path / "state" / "usage-ledger.jsonl"
    ledger.parent.mkdir(parents=True)
    ledger.write_text(
        json.dumps(
            {
                "timestamp": now_dt.isoformat(),
                "model": "deepseek-chat",
                "cache_miss_tokens": 100_000,
                "cache_hit_tokens": 300_000,
                "output_tokens": 50_000,
                "cost_usd": 0.14,
            }
        )
        + "\n",
        encoding="utf-8",
    )

    cfg = VergilConfig(
        server=ServerConfig(auth_token=TEST_TOKEN, allow_remote_stop=True),
        watch_roots=[root],
        antigravity_stats=AntigravityStatsConfig(
            roots=[brain],
            cache_file=tmp_path / "state" / "stats-cache.json",
        ),
        deepseek=DeepSeekConfig(
            usage_ledger_file=ledger,
            daily_baseline_file=tmp_path / "state" / "daily.json",
        ),
    )

    def fake_git(_dir: Path, args: list[str]) -> str:
        if args[:2] == ["rev-parse", "--abbrev-ref"]:
            return "feat/epic-2\n"
        if args[:2] == ["status", "--porcelain"]:
            return " M a.rs\n M b.rs\n"
        if args[0] == "log":
            return "76773cc\x1ffeat(2-2a): subtitle delay\x1f2026-12-26T11:30:00+03:00\n"
        return ""

    proj_collector = ProjectCollector(
        cfg,
        now_fn=lambda: now_dt,
        process_factory=lambda pid: _StubProc(pid, proc_start.timestamp()),
        git_runner=fake_git,
    )
    quota_collector = QuotaCollector(
        cfg,
        now_fn=lambda: now_dt,
        agy_runner=lambda: (
            "Gemini Models\tFive Hour Limit Remaining\t78%\t2026-12-26T14:20:00+03:00\n"
            "Gemini Models\tWeekly Limit Remaining\t89%\t\n"
        ),
        deepseek_fetcher=lambda _: 4.82,
        secret_reader=lambda _: "sk-mock",
    )
    stats_collector = StatsCollector(cfg, now_fn=lambda: now_dt)

    app = create_app(
        cfg,
        project_collector=proj_collector,
        quota_collector=quota_collector,
        stats_collector=stats_collector,
        now_fn=lambda: now_dt,
    )
    client = TestClient(app)
    headers = {"Authorization": f"Bearer {TEST_TOKEN}"}

    # 1. GET /api/v1/health
    r1 = client.get("/api/v1/health", headers=headers)
    assert r1.status_code == 200
    assert r1.json() == {
        "ok": True,
        "version": __version__,
        "server_time": now_dt.isoformat(timespec="seconds"),
        "allow_remote_stop": True,
    }

    # 2. GET /api/v1/overview
    r2 = client.get("/api/v1/overview", headers=headers)
    assert r2.status_code == 200
    ov = r2.json()
    assert ov["generated_at"] == now_dt.isoformat(timespec="seconds")
    assert len(ov["quotas"]) == 2
    assert {q["kind"] for q in ov["quotas"]} == {"dual_bar", "metric"}
    assert len(ov["projects"]) == 1
    p0 = ov["projects"][0]
    assert p0["slug"] == "UCB"
    assert p0["tier"] == "ralph"
    assert p0["state"] == "RUNNING"
    assert p0["branch"] == "feat/epic-2"
    assert p0["dirty_count"] == 2
    assert p0["active_story"] == "2-2b"

    # 3. GET /api/v1/projects/{slug}
    r3 = client.get("/api/v1/projects/UCB", headers=headers)
    assert r3.status_code == 200
    det = r3.json()
    assert det["slug"] == "UCB"
    assert det["tier"] == "ralph"
    assert det["state"] == "RUNNING"
    assert det["allow_remote_stop"] is True
    assert det["can_start"] is False
    assert det["runner"]["pid"] == 14820
    assert det["runner"]["pid_alive"] is True
    assert det["bmad"]["next_story"] == "2-3a"
    assert det["live_events"][0]["text"] == "cargo test (ok)"
    assert det["git"]["commits"][0]["hash"] == "76773cc"

    # 4. POST /api/v1/projects/{slug}/stop
    r4 = client.post(
        "/api/v1/projects/UCB/stop",
        headers=headers,
        json={"mode": "graceful", "confirm_slug": "UCB"},
    )
    assert r4.status_code == 200
    assert r4.json()["ok"] is True
    assert r4.json()["mode"] == "graceful"
    assert r4.json()["new_state"] == "STOPPING"

    r4_cancel = client.post(
        "/api/v1/projects/UCB/stop",
        headers=headers,
        json={"mode": "cancel_graceful"},
    )
    assert r4_cancel.status_code == 200
    assert r4_cancel.json()["new_state"] == "RUNNING"

    # 5. GET /api/v1/stats?range=7d|30d|all
    for rng in ("7d", "30d", "all"):
        r5 = client.get(f"/api/v1/stats?range={rng}", headers=headers)
        assert r5.status_code == 200
        st = r5.json()
        assert st["range"] == rng
        assert st["note"] == "Bu PC üzerindeki yerel kayıtlar"
        assert [c["id"] for c in st["cards"]] == ["antigravity", "deepseek_api"]

    # Invalid range rejected
    assert client.get("/api/v1/stats?range=99d", headers=headers).status_code == 400


def test_config_validation_and_tilde_expansion(tmp_path: Path):
    cfg = parse_config(
        {
            "watch_roots": ["~/Projects"],
            "modules": {"git": True, "ralph": False},
        }
    )
    assert cfg.watch_roots[0] == (Path.home() / "Projects").resolve(strict=False)
    assert cfg.modules.ralph is False
    assert cfg.antigravity_stats.cache_file == Path.home() / ".vergil" / "stats-cache.json"

    with pytest.raises(ConfigError):
        parse_config({"modules": {"unknown_mod": True}})

    with pytest.raises(ConfigError):
        parse_config({"server": {"port": 99999}})

    # Security and project_runners validation
    assert cfg.security.allow_remote_start is False
    assert cfg.project_runners == {}

    with pytest.raises(ConfigError):
        parse_config({"project_runners": {"demo": {"command": "powershell ./run.ps1"}}})

    with pytest.raises(ConfigError):
        parse_config({"project_runners": {"demo": {"command": []}}})

    cfg_bom_path = tmp_path / "bom-config.yaml"
    cfg_bom_path.write_text(
        "security:\n  allow_remote_start: true\nproject_runners:\n  demo:\n    command:\n      - python\n      - -V\n    cwd: null\n",
        encoding="utf-8-sig",
    )
    loaded_bom = load_config(cfg_bom_path)
    assert loaded_bom.security.allow_remote_start is True
    assert loaded_bom.project_runners["demo"].command == ["python", "-V"]
    assert loaded_bom.project_runners["demo"].cwd is None


def test_cli_init_qr_and_service_commands(tmp_path: Path, capsys, monkeypatch):
    cfg_path = tmp_path / "config.yaml"
    watch_dir = tmp_path / "my_projects"
    watch_dir.mkdir()
    fake_appdata = tmp_path / "AppData" / "Roaming"
    fake_home = tmp_path / "home"
    fake_home.mkdir()
    monkeypatch.setenv("APPDATA", str(fake_appdata))
    monkeypatch.setattr(Path, "home", staticmethod(lambda: fake_home))

    answers = iter(
        [
            str(watch_dir),  # watch_roots
            "y",  # git
            "y",  # bmad
            "y",  # ralph
            "y",  # agy
            "y",  # deepseek
            "y",  # antigravity_stats
            "y",  # allow_remote_stop
            "y",  # accept detected Tailscale Funnel URL
        ]
    )

    args = argparse.Namespace(config=str(cfg_path), force=True)
    rc = cli.cmd_init(
        args,
        input_fn=lambda _: next(answers),
        funnel_detector=lambda: "https://demo-pc.tailnet.ts.net",
    )
    assert rc == 0
    assert cfg_path.is_file()

    loaded = load_config(cfg_path)
    assert len(loaded.server.auth_token) == 64
    assert loaded.server.public_url == "https://demo-pc.tailnet.ts.net"
    assert loaded.watch_roots == [watch_dir.resolve()]

    # Verify QR payload schema
    qr_json = json.loads(cli.build_qr_payload(loaded.server.public_url, loaded.server.auth_token))
    assert qr_json == {
        "v": 1,
        "app": "vergil",
        "url": "https://demo-pc.tailnet.ts.net",
        "token": loaded.server.auth_token,
    }

    # Verify `vergil qr` works with generated config
    assert cli.cmd_qr(argparse.Namespace(config=str(cfg_path))) == 0
    out = capsys.readouterr().out
    assert "https://demo-pc.tailnet.ts.net" in out

    # Verify zero-admin Windows Startup folder install (dev mode, python.exe + VBS window style 0)
    invoked: list[list[str]] = []
    popens: list[list[str]] = []
    health_checks = {"count": 0}

    def fake_run(cmd, **kwargs):
        invoked.append(cmd)
        # Simulate absent legacy scheduled task on uninstall -> should still succeed
        return SimpleNamespace(returncode=1, stdout="", stderr="ERROR: The system cannot find the file specified.")

    def fake_health(port: int, token: str | None) -> bool:
        health_checks["count"] += 1
        assert port == 8787
        assert token == loaded.server.auth_token
        return health_checks["count"] >= 2

    expected_startup_vbs = (
        fake_appdata
        / "Microsoft"
        / "Windows"
        / "Start Menu"
        / "Programs"
        / "Startup"
        / "VergilServer.vbs"
    )
    assert cli.get_startup_vbs_path() == expected_startup_vbs

    assert (
        cli.cmd_service(
            argparse.Namespace(service_action="install", config=str(cfg_path), no_start=False),
            platform="win32",
            runner=fake_run,
            popen_fn=lambda cmd, **kwargs: popens.append(cmd),
            sleep_fn=lambda _: None,
            health_checker=fake_health,
            frozen=False,
        )
        == 0
    )
    # Zero schtasks invocations on install!
    assert invoked == []
    assert expected_startup_vbs.is_file()
    vbs_text = expected_startup_vbs.read_text(encoding="utf-16" if not str(expected_startup_vbs).isascii() else "ascii")
    assert "pythonw.exe" not in vbs_text.lower()
    assert "-m vergil_server.cli run --config " in vbs_text
    assert str(cfg_path.resolve(strict=False)) in vbs_text
    assert "WshShell.Run cmd, 0, False" in vbs_text
    assert popens == [["wscript.exe", "//nologo", str(expected_startup_vbs)]]
    out_install = capsys.readouterr().out
    assert "is live at http://127.0.0.1:8787/api/v1/health" in out_install

    # Verify --no-start skips background launch
    popens.clear()
    assert (
        cli.cmd_service(
            argparse.Namespace(service_action="install", config=str(cfg_path), no_start=True),
            platform="win32",
            runner=fake_run,
            popen_fn=lambda cmd, **kwargs: popens.append(cmd),
            sleep_fn=lambda _: None,
            health_checker=lambda *_: False,
            frozen=False,
        )
        == 0
    )
    assert popens == []

    # Verify already-live server is not started twice
    assert (
        cli.cmd_service(
            argparse.Namespace(service_action="install", config=str(cfg_path), no_start=False),
            platform="win32",
            runner=fake_run,
            popen_fn=lambda cmd, **kwargs: popens.append(cmd),
            sleep_fn=lambda _: None,
            health_checker=lambda *_: True,
            frozen=False,
        )
        == 0
    )
    assert popens == []
    assert "already live" in capsys.readouterr().out

    # Create legacy ~/.vergil/start-vergil.vbs and confirm uninstall cleans up both + legacy task best-effort
    legacy_vbs = fake_home / ".vergil" / "start-vergil.vbs"
    legacy_vbs.parent.mkdir(parents=True, exist_ok=True)
    legacy_vbs.write_text("legacy", encoding="ascii")

    assert (
        cli.cmd_service(
            argparse.Namespace(service_action="uninstall", config=str(cfg_path)),
            platform="win32",
            runner=fake_run,
        )
        == 0
    )
    assert not expected_startup_vbs.exists()
    assert not legacy_vbs.exists()
    assert invoked == [["schtasks", "/Delete", "/TN", cli.TASK_NAME, "/F"]]


def test_find_config_path_dev_and_frozen(tmp_path: Path, monkeypatch):
    from vergil_server.config import find_config_path

    fake_home = tmp_path / "home"
    fake_home.mkdir()
    work_dir = tmp_path / "work"
    work_dir.mkdir()

    monkeypatch.delenv("VERGIL_CONFIG", raising=False)
    monkeypatch.setattr(Path, "home", staticmethod(lambda: fake_home))
    monkeypatch.chdir(work_dir)

    # 1. No ./config.yaml -> defaults to ~/.vergil/config.yaml and creates ~/.vergil/
    resolved = find_config_path(None)
    assert resolved == fake_home / ".vergil" / "config.yaml"
    assert (fake_home / ".vergil").is_dir()

    # 2. Frozen mode with no ./config.yaml -> ~/.vergil/config.yaml
    monkeypatch.setattr("sys.frozen", True, raising=False)
    assert find_config_path(None) == fake_home / ".vergil" / "config.yaml"

    # 3. Developer mode: ./config.yaml exists in cwd -> uses ./config.yaml
    monkeypatch.setattr("sys.frozen", False, raising=False)
    cwd_cfg = work_dir / "config.yaml"
    cwd_cfg.write_text("server:\n  port: 8787\n", encoding="utf-8")
    assert find_config_path(None) == cwd_cfg

    # 4. Explicit --config always takes precedence
    explicit_cfg = tmp_path / "custom.yaml"
    assert find_config_path(str(explicit_cfg)) == explicit_cfg


def test_tailscale_locator_and_funnel_url_extraction(tmp_path: Path):
    # Found via PATH first
    assert (
        cli.find_tailscale_executable(
            which_fn=lambda name: "/usr/bin/tailscale" if name == "tailscale" else None,
            standard_paths=[],
        )
        == "/usr/bin/tailscale"
    )

    # Fallback to explicit Windows install path when not in PATH
    fake_ts = tmp_path / "Program Files" / "Tailscale" / "tailscale.exe"
    fake_ts.parent.mkdir(parents=True)
    fake_ts.write_text("stub", encoding="utf-8")
    assert (
        cli.find_tailscale_executable(
            which_fn=lambda _: None,
            standard_paths=[tmp_path / "missing.exe", fake_ts],
        )
        == str(fake_ts)
    )

    # Missing everywhere
    assert (
        cli.find_tailscale_executable(
            which_fn=lambda _: None,
            standard_paths=[tmp_path / "nope.exe"],
        )
        is None
    )

    # Funnel enablement URL extraction
    sample_output = (
        "Funnel is not enabled on your tailnet.\n"
        "To enable, visit:\n"
        "  https://login.tailscale.com/f/funnel?node=n1234567890.\n"
    )
    assert (
        cli.extract_tailscale_action_url(sample_output)
        == "https://login.tailscale.com/f/funnel?node=n1234567890"
    )
    assert cli.extract_tailscale_action_url("Available on the internet") is None

    # DNSName extraction strips trailing dot
    assert (
        cli.extract_tailscale_dns_url({"Self": {"DNSName": "demo-host.example.ts.net."}})
        == "https://demo-host.example.ts.net"
    )
    assert cli.extract_tailscale_dns_url({"Self": {}}) is None


def test_frozen_service_install_and_uninstall_vbs(tmp_path: Path, monkeypatch):
    cfg_path = tmp_path / "config.yaml"
    cfg_path.write_text("server:\n  port: 8787\n", encoding="utf-8")
    fake_appdata = tmp_path / "AppData" / "Roaming"
    fake_home = tmp_path / "home"
    fake_home.mkdir()
    vbs_path = (
        fake_appdata
        / "Microsoft"
        / "Windows"
        / "Start Menu"
        / "Programs"
        / "Startup"
        / "VergilServer.vbs"
    )
    fake_exe = tmp_path / "vergil.exe"
    fake_exe.write_text("stub", encoding="utf-8")

    monkeypatch.setenv("APPDATA", str(fake_appdata))
    monkeypatch.setattr(Path, "home", staticmethod(lambda: fake_home))
    monkeypatch.setattr("sys.frozen", True, raising=False)
    monkeypatch.setattr("sys.executable", str(fake_exe))

    invoked: list[list[str]] = []
    popens: list[list[str]] = []
    checks = {"n": 0}

    def fake_run(cmd, **kwargs):
        invoked.append(cmd)
        return SimpleNamespace(returncode=0, stdout="SUCCESS", stderr="")

    def fake_health(_port: int, _token: str | None) -> bool:
        checks["n"] += 1
        return checks["n"] >= 2

    rc_install = cli.cmd_service(
        argparse.Namespace(service_action="install", config=str(cfg_path)),
        platform="win32",
        runner=fake_run,
        popen_fn=lambda cmd, **kwargs: popens.append(cmd),
        sleep_fn=lambda _: None,
        health_checker=fake_health,
    )
    assert rc_install == 0
    assert vbs_path.is_file()
    assert invoked == []  # No schtasks needed for install
    assert popens == [["wscript.exe", "//nologo", str(vbs_path)]]

    vbs_text = vbs_path.read_text(encoding="ascii")
    assert str(fake_exe.resolve(strict=False)) in vbs_text
    assert str(cfg_path.resolve(strict=False)) in vbs_text
    assert " run --config " in vbs_text
    assert "-m vergil_server.cli" not in vbs_text
    assert "WshShell.Run cmd, 0, False" in vbs_text

    rc_uninstall = cli.cmd_service(
        argparse.Namespace(service_action="uninstall", config=str(cfg_path)),
        platform="win32",
        runner=fake_run,
    )
    assert rc_uninstall == 0
    assert invoked == [["schtasks", "/Delete", "/TN", cli.TASK_NAME, "/F"]]
    assert not vbs_path.exists()


def test_cmd_run_headless_none_stdio_fallback_and_uvicorn_logging(tmp_path: Path, monkeypatch):
    import logging
    import sys
    import uvicorn

    fake_home = tmp_path / "home"
    fake_home.mkdir()
    cfg_path = tmp_path / "config.yaml"
    cfg_path.write_text(
        f"server:\n  host: '127.0.0.1'\n  port: 8787\n  auth_token: '{TEST_TOKEN}'\n",
        encoding="utf-8",
    )

    monkeypatch.setattr(Path, "home", staticmethod(lambda: fake_home))
    monkeypatch.setattr(sys, "stdout", None)
    monkeypatch.setattr(sys, "stderr", None)

    captured: dict[str, object] = {}

    def fake_uvicorn_run(app, **kwargs):
        captured["stdout"] = sys.stdout
        captured["stderr"] = sys.stderr
        captured["kwargs"] = kwargs
        # Prove Uvicorn's real logging configuration works without crashing on redirected file streams
        u_cfg = uvicorn.Config(
            app,
            host=kwargs["host"],
            port=kwargs["port"],
            use_colors=kwargs["use_colors"],
            log_config=kwargs["log_config"],
        )
        u_cfg.configure_logging()
        logging.getLogger("uvicorn.error").info("headless-boot-ok")

    monkeypatch.setattr(cli.uvicorn, "run", fake_uvicorn_run)

    try:
        rc = cli.cmd_run(argparse.Namespace(config=str(cfg_path), host=None, port=None))
        assert rc == 0

        expected_log = fake_home / ".vergil" / "server.log"
        assert expected_log.is_file()
        assert captured["stdout"] is not None
        assert captured["stderr"] is not None
        assert captured["stdout"] is captured["stderr"]
        assert Path(captured["stdout"].name) == expected_log  # type: ignore[union-attr]
        assert captured["kwargs"]["use_colors"] is False  # type: ignore[index]

        captured["stdout"].flush()  # type: ignore[union-attr]
        log_contents = expected_log.read_text(encoding="utf-8")
        assert "headless-boot-ok" in log_contents
    finally:
        stream = captured.get("stdout")
        if stream is not None and hasattr(stream, "close"):
            stream.close()


def test_local_qr_html_generation_and_browser_flag(tmp_path: Path):
    url = "https://demo-host.example.ts.net"
    token = "a" * 64
    html_text = cli.build_qr_html(url, token)

    assert "<svg" in html_text
    assert url in html_text
    # Zero external network assets (no external scripts, stylesheets, or images)
    assert "<script" not in html_text.lower()
    assert "<link" not in html_text.lower()
    assert 'src="http' not in html_text.lower()
    assert 'href="http' not in html_text.lower()

    html_file = cli.write_qr_html_file(url, token, directory=tmp_path)
    assert html_file.is_file()
    assert html_file.suffix == ".html"

    opened: list[str] = []
    cfg_path = tmp_path / "config.yaml"
    cfg_path.write_text(
        f"server:\n  public_url: '{url}'\n  auth_token: '{token}'\n",
        encoding="utf-8",
    )
    rc = cli.cmd_qr(
        argparse.Namespace(config=str(cfg_path), browser=True),
        browser_opener=lambda target: opened.append(target),
    )
    assert rc == 0
    assert len(opened) == 1
    assert opened[0].startswith("file://")
    assert opened[0].endswith(".html")


def test_guided_setup_wizard_funnel_retry_and_auto_start(tmp_path: Path, monkeypatch):
    cfg_path = tmp_path / "config.yaml"
    projects_dir = tmp_path / "Projects"
    projects_dir.mkdir()
    fake_appdata = tmp_path / "AppData" / "Roaming"
    monkeypatch.setenv("APPDATA", str(fake_appdata))

    funnel_calls = {"count": 0}
    health_calls = {"count": 0}
    opened_urls: list[str] = []
    popens: list[list[str]] = []

    def fake_run(cmd, **kwargs):
        if cmd[1:3] == ["status", "--json"]:
            payload = {
                "BackendState": "Running",
                "Self": {"DNSName": "demo-workstation.tailnet.ts.net."},
            }
            return SimpleNamespace(returncode=0, stdout=json.dumps(payload), stderr="")
        if cmd[1:3] == ["funnel", "--bg"]:
            funnel_calls["count"] += 1
            if funnel_calls["count"] == 1:
                return SimpleNamespace(
                    returncode=1,
                    stdout="",
                    stderr="Enable Funnel at https://login.tailscale.com/f/funnel?node=xyz999",
                )
            return SimpleNamespace(returncode=0, stdout="Available on the internet", stderr="")
        return SimpleNamespace(returncode=0, stdout="", stderr="")

    def fake_health(_port: int, _token: str | None) -> bool:
        health_calls["count"] += 1
        return health_calls["count"] >= 2

    answers = iter(
        [
            "",  # press Enter after clicking Enable in browser
            str(projects_dir),  # projects root
            "e",  # allow_remote_stop
            "e",  # install Windows auto-start service
        ]
    )

    rc = cli.cmd_setup(
        argparse.Namespace(config=str(cfg_path), force=True, port=8787),
        input_fn=lambda _: next(answers),
        runner=fake_run,
        popen_fn=lambda cmd, **kwargs: popens.append(cmd),
        browser_opener=lambda url: opened_urls.append(url),
        sleep_fn=lambda _: None,
        platform="win32",
        tailscale_locator=lambda: r"C:\Program Files\Tailscale\tailscale.exe",
        health_checker=fake_health,
    )
    assert rc == 0
    assert funnel_calls["count"] == 2
    assert opened_urls[0] == "https://login.tailscale.com/f/funnel?node=xyz999"
    assert opened_urls[1].startswith("file://") and opened_urls[1].endswith(".html")
    expected_vbs = (
        fake_appdata
        / "Microsoft"
        / "Windows"
        / "Start Menu"
        / "Programs"
        / "Startup"
        / "VergilServer.vbs"
    )
    assert expected_vbs.is_file()
    assert popens == [["wscript.exe", "//nologo", str(expected_vbs)]]

    loaded = load_config(cfg_path)
    assert loaded.server.public_url == "https://demo-workstation.tailnet.ts.net"
    assert len(loaded.server.auth_token) == 64
    assert loaded.server.allow_remote_stop is True
    assert loaded.watch_roots == [projects_dir.resolve()]

