"""Tests for Bearer auth, disabled public docs, per-IP rate limiting, and path traversal rejection."""

from __future__ import annotations

from pathlib import Path
from types import SimpleNamespace

from fastapi.testclient import TestClient

from vergil_server.app import create_app
from vergil_server.auth import AuthRateLimiter, extract_client_ip
from vergil_server.config import (
    AntigravityStatsConfig,
    DeepSeekConfig,
    RateLimitConfig,
    ServerConfig,
    VergilConfig,
)

TEST_TOKEN = "a" * 64


def _make_config(tmp_path: Path, max_failures: int = 3, lockout: int = 900) -> VergilConfig:
    projects_root = tmp_path / "projects"
    projects_root.mkdir(parents=True, exist_ok=True)
    proj = projects_root / "alpha"
    proj.mkdir()
    (proj / ".git").mkdir()

    return VergilConfig(
        server=ServerConfig(
            auth_token=TEST_TOKEN,
            allow_remote_stop=True,
            rate_limit=RateLimitConfig(
                max_auth_failures=max_failures,
                lockout_seconds=lockout,
            ),
        ),
        watch_roots=[projects_root],
        antigravity_stats=AntigravityStatsConfig(
            roots=[tmp_path / "brain"],
            cache_file=tmp_path / "cache" / "stats-cache.json",
        ),
        deepseek=DeepSeekConfig(
            usage_ledger_file=tmp_path / "cache" / "ledger.jsonl",
            daily_baseline_file=tmp_path / "cache" / "daily.json",
        ),
    )


def test_public_docs_disabled_and_all_routes_require_auth(tmp_path: Path):
    cfg = _make_config(tmp_path, max_failures=20)
    app = create_app(cfg)
    client = TestClient(app)

    # Every route including /api/v1/health must reject missing or bad token with 401
    for path in ("/api/v1/health", "/api/v1/overview", "/api/v1/projects/alpha", "/api/v1/stats"):
        r = client.get(path)
        assert r.status_code == 401
        assert r.json() == {"error": "unauthorized"}

    r_stop = client.post("/api/v1/projects/alpha/stop", json={"mode": "graceful"})
    assert r_stop.status_code == 401
    assert r_stop.json() == {"error": "unauthorized"}

    r_start = client.post("/api/v1/projects/alpha/start")
    assert r_start.status_code == 401
    assert r_start.json() == {"error": "unauthorized"}

    # Even with valid auth, public docs endpoints must not exist
    headers = {"Authorization": f"Bearer {TEST_TOKEN}"}
    for doc_path in ("/docs", "/redoc", "/openapi.json"):
        assert client.get(doc_path, headers=headers).status_code == 404


def test_placeholder_or_empty_token_fails_closed(tmp_path: Path):
    cfg = _make_config(tmp_path)
    cfg.server.auth_token = "REPLACE_WITH_VERGIL_INIT"
    client = TestClient(create_app(cfg))
    resp = client.get(
        "/api/v1/health",
        headers={"Authorization": "Bearer REPLACE_WITH_VERGIL_INIT"},
    )
    assert resp.status_code == 401


def test_rate_limit_lockout_and_expiry_per_ip(tmp_path: Path):
    now = [1000.0]
    limiter = AuthRateLimiter(max_failures=3, lockout_seconds=600, clock=lambda: now[0])
    cfg = _make_config(tmp_path, max_failures=3, lockout=600)
    client = TestClient(create_app(cfg, rate_limiter=limiter), client=("127.0.0.1", 50000))

    # 3 failures from forwarded IP 203.0.113.10 behind loopback proxy
    for _ in range(3):
        r = client.get(
            "/api/v1/health",
            headers={
                "Authorization": "Bearer wrong-token",
                "X-Forwarded-For": "203.0.113.10, 100.64.0.1",
            },
        )
        assert r.status_code == 401

    # 4th attempt from same IP is locked out with 429 (even with valid token during lockout)
    locked = client.get(
        "/api/v1/health",
        headers={
            "Authorization": f"Bearer {TEST_TOKEN}",
            "X-Forwarded-For": "203.0.113.10",
        },
    )
    assert locked.status_code == 429
    body = locked.json()
    assert body["error"] == "rate_limited"
    assert body["retry_after_sec"] == 600

    # Different forwarded client IP behind Tailscale Funnel is NOT locked out!
    other = client.get(
        "/api/v1/health",
        headers={
            "Authorization": f"Bearer {TEST_TOKEN}",
            "X-Forwarded-For": "198.51.100.25",
        },
    )
    assert other.status_code == 200
    assert other.json()["ok"] is True

    # After lockout expires, first IP can authenticate again
    now[0] += 601.0
    unlocked = client.get(
        "/api/v1/health",
        headers={
            "Authorization": f"Bearer {TEST_TOKEN}",
            "X-Forwarded-For": "203.0.113.10",
        },
    )
    assert unlocked.status_code == 200


def test_xff_ignored_when_peer_is_not_loopback():
    req_non_loopback = SimpleNamespace(
        client=SimpleNamespace(host="192.168.1.42"),
        headers={"x-forwarded-for": "203.0.113.99"},
    )
    assert extract_client_ip(req_non_loopback) == "192.168.1.42"

    req_ipv4_loopback = SimpleNamespace(
        client=SimpleNamespace(host="127.0.0.1"),
        headers={"x-forwarded-for": "203.0.113.99, 127.0.0.1"},
    )
    assert extract_client_ip(req_ipv4_loopback) == "203.0.113.99"

    req_ipv6_loopback = SimpleNamespace(
        client=SimpleNamespace(host="::1"),
        headers={"x-forwarded-for": "2001:db8::5"},
    )
    assert extract_client_ip(req_ipv6_loopback) == "2001:db8::5"


def test_path_traversal_and_raw_paths_rejected(tmp_path: Path):
    cfg = _make_config(tmp_path)
    # Create an outside directory sibling to projects root
    secret_dir = tmp_path / "outside_secret"
    secret_dir.mkdir()
    (secret_dir / ".git").mkdir()

    client = TestClient(create_app(cfg))
    headers = {"Authorization": f"Bearer {TEST_TOKEN}"}

    for bad_slug in (
        "..%2Foutside_secret",
        "..%5Coutside_secret",
        "%2e%2e",
        "alpha%2F..%2Foutside_secret",
        "C:%5CWindows",
        "outside_secret",
    ):
        resp = client.get(f"/api/v1/projects/{bad_slug}", headers=headers)
        assert resp.status_code in (400, 404), f"Unexpected {resp.status_code} for {bad_slug}"
        assert resp.json().get("slug") is None

        stop_resp = client.post(
            f"/api/v1/projects/{bad_slug}/stop",
            headers=headers,
            json={"mode": "graceful"},
        )
        assert stop_resp.status_code in (400, 404)

        start_resp = client.post(
            f"/api/v1/projects/{bad_slug}/start",
            headers=headers,
        )
        assert start_resp.status_code in (400, 403, 404)
