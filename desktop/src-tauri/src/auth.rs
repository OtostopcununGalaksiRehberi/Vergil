//! Bearer token verification and per-IP auth failure rate limiting.
//!
//! Mirrors `server/vergil_server/auth.py` behavior and error contracts.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use subtle::ConstantTimeEq;

pub const PLACEHOLDER_TOKEN: &str = "REPLACE_WITH_VERGIL_INIT";
pub const MAX_TRACKED_IPS: usize = 4096;

#[derive(Debug, Default)]
struct ClientRecord {
    failures: usize,
    locked_until: f64,
    last_seen: f64,
}

type ClockFn = Arc<dyn Fn() -> f64 + Send + Sync>;

/// Per-IP authentication failure counter with lockout window.
#[derive(Clone)]
pub struct AuthRateLimiter {
    max_failures: usize,
    lockout_seconds: u64,
    clock: ClockFn,
    records: Arc<Mutex<HashMap<String, ClientRecord>>>,
}

impl AuthRateLimiter {
    pub fn new(max_failures: usize, lockout_seconds: u64) -> Self {
        let origin = Instant::now();
        Self::with_clock(max_failures, lockout_seconds, move || {
            origin.elapsed().as_secs_f64()
        })
    }

    pub fn with_clock<F>(max_failures: usize, lockout_seconds: u64, clock: F) -> Self
    where
        F: Fn() -> f64 + Send + Sync + 'static,
    {
        Self {
            max_failures: max_failures.max(1),
            lockout_seconds: lockout_seconds.max(1),
            clock: Arc::new(clock),
            records: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Return remaining lockout seconds if locked, else `None`.
    pub fn check_locked(&self, client_ip: &str) -> Option<u64> {
        let now = (self.clock)();
        let mut guard = self.records.lock().expect("rate limiter mutex poisoned");
        let rec = guard.get(client_ip)?;
        if rec.locked_until > now {
            let remaining = (rec.locked_until - now).ceil() as u64;
            return Some(remaining.max(1));
        }
        if rec.locked_until > 0.0 {
            guard.remove(client_ip);
        }
        None
    }

    /// Record an auth failure. Returns `Some(lockout_seconds)` if lockout just triggered.
    pub fn record_failure(&self, client_ip: &str) -> Option<u64> {
        let now = (self.clock)();
        let mut guard = self.records.lock().expect("rate limiter mutex poisoned");
        let needs_reset = guard
            .get(client_ip)
            .is_some_and(|rec| rec.locked_until > 0.0 && rec.locked_until <= now);
        if needs_reset {
            guard.remove(client_ip);
        }

        if !guard.contains_key(client_ip) && guard.len() >= MAX_TRACKED_IPS {
            let lockout_window = self.lockout_seconds as f64;
            guard.retain(|_, rec| {
                let expired_lock = rec.locked_until > 0.0 && rec.locked_until <= now;
                let stale_inactive =
                    rec.locked_until <= 0.0 && (now - rec.last_seen) >= lockout_window;
                !expired_lock && !stale_inactive
            });

            while guard.len() >= MAX_TRACKED_IPS {
                let oldest_key = guard
                    .iter()
                    .min_by(|(_, a), (_, b)| a.last_seen.total_cmp(&b.last_seen))
                    .map(|(k, _)| k.clone());
                if let Some(key) = oldest_key {
                    guard.remove(&key);
                } else {
                    break;
                }
            }
        }

        let rec = guard.entry(client_ip.to_string()).or_default();
        rec.failures += 1;
        rec.last_seen = now;
        if rec.failures >= self.max_failures {
            rec.locked_until = now + (self.lockout_seconds as f64);
            return Some(self.lockout_seconds);
        }
        None
    }

    /// Clear failure count after a successful authentication.
    pub fn record_success(&self, client_ip: &str) {
        let mut guard = self.records.lock().expect("rate limiter mutex poisoned");
        guard.remove(client_ip);
    }

    /// Current number of tracked IP records (bounded by [`MAX_TRACKED_IPS`]).
    pub fn tracked_ip_count(&self) -> usize {
        let guard = self.records.lock().expect("rate limiter mutex poisoned");
        guard.len()
    }
}

fn is_loopback_peer(ip: IpAddr) -> bool {
    ip == IpAddr::V4(Ipv4Addr::LOCALHOST) || ip == IpAddr::V6(Ipv6Addr::LOCALHOST)
}

/// Resolve client IP. Reads the rightmost valid IP from the last `X-Forwarded-For`
/// header ONLY when the real peer address is `127.0.0.1` or `::1`; otherwise uses
/// the peer IP directly.
pub fn extract_client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    match peer {
        Some(addr) => {
            let ip = addr.ip();
            if is_loopback_peer(ip) {
                if let Some(xff) = headers
                    .get_all("x-forwarded-for")
                    .iter()
                    .next_back()
                    .and_then(|v| v.to_str().ok())
                {
                    if let Some(rightmost_ip) = xff
                        .rsplit(',')
                        .find_map(|part| part.trim().parse::<IpAddr>().ok())
                    {
                        return rightmost_ip.to_string();
                    }
                }
            }
            ip.to_string()
        }
        None => "unknown".to_string(),
    }
}

/// Verify that `path` matches `prefix` on a segment boundary using constant-time comparison.
pub fn matches_path_prefix(path: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }
    let path_bytes = path.as_bytes();
    let prefix_bytes = prefix.as_bytes();
    if path_bytes.len() < prefix_bytes.len() {
        return false;
    }
    if !bool::from(path_bytes[..prefix_bytes.len()].ct_eq(prefix_bytes)) {
        return false;
    }
    path_bytes.len() == prefix_bytes.len() || path_bytes[prefix_bytes.len()] == b'/'
}

/// Verify `Authorization: Bearer <token>` using constant-time byte comparison.
/// Empty tokens and [`PLACEHOLDER_TOKEN`] are always rejected.
pub fn verify_bearer_token(auth_header: Option<&str>, expected_token: &str) -> bool {
    if expected_token.is_empty() || expected_token == PLACEHOLDER_TOKEN {
        return false;
    }
    let Some(header_val) = auth_header else {
        return false;
    };
    let Some((scheme, token)) = header_val.split_once(' ') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return false;
    }
    bool::from(token.as_bytes().ct_eq(expected_token.as_bytes()))
}

#[derive(Clone)]
pub struct AuthState {
    pub expected_token: Arc<str>,
    pub rate_limiter: AuthRateLimiter,
    pub path_prefix: Arc<str>,
    pub stealth_mode: bool,
}

impl AuthState {
    pub fn new(expected_token: impl Into<String>, rate_limiter: AuthRateLimiter) -> Self {
        Self::with_options(expected_token, rate_limiter, "", true)
    }

    pub fn with_options(
        expected_token: impl Into<String>,
        rate_limiter: AuthRateLimiter,
        path_prefix: impl Into<String>,
        stealth_mode: bool,
    ) -> Self {
        Self {
            expected_token: Arc::from(expected_token.into()),
            rate_limiter,
            path_prefix: Arc::from(path_prefix.into()),
            stealth_mode,
        }
    }
}

#[derive(Serialize)]
struct UnauthorizedBody {
    error: &'static str,
}

#[derive(Serialize)]
struct RateLimitedBody {
    error: &'static str,
    retry_after_sec: u64,
}

fn stealth_not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

/// Axum middleware enforcing IP lockout, optional secret path prefix, and Bearer auth on every route.
pub async fn auth_middleware(
    State(auth): State<AuthState>,
    request: Request,
    next: Next,
) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0);
    let client_ip = extract_client_ip(request.headers(), peer);

    if let Some(retry_after) = auth.rate_limiter.check_locked(&client_ip) {
        if auth.stealth_mode {
            return stealth_not_found();
        }
        let mut resp = (
            StatusCode::TOO_MANY_REQUESTS,
            Json(RateLimitedBody {
                error: "rate_limited",
                retry_after_sec: retry_after,
            }),
        )
            .into_response();
        if let Ok(val) = HeaderValue::from_str(&retry_after.to_string()) {
            resp.headers_mut().insert(header::RETRY_AFTER, val);
        }
        return resp;
    }

    if !auth.path_prefix.is_empty()
        && !matches_path_prefix(request.uri().path(), &auth.path_prefix)
    {
        auth.rate_limiter.record_failure(&client_ip);
        return stealth_not_found();
    }

    let auth_header = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());

    if !verify_bearer_token(auth_header, &auth.expected_token) {
        auth.rate_limiter.record_failure(&client_ip);
        if auth.stealth_mode {
            return stealth_not_found();
        }
        return (
            StatusCode::UNAUTHORIZED,
            Json(UnauthorizedBody {
                error: "unauthorized",
            }),
        )
            .into_response();
    }

    auth.rate_limiter.record_success(&client_ip);
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn verify_token_rules() {
        assert!(verify_bearer_token(Some("Bearer secret123"), "secret123"));
        assert!(verify_bearer_token(Some("bearer secret123"), "secret123"));
        assert!(!verify_bearer_token(Some("Bearer wrong"), "secret123"));
        assert!(!verify_bearer_token(Some("Basic secret123"), "secret123"));
        assert!(!verify_bearer_token(Some("Bearer "), "secret123"));
        assert!(!verify_bearer_token(None, "secret123"));
        // Empty and placeholder expected tokens are always rejected
        assert!(!verify_bearer_token(Some("Bearer "), ""));
        assert!(!verify_bearer_token(
            Some(&format!("Bearer {PLACEHOLDER_TOKEN}")),
            PLACEHOLDER_TOKEN
        ));
    }

    #[test]
    fn client_ip_xff_only_trusted_from_loopback() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("1.2.3.4, 203.0.113.9"),
        );

        let v4_loopback: SocketAddr = "127.0.0.1:54321".parse().unwrap();
        assert_eq!(extract_client_ip(&headers, Some(v4_loopback)), "203.0.113.9");

        let v6_loopback: SocketAddr = "[::1]:54321".parse().unwrap();
        assert_eq!(extract_client_ip(&headers, Some(v6_loopback)), "203.0.113.9");

        // Multiple X-Forwarded-For headers: pick rightmost valid IP from the last header
        headers.append(
            "x-forwarded-for",
            HeaderValue::from_static("9.9.9.9, 198.51.100.22, not-an-ip"),
        );
        assert_eq!(
            extract_client_ip(&headers, Some(v4_loopback)),
            "198.51.100.22"
        );

        // Invalid XFF header falls back to peer IP
        let mut invalid_xff = HeaderMap::new();
        invalid_xff.insert("x-forwarded-for", HeaderValue::from_static("spoofed, garbage"));
        assert_eq!(
            extract_client_ip(&invalid_xff, Some(v4_loopback)),
            "127.0.0.1"
        );

        let external: SocketAddr = "198.51.100.7:54321".parse().unwrap();
        assert_eq!(extract_client_ip(&headers, Some(external)), "198.51.100.7");

        // Loopback without XFF falls back to loopback peer IP
        assert_eq!(
            extract_client_ip(&HeaderMap::new(), Some(v4_loopback)),
            "127.0.0.1"
        );
        assert_eq!(extract_client_ip(&headers, None), "unknown");
    }

    #[test]
    fn rate_limiter_bounds_memory_under_many_distinct_ips() {
        let now_secs = Arc::new(AtomicU64::new(100));
        let clock_ref = Arc::clone(&now_secs);
        let limiter = AuthRateLimiter::with_clock(5, 60, move || {
            clock_ref.load(Ordering::Relaxed) as f64
        });

        for i in 0..(MAX_TRACKED_IPS + 500) {
            now_secs.store(100 + (i as u64 / 200), Ordering::Relaxed);
            let ip = format!("10.{}.{}.{}", (i >> 16) & 255, (i >> 8) & 255, i & 255);
            limiter.record_failure(&ip);
            assert!(limiter.tracked_ip_count() <= MAX_TRACKED_IPS);
        }
        assert_eq!(limiter.tracked_ip_count(), MAX_TRACKED_IPS);

        // Advancing beyond lockout_seconds purges stale inactive records on next insert
        now_secs.store(500, Ordering::Relaxed);
        limiter.record_failure("203.0.113.250");
        assert_eq!(limiter.tracked_ip_count(), 1);
    }

    #[tokio::test]
    async fn auth_middleware_stealth_vs_verbose_responses() {
        use axum::body::Body;
        use axum::middleware;
        use axum::routing::get;
        use axum::Router;
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        async fn ok_handler() -> &'static str {
            "ok"
        }

        let peer: SocketAddr = "198.51.100.55:54321".parse().unwrap();

        // 1. stealth_mode = true: bad token and locked IP both return empty 404 without WWW-Authenticate
        let stealth_state = AuthState::with_options(
            "secret-token",
            AuthRateLimiter::new(2, 120),
            "/v/abcdef0123456789abcdef0123456789",
            true,
        );
        let stealth_app = Router::new()
            .route(
                "/v/abcdef0123456789abcdef0123456789/api/v1/health",
                get(ok_handler),
            )
            .layer(middleware::from_fn_with_state(
                stealth_state,
                auth_middleware,
            ));

        for _ in 0..2 {
            let mut req = Request::builder()
                .uri("/v/abcdef0123456789abcdef0123456789/api/v1/health")
                .header(header::AUTHORIZATION, "Bearer wrong")
                .body(Body::empty())
                .unwrap();
            req.extensions_mut().insert(ConnectInfo(peer));
            let resp = stealth_app.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
            assert!(resp.headers().get(header::WWW_AUTHENTICATE).is_none());
            let body = resp.into_body().collect().await.unwrap().to_bytes();
            assert!(body.is_empty());
        }

        // Now IP is locked -> even valid token gets empty 404 in stealth mode
        let mut locked_req = Request::builder()
            .uri("/v/abcdef0123456789abcdef0123456789/api/v1/health")
            .header(header::AUTHORIZATION, "Bearer secret-token")
            .body(Body::empty())
            .unwrap();
        locked_req.extensions_mut().insert(ConnectInfo(peer));
        let locked_resp = stealth_app.clone().oneshot(locked_req).await.unwrap();
        assert_eq!(locked_resp.status(), StatusCode::NOT_FOUND);
        assert!(locked_resp.headers().get(header::RETRY_AFTER).is_none());
        let locked_body = locked_resp.into_body().collect().await.unwrap().to_bytes();
        assert!(locked_body.is_empty());

        // 2. stealth_mode = false: bad token -> 401 JSON, locked IP -> 429 JSON + Retry-After
        let verbose_state =
            AuthState::with_options("secret-token", AuthRateLimiter::new(2, 120), "", false);
        let verbose_app = Router::new()
            .route("/api/v1/health", get(ok_handler))
            .layer(middleware::from_fn_with_state(
                verbose_state,
                auth_middleware,
            ));

        for _ in 0..2 {
            let mut req = Request::builder()
                .uri("/api/v1/health")
                .header(header::AUTHORIZATION, "Bearer wrong")
                .body(Body::empty())
                .unwrap();
            req.extensions_mut().insert(ConnectInfo(peer));
            let resp = verbose_app.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
            let body = resp.into_body().collect().await.unwrap().to_bytes();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json, serde_json::json!({"error": "unauthorized"}));
        }

        let mut locked_verbose = Request::builder()
            .uri("/api/v1/health")
            .header(header::AUTHORIZATION, "Bearer secret-token")
            .body(Body::empty())
            .unwrap();
        locked_verbose.extensions_mut().insert(ConnectInfo(peer));
        let resp = verbose_app.clone().oneshot(locked_verbose).await.unwrap();
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(resp.headers().get(header::RETRY_AFTER).is_some());
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["error"], "rate_limited");
    }

    #[test]
    fn matches_path_prefix_enforces_segment_boundary() {
        let prefix = "/v/0123456789abcdef0123456789abcdef";
        assert!(matches_path_prefix(prefix, prefix));
        assert!(matches_path_prefix(&format!("{prefix}/api/v1/health"), prefix));
        assert!(!matches_path_prefix(&format!("{prefix}extra"), prefix));
        assert!(!matches_path_prefix("/api/v1/health", prefix));
        assert!(!matches_path_prefix("/", prefix));
        assert!(matches_path_prefix("/anything", ""));
    }

    #[test]
    fn rate_limiter_lockout_expiry_and_success_reset() {
        let now_secs = Arc::new(AtomicU64::new(100));
        let clock_ref = Arc::clone(&now_secs);
        let limiter = AuthRateLimiter::with_clock(3, 60, move || {
            clock_ref.load(Ordering::Relaxed) as f64
        });

        let ip = "100.64.0.1";
        assert_eq!(limiter.record_failure(ip), None);
        assert_eq!(limiter.record_failure(ip), None);
        assert_eq!(limiter.check_locked(ip), None);

        // Success resets failure counter before lockout
        limiter.record_success(ip);
        assert_eq!(limiter.record_failure(ip), None);
        assert_eq!(limiter.record_failure(ip), None);
        assert_eq!(limiter.record_failure(ip), Some(60));
        assert_eq!(limiter.check_locked(ip), Some(60));

        // Advance clock partially
        now_secs.store(125, Ordering::Relaxed);
        assert_eq!(limiter.check_locked(ip), Some(35));

        // Advance clock past lockout expiry -> unlocked and reset
        now_secs.store(160, Ordering::Relaxed);
        assert_eq!(limiter.check_locked(ip), None);
        assert_eq!(limiter.record_failure(ip), None);
    }
}
