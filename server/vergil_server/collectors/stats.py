"""Local usage stats collectors for Antigravity transcripts and DeepSeek ledger."""

from __future__ import annotations

import json
import os
from collections import Counter
from collections.abc import Callable
from datetime import datetime, timedelta
from pathlib import Path
from typing import Any

from vergil_server.collectors.projects import local_now, parse_timestamp
from vergil_server.collectors.quotas import format_compact_tokens
from vergil_server.config import VergilConfig

CACHE_SCHEMA_VERSION = 1
VALID_RANGES = frozenset({"7d", "30d", "all"})


def _has_chunks_segment(path: Path) -> bool:
    return any(part.lower() == "chunks" for part in path.parts)


def _derive_session_id(transcript_path: Path) -> str:
    parent = transcript_path.parent
    if parent.name.lower() == "logs":
        grandparent = parent.parent
        if grandparent.name.lower() == ".system_generated":
            return grandparent.parent.name
        return grandparent.name
    return parent.name


def _discover_transcript_files(roots: list[Path]) -> list[Path]:
    """Find transcript_full.jsonl (fallback transcript.jsonl per dir), skipping chunks and *.db."""
    selected: list[Path] = []
    seen_dirs: set[Path] = set()

    for root in roots:
        if not root.is_dir():
            continue
        for current_root, dirs, files in os.walk(root):
            # Prune any directory named `chunks` immediately
            dirs[:] = [d for d in dirs if d.lower() != "chunks"]
            current_path = Path(current_root)
            if _has_chunks_segment(current_path):
                continue

            resolved_dir = current_path.resolve(strict=False)
            if resolved_dir in seen_dirs:
                continue

            file_set = set(files)
            if "transcript_full.jsonl" in file_set:
                seen_dirs.add(resolved_dir)
                selected.append(resolved_dir / "transcript_full.jsonl")
            elif "transcript.jsonl" in file_set:
                seen_dirs.add(resolved_dir)
                selected.append(resolved_dir / "transcript.jsonl")

    return sorted(selected)


def _safe_int(val: Any) -> int:
    if isinstance(val, bool) or val is None:
        return 0
    try:
        return max(0, int(val))
    except (TypeError, ValueError):
        return 0


def _parse_transcript_file(path: Path, session_id: str) -> list[dict[str, Any]]:
    """Parse a single transcript JSONL file, silently skipping partial/corrupt lines."""
    records: list[dict[str, Any]] = []
    try:
        with path.open("r", encoding="utf-8-sig", errors="replace") as fh:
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

                input_tokens = _safe_int(obj.get("input_tokens"))
                cache_read_tokens = _safe_int(obj.get("cache_read_tokens"))
                output_tokens = _safe_int(obj.get("output_tokens"))
                if input_tokens == 0 and cache_read_tokens == 0 and output_tokens == 0:
                    continue

                raw_rid = obj.get("response_id")
                response_id = str(raw_rid).strip() if raw_rid else None
                raw_model = obj.get("model")
                model = str(raw_model).strip() if raw_model else None
                raw_created = obj.get("created_at")
                created_at = str(raw_created).strip() if raw_created else None
                step_index = obj.get("step_index")
                if isinstance(step_index, bool) or not isinstance(step_index, int):
                    step_index = None

                records.append(
                    {
                        "session_id": session_id,
                        "response_id": response_id,
                        "step_index": step_index,
                        "created_at": created_at,
                        "model": model,
                        "input_tokens": input_tokens,
                        "cache_read_tokens": cache_read_tokens,
                        "output_tokens": output_tokens,
                    }
                )
    except OSError:
        return []
    return records


def _load_incremental_cache(cache_file: Path) -> dict[str, Any]:
    if not cache_file.is_file():
        return {"version": CACHE_SCHEMA_VERSION, "files": {}}
    try:
        data = json.loads(cache_file.read_text(encoding="utf-8-sig"))
        if (
            isinstance(data, dict)
            and data.get("version") == CACHE_SCHEMA_VERSION
            and isinstance(data.get("files"), dict)
        ):
            return data
    except Exception:
        pass
    return {"version": CACHE_SCHEMA_VERSION, "files": {}}


def _save_incremental_cache(cache_file: Path, cache_data: dict[str, Any]) -> None:
    try:
        cache_file.parent.mkdir(parents=True, exist_ok=True)
        tmp_path = cache_file.with_suffix(cache_file.suffix + ".tmp")
        tmp_path.write_text(
            json.dumps(cache_data, separators=(",", ":")), encoding="utf-8"
        )
        os.replace(tmp_path, cache_file)
    except OSError:
        pass


def _range_cutoff(range_str: str, now_dt: datetime) -> datetime | None:
    if range_str == "7d":
        return now_dt - timedelta(days=7)
    if range_str == "30d":
        return now_dt - timedelta(days=30)
    return None


def _in_range(created_at: Any, cutoff: datetime | None) -> bool:
    if cutoff is None:
        return True
    dt = parse_timestamp(created_at)
    if dt is None:
        return False
    return dt >= cutoff


def compute_antigravity_metrics(
    input_tokens: int, cache_read_tokens: int, output_tokens: int
) -> dict[str, float | int]:
    """Zero-division-safe token metrics."""
    read_write = (cache_read_tokens / input_tokens) if input_tokens > 0 else 0.0
    read_total = cache_read_tokens + input_tokens
    hit_pct = ((cache_read_tokens / read_total) * 100.0) if read_total > 0 else 0.0
    total = cache_read_tokens + input_tokens + output_tokens
    read_per_output = (read_total / output_tokens) if output_tokens > 0 else 0.0
    return {
        "input_tokens": input_tokens,
        "cache_read_tokens": cache_read_tokens,
        "output_tokens": output_tokens,
        "total": total,
        "read_write": read_write,
        "hit_pct": hit_pct,
        "read_per_output": read_per_output,
    }


class StatsCollector:
    """Collects local Antigravity and DeepSeek token statistics."""

    def __init__(
        self,
        config: VergilConfig,
        now_fn: Callable[[], datetime] = local_now,
    ) -> None:
        self._config = config
        self._now_fn = now_fn

    def collect_antigravity_card(self, range_str: str = "all") -> dict[str, Any]:
        cache_file = self._config.antigravity_stats.cache_file
        cache = _load_incremental_cache(cache_file)
        cached_files: dict[str, Any] = cache["files"]
        cache_dirty = False

        discovered = _discover_transcript_files(self._config.antigravity_stats.roots)
        active_keys: set[str] = set()
        all_records: list[dict[str, Any]] = []

        for file_path in discovered:
            if file_path.suffix.lower() == ".db" or _has_chunks_segment(file_path):
                continue
            try:
                st = file_path.stat()
            except OSError:
                continue

            path_key = str(file_path.resolve(strict=False))
            active_keys.add(path_key)
            entry = cached_files.get(path_key)

            if (
                isinstance(entry, dict)
                and entry.get("mtime_ns") == st.st_mtime_ns
                and entry.get("size") == st.st_size
                and isinstance(entry.get("records"), list)
            ):
                records = entry["records"]
            else:
                session_id = _derive_session_id(file_path)
                records = _parse_transcript_file(file_path, session_id)
                cached_files[path_key] = {
                    "mtime_ns": st.st_mtime_ns,
                    "size": st.st_size,
                    "records": records,
                }
                cache_dirty = True

            all_records.extend(records)

        # Prune deleted transcript files from cache
        removed_keys = [k for k in cached_files if k not in active_keys]
        if removed_keys:
            for k in removed_keys:
                del cached_files[k]
            cache_dirty = True

        if cache_dirty:
            _save_incremental_cache(cache_file, cache)

        # Deduplicate across all records, then filter by range
        cutoff = _range_cutoff(range_str, self._now_fn())
        seen_keys: set[tuple[Any, ...]] = set()
        sessions: set[str] = set()
        model_tokens: Counter[str] = Counter()

        input_sum = 0
        cache_read_sum = 0
        output_sum = 0

        for rec in all_records:
            rid = rec.get("response_id")
            if rid:
                dedup_key: tuple[Any, ...] = ("rid", str(rid))
            else:
                dedup_key = (
                    "fb",
                    rec.get("session_id"),
                    rec.get("step_index"),
                    rec.get("created_at"),
                    rec.get("input_tokens", 0),
                    rec.get("cache_read_tokens", 0),
                    rec.get("output_tokens", 0),
                )

            if dedup_key in seen_keys:
                continue
            seen_keys.add(dedup_key)

            if not _in_range(rec.get("created_at"), cutoff):
                continue

            inp = _safe_int(rec.get("input_tokens"))
            cread = _safe_int(rec.get("cache_read_tokens"))
            out = _safe_int(rec.get("output_tokens"))

            input_sum += inp
            cache_read_sum += cread
            output_sum += out

            if rec.get("session_id"):
                sessions.add(str(rec["session_id"]))
            if rec.get("model"):
                model_tokens[str(rec["model"])] += inp + cread + out

        metrics = compute_antigravity_metrics(input_sum, cache_read_sum, output_sum)
        fav_model = model_tokens.most_common(1)[0][0] if model_tokens else "-"
        hit_pct_int = round(float(metrics["hit_pct"]))

        return {
            "id": "antigravity",
            "title": "ANTIGRAVITY",
            "badge": f"{len(sessions)} oturum • Hit %{hit_pct_int}",
            "stale": False,
            "rows": [
                {"label": "Favori Model", "value": fav_model, "emphasis": False},
                {
                    "label": "Girdi (Uncached)",
                    "value": format_compact_tokens(input_sum),
                    "emphasis": False,
                },
                {
                    "label": "Cache Read",
                    "value": format_compact_tokens(cache_read_sum),
                    "emphasis": False,
                },
                {
                    "label": "Çıktı (Output)",
                    "value": format_compact_tokens(output_sum),
                    "emphasis": False,
                },
                {
                    "label": "Read / Write",
                    "value": f"{metrics['read_write']:.1f}x",
                    "emphasis": False,
                },
                {
                    "label": "1M Çıktı / Okuma",
                    "value": f"{metrics['read_per_output']:.1f}x",
                    "emphasis": False,
                },
                {
                    "label": "Toplam",
                    "value": format_compact_tokens(int(metrics["total"])),
                    "emphasis": True,
                },
            ],
        }

    def collect_deepseek_card(self, range_str: str = "all") -> dict[str, Any]:
        ledger_file = self._config.deepseek.usage_ledger_file
        cutoff = _range_cutoff(range_str, self._now_fn())

        miss_sum = 0
        hit_sum = 0
        output_sum = 0
        cost_sum = 0.0
        model_tokens: Counter[str] = Counter()

        if ledger_file.is_file():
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

                        ts = (
                            obj.get("timestamp")
                            or obj.get("created_at")
                            or obj.get("at")
                            or obj.get("ts")
                        )
                        if not _in_range(ts, cutoff):
                            continue

                        miss = _safe_int(
                            obj.get("cache_miss_tokens")
                            or obj.get("prompt_cache_miss_tokens")
                            or obj.get("input_tokens")
                        )
                        hit = _safe_int(
                            obj.get("cache_hit_tokens")
                            or obj.get("prompt_cache_hit_tokens")
                            or obj.get("cache_read_tokens")
                        )
                        out = _safe_int(
                            obj.get("output_tokens") or obj.get("completion_tokens")
                        )
                        cost_raw = obj.get("cost_usd")
                        if cost_raw is None:
                            cost_raw = obj.get("cost", 0.0)
                        try:
                            cost = max(0.0, float(cost_raw or 0.0))
                        except (TypeError, ValueError):
                            cost = 0.0

                        miss_sum += miss
                        hit_sum += hit
                        output_sum += out
                        cost_sum += cost

                        model = obj.get("model")
                        if model:
                            model_tokens[str(model).strip()] += miss + hit + out
            except OSError:
                pass

        denom = hit_sum + miss_sum
        hit_pct_int = round((hit_sum / denom) * 100) if denom > 0 else 0
        total = miss_sum + hit_sum + output_sum
        fav_model = model_tokens.most_common(1)[0][0] if model_tokens else "-"

        return {
            "id": "deepseek_api",
            "title": "DEEPSEEK API",
            "badge": f"${cost_sum:.2f} • Hit %{hit_pct_int}",
            "stale": False,
            "rows": [
                {"label": "Favori Model", "value": fav_model, "emphasis": False},
                {
                    "label": "Girdi (Miss)",
                    "value": format_compact_tokens(miss_sum),
                    "emphasis": False,
                },
                {
                    "label": "Cache Hit",
                    "value": format_compact_tokens(hit_sum),
                    "emphasis": False,
                },
                {
                    "label": "Çıktı (Output)",
                    "value": format_compact_tokens(output_sum),
                    "emphasis": False,
                },
                {
                    "label": "Toplam",
                    "value": format_compact_tokens(total),
                    "emphasis": True,
                },
            ],
        }

    def collect_stats(self, range_str: str = "all") -> dict[str, Any]:
        if range_str not in VALID_RANGES:
            raise ValueError(f"Invalid range: {range_str!r}. Expected one of 7d, 30d, all.")

        cards: list[dict[str, Any]] = []
        if self._config.modules.antigravity_stats:
            cards.append(self.collect_antigravity_card(range_str))
        if self._config.modules.deepseek_balance:
            cards.append(self.collect_deepseek_card(range_str))

        return {
            "generated_at": self._now_fn().isoformat(timespec="seconds"),
            "range": range_str,
            "note": "Bu PC üzerindeki yerel kayıtlar",
            "cards": cards,
        }
