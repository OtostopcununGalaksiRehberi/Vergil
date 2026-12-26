"""Quota collectors for `agy usage` and DeepSeek API balance."""

from __future__ import annotations

import copy
import json
import os
import re
import subprocess
import sys
import time
from collections.abc import Callable
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import httpx

from vergil_server.collectors.projects import local_now, parse_timestamp
from vergil_server.config import VergilConfig

DEEPSEEK_BALANCE_URL = "https://api.deepseek.com/user/balance"

_AGY_LINE_RE = re.compile(
    r"^(?P<group>.+?)\s+(?P<period>Weekly|Five Hour)\s+Limit Remaining\s+"
    r"(?P<pct>\d+(?:\.\d+)?)%(?:\s+(?P<reset>\S+))?\s*$",
    re.IGNORECASE,
)


def format_compact_tokens(count: int) -> str:
    """Format token counts cleanly (e.g. 636K, 8.4M, 41.5M)."""
    if count < 0:
        count = 0
    if count >= 1_000_000_000:
        return f"{count / 1_000_000_000:.1f}B"
    if count >= 1_000_000:
        return f"{count / 1_000_000:.1f}M"
    if count >= 100_000:
        return f"{count / 1_000:.0f}K"
    if count >= 1_000:
        return f"{count / 1_000:.1f}K"
    return str(count)


def _normalize_agy_group(raw_group: str) -> tuple[str, str, str]:
    """Return (id_slug, display_label, short_widget_tag) for an agy usage group."""
    cleaned = " ".join(raw_group.strip().split())
    low = cleaned.lower()

    if "gemini" in low:
        return "agy_gemini", "Gemini", "Gem"
    if "claude" in low and "gpt" in low:
        return "agy_claude_gpt", "Claude / GPT", "Cld"
    if "claude" in low:
        return "agy_claude", "Claude", "Cld"
    if "gpt" in low or "openai" in low:
        return "agy_gpt", "GPT", "GPT"

    label = re.sub(r"\bmodels?\b", "", cleaned, flags=re.IGNORECASE).strip() or cleaned
    slug = re.sub(r"[^a-z0-9]+", "_", label.lower()).strip("_") or "group"
    short = label[:3]
    return f"agy_{slug}", label, short


def _format_reset_hhmm(reset_raw: str | None) -> str:
    if not reset_raw:
        return ""
    dt = parse_timestamp(reset_raw)
    if dt is None:
        return ""
    return dt.strftime("%H:%M")


def _severity_from_percent(pct: int) -> str:
    if pct <= 15:
        return "danger"
    if pct <= 35:
        return "warn"
    return "ok"


def parse_agy_usage_output(stdout: str) -> list[dict[str, Any]]:
    """Parse stdout of `agy usage` into server-driven `dual_bar` quota items."""
    groups: dict[str, dict[str, tuple[int, str]]] = {}

    for line in stdout.splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        match = _AGY_LINE_RE.match(stripped)
        if not match:
            continue

        group_name = " ".join(match.group("group").strip().split())
        period_key = (
            "five_hour" if match.group("period").lower() == "five hour" else "weekly"
        )
        pct_val = max(0, min(100, round(float(match.group("pct")))))
        reset_str = (match.group("reset") or "").strip()

        groups.setdefault(group_name, {})[period_key] = (pct_val, reset_str)

    items: list[dict[str, Any]] = []
    used_ids: set[str] = set()

    for raw_group, periods in groups.items():
        base_id, label, short = _normalize_agy_group(raw_group)
        item_id = base_id
        idx = 2
        while item_id in used_ids:
            item_id = f"{base_id}_{idx}"
            idx += 1
        used_ids.add(item_id)

        five_h = periods.get("five_hour")
        weekly = periods.get("weekly")

        primary = None
        if five_h is not None:
            p_pct, p_reset = five_h
            primary = {
                "tag": "5s",
                "percent": p_pct,
                "note": _format_reset_hhmm(p_reset),
            }

        secondary = None
        if weekly is not None:
            s_pct, _ = weekly
            secondary = {
                "tag": "Hf",
                "percent": s_pct,
                "note": "",
            }

        pcts = [
            bar["percent"]
            for bar in (primary, secondary)
            if bar is not None
        ]
        min_pct = min(pcts) if pcts else 100
        severity = _severity_from_percent(min_pct)

        parts: list[str] = []
        if primary is not None:
            parts.append(f"5s: {primary['percent']}%")
        if secondary is not None:
            parts.append(f"Hf: {secondary['percent']}%")
        widget_text = f"{short} {'  '.join(parts)}".strip()
        if primary is not None and primary["note"]:
            widget_text = f"{widget_text} | {primary['note']}"

        items.append(
            {
                "id": item_id,
                "label": label,
                "kind": "dual_bar",
                "primary": primary,
                "secondary": secondary,
                "value": None,
                "subtext": None,
                "severity": severity,
                "stale": False,
                "widget_text": widget_text,
                "show_in_widget": True,
            }
        )

    return items


def read_secret_env(var_name: str, platform: str | None = None) -> str | None:
    """Read an API key from process env or Windows HKCU\\Environment without exposing it."""
    val = os.environ.get(var_name)
    if val and val.strip():
        return val.strip()

    plat = platform or sys.platform
    if plat == "win32":
        try:
            import winreg  # type: ignore[import-not-found]

            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Environment") as key:
                reg_val, _ = winreg.QueryValueEx(key, var_name)
                if isinstance(reg_val, str) and reg_val.strip():
                    return reg_val.strip()
        except OSError:
            return None
    return None


def _run_agy_usage() -> str:
    proc = subprocess.run(
        ["agy", "usage"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=15,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"agy usage exited with status {proc.returncode}")
    return proc.stdout


def _fetch_deepseek_balance(api_key: str) -> float:
    headers = {"Authorization": f"Bearer {api_key}", "Accept": "application/json"}
    with httpx.Client(timeout=10.0) as client:
        resp = client.get(DEEPSEEK_BALANCE_URL, headers=headers)
        resp.raise_for_status()
        payload = resp.json()

    balance_infos = payload.get("balance_infos")
    if not isinstance(balance_infos, list) or not balance_infos:
        raise ValueError("Missing balance_infos in DeepSeek balance response")

    selected = next(
        (b for b in balance_infos if str(b.get("currency", "")).upper() == "USD"),
        balance_infos[0],
    )
    return float(selected["total_balance"])


def _update_daily_baseline(
    baseline_file: Path, current_balance: float, today_str: str
) -> float:
    """Read or initialize today's starting DeepSeek balance and return start_balance_usd."""
    if baseline_file.is_file():
        try:
            data = json.loads(baseline_file.read_text(encoding="utf-8-sig"))
            if (
                isinstance(data, dict)
                and data.get("date") == today_str
                and isinstance(data.get("start_balance_usd"), (int, float))
            ):
                return float(data["start_balance_usd"])
        except Exception:
            pass

    baseline_file.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = baseline_file.with_suffix(baseline_file.suffix + ".tmp")
    tmp_path.write_text(
        json.dumps(
            {"date": today_str, "start_balance_usd": round(current_balance, 6)},
            indent=2,
        ),
        encoding="utf-8",
    )
    os.replace(tmp_path, baseline_file)
    return current_balance


def _read_today_deepseek_ledger(
    ledger_file: Path, today_str: str
) -> tuple[int, int]:
    """Return (hit_pct, total_tokens) for today's entries in usage_ledger_file."""
    if not ledger_file.is_file():
        return 0, 0

    hit_sum = 0
    miss_sum = 0
    out_sum = 0

    try:
        with ledger_file.open("r", encoding="utf-8-sig", errors="replace") as fh:
            for line in fh:
                stripped = line.strip()
                if not stripped:
                    continue
                try:
                    obj = json.loads(stripped)
                except Exception:
                    continue
                if not isinstance(obj, dict):
                    continue

                dt = parse_timestamp(
                    obj.get("timestamp")
                    or obj.get("created_at")
                    or obj.get("at")
                    or obj.get("ts")
                )
                if dt is None or dt.strftime("%Y-%m-%d") != today_str:
                    continue

                hit = int(
                    obj.get("cache_hit_tokens")
                    or obj.get("prompt_cache_hit_tokens")
                    or obj.get("cache_read_tokens")
                    or 0
                )
                miss = int(
                    obj.get("cache_miss_tokens")
                    or obj.get("prompt_cache_miss_tokens")
                    or obj.get("input_tokens")
                    or 0
                )
                out = int(
                    obj.get("output_tokens") or obj.get("completion_tokens") or 0
                )

                hit_sum += max(0, hit)
                miss_sum += max(0, miss)
                out_sum += max(0, out)
    except OSError:
        return 0, 0

    denom = hit_sum + miss_sum
    hit_pct = round((hit_sum / denom) * 100) if denom > 0 else 0
    total_tokens = hit_sum + miss_sum + out_sum
    return hit_pct, total_tokens


class QuotaCollector:
    """Collects and caches agy usage and DeepSeek balance quotas."""

    def __init__(
        self,
        config: VergilConfig,
        clock: Callable[[], float] = time.monotonic,
        now_fn: Callable[[], datetime] = local_now,
        agy_runner: Callable[[], str] = _run_agy_usage,
        deepseek_fetcher: Callable[[str], float] = _fetch_deepseek_balance,
        secret_reader: Callable[[str], str | None] = read_secret_env,
    ) -> None:
        self._config = config
        self._clock = clock
        self._now_fn = now_fn
        self._agy_runner = agy_runner
        self._deepseek_fetcher = deepseek_fetcher
        self._secret_reader = secret_reader

        self._agy_cache: list[dict[str, Any]] | None = None
        self._agy_fetched_at: float = -1.0

        self._ds_cache: dict[str, Any] | None = None
        self._ds_fetched_at: float = -1.0

    def collect_agy(self) -> list[dict[str, Any]]:
        if not self._config.modules.agy_usage:
            return []

        now = self._clock()
        ttl = self._config.cache_ttl_seconds.agy_usage
        if (
            self._agy_cache is not None
            and self._agy_fetched_at >= 0
            and (now - self._agy_fetched_at) < ttl
        ):
            return copy.deepcopy(self._agy_cache)

        try:
            stdout = self._agy_runner()
            parsed = parse_agy_usage_output(stdout)
            if not parsed:
                raise ValueError("No quota groups found in agy usage output")
            self._agy_cache = parsed
            self._agy_fetched_at = now
            return copy.deepcopy(parsed)
        except Exception:
            if self._agy_cache is not None:
                stale_items = copy.deepcopy(self._agy_cache)
                for item in stale_items:
                    item["stale"] = True
                return stale_items
            return []

    def collect_deepseek(self) -> dict[str, Any] | None:
        if not self._config.modules.deepseek_balance:
            return None

        now = self._clock()
        ttl = self._config.cache_ttl_seconds.deepseek_balance
        if (
            self._ds_cache is not None
            and self._ds_fetched_at >= 0
            and (now - self._ds_fetched_at) < ttl
        ):
            return copy.deepcopy(self._ds_cache)

        api_key = self._secret_reader(self._config.deepseek.api_key_env)
        if not api_key:
            return None

        try:
            balance = self._deepseek_fetcher(api_key)
            today_str = self._now_fn().strftime("%Y-%m-%d")
            start_balance = _update_daily_baseline(
                self._config.deepseek.daily_baseline_file, balance, today_str
            )
            delta = balance - start_balance
            if delta <= -0.005:
                delta_str = f"Bugün -${abs(delta):.2f}"
            elif delta >= 0.005:
                delta_str = f"Bugün +${delta:.2f}"
            else:
                delta_str = "Bugün $0.00"

            hit_pct, total_tokens = _read_today_deepseek_ledger(
                self._config.deepseek.usage_ledger_file, today_str
            )

            if balance <= self._config.deepseek.danger_balance_usd:
                severity = "danger"
            elif balance <= self._config.deepseek.warn_balance_usd:
                severity = "warn"
            else:
                severity = "ok"

            item = {
                "id": "deepseek_api",
                "label": "DeepSeek",
                "kind": "metric",
                "primary": None,
                "secondary": None,
                "value": f"${balance:.2f} • {delta_str}",
                "subtext": f"Cache Hit %{hit_pct} • {format_compact_tokens(total_tokens)} token",
                "severity": severity,
                "stale": False,
                "widget_text": f"DS: ${balance:.2f} • Hit %{hit_pct}",
                "show_in_widget": True,
            }
            self._ds_cache = item
            self._ds_fetched_at = now
            return copy.deepcopy(item)
        except Exception:
            if self._ds_cache is not None:
                stale_item = copy.deepcopy(self._ds_cache)
                stale_item["stale"] = True
                return stale_item
            return None

    def collect_all(self) -> list[dict[str, Any]]:
        quotas: list[dict[str, Any]] = []
        quotas.extend(self.collect_agy())
        ds = self.collect_deepseek()
        if ds is not None:
            quotas.append(ds)
        return quotas
