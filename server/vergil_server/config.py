"""Configuration loader and validator for Vergil server."""

from __future__ import annotations

import os
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import yaml

KNOWN_MODULES = frozenset(
    {
        "git",
        "bmad",
        "ralph",
        "agy_usage",
        "deepseek_balance",
        "antigravity_stats",
    }
)

DEFAULT_IGNORE_DIRS = (".git", "node_modules", ".venv", "_archive")


class ConfigError(ValueError):
    """Raised when configuration is missing or invalid."""


@dataclass
class RateLimitConfig:
    max_auth_failures: int = 5
    lockout_seconds: int = 900


@dataclass
class ServerConfig:
    host: str = "127.0.0.1"
    port: int = 8787
    public_url: str = ""
    auth_token: str = ""
    allow_remote_stop: bool = True
    rate_limit: RateLimitConfig = field(default_factory=RateLimitConfig)


@dataclass
class ModulesConfig:
    git: bool = True
    bmad: bool = True
    ralph: bool = True
    agy_usage: bool = True
    deepseek_balance: bool = True
    antigravity_stats: bool = True


@dataclass
class AntigravityStatsConfig:
    roots: list[Path] = field(
        default_factory=lambda: [
            _expand_path("~/.gemini/antigravity/brain"),
            _expand_path("~/.gemini/antigravity-cli/brain"),
        ]
    )
    cache_file: Path = field(default_factory=lambda: _expand_path("~/.vergil/stats-cache.json"))


@dataclass
class DeepSeekConfig:
    api_key_env: str = "DEEPSEEK_API_KEY"
    usage_ledger_file: Path = field(
        default_factory=lambda: _expand_path("~/.vergil/usage-ledger.jsonl")
    )
    daily_baseline_file: Path = field(
        default_factory=lambda: _expand_path("~/.vergil/deepseek-daily.json")
    )
    warn_balance_usd: float = 1.50
    danger_balance_usd: float = 0.50


@dataclass
class CacheTtlConfig:
    agy_usage: int = 60
    deepseek_balance: int = 300
    project_scan: int = 30


@dataclass
class SecurityConfig:
    allow_remote_start: bool = False


@dataclass
class ProjectRunnerConfig:
    command: list[str]
    cwd: str | None = None


@dataclass
class VergilConfig:
    server: ServerConfig = field(default_factory=ServerConfig)
    security: SecurityConfig = field(default_factory=SecurityConfig)
    project_runners: dict[str, ProjectRunnerConfig] = field(default_factory=dict)
    watch_roots: list[Path] = field(default_factory=list)
    ignore_dirs: list[str] = field(default_factory=lambda: list(DEFAULT_IGNORE_DIRS))
    modules: ModulesConfig = field(default_factory=ModulesConfig)
    antigravity_stats: AntigravityStatsConfig = field(default_factory=AntigravityStatsConfig)
    deepseek: DeepSeekConfig = field(default_factory=DeepSeekConfig)
    cache_ttl_seconds: CacheTtlConfig = field(default_factory=CacheTtlConfig)
    config_path: Path | None = None


def _expand_path(raw: str | Path) -> Path:
    """Expand ~ and environment variables cleanly without hardcoding paths."""
    expanded = os.path.expandvars(str(raw))
    return Path(expanded).expanduser()


def is_frozen() -> bool:
    """Return True when running from a PyInstaller frozen executable."""
    return bool(getattr(sys, "frozen", False))


def default_user_config_path(*, create_dir: bool = True) -> Path:
    """Return ~/.vergil/config.yaml, optionally creating ~/.vergil/."""
    vergil_dir = Path.home() / ".vergil"
    if create_dir:
        vergil_dir.mkdir(parents=True, exist_ok=True)
    return vergil_dir / "config.yaml"


def find_config_path(
    explicit: str | Path | None = None,
    *,
    create_dir: bool = True,
) -> Path:
    """Locate config.yaml for both developer mode and frozen PyInstaller executables.

    Resolution order when ``explicit`` is None:
    1. ``VERGIL_CONFIG`` environment variable, if set.
    2. ``./config.yaml`` in the current working directory if it exists (developer mode).
    3. Otherwise, ``~/.vergil/config.yaml`` (creating ``~/.vergil/`` if needed).
    """
    if explicit is not None:
        return _expand_path(explicit)

    env_path = os.environ.get("VERGIL_CONFIG")
    if env_path:
        return _expand_path(env_path)

    cwd_candidate = Path.cwd() / "config.yaml"
    if cwd_candidate.is_file():
        return cwd_candidate

    return default_user_config_path(create_dir=create_dir)


def _require_bool(value: Any, field_name: str) -> bool:
    if not isinstance(value, bool):
        raise ConfigError(f"{field_name} must be a boolean")
    return value


def _require_int(value: Any, field_name: str, minimum: int | None = None, maximum: int | None = None) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ConfigError(f"{field_name} must be an integer")
    if minimum is not None and value < minimum:
        raise ConfigError(f"{field_name} must be >= {minimum}")
    if maximum is not None and value > maximum:
        raise ConfigError(f"{field_name} must be <= {maximum}")
    return value


def _require_number(value: Any, field_name: str, minimum: float | None = None) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ConfigError(f"{field_name} must be a number")
    result = float(value)
    if minimum is not None and result < minimum:
        raise ConfigError(f"{field_name} must be >= {minimum}")
    return result


def parse_config(raw: dict[str, Any], config_path: Path | None = None) -> VergilConfig:
    """Validate and construct a VergilConfig from a parsed YAML dictionary."""
    if not isinstance(raw, dict):
        raise ConfigError("Top-level configuration must be a YAML mapping")

    # Server section
    raw_server = raw.get("server") or {}
    if not isinstance(raw_server, dict):
        raise ConfigError("server must be a mapping")

    raw_rl = raw_server.get("rate_limit") or {}
    if not isinstance(raw_rl, dict):
        raise ConfigError("server.rate_limit must be a mapping")

    rate_limit = RateLimitConfig(
        max_auth_failures=_require_int(
            raw_rl.get("max_auth_failures", 5), "server.rate_limit.max_auth_failures", minimum=1
        ),
        lockout_seconds=_require_int(
            raw_rl.get("lockout_seconds", 900), "server.rate_limit.lockout_seconds", minimum=1
        ),
    )

    host = str(raw_server.get("host", "127.0.0.1")).strip()
    if not host:
        raise ConfigError("server.host must not be empty")

    port = _require_int(raw_server.get("port", 8787), "server.port", minimum=1, maximum=65535)
    public_url = str(raw_server.get("public_url", "")).strip().rstrip("/")
    auth_token = str(raw_server.get("auth_token", "")).strip()
    allow_remote_stop = _require_bool(
        raw_server.get("allow_remote_stop", True), "server.allow_remote_stop"
    )

    server_cfg = ServerConfig(
        host=host,
        port=port,
        public_url=public_url,
        auth_token=auth_token,
        allow_remote_stop=allow_remote_stop,
        rate_limit=rate_limit,
    )

    # security section (fail-closed defaults)
    raw_security = raw.get("security") or {}
    if not isinstance(raw_security, dict):
        raise ConfigError("security must be a mapping")
    security_cfg = SecurityConfig(
        allow_remote_start=_require_bool(
            raw_security.get("allow_remote_start", False),
            "security.allow_remote_start",
        )
    )

    # project_runners section (strictly non-empty argv lists, never raw shell strings)
    raw_runners = raw.get("project_runners") or {}
    if not isinstance(raw_runners, dict):
        raise ConfigError("project_runners must be a mapping")
    project_runners: dict[str, ProjectRunnerConfig] = {}
    for slug_key, runner_entry in raw_runners.items():
        if not isinstance(slug_key, str) or not slug_key.strip():
            raise ConfigError("project_runners keys must be non-empty project slugs")
        slug_clean = slug_key.strip()
        if not isinstance(runner_entry, dict):
            raise ConfigError(
                f"project_runners.{slug_clean} must be a mapping with 'command' list"
            )
        raw_cmd = runner_entry.get("command")
        if (
            not isinstance(raw_cmd, list)
            or not raw_cmd
            or not all(isinstance(arg, str) and arg.strip() != "" for arg in raw_cmd)
        ):
            raise ConfigError(
                f"project_runners.{slug_clean}.command must be a non-empty list of strings"
            )
        raw_cwd = runner_entry.get("cwd")
        if raw_cwd is not None:
            if not isinstance(raw_cwd, str):
                raise ConfigError(
                    f"project_runners.{slug_clean}.cwd must be a string or null"
                )
            cwd_val: str | None = raw_cwd.strip() or None
        else:
            cwd_val = None
        project_runners[slug_clean] = ProjectRunnerConfig(
            command=list(raw_cmd),
            cwd=cwd_val,
        )

    # watch_roots
    raw_roots = raw.get("watch_roots", [])
    if not isinstance(raw_roots, list):
        raise ConfigError("watch_roots must be a list of directory paths")
    watch_roots: list[Path] = []
    for idx, entry in enumerate(raw_roots):
        if not isinstance(entry, (str, Path)) or not str(entry).strip():
            raise ConfigError(f"watch_roots[{idx}] must be a non-empty path string")
        expanded = _expand_path(entry)
        if expanded.exists() and not expanded.is_dir():
            raise ConfigError(f"watch_roots[{idx}] exists but is not a directory: {expanded}")
        watch_roots.append(expanded.resolve(strict=False))

    # ignore_dirs
    raw_ignore = raw.get("ignore_dirs", list(DEFAULT_IGNORE_DIRS))
    if not isinstance(raw_ignore, list) or not all(isinstance(x, str) for x in raw_ignore):
        raise ConfigError("ignore_dirs must be a list of directory names")
    ignore_dirs = [x.strip() for x in raw_ignore if x.strip()]

    # modules
    raw_modules = raw.get("modules") or {}
    if not isinstance(raw_modules, dict):
        raise ConfigError("modules must be a mapping")
    unknown_modules = set(raw_modules.keys()) - KNOWN_MODULES
    if unknown_modules:
        raise ConfigError(f"Unknown module(s) in config: {', '.join(sorted(unknown_modules))}")
    modules_cfg = ModulesConfig(
        git=_require_bool(raw_modules.get("git", True), "modules.git"),
        bmad=_require_bool(raw_modules.get("bmad", True), "modules.bmad"),
        ralph=_require_bool(raw_modules.get("ralph", True), "modules.ralph"),
        agy_usage=_require_bool(raw_modules.get("agy_usage", True), "modules.agy_usage"),
        deepseek_balance=_require_bool(
            raw_modules.get("deepseek_balance", True), "modules.deepseek_balance"
        ),
        antigravity_stats=_require_bool(
            raw_modules.get("antigravity_stats", True), "modules.antigravity_stats"
        ),
    )

    # antigravity_stats
    raw_ag = raw.get("antigravity_stats") or {}
    if not isinstance(raw_ag, dict):
        raise ConfigError("antigravity_stats must be a mapping")
    raw_ag_roots = raw_ag.get(
        "roots",
        ["~/.gemini/antigravity/brain", "~/.gemini/antigravity-cli/brain"],
    )
    if not isinstance(raw_ag_roots, list):
        raise ConfigError("antigravity_stats.roots must be a list of paths")
    ag_roots: list[Path] = []
    for idx, entry in enumerate(raw_ag_roots):
        if not isinstance(entry, (str, Path)) or not str(entry).strip():
            raise ConfigError(f"antigravity_stats.roots[{idx}] must be a non-empty path")
        expanded = _expand_path(entry)
        if expanded.exists() and not expanded.is_dir():
            raise ConfigError(f"antigravity_stats.roots[{idx}] is not a directory: {expanded}")
        ag_roots.append(expanded.resolve(strict=False))

    ag_cache_file = _expand_path(raw_ag.get("cache_file", "~/.vergil/stats-cache.json"))
    ag_cfg = AntigravityStatsConfig(roots=ag_roots, cache_file=ag_cache_file)

    # deepseek
    raw_ds = raw.get("deepseek") or {}
    if not isinstance(raw_ds, dict):
        raise ConfigError("deepseek must be a mapping")
    warn_usd = _require_number(
        raw_ds.get("warn_balance_usd", 1.50), "deepseek.warn_balance_usd", minimum=0.0
    )
    danger_usd = _require_number(
        raw_ds.get("danger_balance_usd", 0.50), "deepseek.danger_balance_usd", minimum=0.0
    )
    if danger_usd > warn_usd:
        raise ConfigError("deepseek.danger_balance_usd cannot exceed deepseek.warn_balance_usd")

    ds_cfg = DeepSeekConfig(
        api_key_env=str(raw_ds.get("api_key_env", "DEEPSEEK_API_KEY")).strip()
        or "DEEPSEEK_API_KEY",
        usage_ledger_file=_expand_path(
            raw_ds.get("usage_ledger_file", "~/.vergil/usage-ledger.jsonl")
        ),
        daily_baseline_file=_expand_path(
            raw_ds.get("daily_baseline_file", "~/.vergil/deepseek-daily.json")
        ),
        warn_balance_usd=warn_usd,
        danger_balance_usd=danger_usd,
    )

    # cache_ttl_seconds
    raw_ttl = raw.get("cache_ttl_seconds") or {}
    if not isinstance(raw_ttl, dict):
        raise ConfigError("cache_ttl_seconds must be a mapping")
    ttl_cfg = CacheTtlConfig(
        agy_usage=_require_int(
            raw_ttl.get("agy_usage", 60), "cache_ttl_seconds.agy_usage", minimum=0
        ),
        deepseek_balance=_require_int(
            raw_ttl.get("deepseek_balance", 300), "cache_ttl_seconds.deepseek_balance", minimum=0
        ),
        project_scan=_require_int(
            raw_ttl.get("project_scan", 30), "cache_ttl_seconds.project_scan", minimum=0
        ),
    )

    return VergilConfig(
        server=server_cfg,
        security=security_cfg,
        project_runners=project_runners,
        watch_roots=watch_roots,
        ignore_dirs=ignore_dirs,
        modules=modules_cfg,
        antigravity_stats=ag_cfg,
        deepseek=ds_cfg,
        cache_ttl_seconds=ttl_cfg,
        config_path=config_path,
    )


def load_config(path: str | Path | None = None) -> VergilConfig:
    """Load and validate config.yaml from disk."""
    resolved_path = find_config_path(path)
    if not resolved_path.is_file():
        raise ConfigError(
            f"Configuration file not found: {resolved_path}. Run `vergil setup` or `vergil init` to create one."
        )
    try:
        raw_text = resolved_path.read_text(encoding="utf-8-sig")
        data = yaml.safe_load(raw_text)
    except Exception as exc:
        raise ConfigError(f"Failed to read YAML config {resolved_path}: {exc}") from exc

    if data is None:
        data = {}
    return parse_config(data, config_path=resolved_path)


def config_to_dict(cfg: VergilConfig) -> dict[str, Any]:
    """Serialize a VergilConfig back into a clean YAML-compatible dict."""
    return {
        "server": {
            "host": cfg.server.host,
            "port": cfg.server.port,
            "public_url": cfg.server.public_url,
            "auth_token": cfg.server.auth_token,
            "allow_remote_stop": cfg.server.allow_remote_stop,
            "rate_limit": {
                "max_auth_failures": cfg.server.rate_limit.max_auth_failures,
                "lockout_seconds": cfg.server.rate_limit.lockout_seconds,
            },
        },
        "security": {
            "allow_remote_start": cfg.security.allow_remote_start,
        },
        "project_runners": {
            slug: {"command": list(runner.command), "cwd": runner.cwd}
            for slug, runner in cfg.project_runners.items()
        },
        "watch_roots": [p.as_posix() for p in cfg.watch_roots],
        "ignore_dirs": list(cfg.ignore_dirs),
        "modules": {
            "git": cfg.modules.git,
            "bmad": cfg.modules.bmad,
            "ralph": cfg.modules.ralph,
            "agy_usage": cfg.modules.agy_usage,
            "deepseek_balance": cfg.modules.deepseek_balance,
            "antigravity_stats": cfg.modules.antigravity_stats,
        },
        "antigravity_stats": {
            "roots": [p.as_posix() for p in cfg.antigravity_stats.roots],
            "cache_file": cfg.antigravity_stats.cache_file.as_posix(),
        },
        "deepseek": {
            "api_key_env": cfg.deepseek.api_key_env,
            "usage_ledger_file": cfg.deepseek.usage_ledger_file.as_posix(),
            "daily_baseline_file": cfg.deepseek.daily_baseline_file.as_posix(),
            "warn_balance_usd": cfg.deepseek.warn_balance_usd,
            "danger_balance_usd": cfg.deepseek.danger_balance_usd,
        },
        "cache_ttl_seconds": {
            "agy_usage": cfg.cache_ttl_seconds.agy_usage,
            "deepseek_balance": cfg.cache_ttl_seconds.deepseek_balance,
            "project_scan": cfg.cache_ttl_seconds.project_scan,
        },
    }


def save_config(cfg: VergilConfig, path: str | Path) -> Path:
    """Write a VergilConfig to disk."""
    target = _expand_path(path)
    target.parent.mkdir(parents=True, exist_ok=True)
    dumped = yaml.safe_dump(config_to_dict(cfg), sort_keys=False, allow_unicode=True)
    target.write_text(dumped, encoding="utf-8")
    return target
