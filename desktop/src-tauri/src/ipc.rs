//! Local-only Tauri 2 IPC commands, configuration editor, token management, and QR SVG generation.
//!
//! Security boundary:
//! - None of these operations are ever exposed over the Axum HTTP API.
//! - Auth tokens and API keys are never written to any log line.
//! - `get_app_state` never returns the raw bearer token (only `has_auth_token` and masked preview).
//! - `open_external_url` enforces a strict fail-closed whitelist (`https://tailscale.com/` and
//!   `https://login.tailscale.com/`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use chrono::Local;
use qrcode::render::svg;
use qrcode::{EcLevel, QrCode};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::auth::PLACEHOLDER_TOKEN;
use crate::collectors::stats::{StatsCollector, StatsError, StatsResponse, VALID_RANGES};
use crate::config::{self, ModulesConfig, VergilConfig};
use crate::{autostart, logging, tailscale, tray, ServerManager, ServerStatusSnapshot};

const DEFAULT_HOST: &str = "127.0.0.1";
const DEFAULT_DEEPSEEK_ENV: &str = "DEEPSEEK_API_KEY";

fn default_host() -> String {
    DEFAULT_HOST.to_string()
}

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
    pub host: String,
    pub port: u16,
    pub public_url: String,
    pub path_prefix: String,
    pub stealth_mode: bool,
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
            host: cfg.server.host.clone(),
            port: cfg.server.port,
            public_url: cfg.server.public_url.clone(),
            path_prefix: cfg.server.path_prefix.clone(),
            stealth_mode: cfg.server.stealth_mode,
            allow_remote_stop: cfg.server.allow_remote_stop,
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
    pub server_running: bool,
    pub bind_addr: Option<String>,
    pub server_error: Option<String>,
    pub autostart_enabled: bool,
    pub has_auth_token: bool,
    pub auth_token_preview: Option<String>,
    pub config: EditableConfigDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SaveSettingsInput {
    #[serde(default = "default_host")]
    pub host: String,
    pub port: i64,
    #[serde(default)]
    pub public_url: String,
    #[serde(default)]
    pub stealth_mode: Option<bool>,
    #[serde(default = "default_true")]
    pub allow_remote_stop: bool,
    #[serde(default)]
    pub allow_remote_start: bool,
    #[serde(default)]
    pub watch_roots: Vec<String>,
    #[serde(default)]
    pub modules: ModulesDto,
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
pub struct PairingQrDto {
    pub ready: bool,
    pub reason: Option<String>,
    pub public_url: String,
    pub token_preview: Option<String>,
    pub qr_svg: Option<String>,
}

/// Generate a cryptographically secure 64-character lowercase hexadecimal bearer token
/// from 32 OS CSPRNG bytes.
pub fn generate_auth_token() -> Result<String, String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes)
        .map_err(|err| format!("Güvenli token üretilemedi: {err}"))?;

    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    Ok(out)
}

/// Generate a cryptographically secure secret URL path prefix `/v/<32-lowercase-hex>`
/// from 16 OS CSPRNG bytes.
pub fn generate_path_prefix() -> Result<String, String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes)
        .map_err(|err| format!("Güvenli yol öneki üretilemedi: {err}"))?;

    let mut out = String::with_capacity(35);
    out.push_str("/v/");
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    Ok(out)
}

/// Join `public_url` and `path_prefix` cleanly without double-appending the prefix.
pub fn effective_pairing_url(public_url: &str, path_prefix: &str) -> String {
    let base = public_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return String::new();
    }
    let raw_prefix = path_prefix.trim().trim_end_matches('/');
    if raw_prefix.is_empty() {
        return base.to_string();
    }
    let normalized_prefix = if raw_prefix.starts_with('/') {
        raw_prefix.to_string()
    } else {
        format!("/{raw_prefix}")
    };
    if base.ends_with(&normalized_prefix) {
        base.to_string()
    } else {
        format!("{base}{normalized_prefix}")
    }
}

/// Verify that `target_port` is inside the safe non-privileged port range and actively
/// owned/bound by the running Vergil HTTP server.
pub fn assert_server_owns_port(
    status: &ServerStatusSnapshot,
    target_port: u16,
) -> Result<(), String> {
    if !config::is_safe_port(target_port) {
        return Err(format!(
            "Port numarası {} ile {} arasında olmalıdır.",
            config::SAFE_PORT_MIN,
            config::SAFE_PORT_MAX
        ));
    }
    if !status.running || status.bound_port != Some(target_port) {
        return Err(format!(
            "Güvenlik nedeniyle yalnızca Vergil'in aktif olarak dinlediği port Tailscale'e açılabilir (istenen port: {target_port})."
        ));
    }
    Ok(())
}

/// Return `true` if `token` is a valid 64-character hexadecimal token.
pub fn is_valid_hex_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Return `true` if `token` is non-empty and not the uninitialized placeholder.
pub fn has_usable_auth_token(token: &str) -> bool {
    let trimmed = token.trim();
    !trimmed.is_empty() && trimmed != PLACEHOLDER_TOKEN
}

/// Return a masked preview of `token` (e.g. `a1b2…9f0e`), never exposing the full secret.
pub fn mask_auth_token(token: &str) -> Option<String> {
    let trimmed = token.trim();
    if !has_usable_auth_token(trimmed) {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() >= 8 {
        let prefix: String = chars[..4].iter().collect();
        let suffix: String = chars[chars.len() - 4..].iter().collect();
        Some(format!("{prefix}…{suffix}"))
    } else {
        Some("••••".to_string())
    }
}

#[derive(Serialize)]
struct QrPairingPayload<'a> {
    v: u8,
    app: &'static str,
    url: &'a str,
    token: &'a str,
}

/// Build the compact Vergil mobile pairing JSON payload:
/// `{"v":1,"app":"vergil","url":"<cleaned>","token":"<token>"}`
pub fn build_qr_payload(public_url: &str, token: &str) -> String {
    let cleaned_url = public_url.trim().trim_end_matches('/');
    let cleaned_token = token.trim();
    serde_json::to_string(&QrPairingPayload {
        v: 1,
        app: "vergil",
        url: cleaned_url,
        token: cleaned_token,
    })
    .expect("QR pairing payload serialization cannot fail")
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

/// Validate an external URL against the strict fail-closed Tailscale whitelist.
pub fn validate_external_url(raw_url: &str) -> Result<String, String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err("URL boş olamaz.".to_string());
    }
    if trimmed.contains('\\') {
        return Err("URL izin verilmeyen ters eğik çizgi içeriyor.".to_string());
    }
    if trimmed.chars().any(|c| {
        c.is_control() || c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>' | '|')
    }) {
        return Err("URL izin verilmeyen karakterler içeriyor.".to_string());
    }

    let allowed = trimmed.starts_with("https://tailscale.com/")
        || trimmed.starts_with("https://login.tailscale.com/");
    if !allowed {
        return Err(
            "Güvenlik politikası gereği yalnızca https://tailscale.com/ ve https://login.tailscale.com/ adresleri açılabilir."
                .to_string(),
        );
    }

    Ok(trimmed.to_string())
}

fn open_url_in_os_browser(url: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        Command::new("explorer.exe")
            .arg(url)
            .spawn()
            .map_err(|err| format!("Tarayıcı açılamadı: {err}"))?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(url)
            .spawn()
            .map_err(|err| format!("Tarayıcı açılamadı: {err}"))?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(url)
            .spawn()
            .map_err(|err| format!("Tarayıcı açılamadı: {err}"))?;
        Ok(())
    }
}

/// Validate `raw_url` against the whitelist and invoke `opener` only on approval.
pub fn open_external_url_with<F>(raw_url: &str, opener: F) -> Result<(), String>
where
    F: FnOnce(&str) -> Result<(), String>,
{
    let validated = validate_external_url(raw_url)?;
    opener(&validated)
}

fn resolve_target_config_path(create_dir: bool) -> Result<PathBuf, String> {
    config::find_config_path(None, create_dir)
        .or_else(|_| config::default_user_config_path(create_dir))
        .map_err(|err| format!("Yapılandırma yolu belirlenemedi: {err}"))
}

fn validate_public_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Genel URL boşluk veya geçersiz karakter içeremez.".to_string());
    }
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .ok_or_else(|| "Genel URL 'https://' veya 'http://' ile başlamalıdır.".to_string())?;
    if rest.is_empty() || rest.starts_with('/') {
        return Err("Genel URL geçerli bir alan adı içermelidir.".to_string());
    }
    Ok(trimmed.to_string())
}

/// Validate `SaveSettingsInput`, merge onto any existing `config.yaml` at `config_path`
/// (preserving advanced fields like `project_runners`, `rate_limit`, `ignore_dirs`,
/// `antigravity_stats`, `cache_ttl_seconds`, and `deepseek` file paths), ensure a valid
/// 64-hex token exists, and write atomically.
pub fn apply_settings_to_path(
    config_path: &Path,
    input: &SaveSettingsInput,
) -> Result<VergilConfig, String> {
    let host = input.host.trim().to_string();
    if host.is_empty() {
        return Err("Sunucu adresi (host) boş olamaz.".to_string());
    }
    if !(i64::from(config::SAFE_PORT_MIN)..=i64::from(config::SAFE_PORT_MAX))
        .contains(&input.port)
    {
        return Err(format!(
            "Port numarası {} ile {} arasında olmalıdır.",
            config::SAFE_PORT_MIN,
            config::SAFE_PORT_MAX
        ));
    }
    let port = input.port as u16;
    let public_url = validate_public_url(&input.public_url)?;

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

    cfg.server.host = host;
    cfg.server.port = port;
    cfg.server.public_url = public_url;
    if let Some(stealth) = input.stealth_mode {
        cfg.server.stealth_mode = stealth;
    }
    cfg.server.allow_remote_stop = input.allow_remote_stop;
    cfg.security.allow_remote_start = input.allow_remote_start;
    cfg.watch_roots = cleaned_watch_roots;
    cfg.modules = ModulesConfig::from(&input.modules);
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

    if !is_valid_hex_token(cfg.server.auth_token.trim()) {
        cfg.server.auth_token = generate_auth_token()?;
    }
    if cfg.server.path_prefix.trim().is_empty() {
        cfg.server.path_prefix = generate_path_prefix()?;
    }

    let saved_path = config::save_config(&cfg, config_path)
        .map_err(|err| format!("Yapılandırma kaydedilemedi: {err}"))?;
    cfg.config_path = Some(saved_path);

    Ok(cfg)
}

/// Regenerate a fresh 64-hex token and secret `/v/<32-hex>` path prefix in `config_path`,
/// preserving all other settings atomically.
pub fn regenerate_token_at_path(config_path: &Path) -> Result<VergilConfig, String> {
    let mut cfg = if config_path.is_file() {
        config::load_config(Some(config_path))
            .map_err(|err| format!("Mevcut yapılandırma okunamadı: {err}"))?
    } else {
        VergilConfig::default()
    };

    cfg.server.auth_token = generate_auth_token()?;
    cfg.server.path_prefix = generate_path_prefix()?;

    let saved_path = config::save_config(&cfg, config_path)
        .map_err(|err| format!("Yeni token kaydedilemedi: {err}"))?;
    cfg.config_path = Some(saved_path);
    Ok(cfg)
}

/// Build an [`AppStateDto`] without exposing the raw bearer token.
pub fn build_app_state_dto(
    configured: bool,
    config_path: &Path,
    cfg: &VergilConfig,
    server_status: &ServerStatusSnapshot,
    autostart_enabled: bool,
) -> AppStateDto {
    let token = cfg.server.auth_token.trim();
    AppStateDto {
        configured,
        config_path: config_path.to_string_lossy().into_owned(),
        server_running: server_status.running,
        bind_addr: server_status.bind_addr.clone(),
        server_error: server_status.server_error.clone(),
        autostart_enabled,
        has_auth_token: has_usable_auth_token(token),
        auth_token_preview: mask_auth_token(token),
        config: EditableConfigDto::from(cfg),
    }
}

/// Build a [`PairingQrDto`] from an optional loaded configuration.
pub fn build_pairing_qr(cfg: Option<&VergilConfig>) -> PairingQrDto {
    let Some(cfg) = cfg else {
        return PairingQrDto {
            ready: false,
            reason: Some(
                "Yapılandırma dosyası henüz oluşturulmadı. Önce ayarları kaydedin.".to_string(),
            ),
            public_url: String::new(),
            token_preview: None,
            qr_svg: None,
        };
    };

    let public_url = cfg
        .server
        .public_url
        .trim()
        .trim_end_matches('/')
        .to_string();
    let token = cfg.server.auth_token.trim();
    let token_valid = has_usable_auth_token(token);
    let token_preview = mask_auth_token(token);

    if public_url.is_empty() && !token_valid {
        return PairingQrDto {
            ready: false,
            reason: Some(
                "Genel URL (Tailscale Funnel) ve erişim token'ı eksik. Ayarları kaydedin."
                    .to_string(),
            ),
            public_url,
            token_preview,
            qr_svg: None,
        };
    }

    if public_url.is_empty() {
        return PairingQrDto {
            ready: false,
            reason: Some(
                "Genel URL ayarlanmamış. Önce Tailscale Funnel etkinleştirin veya URL kaydedin."
                    .to_string(),
            ),
            public_url,
            token_preview,
            qr_svg: None,
        };
    }

    if !public_url.starts_with("https://") && !public_url.starts_with("http://") {
        return PairingQrDto {
            ready: false,
            reason: Some(
                "Genel URL geçerli bir 'https://' veya 'http://' adresi olmalıdır.".to_string(),
            ),
            public_url,
            token_preview,
            qr_svg: None,
        };
    }

    let effective_url = effective_pairing_url(&public_url, &cfg.server.path_prefix);

    if !token_valid {
        return PairingQrDto {
            ready: false,
            reason: Some(
                "Geçerli bir erişim token'ı bulunamadı. Token oluşturup ayarları kaydedin."
                    .to_string(),
            ),
            public_url: effective_url,
            token_preview,
            qr_svg: None,
        };
    }

    let payload = build_qr_payload(&effective_url, token);
    match render_qr_svg(&payload) {
        Ok(svg) => PairingQrDto {
            ready: true,
            reason: None,
            public_url: effective_url,
            token_preview,
            qr_svg: Some(svg),
        },
        Err(err) => PairingQrDto {
            ready: false,
            reason: Some(err),
            public_url: effective_url,
            token_preview,
            qr_svg: None,
        },
    }
}

/// IPC command: return current configuration summary, live server state, and autostart state.
#[tauri::command]
pub async fn get_app_state(
    server_manager: State<'_, Arc<ServerManager>>,
) -> Result<AppStateDto, String> {
    let server_status = server_manager.status().await;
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
        &server_status,
        autostart_enabled,
    ))
}

fn reconcile_tailscale_port_change(old_port: u16, new_port: u16, new_server_active: bool) {
    reconcile_tailscale_port_change_with(
        old_port,
        new_port,
        new_server_active,
        tailscale::check_tailscale_status,
        tailscale::enable_tailscale_serve,
        tailscale::enable_tailscale_funnel,
        tailscale::disable_tailscale_exposure,
    );
}

pub(crate) fn reconcile_tailscale_port_change_with<C, S, F, D>(
    old_port: u16,
    new_port: u16,
    new_server_active: bool,
    check_status: C,
    enable_serve: S,
    enable_funnel: F,
    disable_exposure: D,
) where
    C: FnOnce() -> tailscale::TailscaleStatus,
    S: FnOnce(u16) -> tailscale::TailscaleFunnelResult,
    F: FnOnce(u16) -> tailscale::TailscaleFunnelResult,
    D: FnOnce() -> tailscale::TailscaleFunnelResult,
{
    let ts = check_status();
    if ts.active_target_port != Some(old_port) {
        return;
    }

    if new_server_active && config::is_safe_port(new_port) {
        match ts.exposure_mode.as_str() {
            "serve" => {
                let res = enable_serve(new_port);
                logging::info(format!(
                    "Tailscale Serve migrated from port {old_port} to {new_port}: ok={}",
                    res.ok
                ));
            }
            "funnel" => {
                let res = enable_funnel(new_port);
                logging::info(format!(
                    "Tailscale Funnel migrated from port {old_port} to {new_port}: ok={}",
                    res.ok
                ));
            }
            _ => {}
        }
    } else {
        let res = disable_exposure();
        logging::warn(format!(
            "Server failed to bind port {new_port}; disabled stale Tailscale rule for port {old_port}: ok={}",
            res.ok
        ));
    }
}

/// IPC command: validate & atomically save settings, apply autostart, restart HTTP server,
/// clean up/migrate stale Tailscale rules on port change, update tray status, and return
/// the refreshed [`AppStateDto`].
#[tauri::command]
pub async fn save_settings(
    input: SaveSettingsInput,
    app_handle: AppHandle,
    server_manager: State<'_, Arc<ServerManager>>,
) -> Result<AppStateDto, String> {
    let config_path = resolve_target_config_path(true)?;
    let previous_bound_port = server_manager.status().await.bound_port;
    let old_port = config::load_config(Some(&config_path))
        .ok()
        .map(|c| c.server.port)
        .or(previous_bound_port);

    let saved_cfg = apply_settings_to_path(&config_path, &input)?;
    let final_path = saved_cfg.config_path.clone().unwrap_or(config_path);

    let autostart_enabled = match input.autostart_enabled {
        Some(target) => {
            let updated = autostart::set_enabled(target)
                .map_err(|err| format!("Başlangıç ayarı güncellenemedi: {err}"))?;
            tray::update_tray_autostart(&app_handle, updated);
            updated
        }
        None => autostart::is_enabled().unwrap_or(false),
    };

    logging::info(format!(
        "Settings saved to {}; restarting HTTP server on {}:{}",
        final_path.display(),
        saved_cfg.server.host,
        saved_cfg.server.port
    ));

    let server_status = server_manager
        .restart_with_config(saved_cfg.clone(), Some(app_handle))
        .await;

    if let Some(prev_port) = old_port {
        if prev_port != saved_cfg.server.port {
            let new_port = saved_cfg.server.port;
            let new_server_active =
                server_status.running && server_status.bound_port == Some(new_port);
            let _ = tokio::task::spawn_blocking(move || {
                reconcile_tailscale_port_change(prev_port, new_port, new_server_active);
            })
            .await;
        }
    }

    Ok(build_app_state_dto(
        true,
        &final_path,
        &saved_cfg,
        &server_status,
        autostart_enabled,
    ))
}

/// IPC command: generate a new 64-hex token, save atomically, reload HTTP server immediately,
/// and return the refreshed [`AppStateDto`].
#[tauri::command]
pub async fn regenerate_token(
    app_handle: AppHandle,
    server_manager: State<'_, Arc<ServerManager>>,
) -> Result<AppStateDto, String> {
    let config_path = resolve_target_config_path(true)?;
    let updated_cfg = regenerate_token_at_path(&config_path)?;
    let final_path = updated_cfg.config_path.clone().unwrap_or(config_path);

    logging::info("Auth token regenerated; restarting HTTP server to apply new token");

    let server_status = server_manager
        .restart_with_config(updated_cfg.clone(), Some(app_handle))
        .await;
    let autostart_enabled = autostart::is_enabled().unwrap_or(false);

    Ok(build_app_state_dto(
        true,
        &final_path,
        &updated_cfg,
        &server_status,
        autostart_enabled,
    ))
}

/// IPC command: render pairing QR SVG from persisted `public_url` and `auth_token`.
#[tauri::command]
pub fn get_pairing_qr() -> Result<PairingQrDto, String> {
    let loaded = config::load_config(None).ok();
    Ok(build_pairing_qr(loaded.as_ref()))
}

/// IPC command: return the raw bearer token ONLY when explicitly requested by the local user
/// for manual copy. Never written to logs.
#[tauri::command]
pub fn reveal_auth_token() -> Result<String, String> {
    let cfg = config::load_config(None)
        .map_err(|_| "Yapılandırma bulunamadı. Önce ayarları kaydedin.".to_string())?;
    let token = cfg.server.auth_token.trim().to_string();
    if !has_usable_auth_token(&token) {
        return Err("Geçerli bir erişim token'ı bulunamadı.".to_string());
    }
    Ok(token)
}

/// IPC command: check local Tailscale CLI, login state, MagicDNS address, and Funnel status.
#[tauri::command]
pub async fn check_tailscale() -> Result<tailscale::TailscaleStatus, String> {
    tokio::task::spawn_blocking(tailscale::check_tailscale_status)
        .await
        .map_err(|err| format!("Tailscale durumu sorgulanamadı: {err}"))
}

/// IPC command: enable private Tailscale Serve in background for `port` (or configured port / 8787)
/// only if Vergil actively owns and listens on that port.
#[tauri::command]
pub async fn enable_tailscale_serve(
    port: Option<u16>,
    server_manager: State<'_, Arc<ServerManager>>,
) -> Result<tailscale::TailscaleFunnelResult, String> {
    let target_port = match port {
        Some(p) => p,
        None => config::load_config(None)
            .map(|c| c.server.port)
            .unwrap_or(8787),
    };
    let status = server_manager.status().await;
    assert_server_owns_port(&status, target_port)?;

    tokio::task::spawn_blocking(move || tailscale::enable_tailscale_serve(target_port))
        .await
        .map_err(|err| format!("Tailscale Serve etkinleştirilemedi: {err}"))
}

/// IPC command: enable Tailscale Funnel in background for `port` (or configured port / 8787)
/// only if Vergil actively owns and listens on that port.
#[tauri::command]
pub async fn enable_tailscale_funnel(
    port: Option<u16>,
    server_manager: State<'_, Arc<ServerManager>>,
) -> Result<tailscale::TailscaleFunnelResult, String> {
    let target_port = match port {
        Some(p) => p,
        None => config::load_config(None)
            .map(|c| c.server.port)
            .unwrap_or(8787),
    };
    let status = server_manager.status().await;
    assert_server_owns_port(&status, target_port)?;

    tokio::task::spawn_blocking(move || tailscale::enable_tailscale_funnel(target_port))
        .await
        .map_err(|err| format!("Tailscale Funnel etkinleştirilemedi: {err}"))
}

/// IPC command: disable both Tailscale Serve and Tailscale Funnel HTTPS rules.
#[tauri::command]
pub async fn disable_tailscale_exposure() -> Result<tailscale::TailscaleFunnelResult, String> {
    tokio::task::spawn_blocking(tailscale::disable_tailscale_exposure)
        .await
        .map_err(|err| format!("Tailscale yönlendirmeleri kapatılamadı: {err}"))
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

/// IPC command: open an allowed Tailscale URL in the OS default browser (fail-closed whitelist).
#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), String> {
    open_external_url_with(&url, open_url_in_os_browser)
}

/// IPC command: open `~/.vergil/server.log` in the OS default application.
#[tauri::command]
pub fn open_log_file() -> Result<(), String> {
    tray::open_log_file().map_err(|err| format!("Log dosyası açılamadı: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::fs;
    use tempfile::TempDir;

    use crate::config::{
        AntigravityStatsConfig, CacheTtlConfig, DeepSeekConfig, ProjectRunnerConfig,
        RateLimitConfig,
    };

    #[test]
    fn generate_auth_token_returns_unique_64_char_lowercase_hex() {
        let t1 = generate_auth_token().expect("token 1");
        let t2 = generate_auth_token().expect("token 2");

        assert_eq!(t1.len(), 64);
        assert_eq!(t2.len(), 64);
        assert!(t1
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert!(t2
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(t1, t2);
        assert!(is_valid_hex_token(&t1));
        assert!(!is_valid_hex_token(PLACEHOLDER_TOKEN));
        assert!(!is_valid_hex_token("short"));
    }

    #[test]
    fn build_qr_payload_matches_exact_compact_json_contract() {
        let payload = build_qr_payload("  https://my-pc.tail1234.ts.net///  ", "deadbeef1234");
        assert_eq!(
            payload,
            r#"{"v":1,"app":"vergil","url":"https://my-pc.tail1234.ts.net","token":"deadbeef1234"}"#
        );

        let parsed: serde_json::Value = serde_json::from_str(&payload).expect("valid json");
        assert_eq!(parsed["v"], 1);
        assert_eq!(parsed["app"], "vergil");
        assert_eq!(parsed["url"], "https://my-pc.tail1234.ts.net");
        assert_eq!(parsed["token"], "deadbeef1234");
    }

    #[test]
    fn render_qr_svg_outputs_valid_inline_svg_with_white_background() {
        let payload = build_qr_payload(
            "https://my-pc.tail1234.ts.net",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        );
        let svg = render_qr_svg(&payload).expect("render svg");
        assert!(svg.starts_with("<svg"), "expected inline <svg, got: {}", &svg[..svg.len().min(60)]);
        assert!(svg.ends_with("</svg>"));
        assert!(svg.contains("#ffffff"));
        assert!(svg.contains("<path") || svg.contains("<rect"));
        assert!(render_qr_svg("   ").is_err());
    }

    #[test]
    fn open_external_url_whitelist_accepts_only_tailscale_https_prefixes() {
        let opened = RefCell::new(Vec::<String>::new());

        for allowed in [
            "https://tailscale.com/download",
            "https://tailscale.com/download/windows",
            "https://login.tailscale.com/f/funnel?node=n123ABC",
            "  https://login.tailscale.com/a/deadbeef  ",
        ] {
            let res = open_external_url_with(allowed, |u| {
                opened.borrow_mut().push(u.to_string());
                Ok(())
            });
            assert!(res.is_ok(), "expected allowed URL to pass: {allowed}");
        }
        assert_eq!(opened.borrow().len(), 4);
        assert_eq!(
            opened.borrow()[3],
            "https://login.tailscale.com/a/deadbeef"
        );

        for rejected in [
            "",
            "   ",
            "javascript:alert(1)",
            "file:///C:/Windows/System32/calc.exe",
            "https://evil.com/phish",
            "https://evil.com/?next=https://login.tailscale.com/",
            "http://tailscale.com/download",
            "http://login.tailscale.com/f/funnel",
            "https://tailscale.com.evil.com/download",
            "https://login.tailscale.com.evil.com/f/funnel",
            "https://tailscale.com",
            "https://login.tailscale.com",
            "https://login.tailscale.com/a/1234 && calc.exe",
            "https://login.tailscale.com/a/1234\\..\\evil",
            "https://login.tailscale.com/a/1234\"foo",
        ] {
            let mut called = false;
            let res = open_external_url_with(rejected, |_| {
                called = true;
                Ok(())
            });
            assert!(res.is_err(), "expected rejected URL to fail: {rejected}");
            assert!(!called, "opener must never run for rejected URL: {rejected}");
        }
    }

    #[test]
    fn save_settings_preserves_project_runners_and_advanced_fields_atomically() {
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("config.yaml");
        let watch_a = tmp.path().join("projects-a");
        let watch_b = tmp.path().join("projects-b");
        fs::create_dir_all(&watch_a).expect("mkdir a");
        fs::create_dir_all(&watch_b).expect("mkdir b");

        // Pre-populate config with advanced fields that the desktop UI does not edit directly.
        let mut initial = VergilConfig::default();
        initial.server.auth_token = PLACEHOLDER_TOKEN.to_string();
        initial.server.rate_limit = RateLimitConfig {
            max_auth_failures: 3,
            lockout_seconds: 180,
        };
        initial.project_runners = BTreeMap::from([(
            "demo-app".to_string(),
            ProjectRunnerConfig {
                command: vec![
                    "powershell".to_string(),
                    "-File".to_string(),
                    "ralph.ps1".to_string(),
                ],
                cwd: Some("C:/Projects/demo-app".to_string()),
            },
        )]);
        initial.ignore_dirs = vec![".git".to_string(), "target".to_string(), "dist".to_string()];
        initial.antigravity_stats = AntigravityStatsConfig {
            roots: vec![tmp.path().join("brain")],
            cache_file: tmp.path().join("custom-stats-cache.json"),
        };
        initial.deepseek = DeepSeekConfig {
            api_key_env: "OLD_KEY_ENV".to_string(),
            usage_ledger_file: tmp.path().join("custom-ledger.jsonl"),
            usage_ledger_paths: vec![tmp.path().join("preserved-ledger.jsonl")],
            daily_baseline_file: tmp.path().join("custom-baseline.json"),
            warn_balance_usd: 2.0,
            danger_balance_usd: 0.75,
        };
        initial.cache_ttl_seconds = CacheTtlConfig {
            agy_usage: 45,
            deepseek_balance: 240,
            project_scan: 12,
        };
        config::save_config(&initial, &cfg_path).expect("save initial config");

        let input = SaveSettingsInput {
            host: "127.0.0.1".to_string(),
            port: 8799,
            public_url: "https://my-pc.tail99.ts.net/".to_string(),
            stealth_mode: None,
            allow_remote_stop: false,
            allow_remote_start: true,
            watch_roots: vec![
                "".to_string(),
                "   ".to_string(),
                watch_a.to_string_lossy().into_owned(),
                watch_b.to_string_lossy().into_owned(),
            ],
            modules: ModulesDto {
                git: true,
                bmad: false,
                ralph: true,
                agy_usage: true,
                deepseek_balance: false,
                antigravity_stats: true,
            },
            deepseek_api_key_env: "MY_DEEPSEEK_KEY".to_string(),
            deepseek_usage_ledger_paths: None,
            warn_balance_usd: 3.0,
            danger_balance_usd: 1.0,
            autostart_enabled: None,
        };

        let saved = apply_settings_to_path(&cfg_path, &input).expect("apply settings");
        assert!(
            is_valid_hex_token(&saved.server.auth_token),
            "placeholder token must be replaced by a 64-hex CSPRNG token"
        );
        let generated_token = saved.server.auth_token.clone();

        // Reload from disk and verify edited + preserved fields.
        let reloaded = config::load_config(Some(&cfg_path)).expect("reload saved config");
        assert_eq!(reloaded.server.port, 8799);
        assert_eq!(reloaded.server.public_url, "https://my-pc.tail99.ts.net");
        assert!(!reloaded.server.allow_remote_stop);
        assert!(reloaded.security.allow_remote_start);
        assert_eq!(reloaded.watch_roots.len(), 2);
        assert!(!reloaded.modules.bmad);
        assert!(!reloaded.modules.deepseek_balance);
        assert_eq!(reloaded.deepseek.api_key_env, "MY_DEEPSEEK_KEY");
        assert!((reloaded.deepseek.warn_balance_usd - 3.0).abs() < f64::EPSILON);
        assert!((reloaded.deepseek.danger_balance_usd - 1.0).abs() < f64::EPSILON);

        // Advanced fields must be preserved verbatim.
        assert_eq!(reloaded.project_runners, initial.project_runners);
        assert_eq!(reloaded.server.rate_limit, initial.server.rate_limit);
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

        // Second save preserves existing valid 64-hex token without rotating it unexpectedly.
        let saved_again = apply_settings_to_path(&cfg_path, &input).expect("second save");
        assert_eq!(saved_again.server.auth_token, generated_token);

        // No leftover atomic .tmp files.
        let leftovers: Vec<_> = fs::read_dir(tmp.path())
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn save_settings_rejects_invalid_port_public_url_and_balances() {
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("config.yaml");

        let valid_base = SaveSettingsInput {
            host: "127.0.0.1".to_string(),
            port: 8787,
            public_url: "https://pc.tail1.ts.net".to_string(),
            stealth_mode: None,
            allow_remote_stop: true,
            allow_remote_start: false,
            watch_roots: vec![],
            modules: ModulesDto::default(),
            deepseek_api_key_env: "DEEPSEEK_API_KEY".to_string(),
            deepseek_usage_ledger_paths: None,
            warn_balance_usd: 1.5,
            danger_balance_usd: 0.5,
            autostart_enabled: None,
        };

        for bad_port in [0, -1, 80, 1023, 49152, 65535, 65536, 99999] {
            let mut bad = valid_base.clone();
            bad.port = bad_port;
            let err = apply_settings_to_path(&cfg_path, &bad).expect_err("unsafe port must fail");
            assert!(
                err.contains("1024") && err.contains("49151"),
                "unexpected port error message: {err}"
            );
        }

        for good_port in [1024, 8787, 49151] {
            let mut good = valid_base.clone();
            good.port = good_port;
            let saved = apply_settings_to_path(&cfg_path, &good).expect("safe port must succeed");
            assert_eq!(saved.server.port, good_port as u16);
        }

        for bad_url in [
            "ftp://pc.tail1.ts.net",
            "pc.tail1.ts.net",
            "javascript:alert(1)",
            "https://",
            "https://pc.tail1.ts.net bad",
        ] {
            let mut bad = valid_base.clone();
            bad.public_url = bad_url.to_string();
            assert!(
                apply_settings_to_path(&cfg_path, &bad).is_err(),
                "expected invalid public_url: {bad_url}"
            );
        }

        let mut bad_balance = valid_base.clone();
        bad_balance.warn_balance_usd = 0.5;
        bad_balance.danger_balance_usd = 1.0;
        assert!(apply_settings_to_path(&cfg_path, &bad_balance).is_err());
    }

    #[test]
    fn app_state_masks_token_and_pairing_qr_validates_readiness() {
        let mut cfg = VergilConfig::default();
        let token = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e9f0e";
        cfg.server.auth_token = token.to_string();
        cfg.server.public_url = "https://pc.tail1.ts.net".to_string();

        let status = ServerStatusSnapshot {
            running: true,
            bind_addr: Some("127.0.0.1:8787".to_string()),
            bound_port: Some(8787),
            server_error: None,
        };
        let dto = build_app_state_dto(true, Path::new("C:/config.yaml"), &cfg, &status, true);
        let serialized = serde_json::to_string(&dto).expect("serialize app state");
        assert!(dto.has_auth_token);
        assert_eq!(dto.auth_token_preview.as_deref(), Some("a1b2…9f0e"));
        assert!(
            !serialized.contains(token),
            "raw auth_token must never appear in AppStateDto"
        );

        let qr_ready = build_pairing_qr(Some(&cfg));
        assert!(qr_ready.ready);
        assert!(qr_ready.reason.is_none());
        assert_eq!(qr_ready.token_preview.as_deref(), Some("a1b2…9f0e"));
        assert!(qr_ready
            .qr_svg
            .as_deref()
            .is_some_and(|s| s.starts_with("<svg") && s.ends_with("</svg>")));

        cfg.server.public_url.clear();
        let qr_missing_url = build_pairing_qr(Some(&cfg));
        assert!(!qr_missing_url.ready);
        assert!(qr_missing_url.reason.is_some());
        assert!(qr_missing_url.qr_svg.is_none());

        let qr_unconfigured = build_pairing_qr(None);
        assert!(!qr_unconfigured.ready);
        assert!(qr_unconfigured.reason.is_some());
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

        // 1. Omitted in JSON -> deserializes as None and preserves existing paths.
        let omitted_json = r#"{"host":"127.0.0.1","port":8787}"#;
        let input_none: SaveSettingsInput =
            serde_json::from_str(omitted_json).expect("deserialize without ledger paths");
        assert!(input_none.deepseek_usage_ledger_paths.is_none());

        let saved_none = apply_settings_to_path(&cfg_path, &input_none).expect("save with None");
        assert_eq!(saved_none.deepseek.usage_ledger_paths, vec![existing_path.clone()]);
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

    #[test]
    fn effective_pairing_url_and_qr_embed_path_prefix_without_duplication() {
        let prefix = "/v/0123456789abcdef0123456789abcdef";
        assert_eq!(
            effective_pairing_url("https://pc.tail1.ts.net/", prefix),
            "https://pc.tail1.ts.net/v/0123456789abcdef0123456789abcdef"
        );
        assert_eq!(
            effective_pairing_url(
                "https://pc.tail1.ts.net/v/0123456789abcdef0123456789abcdef/",
                prefix
            ),
            "https://pc.tail1.ts.net/v/0123456789abcdef0123456789abcdef"
        );
        assert_eq!(
            effective_pairing_url("https://pc.tail1.ts.net/", ""),
            "https://pc.tail1.ts.net"
        );

        let mut cfg = VergilConfig::default();
        cfg.server.public_url = "https://pc.tail1.ts.net".to_string();
        cfg.server.path_prefix = prefix.to_string();
        cfg.server.auth_token =
            "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e9f0e".to_string();

        let qr = build_pairing_qr(Some(&cfg));
        assert!(qr.ready);
        assert_eq!(
            qr.public_url,
            "https://pc.tail1.ts.net/v/0123456789abcdef0123456789abcdef"
        );
        assert!(qr.qr_svg.is_some());
    }

    #[test]
    fn regenerate_token_rotates_both_token_and_path_prefix() {
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("config.yaml");

        let mut initial = VergilConfig::default();
        initial.server.auth_token = generate_auth_token().expect("initial token");
        initial.server.path_prefix = generate_path_prefix().expect("initial prefix");
        config::save_config(&initial, &cfg_path).expect("save initial");

        let rotated = regenerate_token_at_path(&cfg_path).expect("regenerate");
        assert!(is_valid_hex_token(&rotated.server.auth_token));
        assert_ne!(rotated.server.auth_token, initial.server.auth_token);
        assert!(rotated.server.path_prefix.starts_with("/v/"));
        assert_eq!(rotated.server.path_prefix.len(), 35);
        assert!(rotated.server.path_prefix[3..]
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(rotated.server.path_prefix, initial.server.path_prefix);

        let reloaded = config::load_config(Some(&cfg_path)).expect("reload");
        assert_eq!(reloaded.server.auth_token, rotated.server.auth_token);
        assert_eq!(reloaded.server.path_prefix, rotated.server.path_prefix);
    }

    #[test]
    fn assert_server_owns_port_rejects_unbound_or_mismatched_or_unsafe_ports() {
        let stopped = ServerStatusSnapshot {
            running: false,
            bind_addr: None,
            bound_port: None,
            server_error: None,
        };
        assert!(assert_server_owns_port(&stopped, 8787).is_err());

        let running_on_8787 = ServerStatusSnapshot {
            running: true,
            bind_addr: Some("127.0.0.1:8787".to_string()),
            bound_port: Some(8787),
            server_error: None,
        };
        assert!(assert_server_owns_port(&running_on_8787, 8787).is_ok());
        assert!(assert_server_owns_port(&running_on_8787, 9090).is_err());
        assert!(assert_server_owns_port(&running_on_8787, 80).is_err());
        assert!(assert_server_owns_port(&running_on_8787, 50000).is_err());
    }

    #[test]
    fn reconcile_tailscale_port_change_migrates_or_disables_stale_rule() {
        use std::cell::RefCell;

        let make_status = |mode: &str, port: Option<u16>| tailscale::TailscaleStatus {
            installed: true,
            executable_path: Some("tailscale".to_string()),
            logged_in: true,
            backend_state: Some("Running".to_string()),
            dns_name: Some("dev.tail1.ts.net".to_string()),
            dns_url: Some("https://dev.tail1.ts.net".to_string()),
            funnel_active: mode == "funnel",
            funnel_url: (mode == "funnel").then(|| "https://dev.tail1.ts.net".to_string()),
            serve_active: mode == "serve",
            serve_url: (mode == "serve").then(|| "https://dev.tail1.ts.net".to_string()),
            exposure_mode: mode.to_string(),
            active_target_port: port,
            action_url: None,
            detail: None,
        };
        let ok_res = |m: &str| tailscale::TailscaleFunnelResult {
            ok: true,
            installed: true,
            funnel_url: None,
            action_url: None,
            needs_browser_approval: false,
            mode: Some(m.to_string()),
            message: "ok".to_string(),
        };

        // 1. Active serve on old port + new server active -> migrates serve to new port
        let action = RefCell::new(String::new());
        reconcile_tailscale_port_change_with(
            8787,
            8888,
            true,
            || make_status("serve", Some(8787)),
            |p| {
                *action.borrow_mut() = format!("serve:{p}");
                ok_res("serve")
            },
            |_| panic!("funnel must not be called"),
            || panic!("disable must not be called"),
        );
        assert_eq!(*action.borrow(), "serve:8888");

        // 2. Active funnel on old port + new server failed to start -> disables exposure
        let disabled = RefCell::new(false);
        reconcile_tailscale_port_change_with(
            8787,
            8888,
            false,
            || make_status("funnel", Some(8787)),
            |_| panic!("serve must not be called"),
            |_| panic!("funnel must not be called"),
            || {
                *disabled.borrow_mut() = true;
                ok_res("off")
            },
        );
        assert!(*disabled.borrow());
    }
}
