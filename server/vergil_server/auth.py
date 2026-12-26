"""Bearer token verification and per-IP auth failure rate limiting."""

from __future__ import annotations

import hmac
import math
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass

from fastapi import Request
from fastapi.responses import JSONResponse
from starlette.middleware.base import BaseHTTPMiddleware

LOOPBACK_HOSTS = frozenset({"127.0.0.1", "::1"})
PLACEHOLDER_TOKEN = "REPLACE_WITH_VERGIL_INIT"


@dataclass
class _ClientRecord:
    failures: int = 0
    locked_until: float = 0.0


class AuthRateLimiter:
    """Per-IP failure counter with lockout window."""

    def __init__(
        self,
        max_failures: int = 5,
        lockout_seconds: int = 900,
        clock: Callable[[], float] | None = None,
    ) -> None:
        self.max_failures = max(1, max_failures)
        self.lockout_seconds = max(1, lockout_seconds)
        self._clock = clock or time.monotonic
        self._lock = threading.Lock()
        self._records: dict[str, _ClientRecord] = {}

    def check_locked(self, client_ip: str) -> int | None:
        """Return remaining lockout seconds if locked, else None."""
        now = self._clock()
        with self._lock:
            rec = self._records.get(client_ip)
            if rec is None:
                return None
            if rec.locked_until > now:
                return max(1, math.ceil(rec.locked_until - now))
            if rec.locked_until > 0.0:
                # Lockout expired; reset record.
                del self._records[client_ip]
            return None

    def record_failure(self, client_ip: str) -> int | None:
        """Record an auth failure. Returns retry_after_sec if lockout just triggered."""
        now = self._clock()
        with self._lock:
            rec = self._records.get(client_ip)
            if rec is None or (rec.locked_until > 0.0 and rec.locked_until <= now):
                rec = _ClientRecord()
                self._records[client_ip] = rec
            rec.failures += 1
            if rec.failures >= self.max_failures:
                rec.locked_until = now + self.lockout_seconds
                return self.lockout_seconds
            return None

    def record_success(self, client_ip: str) -> None:
        """Clear failure count after a successful authentication."""
        with self._lock:
            self._records.pop(client_ip, None)


def extract_client_ip(request: Request) -> str:
    """Resolve client IP. Reads X-Forwarded-For ONLY when peer is loopback (127.0.0.1 or ::1)."""
    peer = request.client.host if request.client and request.client.host else "unknown"
    if peer in LOOPBACK_HOSTS:
        xff = request.headers.get("x-forwarded-for", "")
        if xff:
            first_hop = xff.split(",")[0].strip()
            if first_hop:
                return first_hop
    return peer


def verify_bearer_token(auth_header: str | None, expected_token: str) -> bool:
    """Verify Authorization: Bearer <token> using constant-time hmac.compare_digest."""
    if not expected_token or expected_token == PLACEHOLDER_TOKEN:
        return False
    if not auth_header:
        return False
    scheme, _, token = auth_header.partition(" ")
    if scheme.lower() != "bearer" or not token:
        return False
    return hmac.compare_digest(token.encode("utf-8"), expected_token.encode("utf-8"))


class BearerAuthMiddleware(BaseHTTPMiddleware):
    """Enforces Bearer authentication and per-IP rate limiting on every route."""

    def __init__(
        self,
        app,
        expected_token: str,
        rate_limiter: AuthRateLimiter,
    ) -> None:
        super().__init__(app)
        self._expected_token = expected_token
        self._rate_limiter = rate_limiter

    async def dispatch(self, request: Request, call_next):
        client_ip = extract_client_ip(request)

        retry_after = self._rate_limiter.check_locked(client_ip)
        if retry_after is not None:
            return JSONResponse(
                status_code=429,
                content={"error": "rate_limited", "retry_after_sec": retry_after},
                headers={"Retry-After": str(retry_after)},
            )

        auth_header = request.headers.get("authorization")
        if not verify_bearer_token(auth_header, self._expected_token):
            self._rate_limiter.record_failure(client_ip)
            return JSONResponse(
                status_code=401,
                content={"error": "unauthorized"},
            )

        self._rate_limiter.record_success(client_ip)
        return await call_next(request)
