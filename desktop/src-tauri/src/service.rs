//! Shared application state and API v1 response builders used by the P2P RPC server.

use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Local, SecondsFormat};
use serde::Serialize;

use crate::collectors::projects::{ProjectCollector, ProjectOverviewItem};
use crate::collectors::quotas::{QuotaCollector, QuotaItem};
use crate::collectors::stats::StatsCollector;
use crate::command_approvals::CommandApprovalStore;
use crate::config::VergilConfig;

/// Clock provider returning the current local [`DateTime`].
pub type NowFn = Arc<dyn Fn() -> DateTime<Local> + Send + Sync>;

/// Shared runtime state backing Vergil RPC endpoints.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<VergilConfig>,
    pub projects: Arc<ProjectCollector>,
    pub quotas: Arc<QuotaCollector>,
    pub stats: Arc<StatsCollector>,
    pub now_fn: NowFn,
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
        }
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

/// Collect the overview response payload from shared [`AppState`].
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
}
