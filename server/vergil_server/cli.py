"""Command-line interface and guided setup wizard for Vergil PC backend (`vergil`)."""

from __future__ import annotations

import argparse
import copy
import html
import io
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
import traceback
import webbrowser
from collections.abc import Callable
from pathlib import Path
from typing import Any

import httpx
import qrcode
import qrcode.image.svg
import uvicorn
import uvicorn.config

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
    is_frozen,
    load_config,
    save_config,
)

TASK_NAME = "VergilServer"
STARTUP_VBS_NAME = "VergilServer.vbs"
TAILSCALE_DOWNLOAD_URL = "https://tailscale.com/download/windows"
TAILSCALE_WINGET_ID = "Tailscale.Tailscale"
DEFAULT_PORT = 8787

_TS_URL_RE = re.compile(r"https://[a-zA-Z0-9.-]+\.ts\.net(?::\d+)?")
_TS_ACTION_URL_RE = re.compile(r"https://login\.tailscale\.com/[^\s\"'<>)\]]+")


def _default_tailscale_paths() -> list[Path]:
    """Return standard Windows installation paths for tailscale.exe."""
    candidates: list[Path] = [
        Path(r"C:\Program Files\Tailscale\tailscale.exe"),
        Path(r"C:\Program Files (x86)\Tailscale\tailscale.exe"),
    ]
    for env_var in ("ProgramFiles", "ProgramFiles(x86)"):
        base = os.environ.get(env_var)
        if base:
            candidate = Path(base) / "Tailscale" / "tailscale.exe"
            if candidate not in candidates:
                candidates.append(candidate)
    return candidates


def find_tailscale_executable(
    *,
    which_fn: Callable[[str], str | None] = shutil.which,
    standard_paths: list[Path] | tuple[Path, ...] | None = None,
) -> str | None:
    """Locate the Tailscale CLI binary via PATH or standard Windows install paths."""
    found = which_fn("tailscale")
    if found:
        return found

    paths_to_check = (
        list(standard_paths) if standard_paths is not None else _default_tailscale_paths()
    )
    for candidate in paths_to_check:
        if candidate.is_file():
            return str(candidate)
    return None


def extract_tailscale_action_url(text: str) -> str | None:
    """Extract a Tailscale login or Funnel enablement URL from command output."""
    if not text:
        return None
    match = _TS_ACTION_URL_RE.search(text)
    if not match:
        return None
    return match.group(0).rstrip(".,;:")


def get_tailscale_status(
    tailscale_exe: str = "tailscale",
    runner: Callable[..., Any] = subprocess.run,
) -> dict[str, Any] | None:
    """Run `tailscale status --json` and return parsed JSON, or None on error."""
    try:
        proc = runner(
            [tailscale_exe, "status", "--json"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=10,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return None

    raw = (proc.stdout or "").strip()
    if not raw:
        return None
    try:
        data = json.loads(raw)
    except json.JSONDecodeError:
        return None
    return data if isinstance(data, dict) else None


def extract_tailscale_dns_url(status: dict[str, Any] | None) -> str | None:
    """Extract `https://<Self.DNSName>` (without trailing dot) from Tailscale status JSON."""
    if not isinstance(status, dict):
        return None
    self_info = status.get("Self")
    if not isinstance(self_info, dict):
        return None
    dns_name = str(self_info.get("DNSName") or "").strip().rstrip(".")
    if not dns_name:
        return None
    return f"https://{dns_name}"


def detect_tailscale_funnel_url(
    runner: Callable[..., Any] = subprocess.run,
    tailscale_exe: str | None = None,
) -> str | None:
    """Auto-detect an active Tailscale Funnel HTTPS URL from `tailscale funnel status`."""
    exe = tailscale_exe or find_tailscale_executable() or "tailscale"
    try:
        proc = runner(
            [exe, "funnel", "status"],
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


def render_svg_qr(payload: str) -> str:
    """Render a self-contained inline SVG QR code string (zero external assets)."""
    qr = qrcode.QRCode(
        border=2,
        error_correction=qrcode.constants.ERROR_CORRECT_M,
    )
    qr.add_data(payload)
    qr.make(fit=True)
    img = qr.make_image(image_factory=qrcode.image.svg.SvgPathImage)
    buf = io.BytesIO()
    img.save(buf)
    svg_text = buf.getvalue().decode("utf-8")
    svg_text = re.sub(r"<\?xml[^>]*\?>\s*", "", svg_text, count=1)
    return svg_text.strip()


def build_qr_html(public_url: str, token: str) -> str:
    """Build a self-contained local HTML page displaying the pairing QR code."""
    clean_url = public_url.rstrip("/")
    payload = build_qr_payload(clean_url, token)
    svg_markup = render_svg_qr(payload)
    escaped_url = html.escape(clean_url, quote=True)
    return f"""<!DOCTYPE html>
<html lang="tr">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Vergil — Eşleştirme QR Kodu</title>
  <style>
    :root {{
      color-scheme: dark;
    }}
    * {{
      box-sizing: border-box;
    }}
    body {{
      margin: 0;
      min-height: 100vh;
      display: flex;
      align-items: center;
      justify-content: center;
      padding: 24px;
      background: #0b0e14;
      color: #e6edf3;
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
    }}
    .card {{
      width: 100%;
      max-width: 460px;
      background: #131924;
      border: 1px solid #263245;
      border-radius: 18px;
      padding: 28px 24px;
      text-align: center;
      box-shadow: 0 20px 50px rgba(0, 0, 0, 0.45);
    }}
    h1 {{
      margin: 0 0 8px;
      font-size: 1.5rem;
      color: #8be0ff;
      letter-spacing: 0.02em;
    }}
    p.subtitle {{
      margin: 0 0 20px;
      font-size: 0.95rem;
      color: #9fb0c7;
      line-height: 1.5;
    }}
    .qr-box {{
      display: inline-flex;
      align-items: center;
      justify-content: center;
      padding: 18px;
      background: #ffffff;
      border-radius: 14px;
      margin-bottom: 20px;
    }}
    .qr-box svg {{
      width: 280px;
      height: 280px;
      display: block;
    }}
    .qr-box svg path {{
      fill: #000000;
    }}
    .url-label {{
      font-size: 0.78rem;
      text-transform: uppercase;
      letter-spacing: 0.08em;
      color: #7b8fa8;
      margin-bottom: 6px;
    }}
    .url-value {{
      font-family: ui-monospace, SFMono-Regular, Consolas, "Courier New", monospace;
      font-size: 0.92rem;
      color: #e6edf3;
      background: #0d121a;
      border: 1px solid #263245;
      border-radius: 10px;
      padding: 10px 12px;
      word-break: break-all;
      margin-bottom: 16px;
    }}
    .note {{
      margin: 0;
      font-size: 0.82rem;
      color: #7b8fa8;
      line-height: 1.45;
    }}
  </style>
</head>
<body>
  <main class="card">
    <h1>Vergil Eşleştirme</h1>
    <p class="subtitle">
      Vergil Android uygulamasında <strong>Ayarlar &rarr; QR Tara</strong>
      ekranını açıp bu kodu okutun.
    </p>
    <div class="qr-box" aria-label="Vergil Pairing QR Code">
      {svg_markup}
    </div>
    <div class="url-label">Sunucu Adresi</div>
    <div class="url-value">{escaped_url}</div>
    <p class="note">
      Bu sayfa yalnızca bilgisayarınızda yerel olarak oluşturuldu. Eşleştirmeyi
      tamamladıktan sonra sekmeyi kapatabilirsiniz.
    </p>
  </main>
</body>
</html>
"""


def write_qr_html_file(
    public_url: str,
    token: str,
    directory: Path | None = None,
) -> Path:
    """Write the self-contained pairing QR HTML to a local temporary file."""
    html_content = build_qr_html(public_url, token)
    target_dir = str(directory) if directory is not None else tempfile.gettempdir()
    Path(target_dir).mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(
        mode="w",
        encoding="utf-8",
        prefix="vergil-qr-",
        suffix=".html",
        dir=target_dir,
        delete=False,
    ) as handle:
        handle.write(html_content)
        return Path(handle.name)


def open_qr_in_browser(
    public_url: str,
    token: str,
    *,
    browser_opener: Callable[[str], Any] = webbrowser.open,
    directory: Path | None = None,
) -> Path:
    """Generate a local QR HTML file and open it in the default web browser."""
    html_path = write_qr_html_file(public_url, token, directory=directory)
    browser_opener(html_path.as_uri())
    return html_path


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
    *,
    turkish: bool = False,
) -> bool:
    if turkish:
        hint = "E/h" if default else "e/H"
    else:
        hint = "Y/n" if default else "y/N"
    raw = input_fn(f"{message} [{hint}]: ").strip().lower()
    if not raw:
        return default
    return raw in {"y", "yes", "1", "true", "e", "evet"}


def _pause_console(input_fn: Callable[[str], str] = input) -> None:
    """Pause the console so Windows users can read output before the window closes."""
    try:
        input_fn("Devam etmek veya çıkmak için Enter'a basın...")
    except (EOFError, KeyboardInterrupt):
        pass


def _should_pause_frozen(interactive: bool) -> bool:
    return interactive and is_frozen() and sys.platform == "win32"


def get_server_log_path() -> Path:
    """Return the path to the fallback server log (~/.vergil/server.log)."""
    return Path.home() / ".vergil" / "server.log"


def ensure_stdio_streams(log_path: Path | None = None) -> Path | None:
    """Ensure sys.stdout and sys.stderr are non-None streams (e.g. under pythonw/VBS).

    If either stream is None, opens ~/.vergil/server.log (creating ~/.vergil/ if
    needed, UTF-8, append mode) and assigns it to any None stream.
    """
    if sys.stdout is not None and sys.stderr is not None:
        return None

    target = log_path or get_server_log_path()
    target.parent.mkdir(parents=True, exist_ok=True)
    log_stream = target.open("a", encoding="utf-8", buffering=1)
    if sys.stdout is None:
        sys.stdout = log_stream
    if sys.stderr is None:
        sys.stderr = log_stream
    return target


def _stream_is_tty(stream: Any) -> bool:
    try:
        return bool(stream and hasattr(stream, "isatty") and stream.isatty())
    except (OSError, ValueError):
        return False


def _build_uvicorn_log_config(use_colors: bool) -> dict[str, Any]:
    """Build a fresh Uvicorn logging config with explicit use_colors to avoid TTY crashes."""
    log_config = copy.deepcopy(uvicorn.config.LOGGING_CONFIG)
    formatters = log_config.get("formatters")
    if isinstance(formatters, dict):
        for fmt_cfg in formatters.values():
            if isinstance(fmt_cfg, dict):
                fmt_cfg["use_colors"] = use_colors
    return log_config


def get_startup_vbs_path() -> Path:
    """Return the per-user Windows Startup folder path for VergilServer.vbs."""
    appdata = os.environ.get("APPDATA")
    base = Path(appdata) if appdata else (Path.home() / "AppData" / "Roaming")
    return (
        base
        / "Microsoft"
        / "Windows"
        / "Start Menu"
        / "Programs"
        / "Startup"
        / STARTUP_VBS_NAME
    )


def get_legacy_vbs_launcher_path() -> Path:
    """Return the legacy hidden-window VBScript launcher path (~/.vergil/start-vergil.vbs)."""
    return Path.home() / ".vergil" / "start-vergil.vbs"


def get_vbs_launcher_path() -> Path:
    """Return the Windows Startup folder VBScript launcher path."""
    return get_startup_vbs_path()


def _resolve_python_exe() -> str:
    """Resolve python.exe (preferring console python.exe over pythonw.exe for VBS window-style 0)."""
    exe = Path(sys.executable)
    if exe.name.lower() == "pythonw.exe":
        candidate = exe.with_name("python.exe")
        if candidate.is_file():
            return str(candidate)
    return str(exe)


def render_vbs_launcher(
    exe_path: str | Path,
    config_path: Path | None = None,
    *,
    frozen: bool | None = None,
) -> str:
    """Render VBScript that launches Vergil server silently (window style 0)."""
    frozen_mode = is_frozen() if frozen is None else frozen
    exe_str = str(Path(exe_path).resolve(strict=False)).replace('"', '""')
    sub_args = " run" if frozen_mode else " -m vergil_server.cli run"
    if config_path is not None:
        cfg_str = str(config_path.resolve(strict=False)).replace('"', '""')
        cmd_expr = (
            f'Chr(34) & "{exe_str}" & Chr(34) & "{sub_args} --config " & Chr(34) & "{cfg_str}" & Chr(34)'
        )
    else:
        cmd_expr = f'Chr(34) & "{exe_str}" & Chr(34) & "{sub_args}"'
    return (
        'Set WshShell = CreateObject("WScript.Shell")\r\n'
        f"cmd = {cmd_expr}\r\n"
        "WshShell.Run cmd, 0, False\r\n"
    )


def write_vbs_launcher(
    exe_path: str | Path,
    config_path: Path | None = None,
    vbs_path: Path | None = None,
    *,
    frozen: bool | None = None,
) -> Path:
    """Write VergilServer.vbs for zero-admin, windowless startup on Windows."""
    target = vbs_path or get_startup_vbs_path()
    target.parent.mkdir(parents=True, exist_ok=True)
    content = render_vbs_launcher(exe_path, config_path, frozen=frozen)
    encoding = "ascii" if content.isascii() else "utf-16"
    target.write_text(content, encoding=encoding)
    return target


def build_uninstall_task_command() -> list[str]:
    """Build legacy Windows `schtasks /Delete` cleanup command."""
    return ["schtasks", "/Delete", "/TN", TASK_NAME, "/F"]


def is_server_healthy(
    port: int,
    token: str | None = None,
    *,
    host: str = "127.0.0.1",
    timeout: float = 1.0,
) -> bool:
    """Return True if a Vergil server responds on http://<host>:<port>/api/v1/health."""
    url = f"http://{host}:{port}/api/v1/health"
    headers: dict[str, str] = {}
    if token and token != PLACEHOLDER_TOKEN:
        headers["Authorization"] = f"Bearer {token}"
    try:
        with httpx.Client(timeout=timeout) as client:
            resp = client.get(url, headers=headers)
        return resp.status_code in (200, 401)
    except httpx.HTTPError:
        return False


def start_server_background(
    config_path: Path,
    *,
    frozen: bool | None = None,
    vbs_path: Path | None = None,
    platform: str | None = None,
    popen_fn: Callable[..., Any] = subprocess.Popen,
) -> bool:
    """Launch Vergil server detached in the background without a console window."""
    plat = platform or sys.platform
    frozen_mode = is_frozen() if frozen is None else frozen
    resolved_cfg = config_path.resolve(strict=False)

    try:
        if plat == "win32":
            launcher = vbs_path or get_startup_vbs_path()
            if not launcher.is_file():
                exe_path = sys.executable if frozen_mode else _resolve_python_exe()
                launcher = write_vbs_launcher(
                    exe_path,
                    resolved_cfg,
                    vbs_path=launcher,
                    frozen=frozen_mode,
                )
            popen_fn(["wscript.exe", "//nologo", str(launcher)])
            return True

        popen_fn(
            [sys.executable, "-m", "vergil_server.cli", "run", "--config", str(resolved_cfg)],
            start_new_session=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        return True
    except OSError as exc:
        print(f"Arka plan sunucusu başlatılamadı: {exc}", file=sys.stderr)
        return False


def cmd_init(
    args: argparse.Namespace,
    input_fn: Callable[[str], str] = input,
    funnel_detector: Callable[[], str | None] = detect_tailscale_funnel_url,
) -> int:
    target_path = find_config_path(args.config)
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
            port=DEFAULT_PORT,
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


def _ensure_tailscale_installed(
    *,
    platform: str,
    input_fn: Callable[[str], str],
    runner: Callable[..., Any],
    which_fn: Callable[[str], str | None],
    browser_opener: Callable[[str], Any],
    tailscale_locator: Callable[[], str | None],
) -> str | None:
    """Step 1 of setup: detect or install Tailscale on Windows."""
    ts_exe = tailscale_locator()
    if ts_exe:
        print(f"[1/6] Tailscale bulundu: {ts_exe}")
        return ts_exe

    print("[1/6] Tailscale bu bilgisayarda kurulu değil.")
    if platform != "win32":
        print(
            "Tailscale'ı kurduktan sonra tekrar deneyin veya manuel URL ile devam edin: "
            "https://tailscale.com/download"
        )
        return None

    install_ok = _prompt_bool(
        "Tailscale otomatik olarak kurulsun mu?",
        default=True,
        input_fn=input_fn,
        turkish=True,
    )
    if not install_ok:
        return None

    winget_exe = which_fn("winget")
    if winget_exe:
        print("Tailscale winget ile kuruluyor (birkaç saniye sürebilir)...")
        proc = runner(
            [
                winget_exe,
                "install",
                "--id",
                TAILSCALE_WINGET_ID,
                "-e",
                "--accept-source-agreements",
                "--accept-package-agreements",
            ],
            check=False,
        )
        if getattr(proc, "returncode", 1) != 0:
            print(
                "winget kurulumu tamamlanamadı. İndirme sayfası tarayıcıda açılıyor..."
            )
            browser_opener(TAILSCALE_DOWNLOAD_URL)
            input_fn("Tailscale kurulumunu tamamladıktan sonra Enter'a basın...")
    else:
        print("winget bulunamadı. Tailscale indirme sayfası tarayıcıda açılıyor...")
        browser_opener(TAILSCALE_DOWNLOAD_URL)
        input_fn("Tailscale kurulumunu tamamladıktan sonra Enter'a basın...")

    ts_exe = tailscale_locator()
    if not ts_exe:
        print("Tailscale henüz bulunamadı. Kurulumun bittiğinden emin olup Enter'a basın...")
        input_fn("")
        ts_exe = tailscale_locator()

    if ts_exe:
        print(f"Tailscale kuruldu: {ts_exe}")
    else:
        print("Tailscale yürütülebilir dosyası bulunamadı; manuel adres ile devam edilebilir.")
    return ts_exe


def _ensure_tailscale_logged_in(
    ts_exe: str,
    *,
    input_fn: Callable[[str], str],
    runner: Callable[..., Any],
    browser_opener: Callable[[str], Any],
    sleep_fn: Callable[[float], None],
) -> dict[str, Any] | None:
    """Step 2 of setup: ensure Tailscale BackendState == 'Running'."""
    status = get_tailscale_status(ts_exe, runner=runner)
    if status and status.get("BackendState") == "Running":
        print("[2/6] Tailscale oturumu aktif.")
        return status

    print("[2/6] Tailscale girişi gerekiyor...")
    auth_url = str((status or {}).get("AuthURL") or "").strip()
    if auth_url:
        print(f"Tarayıcıda Tailscale giriş sayfası açılıyor: {auth_url}")
        browser_opener(auth_url)

    try:
        proc = runner(
            [ts_exe, "up"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=15,
            check=False,
        )
        combined = f"{proc.stdout or ''}\n{proc.stderr or ''}"
        login_url = extract_tailscale_action_url(combined)
        if login_url and login_url != auth_url:
            print(f"Tarayıcıda Tailscale giriş sayfası açılıyor: {login_url}")
            browser_opener(login_url)
    except subprocess.TimeoutExpired as exc:
        out_str = exc.stdout if isinstance(exc.stdout, str) else ""
        err_str = exc.stderr if isinstance(exc.stderr, str) else ""
        login_url = extract_tailscale_action_url(f"{out_str}\n{err_str}")
        if login_url and login_url != auth_url:
            print(f"Tarayıcıda Tailscale giriş sayfası açılıyor: {login_url}")
            browser_opener(login_url)
    except OSError as exc:
        print(f"`tailscale up` çalıştırılamadı: {exc}", file=sys.stderr)

    # Poll briefly first, then allow manual Enter retries until Running.
    for _ in range(10):
        status = get_tailscale_status(ts_exe, runner=runner)
        if status and status.get("BackendState") == "Running":
            print("[2/6] Tailscale oturumu başarıyla açıldı.")
            return status
        sleep_fn(1.5)

    while True:
        choice = input_fn(
            "Tarayıcıda Tailscale girişini tamamlayıp Enter'a basın (atlamak için 'q'): "
        ).strip().lower()
        if choice == "q":
            return get_tailscale_status(ts_exe, runner=runner)
        status = get_tailscale_status(ts_exe, runner=runner)
        if status and status.get("BackendState") == "Running":
            print("[2/6] Tailscale oturumu başarıyla açıldı.")
            return status
        state_name = (status or {}).get("BackendState", "Bilinmiyor")
        print(f"Tailscale durumu hâlâ '{state_name}'. Giriş tamamlandıysa tekrar Enter'a basın.")


def _ensure_tailscale_funnel(
    ts_exe: str,
    port: int,
    *,
    input_fn: Callable[[str], str],
    runner: Callable[..., Any],
    browser_opener: Callable[[str], Any],
) -> bool:
    """Step 3 of setup: activate `tailscale funnel --bg <port>` with browser enablement handling."""
    print(f"[3/6] Tailscale Funnel (port {port}) etkinleştiriliyor...")
    opened_urls: set[str] = set()

    while True:
        try:
            proc = runner(
                [ts_exe, "funnel", "--bg", str(port)],
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=30,
                check=False,
            )
        except (OSError, subprocess.SubprocessError) as exc:
            print(f"Tailscale Funnel komutu başarısız: {exc}", file=sys.stderr)
            ans = input_fn("Tekrar denemek için Enter'a basın (atlamak için 'q'): ").strip().lower()
            if ans == "q":
                return False
            continue

        output = f"{proc.stdout or ''}\n{proc.stderr or ''}".strip()
        enable_url = extract_tailscale_action_url(output)

        if enable_url:
            print("\nTailscale Funnel onayı gerekiyor:")
            print(f"  {enable_url}")
            if enable_url not in opened_urls:
                browser_opener(enable_url)
                opened_urls.add(enable_url)
            ans = input_fn(
                "Tarayıcıda açılan sayfada 'Enable' (Etkinleştir) butonuna tıklayın, "
                "ardından devam etmek için Enter'a basın (atlamak için 'q'): "
            ).strip().lower()
            if ans == "q":
                return False
            continue

        if proc.returncode == 0:
            print("[3/6] Tailscale Funnel başarıyla etkinleştirildi.")
            return True

        print(f"Tailscale Funnel etkinleştirilemedi:\n{output}")
        ans = input_fn("Tekrar denemek için Enter'a basın (atlamak için 'q'): ").strip().lower()
        if ans == "q":
            return False


def _display_pairing_qr(
    public_url: str,
    token: str,
    *,
    open_browser: bool = True,
    browser_opener: Callable[[str], Any] = webbrowser.open,
) -> Path | None:
    """Print ASCII QR in terminal and optionally open browser-safe local HTML QR."""
    payload = build_qr_payload(public_url, token)
    print("\nVergil Android uygulamasında eşleştirmek için bu QR kodu okutun:")
    print(render_ascii_qr(payload))
    print(f"Sunucu URL: {public_url}")

    if open_browser:
        try:
            html_path = open_qr_in_browser(
                public_url,
                token,
                browser_opener=browser_opener,
            )
            print(f"QR kodu tarayıcıda da açıldı: {html_path}")
            return html_path
        except Exception as exc:  # noqa: BLE001
            print(f"QR HTML tarayıcıda açılamadı (terminal QR kullanılabilir): {exc}", file=sys.stderr)
    return None


def cmd_setup(
    args: argparse.Namespace,
    *,
    input_fn: Callable[[str], str] = input,
    runner: Callable[..., Any] = subprocess.run,
    popen_fn: Callable[..., Any] = subprocess.Popen,
    which_fn: Callable[[str], str | None] = shutil.which,
    browser_opener: Callable[[str], Any] = webbrowser.open,
    sleep_fn: Callable[[float], None] = time.sleep,
    platform: str | None = None,
    tailscale_locator: Callable[[], str | None] | None = None,
    launch_foreground_fn: Callable[[argparse.Namespace], int] | None = None,
    health_checker: Callable[[int, str | None], bool] | None = None,
    vbs_path: Path | None = None,
) -> int:
    """Guided zero-CLI setup wizard with automated Tailscale & Funnel configuration."""
    plat = platform or sys.platform
    locator = tailscale_locator or (lambda: find_tailscale_executable(which_fn=which_fn))
    port = getattr(args, "port", None) or DEFAULT_PORT
    target_path = find_config_path(getattr(args, "config", None))

    if target_path.exists() and not getattr(args, "force", False):
        overwrite = _prompt_bool(
            f"{target_path} zaten mevcut. Üzerine yazılsın mı?",
            default=False,
            input_fn=input_fn,
            turkish=True,
        )
        if not overwrite:
            print("Kurulum iptal edildi.")
            return 0

    print("\n=== Vergil Kurulum Sihirbazı ===\n")

    # Step 1: Tailscale detection & install
    ts_exe = _ensure_tailscale_installed(
        platform=plat,
        input_fn=input_fn,
        runner=runner,
        which_fn=which_fn,
        browser_opener=browser_opener,
        tailscale_locator=locator,
    )

    ts_status: dict[str, Any] | None = None
    if ts_exe:
        # Step 2: Tailscale login
        ts_status = _ensure_tailscale_logged_in(
            ts_exe,
            input_fn=input_fn,
            runner=runner,
            browser_opener=browser_opener,
            sleep_fn=sleep_fn,
        )
        # Step 3: Tailscale Funnel activation
        if ts_status and ts_status.get("BackendState") == "Running":
            _ensure_tailscale_funnel(
                ts_exe,
                port,
                input_fn=input_fn,
                runner=runner,
                browser_opener=browser_opener,
            )
            # Refresh status after Funnel enablement
            refreshed = get_tailscale_status(ts_exe, runner=runner)
            if refreshed:
                ts_status = refreshed

    # Step 4: Public URL & minimal config generation
    print("\n[4/6] Sunucu yapılandırması oluşturuluyor...")
    public_url = extract_tailscale_dns_url(ts_status)
    if not public_url and ts_exe:
        public_url = detect_tailscale_funnel_url(runner=runner, tailscale_exe=ts_exe)

    if public_url:
        print(f"Tailscale erişim adresi belirlendi: {public_url}")
    else:
        print("Tailscale adresi otomatik alınamadı.")
        public_url = _prompt(
            "Erişim adresi (örn. https://pc-adiniz.tailnet.ts.net veya http://<yerel-ip>:8787)",
            default=f"http://127.0.0.1:{port}",
            input_fn=input_fn,
        )

    default_projects = (Path.home() / "Projects").as_posix()
    roots_raw = _prompt(
        "Projelerinizin bulunduğu ana klasör",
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

    allow_remote_stop = _prompt_bool(
        "Telefondan uzaktan proje durdurmaya izin verilsin mi?",
        default=True,
        input_fn=input_fn,
        turkish=True,
    )

    token = secrets.token_hex(32)
    cfg = VergilConfig(
        server=ServerConfig(
            host="127.0.0.1",
            port=port,
            public_url=public_url.rstrip("/"),
            auth_token=token,
            allow_remote_stop=allow_remote_stop,
            rate_limit=RateLimitConfig(max_auth_failures=5, lockout_seconds=900),
        ),
        watch_roots=watch_roots,
        modules=ModulesConfig(),
        antigravity_stats=AntigravityStatsConfig(),
        deepseek=DeepSeekConfig(),
        cache_ttl_seconds=CacheTtlConfig(),
    )
    saved_path = save_config(cfg, target_path)
    print(f"Yapılandırma kaydedildi: {saved_path}")

    # Step 5 & 6: Auto-start service + background/foreground launch + Browser-safe Pairing QR
    run_in_foreground = False
    if plat == "win32":
        print("\n[5/6] Windows otomatik başlangıç ayarı...")
        install_service = _prompt_bool(
            "Windows açılışında Vergil otomatik olarak arka planda başlasın mı?",
            default=True,
            input_fn=input_fn,
            turkish=True,
        )
        if install_service:
            svc_rc = cmd_service(
                argparse.Namespace(service_action="install", config=str(saved_path)),
                platform=plat,
                runner=runner,
                popen_fn=popen_fn,
                sleep_fn=sleep_fn,
                health_checker=health_checker,
                vbs_path=vbs_path,
            )
            if svc_rc != 0:
                print(
                    "Otomatik başlangıç servisi kurulamadı; sunucu bu pencerede çalıştırılacak."
                )
                run_in_foreground = True
        else:
            run_in_foreground = True
    else:
        print("\n[5/6] Sunucu başlatma seçeneği...")
        run_in_foreground = _prompt_bool(
            "Sunucu şimdi bu pencerede başlatılsın mı?",
            default=True,
            input_fn=input_fn,
            turkish=True,
        )

    print("\n[6/6] Eşleştirme QR kodu hazırlanıyor...")
    _display_pairing_qr(
        cfg.server.public_url,
        cfg.server.auth_token,
        open_browser=True,
        browser_opener=browser_opener,
    )

    if run_in_foreground:
        print("\nSunucu bu pencerede başlatılıyor (durdurmak için Ctrl+C)...")
        run_args = argparse.Namespace(config=str(saved_path), host=None, port=None)
        if launch_foreground_fn is not None:
            return launch_foreground_fn(run_args)
        return cmd_run(run_args)

    print("\nKurulum tamamlandı! Artık Vergil Android uygulamasından bağlanabilirsiniz.")
    return 0


def cmd_interactive_menu(
    *,
    input_fn: Callable[[str], str] = input,
    runner: Callable[..., Any] = subprocess.run,
    popen_fn: Callable[..., Any] = subprocess.Popen,
    browser_opener: Callable[[str], Any] = webbrowser.open,
    platform: str | None = None,
) -> int:
    """Default interactive flow when running `vergil` / double-clicking `vergil.exe` with no args."""
    plat = platform or sys.platform
    cfg_path = find_config_path(None)

    if not cfg_path.is_file():
        return cmd_setup(
            argparse.Namespace(config=str(cfg_path), force=False, port=DEFAULT_PORT),
            input_fn=input_fn,
            runner=runner,
            popen_fn=popen_fn,
            browser_opener=browser_opener,
            platform=plat,
        )

    while True:
        print("\n=== Vergil ===")
        print(f"Yapılandırma: {cfg_path}\n")
        print("  1: Eşleştirme QR kodunu göster")
        print("  2: Sunucuyu bu pencerede çalıştır")
        print("  3: Windows başlangıç servisini kur/yenile")
        print("  4: Kurulumu baştan yap")
        print("  5: Çıkış")

        try:
            choice = input_fn("\nSeçiminiz [1-5]: ").strip()
        except (EOFError, KeyboardInterrupt):
            return 0

        if choice == "1":
            cmd_qr(
                argparse.Namespace(config=str(cfg_path), browser=True),
                browser_opener=browser_opener,
            )
        elif choice == "2":
            return cmd_run(argparse.Namespace(config=str(cfg_path), host=None, port=None))
        elif choice == "3":
            cmd_service(
                argparse.Namespace(service_action="install", config=str(cfg_path)),
                platform=plat,
                runner=runner,
                popen_fn=popen_fn,
            )
        elif choice == "4":
            cmd_setup(
                argparse.Namespace(config=str(cfg_path), force=True, port=DEFAULT_PORT),
                input_fn=input_fn,
                runner=runner,
                popen_fn=popen_fn,
                browser_opener=browser_opener,
                platform=plat,
            )
        elif choice == "5":
            return 0
        else:
            print("Geçersiz seçim. Lütfen 1 ile 5 arasında bir sayı girin.")


def cmd_run(args: argparse.Namespace) -> int:
    ensure_stdio_streams()

    try:
        cfg = load_config(args.config)
    except ConfigError as exc:
        print(f"Config error: {exc}", file=sys.stderr)
        return 1

    host = args.host or cfg.server.host or "127.0.0.1"
    port = args.port or cfg.server.port or DEFAULT_PORT
    app = create_app(cfg)
    use_colors = _stream_is_tty(sys.stdout)
    log_config = _build_uvicorn_log_config(use_colors)
    uvicorn.run(
        app,
        host=host,
        port=port,
        use_colors=use_colors,
        log_config=log_config,
    )
    return 0


def cmd_qr(
    args: argparse.Namespace,
    *,
    browser_opener: Callable[[str], Any] = webbrowser.open,
) -> int:
    try:
        cfg = load_config(args.config)
    except ConfigError as exc:
        print(f"Config error: {exc}", file=sys.stderr)
        return 1

    if not cfg.server.auth_token or cfg.server.auth_token == PLACEHOLDER_TOKEN:
        print(
            "Config has no valid auth_token. Run `vergil setup` or `vergil init` to generate one.",
            file=sys.stderr,
        )
        return 1

    url = cfg.server.public_url or f"http://{cfg.server.host}:{cfg.server.port}"
    _display_pairing_qr(
        url,
        cfg.server.auth_token,
        open_browser=bool(getattr(args, "browser", False)),
        browser_opener=browser_opener,
    )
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


def cmd_service(
    args: argparse.Namespace,
    platform: str | None = None,
    runner: Callable[..., Any] = subprocess.run,
    *,
    frozen: bool | None = None,
    vbs_path: Path | None = None,
    legacy_vbs_path: Path | None = None,
    popen_fn: Callable[..., Any] = subprocess.Popen,
    sleep_fn: Callable[[float], None] = time.sleep,
    health_checker: Callable[[int, str | None], bool] | None = None,
) -> int:
    plat = platform or sys.platform
    if plat != "win32":
        print(
            "`vergil service` uses the Windows Startup folder and is only supported on Windows.",
            file=sys.stderr,
        )
        return 1

    frozen_mode = is_frozen() if frozen is None else frozen
    launcher_path = vbs_path or get_startup_vbs_path()

    if args.service_action == "install":
        cfg_path = find_config_path(args.config)
        resolved_cfg = cfg_path.resolve(strict=False)
        exe_path = sys.executable if frozen_mode else _resolve_python_exe()
        try:
            written = write_vbs_launcher(
                exe_path,
                resolved_cfg,
                vbs_path=launcher_path,
                frozen=frozen_mode,
            )
        except OSError as exc:
            print(f"Failed to write Windows Startup launcher '{launcher_path}': {exc}", file=sys.stderr)
            return 1
        print(f"Installed Windows Startup launcher: {written}")

        if bool(getattr(args, "no_start", False)):
            return 0

        port = DEFAULT_PORT
        token: str | None = None
        if resolved_cfg.is_file():
            try:
                loaded_cfg = load_config(resolved_cfg)
                port = loaded_cfg.server.port or DEFAULT_PORT
                token = loaded_cfg.server.auth_token
            except ConfigError:
                pass

        checker = health_checker or (lambda p, t: is_server_healthy(p, t))
        health_url = f"http://127.0.0.1:{port}/api/v1/health"
        if checker(port, token):
            print(f"Vergil server is already live at {health_url}")
            return 0

        started = start_server_background(
            resolved_cfg,
            frozen=frozen_mode,
            vbs_path=written,
            platform=plat,
            popen_fn=popen_fn,
        )
        if not started:
            print(
                f"Startup launcher installed, but background server could not be started. "
                f"Check {get_server_log_path()}",
                file=sys.stderr,
            )
            return 0

        live = False
        for _ in range(10):
            sleep_fn(0.4)
            if checker(port, token):
                live = True
                break

        if live:
            print(f"Vergil server started and is live at {health_url}")
        else:
            print(
                f"Vergil server was launched in the background, but did not respond at "
                f"{health_url} within 4s. Check {get_server_log_path()} if needed."
            )
        return 0

    if args.service_action == "uninstall":
        removed_startup = launcher_path.exists()
        try:
            launcher_path.unlink(missing_ok=True)
        except OSError as exc:
            print(f"Failed to remove Windows Startup launcher '{launcher_path}': {exc}", file=sys.stderr)
            return 1

        # Best-effort cleanup of legacy ~/.vergil/start-vergil.vbs
        legacy_launcher = legacy_vbs_path or get_legacy_vbs_launcher_path()
        if legacy_launcher != launcher_path:
            try:
                legacy_launcher.unlink(missing_ok=True)
            except OSError:
                pass

        # Best-effort cleanup of legacy Scheduled Task without failing if absent or access denied
        try:
            runner(
                build_uninstall_task_command(),
                capture_output=True,
                text=True,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            pass

        if removed_startup:
            print(f"Removed Windows Startup launcher: {launcher_path}")
        else:
            print(f"Windows Startup launcher not present ({launcher_path}); cleaned up any legacy entries.")
        return 0

    print(f"Unknown service action: {args.service_action}", file=sys.stderr)
    return 1


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="vergil",
        description="Vergil PC backend — remote monitor and safe kill-switch for local AI & Git workflows.",
    )
    subparsers = parser.add_subparsers(dest="command", required=False)

    p_setup = subparsers.add_parser(
        "setup",
        help="Guided setup wizard (Tailscale, Funnel, config.yaml, auto-start & browser QR)",
    )
    p_setup.add_argument("--config", default=None, help="Output path for config.yaml")
    p_setup.add_argument(
        "--port",
        type=int,
        default=DEFAULT_PORT,
        help=f"Local server port for Tailscale Funnel (default: {DEFAULT_PORT})",
    )
    p_setup.add_argument(
        "--force",
        action="store_true",
        help="Overwrite existing config.yaml without prompting",
    )

    p_init = subparsers.add_parser(
        "init",
        help="Interactive setup, generate config.yaml and pairing QR",
    )
    p_init.add_argument("--config", default=None, help="Output path for config.yaml")
    p_init.add_argument(
        "--force",
        action="store_true",
        help="Overwrite existing config.yaml without prompting",
    )

    p_run = subparsers.add_parser("run", help="Run the Vergil FastAPI server with Uvicorn")
    p_run.add_argument("--config", default=None, help="Path to config.yaml")
    p_run.add_argument("--host", default=None, help="Bind host override (default: 127.0.0.1)")
    p_run.add_argument("--port", type=int, default=None, help="Bind port override (default: 8787)")

    p_qr = subparsers.add_parser("qr", help="Print pairing QR from existing config.yaml")
    p_qr.add_argument("--config", default=None, help="Path to config.yaml")
    p_qr.add_argument(
        "--browser",
        action="store_true",
        help="Also open a browser-safe local HTML QR page",
    )

    p_status = subparsers.add_parser("status", help="Check local Vergil server health endpoint")
    p_status.add_argument("--config", default=None, help="Path to config.yaml")

    p_svc = subparsers.add_parser("service", help="Manage Windows Startup auto-start launcher")
    p_svc.add_argument("service_action", choices=["install", "uninstall"])
    p_svc.add_argument("--config", default=None, help="Path to config.yaml")
    p_svc.add_argument(
        "--no-start",
        action="store_true",
        help="Install startup launcher without immediately starting the background server",
    )

    return parser


def main(argv: list[str] | None = None) -> int:
    effective_argv = sys.argv[1:] if argv is None else list(argv)
    interactive = len(effective_argv) == 0

    parser = build_parser()
    args = parser.parse_args(effective_argv)

    rc = 0
    try:
        if args.command is None:
            rc = cmd_interactive_menu()
        elif args.command == "setup":
            interactive = True
            rc = cmd_setup(args)
        elif args.command == "init":
            rc = cmd_init(args)
        elif args.command == "run":
            rc = cmd_run(args)
        elif args.command == "qr":
            rc = cmd_qr(args)
        elif args.command == "status":
            rc = cmd_status(args)
        elif args.command == "service":
            rc = cmd_service(args)
        else:
            parser.print_help()
            rc = 1
    except KeyboardInterrupt:
        print("\nİşlem kullanıcı tarafından iptal edildi.")
        rc = 130
    except Exception:  # noqa: BLE001
        traceback.print_exc()
        rc = 1
    finally:
        if _should_pause_frozen(interactive):
            _pause_console()

    return rc


if __name__ == "__main__":
    raise SystemExit(main())
