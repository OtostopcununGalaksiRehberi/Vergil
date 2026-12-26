"""FastAPI application factory and API v1 routes for Vergil PC backend."""

from __future__ import annotations

from collections.abc import Callable
from datetime import datetime
from typing import Literal

from fastapi import FastAPI, Query
from fastapi.responses import JSONResponse
from pydantic import BaseModel

from vergil_server import __version__
from vergil_server.auth import AuthRateLimiter, BearerAuthMiddleware
from vergil_server.collectors.projects import (
    InvalidSlugError,
    ProjectCollector,
    ProjectNotFoundError,
    StartActionError,
    StopActionError,
    local_now,
)
from vergil_server.collectors.quotas import QuotaCollector
from vergil_server.collectors.stats import VALID_RANGES, StatsCollector
from vergil_server.config import VergilConfig


class StopRequest(BaseModel):
    mode: Literal["graceful", "cancel_graceful", "force"]
    confirm_slug: str | None = None


def create_app(
    config: VergilConfig,
    *,
    project_collector: ProjectCollector | None = None,
    quota_collector: QuotaCollector | None = None,
    stats_collector: StatsCollector | None = None,
    rate_limiter: AuthRateLimiter | None = None,
    now_fn: Callable[[], datetime] = local_now,
) -> FastAPI:
    """Create the FastAPI application with public docs disabled and strict Bearer auth."""
    app = FastAPI(docs_url=None, redoc_url=None, openapi_url=None)

    limiter = rate_limiter or AuthRateLimiter(
        max_failures=config.server.rate_limit.max_auth_failures,
        lockout_seconds=config.server.rate_limit.lockout_seconds,
    )
    app.add_middleware(
        BearerAuthMiddleware,
        expected_token=config.server.auth_token,
        rate_limiter=limiter,
    )

    projects = project_collector or ProjectCollector(config, now_fn=now_fn)
    quotas = quota_collector or QuotaCollector(config, now_fn=now_fn)
    stats = stats_collector or StatsCollector(config, now_fn=now_fn)

    app.state.config = config
    app.state.rate_limiter = limiter
    app.state.project_collector = projects
    app.state.quota_collector = quotas
    app.state.stats_collector = stats

    @app.get("/api/v1/health")
    def get_health():
        return {
            "ok": True,
            "version": __version__,
            "server_time": now_fn().isoformat(timespec="seconds"),
            "allow_remote_stop": config.server.allow_remote_stop,
        }

    @app.get("/api/v1/overview")
    def get_overview():
        return {
            "generated_at": now_fn().isoformat(timespec="seconds"),
            "quotas": quotas.collect_all(),
            "projects": projects.list_overview(),
        }

    @app.get("/api/v1/projects/{slug}")
    def get_project_detail(slug: str):
        try:
            return projects.get_detail(slug)
        except InvalidSlugError as exc:
            return JSONResponse(
                status_code=400,
                content={"error": "invalid_slug", "detail": str(exc)},
            )
        except ProjectNotFoundError as exc:
            return JSONResponse(
                status_code=404,
                content={"error": "project_not_found", "detail": str(exc)},
            )

    @app.post("/api/v1/projects/{slug}/stop")
    def post_project_stop(slug: str, body: StopRequest):
        try:
            return projects.execute_stop(
                slug=slug,
                mode=body.mode,
                confirm_slug=body.confirm_slug,
            )
        except InvalidSlugError as exc:
            return JSONResponse(
                status_code=400,
                content={"error": "invalid_slug", "detail": str(exc)},
            )
        except ProjectNotFoundError as exc:
            return JSONResponse(
                status_code=404,
                content={"error": "project_not_found", "detail": str(exc)},
            )
        except StopActionError as exc:
            return JSONResponse(
                status_code=exc.status_code,
                content={"error": exc.error, "detail": exc.detail},
            )

    @app.post("/api/v1/projects/{slug}/start")
    def post_project_start(slug: str):
        try:
            return projects.execute_start(slug=slug)
        except InvalidSlugError as exc:
            return JSONResponse(
                status_code=400,
                content={"error": "invalid_slug", "detail": str(exc)},
            )
        except ProjectNotFoundError as exc:
            return JSONResponse(
                status_code=404,
                content={"error": "project_not_found", "detail": str(exc)},
            )
        except StartActionError as exc:
            return JSONResponse(
                status_code=exc.status_code,
                content={"error": exc.error, "detail": exc.detail},
            )

    @app.get("/api/v1/stats")
    def get_stats(range: str = Query(default="all")):  # noqa: A002
        if range not in VALID_RANGES:
            return JSONResponse(
                status_code=400,
                content={
                    "error": "invalid_range",
                    "detail": "range must be one of: 7d, 30d, all",
                },
            )
        return stats.collect_stats(range_str=range)

    return app
