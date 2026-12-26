"""Command-line interface for Vergil PC backend (`vergil`)."""

from __future__ import annotations

import argparse
import io
import json
import re
import secrets
import shutil
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Any

import httpx
import qrcode
import uvicorn

from vergil_server.app import create_app
from vergil_server.auth import PLACEHOLDER_TOKEN
from vergil_server.config import (
    AntigravityStatsConfig,
    CacheTtlConfig,
    ConfigError,
    DeepSeekConfig,
    ModulesConfig,
    RateLimitConfig,
    ServerConfig,
    VergilConfig,
    find_config_path,
    load_config,
    save_config,
)

TASK_NAME = "VergilServer"
_TS_URL_RE = re.compile(r"https://[a-zA-Z0-9.-]+\.ts\.net(?::\d+)?")


def detect_tailscale_funnel_url(
    runner: Callable[..., Any] = subprocess.run,
) -> str | None:
    """Auto-detect an active Tailscale Funnel HTTPS URL from `tailscale funnel status`."""
    try:
        proc = runner(
            ["tailscale", "funnel", "status"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=5,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return None

    output = f"{proc.stdout or ''}\n{proc.stderr or ''}"
    match = _TS_URL_RE.search(output)
    if match:
        return match.group(0).rstrip("/")
    return None


def build_qr_payload(public_url: str, token: str) -> str:
    """Build compact JSON QR pairing payload matching docs/api-v1.md."""
    payload = {
        "v": 1,
        "app": "vergil",
        "url": public_url.rstrip("/"),
        "token": token,
    }
    return json.dumps(payload, separators=(",", ":"))


def render_ascii_qr(payload: str) -> str:
    """Render an ASCII QR code string."""
    qr = qrcode.QRCode(border=2)
    qr.add_data(payload)
    qr.make(fit=True)
    buf = io.StringIO()
    qr.print_ascii(out=buf, invert=True)
    return buf.getvalue()


def _prompt(
    message: str,
    default: str = "",
    input_fn: Callable[[str], str] = input,
) -> str:
    suffix = f" [{default}]" if default else ""
    raw = input_fn(f"{message}{suffix}: ").strip()
    return raw if raw else default


def _prompt_bool(
    message: str,
    default: bool = True,
    input_fn: Callable[[str], str] = input,
) -> bool:
    hint = "Y/n" if default else "y/N"
    raw = input_fn(f"{message} [{hint}]: ").strip().lower()
    if not raw:
        return default
    return raw in {"y", "yes", "1", "true", "e", "evet"}


def cmd_init(
    args: argparse.Namespace,
    input_fn: Callable[[str], str] = input,
    funnel_detector: Callable[[], str | None] = detect_tailscale_funnel_url,
) -> int:
    target_path = Path(args.config).expanduser() if args.config else Path.cwd() / "config.yaml"
    if target_path.exists() and not args.force:
        overwrite = _prompt_bool(
            f"{target_path} already exists. Overwrite?",
            default=False,
            input_fn=input_fn,
        )
        if not overwrite:
            print("Aborted.")
            return 1

    print("=== Vergil Interactive Setup ===")
    default_projects = (Path.home() / "Projects").as_posix()
    roots_raw = _prompt(
        "Watch roots (comma-separated project parent directories)",
        default=default_projects,
        input_fn=input_fn,
    )
    watch_roots = [
        Path(p.strip()).expanduser().resolve(strict=False)
        for p in roots_raw.split(",")
        if p.strip()
    ]
    if not watch_roots:
        watch_roots = [(Path.home() / "Projects").resolve(strict=False)]

    print("\nEnable modules:")
    mod_git = _prompt_bool("  Git telemetry", default=True, input_fn=input_fn)
    mod_bmad = _prompt_bool("  BMAD sprint-status", default=True, input_fn=input_fn)
    mod_ralph = _prompt_bool("  Ralph runner telemetry", default=True, input_fn=input_fn)
    mod_agy = _prompt_bool("  Antigravity `agy usage` quotas", default=True, input_fn=input_fn)
    mod_ds = _prompt_bool("  DeepSeek balance & ledger", default=True, input_fn=input_fn)
    mod_stats = _prompt_bool("  Antigravity local transcript stats", default=True, input_fn=input_fn)

    allow_remote_stop = _prompt_bool(
        "\nAllow remote stop actions (graceful / force kill-switch)?",
        default=True,
        input_fn=input_fn,
    )

    detected_url = funnel_detector()
    if detected_url:
        print(f"\nDetected Tailscale Funnel URL: {detected_url}")
        use_funnel = _prompt_bool(
            "Use detected Tailscale Funnel URL?",
            default=True,
            input_fn=input_fn,
        )
        if use_funnel:
            public_url = detected_url
        else:
            public_url = _prompt(
                "Enter connection URL (e.g. https://your-pc.tailnet.ts.net or http://<lan-ip>:8787)",
                default="http://127.0.0.1:8787",
                input_fn=input_fn,
            )
    else:
        print("\nTailscale Funnel URL not detected automatically.")
        public_url = _prompt(
            "Enter public/LAN URL (e.g. https://your-pc.tailnet.ts.net or http://<lan-ip>:8787)",
            default="http://127.0.0.1:8787",
            input_fn=input_fn,
        )

    token = secrets.token_hex(32)
    cfg = VergilConfig(
        server=ServerConfig(
            host="127.0.0.1",
            port=8787,
            public_url=public_url.rstrip("/"),
            auth_token=token,
            allow_remote_stop=allow_remote_stop,
            rate_limit=RateLimitConfig(max_auth_failures=5, lockout_seconds=900),
        ),
        watch_roots=watch_roots,
        modules=ModulesConfig(
            git=mod_git,
            bmad=mod_bmad,
            ralph=mod_ralph,
            agy_usage=mod_agy,
            deepseek_balance=mod_ds,
            antigravity_stats=mod_stats,
        ),
        antigravity_stats=AntigravityStatsConfig(),
        deepseek=DeepSeekConfig(),
        cache_ttl_seconds=CacheTtlConfig(),
    )

    saved = save_config(cfg, target_path)
    print(f"\nSaved configuration to: {saved}")

    payload = build_qr_payload(cfg.server.public_url, cfg.server.auth_token)
    print("\nScan this QR code in the Vergil mobile app to pair:")
    print(render_ascii_qr(payload))
    print(f"URL: {cfg.server.public_url}")
    return 0


def cmd_run(args: argparse.Namespace) -> int:
    try:
        cfg = load_config(args.config)
    except ConfigError as exc:
        print(f"Config error: {exc}", file=sys.stderr)
        return 1

    host = args.host or cfg.server.host or "127.0.0.1"
    port = args.port or cfg.server.port or 8787
    app = create_app(cfg)
    uvicorn.run(app, host=host, port=port)
    return 0


def cmd_qr(args: argparse.Namespace) -> int:
    try:
        cfg = load_config(args.config)
    except ConfigError as exc:
        print(f"Config error: {exc}", file=sys.stderr)
        return 1

    if not cfg.server.auth_token or cfg.server.auth_token == PLACEHOLDER_TOKEN:
        print(
            "Config has no valid auth_token. Run `vergil init` to generate one.",
            file=sys.stderr,
        )
        return 1

    url = cfg.server.public_url or f"http://{cfg.server.host}:{cfg.server.port}"
    payload = build_qr_payload(url, cfg.server.auth_token)
    print(render_ascii_qr(payload))
    print(f"URL: {url}")
    return 0


def cmd_status(args: argparse.Namespace) -> int:
    try:
        cfg = load_config(args.config)
    except ConfigError as exc:
        print(f"Config error: {exc}", file=sys.stderr)
        return 1

    url = f"http://{cfg.server.host}:{cfg.server.port}/api/v1/health"
    headers = {"Authorization": f"Bearer {cfg.server.auth_token}"}
    try:
        with httpx.Client(timeout=5.0) as client:
            resp = client.get(url, headers=headers)
    except httpx.HTTPError as exc:
        print(f"Vergil server unreachable at {url}: {exc}", file=sys.stderr)
        return 1

    if resp.status_code != 200:
        print(f"Health check failed (HTTP {resp.status_code}): {resp.text}", file=sys.stderr)
        return 1

    data = resp.json()
    print(
        f"Vergil server OK | version={data.get('version')} | "
        f"server_time={data.get('server_time')} | "
        f"allow_remote_stop={data.get('allow_remote_stop')}"
    )
    return 0


def _resolve_pythonw() -> str:
    candidate = Path(sys.executable).with_name("pythonw.exe")
    if candidate.is_file():
        return str(candidate)
    found = shutil.which("pythonw")
    return found or "pythonw"


def build_install_task_command(config_path: Path | None = None) -> list[str]:
    """Build the Windows `schtasks /Create` command launching pythonw at logon with 30s delay."""
    pythonw = _resolve_pythonw()
    run_cmd = f'"{pythonw}" -m vergil_server.cli run'
    if config_path is not None:
        run_cmd += f' --config "{config_path.resolve(strict=False)}"'
    return [
        "schtasks",
        "/Create",
        "/TN",
        TASK_NAME,
        "/TR",
        run_cmd,
        "/SC",
        "ONLOGON",
        "/DELAY",
        "0000:30",
        "/F",
    ]


def build_uninstall_task_command() -> list[str]:
    return ["schtasks", "/Delete", "/TN", TASK_NAME, "/F"]


def cmd_service(
    args: argparse.Namespace,
    platform: str | None = None,
    runner: Callable[..., Any] = subprocess.run,
) -> int:
    plat = platform or sys.platform
    if plat != "win32":
        print(
            "`vergil service` uses Windows Task Scheduler and is only supported on Windows.",
            file=sys.stderr,
        )
        return 1

    if args.service_action == "install":
        cfg_path = find_config_path(args.config)
        cmd = build_install_task_command(cfg_path if cfg_path.is_file() else None)
        proc = runner(cmd, capture_output=True, text=True, check=False)
        if proc.returncode != 0:
            err = (proc.stderr or proc.stdout or "").strip()
            print(f"Failed to install scheduled task '{TASK_NAME}': {err}", file=sys.stderr)
            return proc.returncode or 1
        print(
            f"Installed Windows Task Scheduler task '{TASK_NAME}' "
            f"(ONLOGON, 30s delay)."
        )
        return 0

    if args.service_action == "uninstall":
        cmd = build_uninstall_task_command()
        proc = runner(cmd, capture_output=True, text=True, check=False)
        if proc.returncode != 0:
            err = (proc.stderr or proc.stdout or "").strip()
            print(f"Failed to remove scheduled task '{TASK_NAME}': {err}", file=sys.stderr)
            return proc.returncode or 1
        print(f"Removed Windows Task Scheduler task '{TASK_NAME}'.")
        return 0

    print(f"Unknown service action: {args.service_action}", file=sys.stderr)
    return 1


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="vergil",
        description="Vergil PC backend — remote monitor and safe kill-switch for local AI & Git workflows.",
    )
    subparsers = parser.add_subparsers(dest="command", required=True)

    p_init = subparsers.add_parser("init", help="Interactive setup, generate config.yaml and pairing QR")
    p_init.add_argument("--config", default=None, help="Output path for config.yaml")
    p_init.add_argument("--force", action="store_true", help="Overwrite existing config.yaml without prompting")

    p_run = subparsers.add_parser("run", help="Run the Vergil FastAPI server with Uvicorn")
    p_run.add_argument("--config", default=None, help="Path to config.yaml")
    p_run.add_argument("--host", default=None, help="Bind host override (default: 127.0.0.1)")
    p_run.add_argument("--port", type=int, default=None, help="Bind port override (default: 8787)")

    p_qr = subparsers.add_parser("qr", help="Print ASCII pairing QR from existing config.yaml")
    p_qr.add_argument("--config", default=None, help="Path to config.yaml")

    p_status = subparsers.add_parser("status", help="Check local Vergil server health endpoint")
    p_status.add_argument("--config", default=None, help="Path to config.yaml")

    p_svc = subparsers.add_parser("service", help="Manage Windows Task Scheduler startup service")
    p_svc.add_argument("service_action", choices=["install", "uninstall"])
    p_svc.add_argument("--config", default=None, help="Path to config.yaml")

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    if args.command == "init":
        return cmd_init(args)
    if args.command == "run":
        return cmd_run(args)
    if args.command == "qr":
        return cmd_qr(args)
    if args.command == "status":
        return cmd_status(args)
    if args.command == "service":
        return cmd_service(args)

    parser.print_help()
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
