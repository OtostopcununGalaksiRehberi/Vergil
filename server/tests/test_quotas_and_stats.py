"""Tests for agy usage parser, DeepSeek balance/delta, and Antigravity stats dedup/cache/zero-division."""

from __future__ import annotations

import json
import os
from datetime import datetime, timedelta, timezone
from pathlib import Path

from vergil_server.collectors import stats as stats_mod
from vergil_server.collectors.quotas import QuotaCollector, parse_agy_usage_output
from vergil_server.collectors.stats import StatsCollector, compute_antigravity_metrics
from vergil_server.config import (
    AntigravityStatsConfig,
    CacheTtlConfig,
    DeepSeekConfig,
    ServerConfig,
    VergilConfig,
)


def _make_cfg(tmp_path: Path) -> VergilConfig:
    return VergilConfig(
        server=ServerConfig(auth_token="c" * 64),
        watch_roots=[],
        antigravity_stats=AntigravityStatsConfig(
            roots=[tmp_path / "brain_a", tmp_path / "brain_b"],
            cache_file=tmp_path / "state" / "stats-cache.json",
        ),
        deepseek=DeepSeekConfig(
            api_key_env="VERGIL_TEST_DS_KEY",
            usage_ledger_file=tmp_path / "state" / "usage-ledger.jsonl",
            daily_baseline_file=tmp_path / "state" / "deepseek-daily.json",
            warn_balance_usd=1.50,
            danger_balance_usd=0.50,
        ),
        cache_ttl_seconds=CacheTtlConfig(agy_usage=60, deepseek_balance=300),
    )


def test_agy_usage_dynamic_parsing_and_stale_cache(tmp_path: Path):
    cfg = _make_cfg(tmp_path)
    clock_val = [100.0]
    sample_stdout = (
        "Gemini Models\tWeekly Limit Remaining\t80%\t2026-12-27T01:06:46Z\n"
        "Gemini Models\tFive Hour Limit Remaining\t100%\t2026-12-26T19:07:07Z\n"
        "Claude and GPT models\tWeekly Limit Remaining\t16%\t2026-12-29T09:04:32Z\n"
        "Claude and GPT models\tFive Hour Limit Remaining\t100%\t\n"
        "Custom Alpha Models Five Hour Limit Remaining 10% 2026-12-26T20:00:00Z\n"
    )
    should_fail = [False]
    calls = [0]

    def fake_agy() -> str:
        calls[0] += 1
        if should_fail[0]:
            raise RuntimeError("agy unavailable")
        return sample_stdout

    qc = QuotaCollector(
        cfg,
        clock=lambda: clock_val[0],
        agy_runner=fake_agy,
        secret_reader=lambda _: None,
    )

    items = qc.collect_agy()
    assert calls[0] == 1
    assert len(items) == 3

    by_id = {x["id"]: x for x in items}
    assert by_id["agy_gemini"]["kind"] == "dual_bar"
    assert by_id["agy_gemini"]["primary"]["percent"] == 100
    assert by_id["agy_gemini"]["secondary"]["percent"] == 80
    assert by_id["agy_gemini"]["severity"] == "ok"
    assert by_id["agy_gemini"]["stale"] is False

    assert by_id["agy_claude_gpt"]["secondary"]["percent"] == 16
    assert by_id["agy_claude_gpt"]["severity"] == "warn"

    assert by_id["agy_custom_alpha"]["primary"]["percent"] == 10
    assert by_id["agy_custom_alpha"]["severity"] == "danger"

    # Within TTL (60s): cached without re-running agy
    clock_val[0] += 30.0
    qc.collect_agy()
    assert calls[0] == 1

    # After TTL expires and command fails: preserve stale cache with stale=True
    clock_val[0] += 40.0
    should_fail[0] = True
    stale_items = qc.collect_agy()
    assert calls[0] == 2
    assert len(stale_items) == 3
    assert all(item["stale"] is True for item in stale_items)


def test_deepseek_balance_daily_delta_and_key_never_exposed(tmp_path: Path):
    cfg = _make_cfg(tmp_path)
    now_dt = datetime(2026, 12, 26, 15, 0, 0, tzinfo=timezone.utc)
    clock_val = [10.0]
    secret_key = "sk-super-secret-never-leak-999"

    # Pre-seed today's baseline at $4.96 and today's ledger
    cfg.deepseek.daily_baseline_file.parent.mkdir(parents=True, exist_ok=True)
    cfg.deepseek.daily_baseline_file.write_text(
        json.dumps({"date": "2026-12-26", "start_balance_usd": 4.96}),
        encoding="utf-8",
    )
    cfg.deepseek.usage_ledger_file.write_text(
        "\n".join(
            [
                json.dumps(
                    {
                        "timestamp": "2026-12-26T12:00:00Z",
                        "model": "deepseek-chat",
                        "cache_hit_tokens": 370_000,
                        "cache_miss_tokens": 130_000,
                        "output_tokens": 136_000,
                        "cost_usd": 0.14,
                    }
                ),
                # Yesterday's entry should NOT count toward today's hit %
                json.dumps(
                    {
                        "timestamp": "2026-12-25T12:00:00Z",
                        "model": "deepseek-chat",
                        "cache_hit_tokens": 0,
                        "cache_miss_tokens": 500_000,
                        "output_tokens": 100_000,
                        "cost_usd": 0.50,
                    }
                ),
            ]
        ),
        encoding="utf-8",
    )

    fetched_keys: list[str] = []

    def fake_fetch(api_key: str) -> float:
        fetched_keys.append(api_key)
        return 4.82

    qc = QuotaCollector(
        cfg,
        clock=lambda: clock_val[0],
        now_fn=lambda: now_dt,
        deepseek_fetcher=fake_fetch,
        secret_reader=lambda _: secret_key,
    )

    item = qc.collect_deepseek()
    assert item is not None
    assert fetched_keys == [secret_key]
    assert item["id"] == "deepseek_api"
    assert item["kind"] == "metric"
    assert item["value"] == "$4.82 • Bugün -$0.14"
    assert item["subtext"] == "Cache Hit %74 • 636K token"
    assert item["widget_text"] == "DS: $4.82 • Hit %74"
    assert item["severity"] == "ok"
    assert secret_key not in json.dumps(item)


def test_antigravity_dedup_chunks_db_skip_corrupt_line_and_incremental_cache(
    tmp_path: Path, monkeypatch
):
    cfg = _make_cfg(tmp_path)
    now_dt = datetime(2026, 12, 26, 18, 0, 0, tzinfo=timezone.utc)

    # Session 1 has BOTH transcript_full.jsonl and transcript.jsonl -> ONLY full must be read
    s1_logs = tmp_path / "brain_a" / "sess-1" / ".system_generated" / "logs"
    s1_logs.mkdir(parents=True)
    (s1_logs / "transcript_full.jsonl").write_text(
        "\n".join(
            [
                # Duplicate response_id -> counted once!
                json.dumps(
                    {
                        "response_id": "resp-1",
                        "step_index": 1,
                        "created_at": (now_dt - timedelta(days=1)).isoformat(),
                        "model": "gemini-4-neon-high",
                        "input_tokens": 1_000,
                        "cache_read_tokens": 3_000,
                        "output_tokens": 500,
                    }
                ),
                json.dumps(
                    {
                        "response_id": "resp-1",
                        "step_index": 1,
                        "created_at": (now_dt - timedelta(days=1)).isoformat(),
                        "model": "gemini-4-neon-high",
                        "input_tokens": 1_000,
                        "cache_read_tokens": 3_000,
                        "output_tokens": 500,
                    }
                ),
                # Fallback dedup without response_id -> counted once!
                json.dumps(
                    {
                        "step_index": 2,
                        "created_at": (now_dt - timedelta(days=10)).isoformat(),
                        "model": "gemini-4-neon-high",
                        "input_tokens": 2_000,
                        "cache_read_tokens": 6_000,
                        "output_tokens": 500,
                    }
                ),
                json.dumps(
                    {
                        "step_index": 2,
                        "created_at": (now_dt - timedelta(days=10)).isoformat(),
                        "model": "gemini-4-neon-high",
                        "input_tokens": 2_000,
                        "cache_read_tokens": 6_000,
                        "output_tokens": 500,
                    }
                ),
                # Partial / corrupt trailing JSONL line -> silently skipped!
                '{"step_index": 3, "input_tokens": 999999',
            ]
        ),
        encoding="utf-8",
    )
    # Must be ignored because transcript_full.jsonl exists in same dir
    (s1_logs / "transcript.jsonl").write_text(
        json.dumps(
            {
                "response_id": "should-not-be-read",
                "input_tokens": 9_999_999,
                "cache_read_tokens": 0,
                "output_tokens": 0,
            }
        ),
        encoding="utf-8",
    )

    # Session 2 has ONLY transcript.jsonl -> fallback must be used
    s2_logs = tmp_path / "brain_b" / "sess-2" / "logs"
    s2_logs.mkdir(parents=True)
    (s2_logs / "transcript.jsonl").write_text(
        json.dumps(
            {
                "response_id": "resp-2",
                "step_index": 1,
                "created_at": (now_dt - timedelta(days=2)).isoformat(),
                "model": "claude-sonnet",
                "input_tokens": 1_000,
                "cache_read_tokens": 1_000,
                "output_tokens": 1_000,
            }
        ),
        encoding="utf-8",
    )

    # Path containing `chunks` MUST be skipped
    chunks_dir = tmp_path / "brain_a" / "sess-1" / "chunks" / "logs"
    chunks_dir.mkdir(parents=True)
    (chunks_dir / "transcript_full.jsonl").write_text(
        json.dumps(
            {
                "response_id": "chunk-leak",
                "input_tokens": 5_000_000,
                "cache_read_tokens": 0,
                "output_tokens": 0,
            }
        ),
        encoding="utf-8",
    )

    # *.db file MUST never be scanned
    (tmp_path / "brain_a" / "state.db").write_bytes(b"SQLite format 3\x00binary")

    parse_calls: list[Path] = []
    real_parse = stats_mod._parse_transcript_file

    def spy_parse(path: Path, session_id: str):
        parse_calls.append(path)
        return real_parse(path, session_id)

    monkeypatch.setattr(stats_mod, "_parse_transcript_file", spy_parse)

    sc = StatsCollector(cfg, now_fn=lambda: now_dt)

    # First run parses the 2 valid transcript files and writes persistent cache
    card_all = sc.collect_antigravity_card("all")
    assert len(parse_calls) == 2
    assert cfg.antigravity_stats.cache_file.is_file()

    rows = {r["label"]: r["value"] for r in card_all["rows"]}
    # Totals: input=4000 (1000+2000+1000), cache_read=10000 (3000+6000+1000), output=2000 (500+500+1000)
    # total=16000 -> 16.0K; read/write = 10000/4000 = 2.5x; read_per_output = 14000/2000 = 7.0x; hit = 10000/14000 = 71%
    assert card_all["badge"] == "2 oturum • Hit %71"
    assert rows["Favori Model"] == "gemini-4-neon-high"
    assert rows["Girdi (Uncached)"] == "4.0K"
    assert rows["Cache Read"] == "10.0K"
    assert rows["Çıktı (Output)"] == "2.0K"
    assert rows["Read / Write"] == "2.5x"
    assert rows["1M Çıktı / Okuma"] == "7.0x"
    assert rows["Toplam"] == "16.0K"

    # Second run (even from a brand-new StatsCollector instance!) reuses persistent cache -> 0 parses!
    sc2 = StatsCollector(cfg, now_fn=lambda: now_dt)
    card_7d = sc2.collect_antigravity_card("7d")
    assert len(parse_calls) == 2  # No re-parsing!
    rows_7d = {r["label"]: r["value"] for r in card_7d["rows"]}
    # In 7d range, the 10-day-old record is excluded: input=2000, cache_read=4000, output=1500, total=7500 -> 7.5K
    assert rows_7d["Toplam"] == "7.5K"


def test_zero_division_safety(tmp_path: Path):
    # All zeros
    m0 = compute_antigravity_metrics(0, 0, 0)
    assert m0["read_write"] == 0.0
    assert m0["hit_pct"] == 0.0
    assert m0["read_per_output"] == 0.0
    assert m0["total"] == 0

    # Zero input, non-zero cache_read, zero output
    m1 = compute_antigravity_metrics(0, 5000, 0)
    assert m1["read_write"] == 0.0
    assert m1["hit_pct"] == 100.0
    assert m1["read_per_output"] == 0.0

    # Empty directories produce valid zeroed cards without raising
    cfg = _make_cfg(tmp_path)
    sc = StatsCollector(cfg)
    result = sc.collect_stats("all")
    assert len(result["cards"]) == 2
    for card in result["cards"]:
        assert any(r["label"] == "Toplam" and r["value"] == "0" for r in card["rows"])
