//! Shared application state and API v1 response builders used by the P2P RPC server.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, SecondsFormat};
use serde::Serialize;

use crate::collectors::projects::{ProjectCollector, ProjectOverviewItem};
use crate::collectors::quotas::{QuotaCollector, QuotaItem};
use crate::collectors::stats::StatsCollector;
use crate::command_approvals::CommandApprovalStore;
use crate::config::VergilConfig;

/// Short TTL for shared overview snapshots served to both Desktop UI and P2P mobile clients.
pub const OVERVIEW_CACHE_TTL: Duration = Duration::from_secs(2);

/// Clock provider returning the current local [`DateTime`].
pub type NowFn = Arc<dyn Fn() -> DateTime<Local> + Send + Sync>;

/// Shared runtime state backing Vergil RPC endpoints and local Desktop UI.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<VergilConfig>,
    pub projects: Arc<ProjectCollector>,
    pub quotas: Arc<QuotaCollector>,
    pub stats: Arc<StatsCollector>,
    pub now_fn: NowFn,
    overview_cache: Arc<Mutex<Option<(Instant, OverviewResponse)>>>,
}

impl AppState {
    /// Construct [`AppState`] from a [`VergilConfig`] using the system local clock.
    pub fn from_config(config: VergilConfig) -> Self {
        Self::with_now(config, Arc::new(Local::now))
    }

    /// Construct [`AppState`] with an injectable clock (for deterministic tests).
    pub fn with_now(config: VergilConfig, now_fn: NowFn) -> Self {
        let approval_store_path = config
            .config_path
            .as_deref()
            .and_then(|p| CommandApprovalStore::path_for_config(Some(p)).ok());
        Self::with_now_and_approval_store(config, now_fn, approval_store_path)
    }

    /// Construct [`AppState`] with an injectable clock and explicit command approval store path.
    pub fn with_now_and_approval_store(
        config: VergilConfig,
        now_fn: NowFn,
        approval_store_path: Option<PathBuf>,
    ) -> Self {
        let config_arc = Arc::new(config);
        let mut collector = ProjectCollector::new(Arc::clone(&config_arc), Arc::clone(&now_fn));
        if let Some(path) = approval_store_path {
            collector = collector.with_approval_store_path(path);
        }
        let projects = Arc::new(collector);
        Self::with_project_collector(config_arc, projects, now_fn)
    }

    /// Construct [`AppState`] with an explicit [`ProjectCollector`].
    pub fn with_project_collector(
        config: Arc<VergilConfig>,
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
        Self::with_collectors(config, projects, quotas, stats, now_fn)
    }

    /// Construct [`AppState`] from explicit collector instances.
    pub fn with_collectors(
        config: Arc<VergilConfig>,
        projects: Arc<ProjectCollector>,
        quotas: Arc<QuotaCollector>,
        stats: Arc<StatsCollector>,
        now_fn: NowFn,
    ) -> Self {
        Self {
            config,
            projects,
            quotas,
            stats,
            now_fn,
            overview_cache: Arc::new(Mutex::new(None)),
        }
    }

    /// Clear the cached overview snapshot so the next request collects fresh state.
    pub fn invalidate_overview_cache(&self) {
        let mut guard = self
            .overview_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }
}

/// Response payload for Vergil health checks.
#[derive(Debug, Clone, Serialize)]
pub struct HealthResponse {
    pub ok: bool,
    pub version: &'static str,
    pub server_time: String,
    pub allow_remote_stop: bool,
}

/// Response payload for Vergil overview snapshots.
#[derive(Debug, Clone, Serialize)]
pub struct OverviewResponse {
    pub generated_at: String,
    pub quotas: Vec<QuotaItem>,
    pub projects: Vec<ProjectOverviewItem>,
}

/// Build the health response payload from shared [`AppState`].
pub fn build_health_response(state: &AppState) -> HealthResponse {
    let now = (state.now_fn)();
    HealthResponse {
        ok: true,
        version: env!("CARGO_PKG_VERSION"),
        server_time: now.to_rfc3339_opts(SecondsFormat::Secs, false),
        allow_remote_stop: state.config.security.allow_remote_stop,
    }
}

/// Collect the overview response payload from shared [`AppState`], returning a shared
/// cached snapshot if one was computed within [`OVERVIEW_CACHE_TTL`].
pub async fn collect_overview_response(state: &AppState) -> Result<OverviewResponse, String> {
    {
        let guard = state
            .overview_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((cached_at, ref snapshot)) = *guard {
            if cached_at.elapsed() < OVERVIEW_CACHE_TTL {
                return Ok(snapshot.clone());
            }
        }
    }

    collect_overview_response_fresh(state).await
}

/// Bypass the short-lived overview cache, collect a fresh [`OverviewResponse`],
/// and update the shared cache for concurrent Desktop + P2P callers.
pub async fn collect_overview_response_fresh(
    state: &AppState,
) -> Result<OverviewResponse, String> {
    let quotas = Arc::clone(&state.quotas);
    let projects = Arc::clone(&state.projects);
    let now_fn = Arc::clone(&state.now_fn);

    let snapshot = tokio::task::spawn_blocking(move || {
        let quota_items = quotas.collect_all();
        let project_items = projects.list_overview();
        OverviewResponse {
            generated_at: (now_fn)().to_rfc3339_opts(SecondsFormat::Secs, false),
            quotas: quota_items,
            projects: project_items,
        }
    })
    .await
    .map_err(|join_err| format!("Overview collector task failed: {join_err}"))?;

    let mut guard = state
        .overview_cache
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *guard = Some((Instant::now(), snapshot.clone()));

    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;
    use tempfile::TempDir;

    #[test]
    fn build_health_response_reflects_version_time_and_remote_stop_flag() {
        let mut cfg = VergilConfig::default();
        cfg.security.allow_remote_stop = false;

        let fixed_tz = FixedOffset::east_opt(3 * 3600).expect("valid tz");
        let fixed_dt = chrono::DateTime::parse_from_rfc3339("2026-12-26T21:10:00+03:00")
            .expect("valid rfc3339")
            .with_timezone(&fixed_tz)
            .with_timezone(&Local);
        let state = AppState::with_now(cfg, Arc::new(move || fixed_dt));

        let resp = build_health_response(&state);
        assert!(resp.ok);
        assert_eq!(resp.version, env!("CARGO_PKG_VERSION"));
        assert!(!resp.allow_remote_stop);
        chrono::DateTime::parse_from_rfc3339(&resp.server_time).expect("valid RFC3339 timestamp");
        assert!(
            !resp.server_time.contains('.'),
            "expected seconds precision: {}",
            resp.server_time
        );
    }

    #[tokio::test]
    async fn collect_overview_response_returns_timestamped_snapshot() {
        let tmp = TempDir::new().expect("tempdir");
        let mut cfg = VergilConfig {
            watch_roots: vec![tmp.path().join("projects")],
            ..VergilConfig::default()
        };
        cfg.modules.agy_usage = false;
        cfg.modules.deepseek_balance = false;
        cfg.modules.antigravity_stats = false;

        let state = AppState::from_config(cfg);
        let overview = collect_overview_response(&state)
            .await
            .expect("overview should succeed");

        chrono::DateTime::parse_from_rfc3339(&overview.generated_at)
            .expect("valid RFC3339 generated_at");
        assert!(overview.projects.is_empty());
    }

    #[tokio::test]
    async fn overview_cache_returns_same_snapshot_within_ttl_and_refreshes_after_invalidation() {
        use std::sync::atomic::{AtomicI64, Ordering};

        let tmp = TempDir::new().expect("tempdir");
        let watch_root = tmp.path().join("projects");
        std::fs::create_dir_all(&watch_root).expect("mkdir watch_root");

        let mut cfg = VergilConfig {
            watch_roots: vec![watch_root.clone()],
            ..VergilConfig::default()
        };
        cfg.modules.agy_usage = false;
        cfg.modules.deepseek_balance = false;
        cfg.modules.antigravity_stats = false;
        cfg.cache_ttl_seconds.project_scan = 0;

        let tick = Arc::new(AtomicI64::new(0));
        let tick_ref = Arc::clone(&tick);
        let base_dt = chrono::DateTime::parse_from_rfc3339("2026-12-30T10:00:00+03:00")
            .expect("valid base timestamp")
            .with_timezone(&Local);
        let now_fn: NowFn = Arc::new(move || {
            let secs = tick_ref.fetch_add(1, Ordering::SeqCst);
            base_dt + chrono::Duration::seconds(secs)
        });

        let state = AppState::with_now(cfg, now_fn);
        let cloned_state = state.clone();

        // 1. Cold fetch computes snapshot #1 and populates shared cache.
        let snap1 = collect_overview_response(&state)
            .await
            .expect("first overview");
        assert!(snap1.projects.is_empty());

        // Add a new project on disk while within 2s TTL.
        std::fs::create_dir_all(watch_root.join("alpha-app").join(".git")).expect("mkdir alpha");

        // 2. Concurrent / cloned AppState caller within TTL gets exact same cached snapshot.
        let snap2 = collect_overview_response(&cloned_state)
            .await
            .expect("cached overview");
        assert_eq!(snap2.generated_at, snap1.generated_at);
        assert!(snap2.projects.is_empty());

        // 3. Invalidate cache -> next call refreshes and sees newly added project + new timestamp.
        state.invalidate_overview_cache();
        let snap3 = collect_overview_response(&cloned_state)
            .await
            .expect("post-invalidation overview");
        assert_ne!(snap3.generated_at, snap1.generated_at);
        assert_eq!(snap3.projects.len(), 1);
        assert_eq!(snap3.projects[0].slug, "alpha-app");

        // 4. collect_overview_response_fresh bypasses TTL and updates shared cache.
        std::fs::create_dir_all(watch_root.join("beta-app").join(".git")).expect("mkdir beta");
        let snap4 = collect_overview_response_fresh(&state)
            .await
            .expect("fresh overview");
        assert_ne!(snap4.generated_at, snap3.generated_at);
        assert_eq!(snap4.projects.len(), 2);

        // Subsequent cached call observes the freshly updated snapshot.
        let snap5 = collect_overview_response(&cloned_state)
            .await
            .expect("cached after fresh");
        assert_eq!(snap5.generated_at, snap4.generated_at);
        assert_eq!(snap5.projects.len(), 2);
    }
}
