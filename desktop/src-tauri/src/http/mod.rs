//! Axum HTTP API v1 router and background server for Vergil Desktop.
//!
//! Public OpenAPI/Swagger documentation is intentionally omitted.
//! Every route passes through the Bearer Auth + Rate-Limit middleware.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderName, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Local, SecondsFormat};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

pub const MAX_REQUEST_BODY_BYTES: usize = 16 * 1024;
pub const MAX_CONCURRENT_REQUESTS: usize = 64;

use crate::auth::{auth_middleware, AuthRateLimiter, AuthState};
use crate::collectors::projects::{ProjectCollector, ProjectError, ProjectOverviewItem};
use crate::collectors::quotas::{QuotaCollector, QuotaItem};
use crate::collectors::stats::{StatsCollector, StatsError};
use crate::config::VergilConfig;

pub type NowFn = Arc<dyn Fn() -> DateTime<Local> + Send + Sync>;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<VergilConfig>,
    pub auth: AuthState,
    pub projects: Arc<ProjectCollector>,
    pub quotas: Arc<QuotaCollector>,
    pub stats: Arc<StatsCollector>,
    pub now_fn: NowFn,
}

impl AppState {
    pub fn from_config(config: VergilConfig) -> Self {
        let rate_limiter = AuthRateLimiter::new(
            config.server.rate_limit.max_auth_failures,
            config.server.rate_limit.lockout_seconds,
        );
        Self::with_components(config, rate_limiter, Arc::new(Local::now))
    }

    pub fn with_components(
        config: VergilConfig,
        rate_limiter: AuthRateLimiter,
        now_fn: NowFn,
    ) -> Self {
        let config_arc = Arc::new(config);
        let projects = Arc::new(ProjectCollector::new(
            Arc::clone(&config_arc),
            Arc::clone(&now_fn),
        ));
        Self::with_project_collector(config_arc, rate_limiter, projects, now_fn)
    }

    pub fn with_project_collector(
        config: Arc<VergilConfig>,
        rate_limiter: AuthRateLimiter,
        projects: Arc<ProjectCollector>,
        now_fn: NowFn,
    ) -> Self {
        let quotas = Arc::new(QuotaCollector::new(
            Arc::clone(&config),
            Arc::clone(&now_fn),
        ));
        let stats = Arc::new(StatsCollector::new(
            Arc::clone(&config),
            Arc::clone(&now_fn),
        ));
        Self::with_collectors(config, rate_limiter, projects, quotas, stats, now_fn)
    }

    pub fn with_collectors(
        config: Arc<VergilConfig>,
        rate_limiter: AuthRateLimiter,
        projects: Arc<ProjectCollector>,
        quotas: Arc<QuotaCollector>,
        stats: Arc<StatsCollector>,
        now_fn: NowFn,
    ) -> Self {
        let auth = AuthState::with_options(
            config.server.auth_token.clone(),
            rate_limiter,
            config.server.path_prefix.clone(),
            config.server.stealth_mode,
        );
        Self {
            config,
            auth,
            projects,
            quotas,
            stats,
            now_fn,
        }
    }
}

#[derive(Serialize)]
pub struct HealthResponse {
    pub ok: bool,
    pub version: &'static str,
    pub server_time: String,
    pub allow_remote_stop: bool,
}

#[derive(Serialize)]
pub struct OverviewResponse {
    pub generated_at: String,
    pub quotas: Vec<QuotaItem>,
    pub projects: Vec<ProjectOverviewItem>,
}

/// Build the API v1 `/api/v1/health` payload from shared [`AppState`].
pub fn build_health_response(state: &AppState) -> HealthResponse {
    let now = (state.now_fn)();
    HealthResponse {
        ok: true,
        version: env!("CARGO_PKG_VERSION"),
        server_time: now.to_rfc3339_opts(SecondsFormat::Secs, false),
        allow_remote_stop: state.config.server.allow_remote_stop,
    }
}

/// Collect the API v1 `/api/v1/overview` payload from shared [`AppState`].
pub async fn collect_overview_response(state: &AppState) -> Result<OverviewResponse, String> {
    let quotas = Arc::clone(&state.quotas);
    let projects = Arc::clone(&state.projects);
    let now_fn = Arc::clone(&state.now_fn);

    tokio::task::spawn_blocking(move || {
        let quota_items = quotas.collect_all();
        let project_items = projects.list_overview();
        OverviewResponse {
            generated_at: (now_fn)().to_rfc3339_opts(SecondsFormat::Secs, false),
            quotas: quota_items,
            projects: project_items,
        }
    })
    .await
    .map_err(|join_err| format!("Overview collector task failed: {join_err}"))
}

#[derive(Deserialize)]
struct StatsQuery {
    #[serde(default)]
    range: Option<String>,
}

#[derive(Serialize)]
struct ErrorBody {
    error: &'static str,
    detail: String,
}

#[derive(Deserialize)]
struct StopRequest {
    mode: String,
    #[serde(default)]
    confirm_slug: Option<String>,
}

fn project_error_response(err: ProjectError) -> Response {
    let status =
        StatusCode::from_u16(err.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        status,
        Json(ErrorBody {
            error: err.error_code(),
            detail: err.detail().to_string(),
        }),
    )
        .into_response()
}

async fn get_health(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(build_health_response(&state))
}

async fn get_overview(State(state): State<AppState>) -> Response {
    match collect_overview_response(&state).await {
        Ok(overview) => (StatusCode::OK, Json(overview)).into_response(),
        Err(detail) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorBody {
                error: "internal_error",
                detail,
            }),
        )
            .into_response(),
    }
}

async fn get_project_detail(
    State(state): State<AppState>,
    AxumPath(slug): AxumPath<String>,
) -> Response {
    let projects = Arc::clone(&state.projects);
    match tokio::task::spawn_blocking(move || projects.get_detail(&slug)).await {
        Ok(Ok(detail)) => (StatusCode::OK, Json(detail)).into_response(),
        Ok(Err(err)) => project_error_response(err),
        Err(join_err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorBody {
                error: "internal_error",
                detail: format!("Collector task failed: {join_err}"),
            }),
        )
            .into_response(),
    }
}

async fn post_project_stop(
    State(state): State<AppState>,
    AxumPath(slug): AxumPath<String>,
    payload: Result<Json<StopRequest>, JsonRejection>,
) -> Response {
    let Json(body) = match payload {
        Ok(json) => json,
        Err(rejection) => {
            let status = if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
                StatusCode::PAYLOAD_TOO_LARGE
            } else {
                StatusCode::BAD_REQUEST
            };
            let error = if status == StatusCode::PAYLOAD_TOO_LARGE {
                "payload_too_large"
            } else {
                "invalid_request"
            };
            return (
                status,
                Json(ErrorBody {
                    error,
                    detail: rejection.body_text(),
                }),
            )
                .into_response();
        }
    };

    let projects = Arc::clone(&state.projects);
    match tokio::task::spawn_blocking(move || {
        projects.execute_stop(&slug, &body.mode, body.confirm_slug.as_deref())
    })
    .await
    {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err(err)) => project_error_response(err),
        Err(join_err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorBody {
                error: "internal_error",
                detail: format!("Stop action task failed: {join_err}"),
            }),
        )
            .into_response(),
    }
}

async fn post_project_start(
    State(state): State<AppState>,
    AxumPath(slug): AxumPath<String>,
) -> Response {
    let projects = Arc::clone(&state.projects);
    match tokio::task::spawn_blocking(move || projects.execute_start(&slug)).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err(err)) => project_error_response(err),
        Err(join_err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorBody {
                error: "internal_error",
                detail: format!("Start action task failed: {join_err}"),
            }),
        )
            .into_response(),
    }
}

async fn get_stats(
    State(state): State<AppState>,
    Query(query): Query<StatsQuery>,
) -> Response {
    let range = query.range.unwrap_or_else(|| "all".to_string());
    let stats = Arc::clone(&state.stats);

    match tokio::task::spawn_blocking(move || stats.collect_stats(&range)).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err(StatsError::InvalidRange)) => (
            StatusCode::BAD_REQUEST,
            Json(ErrorBody {
                error: "invalid_range",
                detail: StatsError::InvalidRange.to_string(),
            }),
        )
            .into_response(),
        Err(join_err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorBody {
                error: "internal_error",
                detail: format!("Stats collector task failed: {join_err}"),
            }),
        )
            .into_response(),
    }
}

#[derive(Clone)]
struct ConcurrencyLimitState {
    semaphore: Arc<Semaphore>,
    stealth_mode: bool,
}

async fn stealth_fallback() -> StatusCode {
    StatusCode::NOT_FOUND
}

async fn concurrency_limit_middleware(
    State(limit): State<ConcurrencyLimitState>,
    request: Request,
    next: Next,
) -> Response {
    let Ok(_permit) = Arc::clone(&limit.semaphore).try_acquire_owned() else {
        if limit.stealth_mode {
            return StatusCode::NOT_FOUND.into_response();
        }
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    next.run(request).await
}

async fn security_headers_middleware(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static("noindex, nofollow"),
    );
    response
}

/// Build the Axum API v1 router with optional secret path nesting, silent fallbacks,
/// body/concurrency limits, Bearer Auth + Rate-Limit middleware, and security headers.
pub fn build_router(state: AppState) -> Router {
    let auth_state = state.auth.clone();
    let path_prefix = state.config.server.path_prefix.clone();
    let concurrency_state = ConcurrencyLimitState {
        semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_REQUESTS)),
        stealth_mode: state.config.server.stealth_mode,
    };

    let api_router = Router::new()
        .route("/api/v1/health", get(get_health))
        .route("/api/v1/overview", get(get_overview))
        .route("/api/v1/projects/{slug}", get(get_project_detail))
        .route("/api/v1/projects/{slug}/stop", post(post_project_stop))
        .route("/api/v1/projects/{slug}/start", post(post_project_start))
        .route("/api/v1/stats", get(get_stats))
        .fallback(stealth_fallback)
        .method_not_allowed_fallback(stealth_fallback)
        .with_state(state);

    let routed = if path_prefix.is_empty() {
        api_router
    } else {
        Router::new()
            .nest(&path_prefix, api_router)
            .fallback(stealth_fallback)
            .method_not_allowed_fallback(stealth_fallback)
    };

    routed
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
        .layer(middleware::from_fn_with_state(auth_state, auth_middleware))
        .layer(middleware::from_fn_with_state(
            concurrency_state,
            concurrency_limit_middleware,
        ))
        .layer(middleware::from_fn(security_headers_middleware))
}

/// Bind and serve the Vergil HTTP API using `ConnectInfo<SocketAddr>` for peer IP resolution.
pub async fn serve(config: VergilConfig) -> Result<(), std::io::Error> {
    serve_state(AppState::from_config(config)).await
}

/// Bind and serve using a pre-built shared [`AppState`].
pub async fn serve_state(state: AppState) -> Result<(), std::io::Error> {
    let bind_addr = format!("{}:{}", state.config.server.host, state.config.server.port);
    let listener = TcpListener::bind(&bind_addr).await?;
    let router = build_router(state);
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

/// Bind to the configured host/port and serve using a pre-built shared [`AppState`]
/// until `shutdown` resolves.
pub async fn serve_state_with_shutdown(
    state: AppState,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<(), std::io::Error> {
    let bind_addr = format!("{}:{}", state.config.server.host, state.config.server.port);
    let listener = TcpListener::bind(&bind_addr).await?;
    let router = build_router(state);
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

/// Bind and serve with an explicit shutdown signal (useful for lifecycle management and tests).
pub async fn serve_with_shutdown<F>(
    listener: TcpListener,
    state: AppState,
    shutdown: F,
) -> Result<(), std::io::Error>
where
    F: Future<Output = ()> + Send + 'static,
{
    let router = build_router(state);
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::{header, Method, Request};
    use chrono::FixedOffset;
    use http_body_util::BodyExt;
    use serde_json::Value as JsonValue;
    use tower::ServiceExt;

    use crate::auth::PLACEHOLDER_TOKEN;
    use crate::config::RateLimitConfig;

    fn test_config(token: &str, max_failures: usize, lockout_seconds: u64) -> VergilConfig {
        let mut cfg = VergilConfig::default();
        cfg.server.auth_token = token.to_string();
        cfg.server.stealth_mode = false;
        cfg.server.allow_remote_stop = true;
        cfg.server.rate_limit = RateLimitConfig {
            max_auth_failures: max_failures,
            lockout_seconds,
        };
        cfg
    }

    async fn send(
        app: &Router,
        method: Method,
        uri: &str,
        peer: SocketAddr,
        auth_header: Option<&str>,
        xff: Option<&str>,
    ) -> (StatusCode, axum::http::HeaderMap, JsonValue) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(auth) = auth_header {
            builder = builder.header(header::AUTHORIZATION, auth);
        }
        if let Some(forwarded) = xff {
            builder = builder.header("x-forwarded-for", forwarded);
        }
        let mut req = builder.body(Body::empty()).expect("build request");
        req.extensions_mut().insert(ConnectInfo(peer));

        let resp = app.clone().oneshot(req).await.expect("oneshot");
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await.expect("body").to_bytes();
        let json: JsonValue = serde_json::from_slice(&bytes).expect("json body");
        (status, headers, json)
    }

    #[tokio::test]
    async fn health_endpoint_contract_and_valid_token() {
        let cfg = test_config("super-secret-token", 5, 900);
        let fixed_tz = FixedOffset::east_opt(3 * 3600).unwrap();
        let fixed_dt = chrono::DateTime::parse_from_rfc3339("2026-12-26T21:10:00+03:00")
            .unwrap()
            .with_timezone(&fixed_tz)
            .with_timezone(&Local);
        let state = AppState::with_components(
            cfg,
            AuthRateLimiter::new(5, 900),
            Arc::new(move || fixed_dt),
        );
        let app = build_router(state);
        let peer: SocketAddr = "127.0.0.1:40000".parse().unwrap();

        let (status, _, body) = send(
            &app,
            Method::GET,
            "/api/v1/health",
            peer,
            Some("Bearer super-secret-token"),
            None,
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["ok"], JsonValue::Bool(true));
        assert_eq!(body["version"], JsonValue::String(env!("CARGO_PKG_VERSION").to_string()));
        assert_eq!(body["allow_remote_stop"], JsonValue::Bool(true));

        let server_time = body["server_time"].as_str().expect("server_time string");
        // Must parse as valid RFC 3339 / ISO-8601 with timezone offset and second precision
        chrono::DateTime::parse_from_rfc3339(server_time).expect("valid ISO-8601+offset");
        assert!(!server_time.contains('.'), "expected seconds precision: {server_time}");
    }

    #[tokio::test]
    async fn rejects_missing_invalid_and_placeholder_tokens() {
        let peer: SocketAddr = "127.0.0.1:40001".parse().unwrap();

        // Missing & invalid token against real expected token
        let app = build_router(AppState::from_config(test_config("valid-token", 5, 900)));
        let (status, _, body) = send(&app, Method::GET, "/api/v1/health", peer, None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body, serde_json::json!({"error": "unauthorized"}));

        let (status, _, body) = send(
            &app,
            Method::GET,
            "/api/v1/health",
            peer,
            Some("Bearer wrong-token"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body, serde_json::json!({"error": "unauthorized"}));

        // Placeholder token must always be rejected even when matched verbatim
        let placeholder_app =
            build_router(AppState::from_config(test_config(PLACEHOLDER_TOKEN, 5, 900)));
        let (status, _, body) = send(
            &placeholder_app,
            Method::GET,
            "/api/v1/health",
            peer,
            Some(&format!("Bearer {PLACEHOLDER_TOKEN}")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body, serde_json::json!({"error": "unauthorized"}));

        // Empty token must always be rejected
        let empty_app = build_router(AppState::from_config(test_config("", 5, 900)));
        let (status, _, body) =
            send(&empty_app, Method::GET, "/api/v1/health", peer, Some("Bearer "), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body, serde_json::json!({"error": "unauthorized"}));
    }

    #[tokio::test]
    async fn rate_limit_lockout_retry_after_expiry_and_success_reset() {
        let now_secs = Arc::new(AtomicU64::new(1000));
        let clock_ref = Arc::clone(&now_secs);
        let limiter = AuthRateLimiter::with_clock(3, 120, move || {
            clock_ref.load(Ordering::Relaxed) as f64
        });
        let cfg = test_config("good-token", 3, 120);
        let state = AppState::with_components(cfg, limiter, Arc::new(Local::now));
        let app = build_router(state);
        let peer: SocketAddr = "198.51.100.42:50000".parse().unwrap();

        // 2 failures, then a valid request resets the counter
        for _ in 0..2 {
            let (status, _, _) = send(
                &app,
                Method::GET,
                "/api/v1/health",
                peer,
                Some("Bearer bad"),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        let (status, _, _) = send(
            &app,
            Method::GET,
            "/api/v1/health",
            peer,
            Some("Bearer good-token"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Now 3 consecutive failures trigger lockout
        for _ in 0..3 {
            let (status, _, body) = send(
                &app,
                Method::GET,
                "/api/v1/health",
                peer,
                Some("Bearer bad"),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(body, serde_json::json!({"error": "unauthorized"}));
        }

        // Next request (even with valid token) gets 429 + Retry-After header
        now_secs.store(1015, Ordering::Relaxed);
        let (status, headers, body) = send(
            &app,
            Method::GET,
            "/api/v1/health",
            peer,
            Some("Bearer good-token"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            headers.get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()),
            Some("105")
        );
        assert_eq!(
            body,
            serde_json::json!({"error": "rate_limited", "retry_after_sec": 105})
        );

        // After lockout duration expires, valid request succeeds again
        now_secs.store(1120, Ordering::Relaxed);
        let (status, _, _) = send(
            &app,
            Method::GET,
            "/api/v1/health",
            peer,
            Some("Bearer good-token"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn xff_isolation_for_loopback_vs_non_loopback_peers() {
        let cfg = test_config("good-token", 2, 300);
        let app = build_router(AppState::from_config(cfg));

        let loopback: SocketAddr = "127.0.0.1:41000".parse().unwrap();
        let non_loopback: SocketAddr = "203.0.113.5:41001".parse().unwrap();

        // Loopback peer trusts rightmost X-Forwarded-For IP: lock out client A without affecting client B
        for _ in 0..2 {
            let (status, _, _) = send(
                &app,
                Method::GET,
                "/api/v1/health",
                loopback,
                Some("Bearer bad"),
                Some("1.2.3.4, 100.64.1.1"),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        let (status, _, _) = send(
            &app,
            Method::GET,
            "/api/v1/health",
            loopback,
            Some("Bearer good-token"),
            Some("100.64.1.1"),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

        // Different XFF IP behind loopback is NOT locked
        let (status, _, _) = send(
            &app,
            Method::GET,
            "/api/v1/health",
            loopback,
            Some("Bearer good-token"),
            Some("100.64.1.2"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Non-loopback peer CANNOT spoof X-Forwarded-For to bypass rate limiting
        let (status, _, _) = send(
            &app,
            Method::GET,
            "/api/v1/health",
            non_loopback,
            Some("Bearer bad"),
            Some("10.0.0.1"),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let (status, _, _) = send(
            &app,
            Method::GET,
            "/api/v1/health",
            non_loopback,
            Some("Bearer bad"),
            Some("10.0.0.2"),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let (status, _, _) = send(
            &app,
            Method::GET,
            "/api/v1/health",
            non_loopback,
            Some("Bearer good-token"),
            Some("10.0.0.3"),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

        // IPv6 loopback (::1) also trusts X-Forwarded-For first hop
        let v6_loopback: SocketAddr = "[::1]:41002".parse().unwrap();
        let (status, _, _) = send(
            &app,
            Method::GET,
            "/api/v1/health",
            v6_loopback,
            Some("Bearer good-token"),
            Some("100.64.1.1"),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn public_openapi_docs_are_disabled_and_behind_auth() {
        let cfg = test_config("good-token", 5, 900);
        let app = build_router(AppState::from_config(cfg));
        let peer: SocketAddr = "127.0.0.1:42005".parse().unwrap();

        for path in ["/docs", "/redoc", "/openapi.json"] {
            // Unauthenticated -> 401
            let mut req = Request::builder()
                .method(Method::GET)
                .uri(path)
                .body(Body::empty())
                .unwrap();
            req.extensions_mut().insert(ConnectInfo(peer));
            let resp = app.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{path} must be behind auth");

            // Authenticated -> 404 (no OpenAPI/Swagger routes registered)
            let mut req = Request::builder()
                .method(Method::GET)
                .uri(path)
                .header(header::AUTHORIZATION, "Bearer good-token")
                .body(Body::empty())
                .unwrap();
            req.extensions_mut().insert(ConnectInfo(peer));
            let resp = app.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{path} must not exist");
        }
    }

    async fn send_json(
        app: &Router,
        method: Method,
        uri: &str,
        peer: SocketAddr,
        auth_header: Option<&str>,
        json_body: Option<JsonValue>,
    ) -> (StatusCode, axum::http::HeaderMap, JsonValue) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(auth) = auth_header {
            builder = builder.header(header::AUTHORIZATION, auth);
        }
        let body = if let Some(val) = json_body {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&val).expect("serialize body"))
        } else {
            Body::empty()
        };
        let mut req = builder.body(body).expect("build request");
        req.extensions_mut().insert(ConnectInfo(peer));

        let resp = app.clone().oneshot(req).await.expect("oneshot");
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await.expect("body").to_bytes();
        let json: JsonValue = serde_json::from_slice(&bytes).expect("json body");
        (status, headers, json)
    }

    #[tokio::test]
    async fn stub_and_project_routes_require_auth_and_are_wired() {
        use std::fs;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let brain = tmp.path().join("brain");
        fs::create_dir_all(&brain).unwrap();

        let mut cfg = test_config("good-token", 5, 900);
        cfg.antigravity_stats.roots = vec![brain];
        cfg.antigravity_stats.cache_file = tmp.path().join("stats-cache.json");
        cfg.deepseek.daily_baseline_file = tmp.path().join("deepseek-daily.json");
        cfg.deepseek.usage_ledger_file = tmp.path().join("usage-ledger.jsonl");
        let cfg_arc = Arc::new(cfg);

        let now_dt = chrono::DateTime::parse_from_rfc3339("2026-12-26T21:10:00+03:00")
            .unwrap()
            .with_timezone(&Local);
        let now_fn: NowFn = Arc::new(move || now_dt);

        let projects = Arc::new(ProjectCollector::new(Arc::clone(&cfg_arc), Arc::clone(&now_fn)));
        let quotas = Arc::new(QuotaCollector::with_hooks(
            Arc::clone(&cfg_arc),
            Arc::new(|| 0.0),
            Arc::clone(&now_fn),
            Arc::new(|| Err("mocked offline".to_string())),
            Arc::new(|_| Err("mocked offline".to_string())),
            Arc::new(|_| None),
        ));
        let stats = Arc::new(StatsCollector::new(Arc::clone(&cfg_arc), Arc::clone(&now_fn)));
        let state = AppState::with_collectors(
            cfg_arc,
            AuthRateLimiter::new(5, 900),
            projects,
            quotas,
            stats,
            now_fn,
        );
        let app = build_router(state);
        let peer: SocketAddr = "127.0.0.1:42000".parse().unwrap();

        for (method, uri) in [
            (Method::GET, "/api/v1/overview"),
            (Method::GET, "/api/v1/stats"),
        ] {
            let (unauth_status, _, _) =
                send(&app, method.clone(), uri, peer, None, None).await;
            assert_eq!(unauth_status, StatusCode::UNAUTHORIZED, "{uri} must require auth");

            let (auth_status, _, _) = send(
                &app,
                method,
                uri,
                peer,
                Some("Bearer good-token"),
                None,
            )
            .await;
            assert_eq!(
                auth_status,
                StatusCode::OK,
                "{uri} should respond 200 OK once authenticated"
            );
        }

        // Project routes also require auth
        for (method, uri) in [
            (Method::GET, "/api/v1/projects/demo-app"),
            (Method::POST, "/api/v1/projects/demo-app/stop"),
            (Method::POST, "/api/v1/projects/demo-app/start"),
        ] {
            let (unauth_status, _, _) =
                send(&app, method, uri, peer, None, None).await;
            assert_eq!(unauth_status, StatusCode::UNAUTHORIZED, "{uri} must require auth");
        }
    }

    #[tokio::test]
    async fn overview_and_stats_http_endpoints_contract_and_errors() {
        use std::fs;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        fs::create_dir_all(watch.join("demo-app").join(".git")).unwrap();
        fs::write(
            watch.join("demo-app").join("sprint-status.yaml"),
            "development_status:\n  1-1-setup: done\n  1-2-api: backlog\n",
        )
        .unwrap();

        let brain = tmp.path().join("brain");
        let sess = brain.join("sess-1").join(".system_generated").join("logs");
        fs::create_dir_all(&sess).unwrap();
        fs::write(
            sess.join("transcript_full.jsonl"),
            concat!(
                r#"{"response_id":"r1","created_at":"2026-12-25T10:00:00+03:00","model":"gemini-4-neon-high","input_tokens":1000,"cache_read_tokens":3000,"output_tokens":500}"#,
                "\n",
                r#"{"response_id":"r2","created_at":"2026-12-10T10:00:00+03:00","model":"gemini-4-neon-high","input_tokens":2000,"cache_read_tokens":6000,"output_tokens":1000}"#,
                "\n",
                r#"{"response_id":"r3","created_at":"2026-11-01T10:00:00+03:00","model":"old-model","input_tokens":10000,"cache_read_tokens":0,"output_tokens":1000}"#,
                "\n",
            ),
        )
        .unwrap();

        let ledger = tmp.path().join("usage-ledger.jsonl");
        fs::write(
            &ledger,
            r#"{"timestamp":"2026-12-26T10:00:00+03:00","model":"deepseek-chat","cache_hit_tokens":74000,"cache_miss_tokens":26000,"output_tokens":10000,"cost_usd":0.42}"#,
        )
        .unwrap();

        let mut cfg = test_config("good-token", 5, 900);
        cfg.watch_roots = vec![watch];
        cfg.antigravity_stats.roots = vec![brain];
        cfg.antigravity_stats.cache_file = tmp.path().join("stats-cache.json");
        cfg.deepseek.daily_baseline_file = tmp.path().join("deepseek-daily.json");
        cfg.deepseek.usage_ledger_file = ledger;
        let cfg_arc = Arc::new(cfg);

        let now_dt = chrono::DateTime::parse_from_rfc3339("2026-12-26T21:10:00+03:00")
            .unwrap()
            .with_timezone(&Local);
        let now_fn: NowFn = Arc::new(move || now_dt);

        let projects = Arc::new(ProjectCollector::new(Arc::clone(&cfg_arc), Arc::clone(&now_fn)));
        let quotas = Arc::new(QuotaCollector::with_hooks(
            Arc::clone(&cfg_arc),
            Arc::new(|| 10.0),
            Arc::clone(&now_fn),
            Arc::new(|| {
                Ok(concat!(
                    "Gemini Models Five Hour Limit Remaining 78% 2026-12-26T14:20:00\n",
                    "Gemini Models Weekly Limit Remaining 89% 2026-12-30T10:00:00\n",
                )
                .to_string())
            }),
            Arc::new(|_| Ok(4.82)),
            Arc::new(|_| Some("sk-mock".to_string())),
        ));
        let stats = Arc::new(StatsCollector::new(Arc::clone(&cfg_arc), Arc::clone(&now_fn)));
        let state = AppState::with_collectors(
            cfg_arc,
            AuthRateLimiter::new(5, 900),
            projects,
            quotas,
            stats,
            now_fn,
        );
        let app = build_router(state);
        let peer: SocketAddr = "127.0.0.1:42012".parse().unwrap();
        let auth = Some("Bearer good-token");

        // GET /api/v1/overview schema validation (dual_bar + metric + projects)
        let (status, _, ov) = send(&app, Method::GET, "/api/v1/overview", peer, auth, None).await;
        assert_eq!(status, StatusCode::OK);
        let gen_at = ov["generated_at"].as_str().expect("generated_at");
        chrono::DateTime::parse_from_rfc3339(gen_at).expect("valid RFC3339");

        let quota_arr = ov["quotas"].as_array().expect("quotas array");
        assert_eq!(quota_arr.len(), 2);

        let gem = &quota_arr[0];
        assert_eq!(gem["id"], "agy_gemini");
        assert_eq!(gem["kind"], "dual_bar");
        assert_eq!(gem["primary"]["tag"], "5s");
        assert_eq!(gem["primary"]["percent"], 78);
        assert_eq!(gem["secondary"]["tag"], "Hf");
        assert_eq!(gem["secondary"]["percent"], 89);
        assert!(gem["value"].is_null());
        assert!(gem["subtext"].is_null());
        assert_eq!(gem["widget_text"], "Gem 5s: 78%  Hf: 89% | 14:20");

        let ds = &quota_arr[1];
        assert_eq!(ds["id"], "deepseek_api");
        assert_eq!(ds["kind"], "metric");
        assert!(ds["primary"].is_null());
        assert!(ds["secondary"].is_null());
        assert_eq!(ds["value"], "$4.82 • Bugün $0.00");
        assert_eq!(ds["subtext"], "Cache Hit %74 • 110K token");
        assert_eq!(ds["widget_text"], "DS: $4.82 • Hit %74");

        let proj_arr = ov["projects"].as_array().expect("projects array");
        assert_eq!(proj_arr.len(), 1);
        assert_eq!(proj_arr[0]["slug"], "demo-app");
        assert_eq!(proj_arr[0]["bmad_done"], 1);
        assert_eq!(proj_arr[0]["bmad_total"], 2);

        // GET /api/v1/stats default ("all")
        let (status, _, s_default) =
            send(&app, Method::GET, "/api/v1/stats", peer, auth, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(s_default["range"], "all");
        assert_eq!(s_default["note"], "Bu PC üzerindeki yerel kayıtlar");
        assert_eq!(s_default["cards"].as_array().unwrap().len(), 2);
        assert_eq!(s_default["cards"][0]["id"], "antigravity");
        assert_eq!(s_default["cards"][0]["title"], "ANTIGRAVITY");
        assert_eq!(s_default["cards"][0]["rows"].as_array().unwrap().len(), 7);
        assert_eq!(s_default["cards"][0]["rows"][6]["value"], "24.5K");
        assert_eq!(s_default["cards"][1]["id"], "deepseek_api");
        assert_eq!(s_default["cards"][1]["title"], "DEEPSEEK API");
        assert_eq!(s_default["cards"][1]["rows"].as_array().unwrap().len(), 5);
        assert_eq!(s_default["cards"][1]["badge"], "$0.42 • Hit %74");

        // GET /api/v1/stats?range=7d
        let (status, _, s7) =
            send(&app, Method::GET, "/api/v1/stats?range=7d", peer, auth, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(s7["range"], "7d");
        assert_eq!(s7["cards"][0]["rows"][6]["value"], "4.5K");

        // GET /api/v1/stats?range=30d
        let (status, _, s30) =
            send(&app, Method::GET, "/api/v1/stats?range=30d", peer, auth, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(s30["range"], "30d");
        assert_eq!(s30["cards"][0]["rows"][6]["value"], "13.5K");

        // GET /api/v1/stats?range=all
        let (status, _, s_all) =
            send(&app, Method::GET, "/api/v1/stats?range=all", peer, auth, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(s_all["range"], "all");
        assert_eq!(s_all["cards"][0]["rows"][6]["value"], "24.5K");

        // GET /api/v1/stats?range=90d -> 400 invalid_range
        let (status, _, s_bad) =
            send(&app, Method::GET, "/api/v1/stats?range=90d", peer, auth, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            s_bad,
            serde_json::json!({
                "error": "invalid_range",
                "detail": "range must be one of: 7d, 30d, all"
            })
        );
    }

    #[tokio::test]
    async fn project_http_endpoints_contract_traversal_stop_and_start() {
        use std::fs;
        use std::sync::Mutex;
        use tempfile::TempDir;

        use crate::collectors::projects::{
            GitRunner, KillFn, ProcessInspector, ProcessProbe, ProjectCollector,
            REMOTE_STOP_HEADER, RUNNER_LOG_REL_PATH, SpawnFn,
        };
        use crate::config::ProjectRunnerConfig;

        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let ralph = watch.join("demo-app").join(".verify").join("ralph");
        fs::create_dir_all(&ralph).unwrap();
        fs::create_dir_all(watch.join("demo-app").join(".git")).unwrap();
        fs::write(
            watch.join("demo-app").join("sprint-status.yaml"),
            "development_status:\n  1-1-setup: done\n  1-2a-api: review\n  1-3-ui: in-progress\n  2-1-tests: backlog\n",
        )
        .unwrap();

        let proc_start_dt = chrono::DateTime::parse_from_rfc3339("2026-12-26T18:02:11+03:00")
            .unwrap()
            .with_timezone(&Local);
        let proc_start_ts = proc_start_dt.timestamp() as f64;
        fs::write(
            ralph.join("watch-state.json"),
            r#"{"pid":14820,"pid_started_at":"2026-12-26T18:02:11+03:00","active_story":"1-3"}"#,
        )
        .unwrap();

        let mut cfg = test_config("good-token", 5, 900);
        cfg.watch_roots = vec![watch];
        cfg.security.allow_remote_start = true;
        cfg.project_runners.insert(
            "demo-app".to_string(),
            ProjectRunnerConfig {
                command: vec!["runner".to_string()],
                cwd: None,
            },
        );
        let cfg_arc = Arc::new(cfg);

        let now_dt = chrono::DateTime::parse_from_rfc3339("2026-12-26T21:10:00+03:00")
            .unwrap()
            .with_timezone(&Local);
        let clock = Arc::new(Mutex::new(100.0_f64));
        let clock_ref = Arc::clone(&clock);
        let alive = Arc::new(Mutex::new(true));
        let alive_insp = Arc::clone(&alive);
        let alive_kill = Arc::clone(&alive);

        let inspector: ProcessInspector = Arc::new(move |pid| {
            if pid == 14820 && *alive_insp.lock().unwrap() {
                Some(ProcessProbe {
                    running: true,
                    is_zombie: false,
                    create_time_secs: proc_start_ts,
                })
            } else {
                None
            }
        });
        let git_runner: GitRunner = Arc::new(|_, args| match args {
            ["rev-parse", "--abbrev-ref", "HEAD"] => Some("feat/epic-2\n".to_string()),
            ["status", "--porcelain"] => Some(" M src/main.rs\n".to_string()),
            ["log", "-n", "5", "--format=%h%x1f%s%x1f%aI"] => {
                Some("76773cc\x1ffeat: api\x1f2026-12-26T11:30:00+03:00\n".to_string())
            }
            _ => None,
        });
        let kill_fn: KillFn = Arc::new(move |_| {
            *alive_kill.lock().unwrap() = false;
            Ok(())
        });
        let spawn_fn: SpawnFn = Arc::new(|_, _, _| Ok(15240));

        let collector = Arc::new(ProjectCollector::with_hooks(
            Arc::clone(&cfg_arc),
            Arc::new(move || *clock_ref.lock().unwrap()),
            Arc::new(move || now_dt),
            inspector,
            git_runner,
            kill_fn,
            spawn_fn,
        ));

        let state = AppState::with_project_collector(
            cfg_arc,
            AuthRateLimiter::new(5, 900),
            collector,
            Arc::new(move || now_dt),
        );
        let app = build_router(state);
        let peer: SocketAddr = "127.0.0.1:42010".parse().unwrap();
        let auth = Some("Bearer good-token");

        // Path traversal & invalid slug rejection -> 400
        for bad_uri in [
            "/api/v1/projects/..%2Fsecret",
            "/api/v1/projects/%2e%2e",
            "/api/v1/projects/foo%5Cbar",
            "/api/v1/projects/foo%00bar",
        ] {
            let (status, _, body) = send(&app, Method::GET, bad_uri, peer, auth, None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "expected 400 for {bad_uri}");
            assert_eq!(body["error"], "invalid_slug");
        }

        // Unknown slug -> 404
        let (status, _, body) =
            send(&app, Method::GET, "/api/v1/projects/NO_SUCH_PROJECT", peer, auth, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"], "project_not_found");

        // GET /api/v1/projects/demo-app matches v1.0 schema
        let (status, _, body) =
            send(&app, Method::GET, "/api/v1/projects/demo-app", peer, auth, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["slug"], "demo-app");
        assert_eq!(body["tier"], "ralph");
        assert_eq!(body["state"], "RUNNING");
        assert_eq!(body["allow_remote_stop"], true);
        assert_eq!(body["can_start"], false); // pid_alive == true
        assert_eq!(body["runner"]["pid"], 14820);
        assert_eq!(body["runner"]["pid_alive"], true);
        assert_eq!(body["bmad"]["done"], 1);
        assert_eq!(body["bmad"]["review"], 1);
        assert_eq!(body["bmad"]["in_progress"], 1);
        assert_eq!(body["bmad"]["backlog"], 1);
        assert_eq!(body["bmad"]["total"], 4);
        assert_eq!(body["bmad"]["next_story"], "2-1");
        assert_eq!(body["git"]["branch"], "feat/epic-2");
        assert_eq!(body["git"]["dirty_count"], 1);

        // Start while running -> 409
        let (status, _, body) =
            send(&app, Method::POST, "/api/v1/projects/demo-app/start", peer, auth, None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "runner_already_running");

        // POST /stop graceful -> 200 STOPPING
        let (status, _, body) = send_json(
            &app,
            Method::POST,
            "/api/v1/projects/demo-app/stop",
            peer,
            auth,
            Some(serde_json::json!({"mode": "graceful"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["ok"], true);
        assert_eq!(body["new_state"], "STOPPING");

        // POST /stop cancel_graceful -> 200 RUNNING
        let (status, _, body) = send_json(
            &app,
            Method::POST,
            "/api/v1/projects/demo-app/stop",
            peer,
            auth,
            Some(serde_json::json!({"mode": "cancel_graceful"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["new_state"], "RUNNING");

        // POST /stop force with wrong confirm_slug -> 400
        let (status, _, body) = send_json(
            &app,
            Method::POST,
            "/api/v1/projects/demo-app/stop",
            peer,
            auth,
            Some(serde_json::json!({"mode": "force", "confirm_slug": "NOPE"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "confirm_slug_mismatch");

        // POST /stop force with matching confirm_slug -> 200 IDLE
        let (status, _, body) = send_json(
            &app,
            Method::POST,
            "/api/v1/projects/demo-app/stop",
            peer,
            auth,
            Some(serde_json::json!({"mode": "force", "confirm_slug": "demo-app"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["new_state"], "IDLE");

        // Now can_start is true even if a Vergil STOP.md is present
        fs::write(ralph.join("STOP.md"), format!("{REMOTE_STOP_HEADER}\nremote\n")).unwrap();
        let (status, _, body) =
            send(&app, Method::GET, "/api/v1/projects/demo-app", peer, auth, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["can_start"], true);

        // POST /start succeeds (200) and deletes Vergil STOP.md
        let (status, _, body) =
            send(&app, Method::POST, "/api/v1/projects/demo-app/start", peer, auth, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["ok"], true);
        assert_eq!(body["slug"], "demo-app");
        assert_eq!(body["pid"], 15240);
        assert_eq!(body["log_path"], RUNNER_LOG_REL_PATH);
        assert!(!ralph.join("STOP.md").exists());

        // Immediate second POST /start hits 5s cooldown -> 409
        *clock.lock().unwrap() = 102.0;
        let (status, _, body) =
            send(&app, Method::POST, "/api/v1/projects/demo-app/start", peer, auth, None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "start_cooldown");

        // Manual STOP.md -> cancel_graceful returns 409 via HTTP
        fs::write(ralph.join("STOP.md"), "Human manual pause\n").unwrap();
        let (status, _, body) = send_json(
            &app,
            Method::POST,
            "/api/v1/projects/demo-app/stop",
            peer,
            auth,
            Some(serde_json::json!({"mode": "cancel_graceful"})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "stop_md_not_remote");

        // Force stop with missing pid_started_at -> 409 via HTTP
        fs::write(ralph.join("watch-state.json"), r#"{"pid":14820}"#).unwrap();
        let (status, _, body) = send_json(
            &app,
            Method::POST,
            "/api/v1/projects/demo-app/stop",
            peer,
            auth,
            Some(serde_json::json!({"mode": "force", "confirm_slug": "demo-app"})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "missing_pid_start_time");
    }

    #[tokio::test]
    async fn project_start_endpoint_is_fail_closed_by_default() {
        use std::fs;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        fs::create_dir_all(watch.join("demo-app").join(".verify").join("ralph")).unwrap();

        let mut cfg = test_config("good-token", 5, 900);
        cfg.watch_roots = vec![watch];
        let app = build_router(AppState::from_config(cfg));
        let peer: SocketAddr = "127.0.0.1:42011".parse().unwrap();

        let (status, _, body) = send(
            &app,
            Method::POST,
            "/api/v1/projects/demo-app/start",
            peer,
            Some("Bearer good-token"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"], "remote_start_disabled");
    }

    fn assert_security_headers(headers: &axum::http::HeaderMap) {
        assert_eq!(
            headers.get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        assert_eq!(
            headers
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            headers
                .get(header::X_FRAME_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
        assert_eq!(
            headers
                .get(header::REFERRER_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("no-referrer")
        );
        assert_eq!(
            headers.get("x-robots-tag").and_then(|v| v.to_str().ok()),
            Some("noindex, nofollow")
        );
    }

    #[tokio::test]
    async fn secret_path_prefix_stealth_404_security_headers_and_body_limit() {
        let prefix = "/v/0123456789abcdef0123456789abcdef";
        let mut cfg = VergilConfig::default();
        cfg.server.auth_token = "super-secret-token".to_string();
        cfg.server.path_prefix = prefix.to_string();
        cfg.server.stealth_mode = true;
        cfg.server.rate_limit = RateLimitConfig {
            max_auth_failures: 10,
            lockout_seconds: 900,
        };

        let app = build_router(AppState::from_config(cfg));
        let peer: SocketAddr = "127.0.0.1:42050".parse().unwrap();

        // Root, robots.txt, unprefixed /api/v1/health, and wrong prefix all return empty 404 + security headers
        for probe_uri in [
            "/",
            "/robots.txt",
            "/api/v1/health",
            "/v/ffffffffffffffffffffffffffffffff/api/v1/health",
            &format!("{prefix}extra/api/v1/health"),
        ] {
            let mut req = Request::builder()
                .method(Method::GET)
                .uri(probe_uri)
                .header(header::AUTHORIZATION, "Bearer super-secret-token")
                .body(Body::empty())
                .unwrap();
            req.extensions_mut().insert(ConnectInfo(peer));
            let resp = app.clone().oneshot(req).await.unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::NOT_FOUND,
                "expected stealth 404 for {probe_uri}"
            );
            assert_security_headers(resp.headers());
            let body = resp.into_body().collect().await.unwrap().to_bytes();
            assert!(body.is_empty(), "expected empty body for {probe_uri}");
        }

        // Unsupported HTTP method on valid prefixed route returns empty 404 + security headers
        let mut bad_method_req = Request::builder()
            .method(Method::DELETE)
            .uri(format!("{prefix}/api/v1/health"))
            .header(header::AUTHORIZATION, "Bearer super-secret-token")
            .body(Body::empty())
            .unwrap();
        bad_method_req.extensions_mut().insert(ConnectInfo(peer));
        let bad_method_resp = app.clone().oneshot(bad_method_req).await.unwrap();
        assert_eq!(bad_method_resp.status(), StatusCode::NOT_FOUND);
        assert_security_headers(bad_method_resp.headers());
        assert!(bad_method_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .is_empty());

        // Correct prefix + valid token -> 200 OK + security headers
        let (status, headers, body) = send(
            &app,
            Method::GET,
            &format!("{prefix}/api/v1/health"),
            peer,
            Some("Bearer super-secret-token"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["ok"], JsonValue::Bool(true));
        assert_security_headers(&headers);

        // Oversized (> 16 KiB) POST body is rejected with 413 + security headers
        let oversized_payload = format!(r#"{{"mode":"{}"}}"#, "a".repeat(MAX_REQUEST_BODY_BYTES + 128));
        let mut oversized_req = Request::builder()
            .method(Method::POST)
            .uri(format!("{prefix}/api/v1/projects/demo-app/stop"))
            .header(header::AUTHORIZATION, "Bearer super-secret-token")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(oversized_payload))
            .unwrap();
        oversized_req.extensions_mut().insert(ConnectInfo(peer));
        let oversized_resp = app.clone().oneshot(oversized_req).await.unwrap();
        assert_eq!(oversized_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_security_headers(oversized_resp.headers());
    }
}
