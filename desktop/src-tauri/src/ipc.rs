//! Local-only Tauri 2 IPC commands, configuration editor, P2P pairing QR SVG generation,
//! and authorized peer management.
//!
//! Security boundary:
//! - None of these local IPC commands are exposed over P2P RPC.
//! - Raw `pair_token` values and Ed25519 secret keys are never written to any log line
//!   and are never returned as plain fields in IPC DTOs.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Local;
use qrcode::render::svg;
use qrcode::{EcLevel, QrCode};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::collectors::projects::{
    validate_slug_syntax, AccessScope, DiscoveredProject, ProjectCollector, ProjectDetail,
    StartResponse, StopResponse, WatchRootSummary, MAX_RUNNER_LOG_TAIL_LINES,
};
use crate::collectors::stats::{StatsCollector, StatsError, StatsResponse, VALID_RANGES};
use crate::command_approvals::{
    format_argv_preview, format_relative_cwd_display, parse_vergil_yaml_runner, ApprovalStatus,
    CommandApprovalStore, VergilYamlRunnerSpec,
};
use crate::config::{self, ModulesConfig, VergilConfig};
use crate::p2p::store::{AuthorizedPeer, DEFAULT_PAIR_TOKEN_TTL_SECS};
use crate::p2p::{P2pManager, P2pStatusSnapshot};
use crate::service::{self, AppState, OverviewResponse};
use crate::{autostart, logging, tray};

const DEFAULT_DEEPSEEK_ENV: &str = "DEEPSEEK_API_KEY";

fn default_true() -> bool {
    true
}

fn default_deepseek_env() -> String {
    DEFAULT_DEEPSEEK_ENV.to_string()
}

fn default_warn_balance() -> f64 {
    1.50
}

fn default_danger_balance() -> f64 {
    0.50
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModulesDto {
    pub git: bool,
    pub bmad: bool,
    pub ralph: bool,
    pub agy_usage: bool,
    pub deepseek_balance: bool,
    pub antigravity_stats: bool,
}

impl Default for ModulesDto {
    fn default() -> Self {
        Self::from(&ModulesConfig::default())
    }
}

impl From<&ModulesConfig> for ModulesDto {
    fn from(m: &ModulesConfig) -> Self {
        Self {
            git: m.git,
            bmad: m.bmad,
            ralph: m.ralph,
            agy_usage: m.agy_usage,
            deepseek_balance: m.deepseek_balance,
            antigravity_stats: m.antigravity_stats,
        }
    }
}

impl From<&ModulesDto> for ModulesConfig {
    fn from(m: &ModulesDto) -> Self {
        Self {
            git: m.git,
            bmad: m.bmad,
            ralph: m.ralph,
            agy_usage: m.agy_usage,
            deepseek_balance: m.deepseek_balance,
            antigravity_stats: m.antigravity_stats,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EditableConfigDto {
    pub allow_remote_logs: bool,
    pub allow_remote_stop: bool,
    pub allow_remote_start: bool,
    pub watch_roots: Vec<String>,
    pub modules: ModulesDto,
    pub deepseek_api_key_env: String,
    pub deepseek_usage_ledger_paths: Vec<String>,
    pub warn_balance_usd: f64,
    pub danger_balance_usd: f64,
}

impl From<&VergilConfig> for EditableConfigDto {
    fn from(cfg: &VergilConfig) -> Self {
        Self {
            allow_remote_logs: cfg.security.allow_remote_logs,
            allow_remote_stop: cfg.security.allow_remote_stop,
            allow_remote_start: cfg.security.allow_remote_start,
            watch_roots: cfg
                .watch_roots
                .iter()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .collect(),
            modules: ModulesDto::from(&cfg.modules),
            deepseek_api_key_env: cfg.deepseek.api_key_env.clone(),
            deepseek_usage_ledger_paths: cfg
                .deepseek
                .usage_ledger_paths
                .iter()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .collect(),
            warn_balance_usd: cfg.deepseek.warn_balance_usd,
            danger_balance_usd: cfg.deepseek.danger_balance_usd,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppStateDto {
    pub configured: bool,
    pub config_path: String,
    pub p2p_running: bool,
    pub node_id: Option<String>,
    pub relay_url: Option<String>,
    pub server_error: Option<String>,
    pub autostart_enabled: bool,
    pub config: EditableConfigDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SaveSettingsInput {
    #[serde(default = "default_true")]
    pub allow_remote_logs: bool,
    #[serde(default = "default_true")]
    pub allow_remote_stop: bool,
    #[serde(default)]
    pub allow_remote_start: bool,
    #[serde(default)]
    pub watch_roots: Vec<String>,
    #[serde(default)]
    pub modules: Option<ModulesDto>,
    #[serde(default = "default_deepseek_env")]
    pub deepseek_api_key_env: String,
    #[serde(default)]
    pub deepseek_usage_ledger_paths: Option<Vec<String>>,
    #[serde(default = "default_warn_balance")]
    pub warn_balance_usd: f64,
    #[serde(default = "default_danger_balance")]
    pub danger_balance_usd: f64,
    #[serde(default)]
    pub autostart_enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthorizedPeerDto {
    pub peer_id: String,
    pub device_name: String,
    pub paired_at_unix_ms: u64,
    pub last_seen_unix_ms: u64,
}

impl From<AuthorizedPeer> for AuthorizedPeerDto {
    fn from(peer: AuthorizedPeer) -> Self {
        Self {
            peer_id: peer.peer_id,
            device_name: peer.device_name,
            paired_at_unix_ms: peer.paired_at_unix_ms,
            last_seen_unix_ms: peer.last_seen_unix_ms,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct P2pStatusDto {
    pub running: bool,
    pub node_id: Option<String>,
    pub relay_url: Option<String>,
    pub direct_addrs: Vec<String>,
    pub authorized_peers: Vec<AuthorizedPeerDto>,
    pub server_error: Option<String>,
}

impl From<P2pStatusSnapshot> for P2pStatusDto {
    fn from(snap: P2pStatusSnapshot) -> Self {
        Self {
            running: snap.running,
            node_id: snap.node_id,
            relay_url: snap.relay_url,
            direct_addrs: snap.direct_addrs,
            authorized_peers: snap
                .authorized_peers
                .into_iter()
                .map(AuthorizedPeerDto::from)
                .collect(),
            server_error: snap.server_error,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct P2pPairingQrDto {
    pub svg: String,
    pub node_id: String,
    pub relay_url: Option<String>,
    pub expires_in_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectCommandApprovalDto {
    pub slug: String,
    pub name: String,
    pub command_preview: String,
    pub cwd: String,
    pub sha256: String,
    pub sha256_short: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalProjectDetailDto {
    pub detail: ProjectDetail,
    pub runner_log_path: Option<String>,
    pub runner_log_lines: Vec<String>,
    pub runner_log_updated_at: Option<String>,
    pub approval_status: Option<String>,
    pub has_configured_runner: bool,
}

pub type WatchRootSummaryDto = WatchRootSummary;

/// Summarize every configured `watch_root` using `ProjectCollector`'s shared discovery rule.
pub fn list_watch_root_summaries_for_config(cfg: &VergilConfig) -> Vec<WatchRootSummaryDto> {
    let collector = ProjectCollector::new(Arc::new(cfg.clone()), Arc::new(Local::now));
    collector.summarize_watch_roots()
}

/// Summarize explicit `watch_roots` overrides (e.g. unsaved Settings draft) or `cfg.watch_roots`
/// using `ProjectCollector`'s shared discovery rule.
pub fn list_watch_root_summaries_with_overrides(
    cfg: &VergilConfig,
    watch_roots: Option<Vec<String>>,
) -> Vec<WatchRootSummaryDto> {
    let Some(raw_roots) = watch_roots else {
        return list_watch_root_summaries_for_config(cfg);
    };
    let mut effective = cfg.clone();
    effective.watch_roots = raw_roots
        .into_iter()
        .map(|raw| raw.trim().to_string())
        .filter(|trimmed| !trimmed.is_empty())
        .map(|trimmed| config::expand_path(&trimmed))
        .collect();
    list_watch_root_summaries_for_config(&effective)
}

fn build_command_approval_dto(
    proj: &DiscoveredProject,
    spec: &VergilYamlRunnerSpec,
    status: ApprovalStatus,
) -> ProjectCommandApprovalDto {
    ProjectCommandApprovalDto {
        slug: proj.slug.clone(),
        name: proj.name.clone(),
        command_preview: format_argv_preview(&spec.command),
        cwd: format_relative_cwd_display(&proj.path, &spec.cwd),
        sha256: spec.sha256.clone(),
        sha256_short: spec.sha256.chars().take(12).collect(),
        status: status.as_str().to_string(),
    }
}

fn approval_status_sort_rank(status: &str) -> u8 {
    match status {
        "changed" => 0,
        "pending" => 1,
        _ => 2,
    }
}

/// Scan watched projects for `.vergil.yaml` `start_cmd` definitions and evaluate their
/// local SHA-256 approval state against `approval_store_path`.
pub fn list_project_command_approvals_for_config(
    cfg: &VergilConfig,
    approval_store_path: &Path,
) -> Result<Vec<ProjectCommandApprovalDto>, String> {
    let collector = ProjectCollector::new(Arc::new(cfg.clone()), Arc::new(Local::now))
        .with_approval_store_path(approval_store_path.to_path_buf());
    let projects = collector.scan(true);
    let store = CommandApprovalStore::load(approval_store_path)?;

    let mut items = Vec::new();
    for proj in &projects {
        if let Some(spec) = parse_vergil_yaml_runner(&proj.path) {
            let status = store.evaluate(&proj.slug, &proj.path, &spec);
            items.push(build_command_approval_dto(proj, &spec, status));
        }
    }

    items.sort_by(|a, b| {
        approval_status_sort_rank(&a.status)
            .cmp(&approval_status_sort_rank(&b.status))
            .then_with(|| a.slug.cmp(&b.slug))
    });

    Ok(items)
}

/// Verify current `.vergil.yaml` SHA-256 against `expected_sha256` (TOCTOU guard),
/// persist approval atomically to `approval_store_path`, and refresh `manager`'s live state.
pub async fn approve_project_command_with_manager(
    cfg: &VergilConfig,
    approval_store_path: &Path,
    slug: &str,
    expected_sha256: &str,
    manager: &P2pManager,
    app_handle: Option<AppHandle>,
) -> Result<ProjectCommandApprovalDto, String> {
    let trimmed_slug = slug.trim();
    validate_slug_syntax(trimmed_slug)
        .map_err(|err| format!("Geçersiz proje kimliği: {err}"))?;

    let collector = ProjectCollector::new(Arc::new(cfg.clone()), Arc::new(Local::now))
        .with_approval_store_path(approval_store_path.to_path_buf());
    let proj = collector
        .resolve_project(trimmed_slug)
        .map_err(|err| format!("Proje bulunamadı: {err}"))?;
    let spec = parse_vergil_yaml_runner(&proj.path).ok_or_else(|| {
        format!(
            "'{}' projesinde geçerli bir .vergil.yaml start_cmd tanımı bulunamadı.",
            proj.slug
        )
    })?;

    let mut store = CommandApprovalStore::load(approval_store_path)?;
    let _entry = store.approve(&proj.slug, &proj.path, &spec, expected_sha256)?;

    let _ = manager.reload_config(cfg.clone(), app_handle).await;
    Ok(build_command_approval_dto(
        &proj,
        &spec,
        ApprovalStatus::Approved,
    ))
}

/// Revoke local SHA-256 command approval for `slug` and refresh `manager`'s live state.
pub async fn revoke_project_command_with_manager(
    cfg: &VergilConfig,
    approval_store_path: &Path,
    slug: &str,
    manager: &P2pManager,
    app_handle: Option<AppHandle>,
) -> Result<bool, String> {
    let trimmed_slug = slug.trim();
    validate_slug_syntax(trimmed_slug)
        .map_err(|err| format!("Geçersiz proje kimliği: {err}"))?;

    let mut store = CommandApprovalStore::load(approval_store_path)?;
    let revoked = store.revoke(trimmed_slug)?;
    let _ = manager.reload_config(cfg.clone(), app_handle).await;
    Ok(revoked)
}

fn load_config_and_approval_store_path() -> Result<(VergilConfig, PathBuf), String> {
    match config::load_config(None) {
        Ok(cfg) => {
            let store_path = CommandApprovalStore::path_for_config(cfg.config_path.as_deref())?;
            Ok((cfg, store_path))
        }
        Err(_) => {
            let cfg = VergilConfig::default();
            let store_path = CommandApprovalStore::path_for_config(None)?;
            Ok((cfg, store_path))
        }
    }
}

fn strip_xml_prolog(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("<?xml") {
        if let Some(end_idx) = rest.find("?>") {
            return rest[end_idx + 2..].trim();
        }
    }
    trimmed
}

/// Render a standalone inline `<svg ...>...</svg>` QR code with a white quiet zone
/// suitable for dark desktop themes and zero external assets.
pub fn render_qr_svg(payload: &str) -> Result<String, String> {
    if payload.trim().is_empty() {
        return Err("QR kodu için içerik boş olamaz.".to_string());
    }
    let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::M)
        .map_err(|err| format!("QR kodu oluşturulamadı: {err}"))?;
    let raw_svg = code
        .render::<svg::Color>()
        .min_dimensions(220, 220)
        .quiet_zone(true)
        .dark_color(svg::Color("#0f172a"))
        .light_color(svg::Color("#ffffff"))
        .build();
    Ok(strip_xml_prolog(&raw_svg).to_string())
}

fn resolve_target_config_path(create_dir: bool) -> Result<PathBuf, String> {
    config::find_config_path(None, create_dir)
        .or_else(|_| config::default_user_config_path(create_dir))
        .map_err(|err| format!("Yapılandırma yolu belirlenemedi: {err}"))
}

/// Validate `SaveSettingsInput`, merge onto any existing `config.yaml` at `config_path`
/// (preserving advanced fields like `project_runners`, `ignore_dirs`, `antigravity_stats`,
/// `cache_ttl_seconds`, and `deepseek` file paths), and write atomically.
pub fn apply_settings_to_path(
    config_path: &Path,
    input: &SaveSettingsInput,
) -> Result<VergilConfig, String> {
    if !input.warn_balance_usd.is_finite() || input.warn_balance_usd < 0.0 {
        return Err("Uyarı bakiye eşiği geçerli ve 0 veya daha büyük olmalıdır.".to_string());
    }
    if !input.danger_balance_usd.is_finite() || input.danger_balance_usd < 0.0 {
        return Err("Kritik bakiye eşiği geçerli ve 0 veya daha büyük olmalıdır.".to_string());
    }
    if input.danger_balance_usd > input.warn_balance_usd {
        return Err("Kritik bakiye eşiği uyarı eşiğinden büyük olamaz.".to_string());
    }

    let mut cleaned_watch_roots = Vec::new();
    for raw_root in &input.watch_roots {
        let trimmed = raw_root.trim();
        if trimmed.is_empty() {
            continue;
        }
        let expanded = config::expand_path(trimmed);
        if expanded.exists() && !expanded.is_dir() {
            return Err(format!(
                "İzleme klasörü bir dizin değil: {}",
                expanded.display()
            ));
        }
        cleaned_watch_roots.push(expanded);
    }

    let deepseek_api_key_env = {
        let trimmed = input.deepseek_api_key_env.trim();
        if trimmed.is_empty() {
            DEFAULT_DEEPSEEK_ENV.to_string()
        } else {
            trimmed.to_string()
        }
    };

    // Preserve advanced / unknown-to-UI fields when an existing valid config is present.
    let mut cfg = if config_path.is_file() {
        config::load_config(Some(config_path)).unwrap_or_default()
    } else {
        VergilConfig::default()
    };

    cfg.security.allow_remote_logs = input.allow_remote_logs;
    cfg.security.allow_remote_stop = input.allow_remote_stop;
    cfg.security.allow_remote_start = input.allow_remote_start;
    cfg.watch_roots = cleaned_watch_roots;
    if let Some(ref mods) = input.modules {
        cfg.modules = ModulesConfig::from(mods);
    }
    cfg.deepseek.api_key_env = deepseek_api_key_env;
    if let Some(raw_ledger_paths) = &input.deepseek_usage_ledger_paths {
        cfg.deepseek.usage_ledger_paths = raw_ledger_paths
            .iter()
            .map(|raw| raw.trim())
            .filter(|trimmed| !trimmed.is_empty())
            .map(config::expand_path)
            .collect();
    }
    cfg.deepseek.warn_balance_usd = input.warn_balance_usd;
    cfg.deepseek.danger_balance_usd = input.danger_balance_usd;

    let saved_path = config::save_config(&cfg, config_path)
        .map_err(|err| format!("Yapılandırma kaydedilemedi: {err}"))?;
    cfg.config_path = Some(saved_path);

    Ok(cfg)
}

/// Build an [`AppStateDto`] from configuration and live P2P status.
pub fn build_app_state_dto(
    configured: bool,
    config_path: &Path,
    cfg: &VergilConfig,
    p2p_status: &P2pStatusSnapshot,
    autostart_enabled: bool,
) -> AppStateDto {
    AppStateDto {
        configured,
        config_path: config_path.to_string_lossy().into_owned(),
        p2p_running: p2p_status.running,
        node_id: p2p_status.node_id.clone(),
        relay_url: p2p_status.relay_url.clone(),
        server_error: p2p_status.server_error.clone(),
        autostart_enabled,
        config: EditableConfigDto::from(cfg),
    }
}

/// Build a [`P2pStatusDto`] directly from a [`P2pManager`].
pub async fn get_p2p_status_from_manager(manager: &P2pManager) -> P2pStatusDto {
    P2pStatusDto::from(manager.status().await)
}

/// Issue a fresh 120-second single-use P2P pairing QR SVG via `manager`.
///
/// Never logs or exposes the raw `pair_token` or Ed25519 secret key.
pub async fn issue_p2p_pairing_qr_from_manager(
    manager: &P2pManager,
) -> Result<P2pPairingQrDto, String> {
    let payload = manager
        .pairing_qr_payload(DEFAULT_PAIR_TOKEN_TTL_SECS)
        .await
        .map_err(|err| format!("P2P eşleştirme QR kodu üretilemedi: {err}"))?;
    let json = payload
        .to_json()
        .map_err(|err| format!("P2P eşleştirme verisi oluşturulamadı: {err}"))?;
    let svg = render_qr_svg(&json)?;

    Ok(P2pPairingQrDto {
        svg,
        node_id: payload.node_id,
        relay_url: payload.relay_url,
        expires_in_secs: DEFAULT_PAIR_TOKEN_TTL_SECS,
    })
}

/// Revoke an authorized peer in `manager` and return the refreshed peer list.
pub async fn revoke_p2p_peer_from_manager(
    manager: &P2pManager,
    peer_id: &str,
) -> Result<Vec<AuthorizedPeerDto>, String> {
    let trimmed = peer_id.trim();
    if trimmed.is_empty() {
        return Err("İptal edilecek cihaz kimliği (peer_id) boş olamaz.".to_string());
    }
    let updated = manager
        .revoke_peer(trimmed)
        .await
        .map_err(|err| format!("Cihaz yetkisi kaldırılamadı: {err}"))?;
    Ok(updated.into_iter().map(AuthorizedPeerDto::from).collect())
}

/// Persist settings atomically to `config_path` and refresh `manager`'s live `AppState`.
pub async fn save_settings_with_manager(
    config_path: &Path,
    input: &SaveSettingsInput,
    manager: &P2pManager,
    app_handle: Option<AppHandle>,
) -> Result<(VergilConfig, P2pStatusSnapshot), String> {
    let saved_cfg = apply_settings_to_path(config_path, input)?;
    let p2p_status = manager.reload_config(saved_cfg.clone(), app_handle).await;
    Ok((saved_cfg, p2p_status))
}

/// IPC command: return current configuration summary, live P2P status, and autostart state.
#[tauri::command]
pub async fn get_app_state(
    p2p_manager: State<'_, Arc<P2pManager>>,
) -> Result<AppStateDto, String> {
    let p2p_status = p2p_manager.status().await;
    let autostart_enabled = autostart::is_enabled().unwrap_or(false);

    let (configured, config_path, cfg) = match config::load_config(None) {
        Ok(loaded) => {
            let path = loaded
                .config_path
                .clone()
                .unwrap_or_else(|| resolve_target_config_path(false).unwrap_or_default());
            (true, path, loaded)
        }
        Err(_) => {
            let path = resolve_target_config_path(false)?;
            (false, path, VergilConfig::default())
        }
    };

    Ok(build_app_state_dto(
        configured,
        &config_path,
        &cfg,
        &p2p_status,
        autostart_enabled,
    ))
}

/// IPC command: validate & atomically save settings, apply autostart, refresh `P2pManager`'s
/// live `AppState` (preserving persistent Ed25519 `NodeId` and `authorized_peers`), update tray,
/// and return the refreshed [`AppStateDto`].
#[tauri::command]
pub async fn save_settings(
    input: SaveSettingsInput,
    app_handle: AppHandle,
    p2p_manager: State<'_, Arc<P2pManager>>,
) -> Result<AppStateDto, String> {
    let config_path = resolve_target_config_path(true)?;

    let autostart_enabled = match input.autostart_enabled {
        Some(target) => {
            let updated = autostart::set_enabled(target)
                .map_err(|err| format!("Başlangıç ayarı güncellenemedi: {err}"))?;
            tray::update_tray_autostart(&app_handle, updated);
            updated
        }
        None => autostart::is_enabled().unwrap_or(false),
    };

    let (saved_cfg, p2p_status) =
        save_settings_with_manager(&config_path, &input, &p2p_manager, Some(app_handle)).await?;
    let final_path = saved_cfg.config_path.clone().unwrap_or(config_path);

    logging::info(format!(
        "Settings saved to {}; refreshed live P2P AppState",
        final_path.display()
    ));

    Ok(build_app_state_dto(
        true,
        &final_path,
        &saved_cfg,
        &p2p_status,
        autostart_enabled,
    ))
}

/// IPC command: return live P2P status, endpoint addresses, and authorized peers list.
#[tauri::command]
pub async fn get_p2p_status(
    p2p_manager: State<'_, Arc<P2pManager>>,
) -> Result<P2pStatusDto, String> {
    Ok(get_p2p_status_from_manager(&p2p_manager).await)
}

fn format_pairing_qr_log_message(expires_in_secs: u64) -> String {
    format!("Issued single-use P2P pairing QR (expires in {expires_in_secs}s)")
}

/// IPC command: issue a 120-second single-use P2P pairing token and render the v2 QR SVG.
#[tauri::command]
pub async fn issue_p2p_pairing_qr(
    p2p_manager: State<'_, Arc<P2pManager>>,
) -> Result<P2pPairingQrDto, String> {
    let dto = issue_p2p_pairing_qr_from_manager(&p2p_manager).await?;
    logging::info(format_pairing_qr_log_message(dto.expires_in_secs));
    Ok(dto)
}

/// IPC command: revoke an authorized mobile peer from `p2p_state.json` and return
/// the updated `authorized_peers` list.
#[tauri::command]
pub async fn revoke_p2p_peer(
    peer_id: String,
    p2p_manager: State<'_, Arc<P2pManager>>,
) -> Result<Vec<AuthorizedPeerDto>, String> {
    let trimmed = peer_id.trim().to_string();
    let updated = revoke_p2p_peer_from_manager(&p2p_manager, &trimmed).await?;
    logging::info(format!("Revoked P2P peer authorization: {trimmed}"));
    Ok(updated)
}

/// Local-only IPC command: inspect each `watch_root` using `ProjectCollector`'s shared
/// discovery rule and return existence, direct-project flag, project count, and up to 5 names.
#[tauri::command]
pub async fn list_watch_root_summaries(
    watch_roots: Option<Vec<String>>,
) -> Result<Vec<WatchRootSummaryDto>, String> {
    tokio::task::spawn_blocking(move || {
        let cfg = config::load_config(None).unwrap_or_default();
        list_watch_root_summaries_with_overrides(&cfg, watch_roots)
    })
    .await
    .map_err(|err| format!("İzlenen klasör özeti alınamadı: {err}"))
}

/// Local-only IPC command: scan `watch_roots` for `.vergil.yaml` `start_cmd` runners and
/// return their SHA-256 approval status (`approved`, `pending`, or `changed`).
#[tauri::command]
pub async fn list_project_command_approvals() -> Result<Vec<ProjectCommandApprovalDto>, String> {
    tokio::task::spawn_blocking(|| {
        let (cfg, store_path) = load_config_and_approval_store_path()?;
        list_project_command_approvals_for_config(&cfg, &store_path)
    })
    .await
    .map_err(|err| format!("Komut onay listesi okunamadı: {err}"))?
}

/// Local-only IPC command: approve a project's `.vergil.yaml` `start_cmd` after verifying
/// TOCTOU `expected_sha256`, persist atomically to `approved_commands.json`, and refresh P2P state.
#[tauri::command]
pub async fn approve_project_command(
    slug: String,
    expected_sha256: String,
    app_handle: AppHandle,
    p2p_manager: State<'_, Arc<P2pManager>>,
) -> Result<ProjectCommandApprovalDto, String> {
    let (cfg, store_path) = load_config_and_approval_store_path()?;
    let dto = approve_project_command_with_manager(
        &cfg,
        &store_path,
        &slug,
        &expected_sha256,
        &p2p_manager,
        Some(app_handle),
    )
    .await?;
    logging::info(format!(
        "Approved .vergil.yaml command for project '{}' (sha256={})",
        dto.slug, dto.sha256_short
    ));
    Ok(dto)
}

/// Local-only IPC command: revoke a project's `.vergil.yaml` `start_cmd` approval
/// and refresh P2P state.
#[tauri::command]
pub async fn revoke_project_command(
    slug: String,
    app_handle: AppHandle,
    p2p_manager: State<'_, Arc<P2pManager>>,
) -> Result<bool, String> {
    let trimmed = slug.trim().to_string();
    let (cfg, store_path) = load_config_and_approval_store_path()?;
    let revoked = revoke_project_command_with_manager(
        &cfg,
        &store_path,
        &trimmed,
        &p2p_manager,
        Some(app_handle),
    )
    .await?;
    logging::info(format!(
        "Revoked .vergil.yaml command approval for project '{trimmed}' (removed={revoked})"
    ));
    Ok(revoked)
}

/// Validate the optional stats range parameter (`"7d"`, `"30d"`, or `"all"`, defaulting to `"all"`).
pub fn normalize_stats_range(range: Option<&str>) -> Result<String, String> {
    let target = range.unwrap_or("all");
    if VALID_RANGES.contains(&target) {
        Ok(target.to_string())
    } else {
        Err(StatsError::InvalidRange.to_string())
    }
}

/// Collect local stats on a blocking worker thread using an explicit [`VergilConfig`].
pub async fn get_stats_with_config(
    range: Option<String>,
    cfg: VergilConfig,
) -> Result<StatsResponse, String> {
    let range_str = normalize_stats_range(range.as_deref())?;
    tokio::task::spawn_blocking(move || {
        let collector = StatsCollector::new(Arc::new(cfg), Arc::new(Local::now));
        collector
            .collect_stats(&range_str)
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| format!("İstatistikler toplanamadı: {err}"))?
}

/// IPC command: collect local Antigravity and DeepSeek usage statistics (`7d`, `30d`, `all`).
#[tauri::command]
pub async fn get_stats(range: Option<String>) -> Result<StatsResponse, String> {
    let range_str = normalize_stats_range(range.as_deref())?;
    tokio::task::spawn_blocking(move || {
        let cfg = config::load_config(None).unwrap_or_default();
        let collector = StatsCollector::new(Arc::new(cfg), Arc::new(Local::now));
        collector
            .collect_stats(&range_str)
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| format!("İstatistikler toplanamadı: {err}"))?
}

/// IPC command: open native OS folder picker for selecting a watched project directory.
#[tauri::command]
pub async fn pick_watch_folder() -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("İzlenecek Proje Klasörünü Seç")
            .pick_folder()
            .map(|path| path.to_string_lossy().replace('\\', "/"))
    })
    .await
    .map_err(|err| format!("Klasör seçici açılamadı: {err}"))
}

async fn resolve_shared_app_state(manager: &P2pManager) -> AppState {
    if let Some(state) = manager.current_app_state().await {
        return state;
    }
    let cfg = config::load_config(None).unwrap_or_default();
    let fallback = AppState::from_config(cfg);
    manager.set_app_state(fallback.clone()).await;
    fallback
}

/// Collect the shared overview snapshot via `manager`'s live [`AppState`].
pub async fn get_projects_overview_from_manager(
    manager: &P2pManager,
    force_refresh: Option<bool>,
) -> Result<OverviewResponse, String> {
    let state = resolve_shared_app_state(manager).await;
    if force_refresh.unwrap_or(false) {
        service::collect_overview_response_fresh(&state).await
    } else {
        service::collect_overview_response(&state).await
    }
}

/// Collect local-scope project detail, bounded `vergil-runner.log` tail, and approval status.
pub async fn get_project_detail_local_from_manager(
    manager: &P2pManager,
    slug: String,
) -> Result<LocalProjectDetailDto, String> {
    let state = resolve_shared_app_state(manager).await;
    let projects = Arc::clone(&state.projects);
    tokio::task::spawn_blocking(move || {
        let trimmed = slug.trim();
        let detail = projects
            .get_detail_with_scope(trimmed, AccessScope::Local)
            .map_err(|err| err.detail().to_string())?;
        let log_tail = projects
            .read_runner_log_tail(trimmed, MAX_RUNNER_LOG_TAIL_LINES)
            .map_err(|err| err.detail().to_string())?;
        let (approval_status, has_configured_runner) = projects
            .inspect_runner_setup(trimmed)
            .map_err(|err| err.detail().to_string())?;

        Ok(LocalProjectDetailDto {
            detail,
            runner_log_path: log_tail.path,
            runner_log_lines: log_tail.lines,
            runner_log_updated_at: log_tail.updated_at,
            approval_status: approval_status.map(|s| s.as_str().to_string()),
            has_configured_runner,
        })
    })
    .await
    .map_err(|err| format!("Proje detayı alınamadı: {err}"))?
}

/// Start a project locally (enforcing SHA-256 approval / `project_runners`, cwd, STOP.md, cooldown)
/// and invalidate the shared overview cache on success.
pub async fn start_project_local_from_manager(
    manager: &P2pManager,
    slug: String,
) -> Result<StartResponse, String> {
    let state = resolve_shared_app_state(manager).await;
    let projects = Arc::clone(&state.projects);
    let resp = tokio::task::spawn_blocking(move || {
        projects
            .start_project_with_scope(slug.trim(), AccessScope::Local)
            .map_err(|err| err.detail().to_string())
    })
    .await
    .map_err(|err| format!("Proje başlatma görevi başarısız oldu: {err}"))??;

    state.invalidate_overview_cache();
    Ok(resp)
}

/// Stop a project locally (`graceful`, `cancel_graceful`, or `force` with `confirm_slug` +
/// PID+start-time verification) and invalidate the shared overview cache on success.
pub async fn stop_project_local_from_manager(
    manager: &P2pManager,
    slug: String,
    mode: String,
    confirm_slug: Option<String>,
) -> Result<StopResponse, String> {
    let state = resolve_shared_app_state(manager).await;
    let projects = Arc::clone(&state.projects);
    let resp = tokio::task::spawn_blocking(move || {
        projects
            .stop_project_with_scope(
                slug.trim(),
                mode.trim(),
                confirm_slug.as_deref(),
                AccessScope::Local,
            )
            .map_err(|err| err.detail().to_string())
    })
    .await
    .map_err(|err| format!("Proje durdurma görevi başarısız oldu: {err}"))??;

    state.invalidate_overview_cache();
    Ok(resp)
}

/// Local-only IPC command: return the shared project & quota overview snapshot.
#[tauri::command]
pub async fn get_projects_overview(
    force_refresh: Option<bool>,
    p2p_manager: State<'_, Arc<P2pManager>>,
) -> Result<OverviewResponse, String> {
    get_projects_overview_from_manager(&p2p_manager, force_refresh).await
}

/// Local-only IPC command: return local project detail, bounded `vergil-runner.log` tail,
/// and `.vergil.yaml` approval status.
#[tauri::command]
pub async fn get_project_detail_local(
    slug: String,
    p2p_manager: State<'_, Arc<P2pManager>>,
) -> Result<LocalProjectDetailDto, String> {
    get_project_detail_local_from_manager(&p2p_manager, slug).await
}

/// Local-only IPC command: start a project runner locally and invalidate shared overview cache.
#[tauri::command]
pub async fn start_project_local(
    slug: String,
    p2p_manager: State<'_, Arc<P2pManager>>,
) -> Result<StartResponse, String> {
    let resp = start_project_local_from_manager(&p2p_manager, slug).await?;
    logging::info(format!(
        "Locally started project '{}' (pid={}, log={})",
        resp.slug, resp.pid, resp.log_path
    ));
    Ok(resp)
}

/// Local-only IPC command: stop a project runner locally and invalidate shared overview cache.
#[tauri::command]
pub async fn stop_project_local(
    slug: String,
    mode: String,
    confirm_slug: Option<String>,
    p2p_manager: State<'_, Arc<P2pManager>>,
) -> Result<StopResponse, String> {
    let resp = stop_project_local_from_manager(&p2p_manager, slug.clone(), mode, confirm_slug).await?;
    logging::info(format!(
        "Locally executed stop on project '{}' (mode={}, new_state={})",
        slug.trim(),
        resp.mode,
        resp.new_state
    ));
    Ok(resp)
}

/// IPC command: open `~/.vergil/server.log` in the OS default application.
#[tauri::command]
pub fn open_log_file() -> Result<(), String> {
    tray::open_log_file().map_err(|err| format!("Log dosyası açılamadı: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::fs;
    use tempfile::TempDir;

    use crate::config::{
        AntigravityStatsConfig, CacheTtlConfig, DeepSeekConfig, ProjectRunnerConfig,
    };
    use crate::p2p::store::{P2pStore, P2P_STATE_FILENAME};
    use crate::service::AppState;

    #[test]
    fn render_qr_svg_outputs_valid_inline_svg_with_white_background() {
        let payload = r#"{"v":2,"app":"vergil","mode":"p2p","node_id":"node123","pair_token":"0123456789abcdef"}"#;
        let svg = render_qr_svg(payload).expect("render svg");
        assert!(
            svg.starts_with("<svg"),
            "expected inline <svg, got: {}",
            &svg[..svg.len().min(60)]
        );
        assert!(svg.ends_with("</svg>"));
        assert!(svg.contains("#ffffff"));
        assert!(svg.contains("<path") || svg.contains("<rect"));
        assert!(render_qr_svg("   ").is_err());
    }

    #[test]
    fn save_settings_preserves_project_runners_and_advanced_fields_atomically() {
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("config.yaml");
        let watch_a = tmp.path().join("projects-a");
        let watch_b = tmp.path().join("projects-b");
        fs::create_dir_all(&watch_a).expect("mkdir a");
        fs::create_dir_all(&watch_b).expect("mkdir b");
        let runner_cwd = watch_a.join("demo-app").to_string_lossy().replace('\\', "/");

        // Pre-populate config with advanced fields that the desktop UI does not edit directly.
        let initial = VergilConfig {
            project_runners: BTreeMap::from([(
                "demo-app".to_string(),
                ProjectRunnerConfig {
                    command: vec![
                        "powershell".to_string(),
                        "-File".to_string(),
                        "ralph.ps1".to_string(),
                    ],
                    cwd: Some(runner_cwd),
                },
            )]),
            ignore_dirs: vec![".git".to_string(), "target".to_string(), "dist".to_string()],
            antigravity_stats: AntigravityStatsConfig {
                roots: vec![tmp.path().join("brain")],
                cache_file: tmp.path().join("custom-stats-cache.json"),
            },
            deepseek: DeepSeekConfig {
                api_key_env: "OLD_KEY_ENV".to_string(),
                usage_ledger_file: tmp.path().join("custom-ledger.jsonl"),
                usage_ledger_paths: vec![tmp.path().join("preserved-ledger.jsonl")],
                daily_baseline_file: tmp.path().join("custom-baseline.json"),
                warn_balance_usd: 2.0,
                danger_balance_usd: 0.75,
            },
            cache_ttl_seconds: CacheTtlConfig {
                agy_usage: 45,
                deepseek_balance: 240,
                project_scan: 12,
            },
            ..VergilConfig::default()
        };
        config::save_config(&initial, &cfg_path).expect("save initial config");

        let input = SaveSettingsInput {
            allow_remote_logs: false,
            allow_remote_stop: false,
            allow_remote_start: true,
            watch_roots: vec![
                "".to_string(),
                "   ".to_string(),
                watch_a.to_string_lossy().into_owned(),
                watch_b.to_string_lossy().into_owned(),
            ],
            modules: Some(ModulesDto {
                git: true,
                bmad: false,
                ralph: true,
                agy_usage: true,
                deepseek_balance: false,
                antigravity_stats: true,
            }),
            deepseek_api_key_env: "MY_DEEPSEEK_KEY".to_string(),
            deepseek_usage_ledger_paths: None,
            warn_balance_usd: 3.0,
            danger_balance_usd: 1.0,
            autostart_enabled: None,
        };

        let _saved = apply_settings_to_path(&cfg_path, &input).expect("apply settings");

        // Reload from disk and verify edited + preserved fields.
        let reloaded = config::load_config(Some(&cfg_path)).expect("reload saved config");
        assert!(!reloaded.security.allow_remote_logs);
        assert!(!reloaded.security.allow_remote_stop);
        assert!(reloaded.security.allow_remote_start);
        assert_eq!(reloaded.watch_roots.len(), 2);
        assert!(!reloaded.modules.bmad);
        assert!(!reloaded.modules.deepseek_balance);
        assert_eq!(reloaded.deepseek.api_key_env, "MY_DEEPSEEK_KEY");
        assert!((reloaded.deepseek.warn_balance_usd - 3.0).abs() < f64::EPSILON);
        assert!((reloaded.deepseek.danger_balance_usd - 1.0).abs() < f64::EPSILON);

        // Advanced fields must be preserved verbatim.
        assert_eq!(reloaded.project_runners, initial.project_runners);
        assert_eq!(reloaded.ignore_dirs, initial.ignore_dirs);
        assert_eq!(
            reloaded.antigravity_stats.cache_file,
            initial.antigravity_stats.cache_file
        );
        assert_eq!(reloaded.cache_ttl_seconds, initial.cache_ttl_seconds);
        assert_eq!(
            reloaded.deepseek.usage_ledger_file,
            initial.deepseek.usage_ledger_file
        );
        assert_eq!(
            reloaded.deepseek.daily_baseline_file,
            initial.deepseek.daily_baseline_file
        );

        // No leftover atomic .tmp files.
        let leftovers: Vec<_> = fs::read_dir(tmp.path())
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn save_settings_rejects_invalid_balances() {
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("config.yaml");

        let valid_base = SaveSettingsInput {
            allow_remote_logs: true,
            allow_remote_stop: true,
            allow_remote_start: false,
            watch_roots: vec![],
            modules: None,
            deepseek_api_key_env: "DEEPSEEK_API_KEY".to_string(),
            deepseek_usage_ledger_paths: None,
            warn_balance_usd: 1.5,
            danger_balance_usd: 0.5,
            autostart_enabled: None,
        };

        let mut bad_balance = valid_base.clone();
        bad_balance.warn_balance_usd = 0.5;
        bad_balance.danger_balance_usd = 1.0;
        assert!(apply_settings_to_path(&cfg_path, &bad_balance).is_err());

        let mut negative_warn = valid_base.clone();
        negative_warn.warn_balance_usd = -0.1;
        assert!(apply_settings_to_path(&cfg_path, &negative_warn).is_err());

        let mut nan_danger = valid_base;
        nan_danger.danger_balance_usd = f64::NAN;
        assert!(apply_settings_to_path(&cfg_path, &nan_danger).is_err());
    }

    #[tokio::test]
    async fn get_stats_accepts_valid_ranges_and_rejects_invalid_ranges() {
        let tmp = TempDir::new().expect("tempdir");
        let mut cfg = VergilConfig::default();
        cfg.antigravity_stats.roots = vec![tmp.path().join("brain")];
        cfg.antigravity_stats.cache_file = tmp.path().join("stats-cache.json");
        cfg.deepseek.usage_ledger_file = tmp.path().join("usage-ledger.jsonl");

        // Default None -> "all"
        let default_res = get_stats_with_config(None, cfg.clone())
            .await
            .expect("default range should succeed");
        assert_eq!(default_res.range, "all");
        assert_eq!(default_res.cards.len(), 2);

        // Explicit valid ranges: 7d, 30d, all
        for valid in ["7d", "30d", "all"] {
            let res = get_stats_with_config(Some(valid.to_string()), cfg.clone())
                .await
                .unwrap_or_else(|e| panic!("range {valid} failed: {e}"));
            assert_eq!(res.range, valid);
        }

        // Invalid ranges rejected by both helper and IPC command
        for invalid in ["", "1d", "90d", "ALL", " 7d "] {
            assert!(
                get_stats_with_config(Some(invalid.to_string()), cfg.clone())
                    .await
                    .is_err(),
                "expected invalid range to fail in helper: {invalid:?}"
            );
            assert!(
                get_stats(Some(invalid.to_string())).await.is_err(),
                "expected invalid range to fail in get_stats: {invalid:?}"
            );
        }
    }

    #[test]
    fn save_settings_preserves_or_updates_deepseek_usage_ledger_paths() {
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("config.yaml");
        let existing_path = tmp.path().join("existing-ledger.jsonl");

        let mut initial = VergilConfig::default();
        initial.deepseek.usage_ledger_paths = vec![existing_path.clone()];
        config::save_config(&initial, &cfg_path).expect("save initial");

        // 1. Omitted in JSON -> deserializes as None and preserves existing paths;
        //    omitted allow_remote_logs defaults to true and omitted modules keeps ModulesConfig::default().
        let omitted_json = r#"{"allow_remote_stop":true}"#;
        let input_none: SaveSettingsInput =
            serde_json::from_str(omitted_json).expect("deserialize without ledger paths");
        assert!(input_none.allow_remote_logs);
        assert!(input_none.modules.is_none());
        assert!(input_none.deepseek_usage_ledger_paths.is_none());

        let saved_none = apply_settings_to_path(&cfg_path, &input_none).expect("save with None");
        assert!(saved_none.security.allow_remote_logs);
        assert_eq!(saved_none.modules, ModulesConfig::default());
        assert_eq!(
            saved_none.deepseek.usage_ledger_paths,
            vec![existing_path.clone()]
        );
        let reloaded_none = config::load_config(Some(&cfg_path)).expect("reload after None");
        assert_eq!(
            reloaded_none.deepseek.usage_ledger_paths,
            vec![existing_path]
        );

        // 2. Explicit Some(...) cleans blanks, expands paths, updates config, and surfaces in DTO.
        let extra_dir = tmp.path().join("custom-dir");
        let mut input_some = input_none;
        input_some.deepseek_usage_ledger_paths = Some(vec![
            "".to_string(),
            "   ".to_string(),
            "~/.vergil/custom.jsonl".to_string(),
            extra_dir.to_string_lossy().into_owned(),
        ]);

        let saved_some = apply_settings_to_path(&cfg_path, &input_some).expect("save with Some");
        assert_eq!(saved_some.deepseek.usage_ledger_paths.len(), 2);
        assert!(!saved_some.deepseek.usage_ledger_paths[0]
            .to_string_lossy()
            .starts_with('~'));
        assert_eq!(saved_some.deepseek.usage_ledger_paths[1], extra_dir);

        let reloaded_some = config::load_config(Some(&cfg_path)).expect("reload after Some");
        assert_eq!(
            reloaded_some.deepseek.usage_ledger_paths,
            saved_some.deepseek.usage_ledger_paths
        );

        let dto = EditableConfigDto::from(&reloaded_some);
        assert_eq!(dto.deepseek_usage_ledger_paths.len(), 2);
        assert!(dto
            .deepseek_usage_ledger_paths
            .iter()
            .all(|p| !p.contains('\\')));
    }

    #[tokio::test]
    async fn p2p_ipc_status_qr_revocation_and_no_secret_leakage() {
        let tmp = TempDir::new().expect("tempdir");
        let state_path = tmp.path().join(P2P_STATE_FILENAME);
        let store = Arc::new(P2pStore::load_or_create(&state_path).expect("create p2p store"));

        // Extract secret_key_hex from disk so we can assert it never leaks into DTOs.
        let persisted_raw = fs::read_to_string(&state_path).expect("read p2p_state.json");
        let persisted_json: serde_json::Value =
            serde_json::from_str(&persisted_raw).expect("parse p2p_state.json");
        let secret_key_hex = persisted_json["secret_key_hex"]
            .as_str()
            .expect("secret_key_hex")
            .to_string();

        // Authorize two peers in the store before starting the manager.
        let t1 = store.issue_pair_token(120).expect("token 1");
        store
            .consume_pair_token(&t1, "peer-alpha", "Pixel Phone")
            .expect("pair alpha")
            .expect("alpha paired");
        let t2 = store.issue_pair_token(120).expect("token 2");
        store
            .consume_pair_token(&t2, "peer-beta", "Tablet Device")
            .expect("pair beta")
            .expect("beta paired");

        let manager = P2pManager::with_store(Arc::clone(&store));
        let cfg = VergilConfig::default();
        let _ = manager
            .start_local_with_state(AppState::from_config(cfg), Arc::clone(&store))
            .await;

        // 1. get_p2p_status returns running status, node_id, and both peers.
        let status_dto = get_p2p_status_from_manager(&manager).await;
        assert!(status_dto.running);
        assert_eq!(
            status_dto.node_id.as_deref(),
            Some(store.node_id_string().as_str())
        );
        assert!(status_dto.server_error.is_none());
        assert_eq!(status_dto.authorized_peers.len(), 2);
        assert_eq!(status_dto.authorized_peers[0].peer_id, "peer-alpha");
        assert_eq!(status_dto.authorized_peers[0].device_name, "Pixel Phone");
        assert!(status_dto.authorized_peers[0].paired_at_unix_ms > 0);
        assert!(status_dto.authorized_peers[0].last_seen_unix_ms > 0);

        let status_serialized =
            serde_json::to_string(&status_dto).expect("serialize P2pStatusDto");
        assert!(!status_serialized.contains(&secret_key_hex));

        // 2. issue_p2p_pairing_qr returns valid SVG, 120s TTL, activates a single-use token,
        //    and leaks neither secret_key nor raw pair_token in the DTO fields.
        assert!(!store.has_active_pair_token());
        let qr_dto = issue_p2p_pairing_qr_from_manager(&manager)
            .await
            .expect("issue pairing qr");
        assert!(store.has_active_pair_token());
        assert_eq!(qr_dto.expires_in_secs, 120);
        assert_eq!(qr_dto.node_id, store.node_id_string());
        assert!(qr_dto.svg.starts_with("<svg"));
        assert!(qr_dto.svg.ends_with("</svg>"));
        assert!(qr_dto.svg.contains("#ffffff"));

        let qr_serialized = serde_json::to_string(&qr_dto).expect("serialize P2pPairingQrDto");
        assert!(!qr_serialized.contains(&secret_key_hex));
        assert!(!qr_serialized.contains("pair_token"));

        let log_line = format_pairing_qr_log_message(qr_dto.expires_in_secs);
        assert!(log_line.contains("120s"));
        assert!(!log_line.contains(&secret_key_hex));
        assert!(!log_line.contains("pair_token"));

        // 3. revoke_p2p_peer rejects empty peer_id and removes target peer durably.
        assert!(revoke_p2p_peer_from_manager(&manager, "   ").await.is_err());

        let remaining = revoke_p2p_peer_from_manager(&manager, "peer-alpha")
            .await
            .expect("revoke peer-alpha");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].peer_id, "peer-beta");
        assert!(!store.is_authorized("peer-alpha"));
        assert!(store.is_authorized("peer-beta"));

        // Verify persistence on disk after reload.
        let reloaded_store = P2pStore::load_or_create(&state_path).expect("reload store");
        assert!(!reloaded_store.is_authorized("peer-alpha"));
        assert!(reloaded_store.is_authorized("peer-beta"));

        manager.shutdown().await;
    }

    #[tokio::test]
    async fn save_settings_refreshes_p2p_app_state_keeping_node_id_and_peers() {
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("config.yaml");
        let watch_dir = tmp.path().join("watched-projects");
        fs::create_dir_all(&watch_dir).expect("mkdir watch_dir");

        let store = Arc::new(
            P2pStore::load_or_create(tmp.path().join(P2P_STATE_FILENAME))
                .expect("create p2p store"),
        );
        let token = store.issue_pair_token(120).expect("issue token");
        store
            .consume_pair_token(&token, "peer-keep-me", "Kept Device")
            .expect("consume")
            .expect("paired");

        let manager = P2pManager::with_store(Arc::clone(&store));
        let initial_snap = manager
            .start_local_with_state(AppState::from_config(VergilConfig::default()), Arc::clone(&store))
            .await;
        assert!(initial_snap.running);
        let initial_node_id = initial_snap.node_id.clone().expect("initial node_id");
        assert_eq!(initial_snap.authorized_peers.len(), 1);

        let input = SaveSettingsInput {
            allow_remote_logs: false,
            allow_remote_stop: false,
            allow_remote_start: true,
            watch_roots: vec![watch_dir.to_string_lossy().into_owned()],
            modules: Some(ModulesDto {
                git: true,
                bmad: false,
                ralph: true,
                agy_usage: false,
                deepseek_balance: true,
                antigravity_stats: true,
            }),
            deepseek_api_key_env: "CUSTOM_DS_KEY".to_string(),
            deepseek_usage_ledger_paths: None,
            warn_balance_usd: 2.5,
            danger_balance_usd: 0.75,
            autostart_enabled: None,
        };

        let (saved_cfg, refreshed_snap) =
            save_settings_with_manager(&cfg_path, &input, &manager, None)
                .await
                .expect("save settings with manager");

        assert!(refreshed_snap.running);
        assert_eq!(refreshed_snap.node_id.as_deref(), Some(initial_node_id.as_str()));
        assert_eq!(refreshed_snap.authorized_peers.len(), 1);
        assert_eq!(refreshed_snap.authorized_peers[0].peer_id, "peer-keep-me");
        assert!(!saved_cfg.security.allow_remote_logs);
        assert!(!saved_cfg.security.allow_remote_stop);
        assert!(saved_cfg.security.allow_remote_start);

        let live_cfg = manager.current_config().await.expect("live config");
        assert!(!live_cfg.security.allow_remote_logs);
        assert!(!live_cfg.security.allow_remote_stop);
        assert!(live_cfg.security.allow_remote_start);
        assert!(!live_cfg.modules.bmad);
        assert!(!live_cfg.modules.agy_usage);
        assert_eq!(live_cfg.watch_roots.len(), 1);

        // AppStateDto must contain zero legacy HTTP/token fields.
        let app_dto = build_app_state_dto(true, &cfg_path, &saved_cfg, &refreshed_snap, false);
        assert!(app_dto.p2p_running);
        assert_eq!(app_dto.node_id.as_deref(), Some(initial_node_id.as_str()));
        let dto_json = serde_json::to_string(&app_dto).expect("serialize AppStateDto");
        for forbidden in ["auth_token", "public_url", "path_prefix", "stealth_mode", "bind_addr"] {
            assert!(
                !dto_json.contains(forbidden),
                "AppStateDto must not expose legacy field {forbidden:?}: {dto_json}"
            );
        }

        manager.shutdown().await;
    }

    #[tokio::test]
    async fn command_approval_ipc_lists_approves_enforces_toctou_and_revokes() {
        let tmp = TempDir::new().expect("tempdir");
        let watch_dir = tmp.path().join("watched");
        let cfg_dir = tmp.path().join("cfg");
        fs::create_dir_all(&watch_dir).expect("mkdir watch_dir");
        fs::create_dir_all(&cfg_dir).expect("mkdir cfg_dir");

        // Project A: valid .vergil.yaml start_cmd + nested cwd + ignored stop_cmd
        let proj_a = watch_dir.join("proj-alpha");
        fs::create_dir_all(proj_a.join(".git")).expect("mkdir .git");
        fs::create_dir_all(proj_a.join("runner")).expect("mkdir runner");
        fs::write(
            proj_a.join(".vergil.yaml"),
            "start_cmd: [\"python\", \"-u\", \"run.py\"]\ncwd: \"runner\"\nstop_cmd: [\"echo\", \"ignored\"]\n",
        )
        .expect("write proj-alpha yaml");

        // Project B: invalid plain shell string -> excluded from approval list
        let proj_b = watch_dir.join("proj-invalid");
        fs::create_dir_all(proj_b.join(".git")).expect("mkdir .git");
        fs::write(proj_b.join(".vergil.yaml"), "start_cmd: \"echo hi\"\n")
            .expect("write proj-invalid yaml");

        let cfg_path = cfg_dir.join("config.yaml");
        let approval_store_path =
            CommandApprovalStore::path_for_config(Some(&cfg_path)).expect("approval store path");

        let mut cfg = VergilConfig {
            watch_roots: vec![watch_dir],
            config_path: Some(cfg_path),
            ..VergilConfig::default()
        };
        cfg.security.allow_remote_start = true;

        let p2p_store = Arc::new(
            P2pStore::load_or_create(cfg_dir.join(P2P_STATE_FILENAME)).expect("create p2p store"),
        );
        let manager = P2pManager::with_store(Arc::clone(&p2p_store));
        let initial_snap = manager
            .start_local_with_state(AppState::from_config(cfg.clone()), Arc::clone(&p2p_store))
            .await;
        let initial_node_id = initial_snap.node_id.clone().expect("node_id");

        // 1. Initial list shows only proj-alpha as pending
        let initial_list =
            list_project_command_approvals_for_config(&cfg, &approval_store_path).expect("list");
        assert_eq!(initial_list.len(), 1);
        assert_eq!(initial_list[0].slug, "proj-alpha");
        assert_eq!(initial_list[0].status, "pending");
        assert_eq!(initial_list[0].command_preview, "python -u run.py");
        assert_eq!(initial_list[0].cwd, "runner");
        assert_eq!(initial_list[0].sha256.len(), 64);
        assert_eq!(initial_list[0].sha256_short.len(), 12);
        let sha_v1 = initial_list[0].sha256.clone();

        // 2. TOCTOU test: file mutates before approve call -> old expected_sha256 rejected!
        fs::write(
            proj_a.join(".vergil.yaml"),
            "start_cmd: [\"python\", \"-u\", \"run.py\", \"--extra\"]\ncwd: \"runner\"\n",
        )
        .expect("mutate yaml before approve");

        let toctou_err = approve_project_command_with_manager(
            &cfg,
            &approval_store_path,
            "proj-alpha",
            &sha_v1,
            &manager,
            None,
        )
        .await
        .expect_err("stale expected_sha256 must be rejected");
        assert!(toctou_err.contains("TOCTOU"));

        // 3. Re-list gets new SHA-256 -> approve succeeds and preserves P2P NodeId
        let refreshed_list =
            list_project_command_approvals_for_config(&cfg, &approval_store_path).expect("relist");
        let sha_v2 = refreshed_list[0].sha256.clone();
        assert_ne!(sha_v2, sha_v1);

        let approved_dto = approve_project_command_with_manager(
            &cfg,
            &approval_store_path,
            "proj-alpha",
            &sha_v2,
            &manager,
            None,
        )
        .await
        .expect("approve v2");
        assert_eq!(approved_dto.status, "approved");
        assert_eq!(approved_dto.sha256, sha_v2);
        assert_eq!(
            manager.status().await.node_id.as_deref(),
            Some(initial_node_id.as_str())
        );

        let after_approve =
            list_project_command_approvals_for_config(&cfg, &approval_store_path)
                .expect("list after approve");
        assert_eq!(after_approve[0].status, "approved");

        // 4. Mutate single character after approval -> list reports "changed"
        fs::write(
            proj_a.join(".vergil.yaml"),
            "start_cmd: [\"python\", \"-u\", \"run.py\", \"--extrA\"]\ncwd: \"runner\"\n",
        )
        .expect("mutate after approve");
        let after_mutate =
            list_project_command_approvals_for_config(&cfg, &approval_store_path)
                .expect("list after mutate");
        assert_eq!(after_mutate[0].status, "changed");

        // 5. Revoke clears approval and returns status to "pending"
        let removed = revoke_project_command_with_manager(
            &cfg,
            &approval_store_path,
            "proj-alpha",
            &manager,
            None,
        )
        .await
        .expect("revoke");
        assert!(removed);
        let after_revoke =
            list_project_command_approvals_for_config(&cfg, &approval_store_path)
                .expect("list after revoke");
        assert_eq!(after_revoke[0].status, "pending");

        manager.shutdown().await;
    }

    #[test]
    fn watch_root_summaries_report_missing_direct_empty_and_multi_project_roots() {
        let tmp = tempfile::tempdir().expect("tempdir");

        // 1. Non-existent directory
        let missing_dir = tmp.path().join("does-not-exist");

        // 2. Direct project directory (package.json without .git, plus src/ subdir)
        let direct_proj = tmp.path().join("single-app");
        fs::create_dir_all(direct_proj.join("src")).expect("mkdir direct_proj/src");
        fs::write(direct_proj.join("package.json"), "{}\n").expect("write package.json");

        // 3. Existing directory with 0 projects (only plain/ empty subdir)
        let empty_workspace = tmp.path().join("empty-workspace");
        fs::create_dir_all(empty_workspace.join("plain")).expect("mkdir plain");

        // 4. Parent workspace with 7 projects (names capped at 5) + plain subdir skipped
        let multi_workspace = tmp.path().join("multi-workspace");
        fs::create_dir_all(multi_workspace.join("plain")).expect("mkdir multi plain");
        for idx in 1..=7 {
            let proj_dir = multi_workspace.join(format!("proj-{idx:02}"));
            fs::create_dir_all(&proj_dir).expect("mkdir proj");
            if idx % 3 == 0 {
                fs::create_dir_all(proj_dir.join(".git")).expect("mkdir .git");
            } else if idx % 2 == 0 {
                fs::write(proj_dir.join("Cargo.toml"), "[package]\nname = \"x\"\n")
                    .expect("write Cargo.toml");
            } else {
                fs::write(proj_dir.join(".vergil.yaml"), "agent: demo\n")
                    .expect("write .vergil.yaml");
            }
        }

        let cfg = VergilConfig {
            watch_roots: vec![
                missing_dir.clone(),
                direct_proj.clone(),
                empty_workspace.clone(),
                multi_workspace.clone(),
            ],
            ..VergilConfig::default()
        };

        let summaries = list_watch_root_summaries_for_config(&cfg);
        assert_eq!(summaries.len(), 4);

        // Missing root
        assert_eq!(
            summaries[0].path,
            missing_dir.to_string_lossy().replace('\\', "/")
        );
        assert!(!summaries[0].path.contains('\\'));
        assert!(!summaries[0].exists);
        assert!(!summaries[0].direct_project);
        assert_eq!(summaries[0].project_count, 0);
        assert!(summaries[0].project_names.is_empty());

        // Direct project root
        assert_eq!(
            summaries[1].path,
            direct_proj.to_string_lossy().replace('\\', "/")
        );
        assert!(summaries[1].exists);
        assert!(summaries[1].direct_project);
        assert_eq!(summaries[1].project_count, 1);
        assert_eq!(summaries[1].project_names, vec!["single-app"]);

        // Empty workspace (0 projects)
        assert_eq!(
            summaries[2].path,
            empty_workspace.to_string_lossy().replace('\\', "/")
        );
        assert!(summaries[2].exists);
        assert!(!summaries[2].direct_project);
        assert_eq!(summaries[2].project_count, 0);
        assert!(summaries[2].project_names.is_empty());

        // Multi-project workspace (7 projects, first 5 names returned)
        assert_eq!(
            summaries[3].path,
            multi_workspace.to_string_lossy().replace('\\', "/")
        );
        assert!(summaries[3].exists);
        assert!(!summaries[3].direct_project);
        assert_eq!(summaries[3].project_count, 7);
        assert_eq!(
            summaries[3].project_names,
            vec!["proj-01", "proj-02", "proj-03", "proj-04", "proj-05"]
        );

        // Override mode (used by unsaved Settings draft)
        let override_summaries = list_watch_root_summaries_with_overrides(
            &cfg,
            Some(vec![direct_proj.to_string_lossy().into_owned()]),
        );
        assert_eq!(override_summaries.len(), 1);
        assert!(override_summaries[0].direct_project);
        assert_eq!(override_summaries[0].project_names, vec!["single-app"]);
    }

    #[tokio::test]
    async fn local_project_ipc_works_offline_reads_log_tail_and_invalidates_shared_cache() {
        use std::sync::atomic::{AtomicI64, Ordering};

        let tmp = tempfile::tempdir().expect("tempdir");
        let watch_dir = tmp.path().join("workspace");
        let proj_dir = watch_dir.join("demo-proj");
        let ralph_dir = proj_dir.join(".verify").join("ralph");
        fs::create_dir_all(proj_dir.join(".git")).expect("mkdir .git");
        fs::create_dir_all(&ralph_dir).expect("mkdir ralph");
        fs::write(
            proj_dir.join(".vergil.yaml"),
            "start_cmd: [\"cargo\", \"check\"]\n",
        )
        .expect("write .vergil.yaml");
        fs::write(
            ralph_dir.join("vergil-runner.log"),
            "booting runner\nstep 1 ok\n",
        )
        .expect("write runner log");

        let cfg_path = tmp.path().join("config.yaml");
        let mut cfg = VergilConfig {
            watch_roots: vec![watch_dir],
            config_path: Some(cfg_path),
            ..VergilConfig::default()
        };
        cfg.modules.agy_usage = false;
        cfg.modules.deepseek_balance = false;
        cfg.modules.antigravity_stats = false;
        cfg.security.allow_remote_logs = false;
        cfg.security.allow_remote_start = false;
        cfg.security.allow_remote_stop = false;

        let tick = Arc::new(AtomicI64::new(0));
        let tick_ref = Arc::clone(&tick);
        let base_dt = chrono::DateTime::parse_from_rfc3339("2026-12-30T09:00:00+03:00")
            .expect("base dt")
            .with_timezone(&Local);
        let now_fn = Arc::new(move || {
            let secs = tick_ref.fetch_add(1, Ordering::SeqCst);
            base_dt + chrono::Duration::seconds(secs)
        });

        // Manager without any running P2P server (offline mode) still serves shared AppState.
        let manager = P2pManager::new();
        manager
            .set_app_state(AppState::with_now(cfg, now_fn))
            .await;

        let overview_1 = get_projects_overview_from_manager(&manager, Some(false))
            .await
            .expect("overview 1");
        assert_eq!(overview_1.projects.len(), 1);
        assert_eq!(overview_1.projects[0].slug, "demo-proj");

        // Second non-forced overview hits the 2s shared cache.
        let overview_2 = get_projects_overview_from_manager(&manager, Some(false))
            .await
            .expect("overview 2");
        assert_eq!(overview_2.generated_at, overview_1.generated_at);

        // Local detail includes runner log tail + pending approval status even with remote flags false.
        let detail_dto = get_project_detail_local_from_manager(&manager, "demo-proj".to_string())
            .await
            .expect("local detail");
        assert_eq!(detail_dto.detail.slug, "demo-proj");
        assert!(!detail_dto.detail.can_start);
        assert_eq!(
            detail_dto.runner_log_path.as_deref(),
            Some(".verify/ralph/vergil-runner.log")
        );
        assert_eq!(
            detail_dto.runner_log_lines,
            vec!["booting runner", "step 1 ok"]
        );
        assert_eq!(detail_dto.approval_status.as_deref(), Some("pending"));
        assert!(detail_dto.has_configured_runner);

        // Unapproved start is rejected locally too.
        let start_err = start_project_local_from_manager(&manager, "demo-proj".to_string())
            .await
            .expect_err("unapproved start must fail");
        assert!(start_err.contains("approval"));

        // Local graceful stop succeeds even with allow_remote_stop=false and invalidates overview cache.
        let stop_res = stop_project_local_from_manager(
            &manager,
            "demo-proj".to_string(),
            "graceful".to_string(),
            None,
        )
        .await
        .expect("local graceful stop");
        assert!(stop_res.ok);
        assert!(ralph_dir.join("STOP.md").is_file());

        // Cache was invalidated -> next non-forced overview refreshes timestamp.
        let overview_3 = get_projects_overview_from_manager(&manager, Some(false))
            .await
            .expect("overview 3");
        assert_ne!(overview_3.generated_at, overview_1.generated_at);
    }
}
