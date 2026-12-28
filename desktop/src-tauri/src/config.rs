//! Configuration loader, validator, and atomic YAML writer for Vergil Desktop.
//!
//! Mirrors `server/vergil_server/config.py` in schema, defaults, path expansion,
//! validation rules, and file resolution order.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use serde_yaml::{Mapping, Value};
use thiserror::Error;

pub const KNOWN_MODULES: &[&str] = &[
    "git",
    "bmad",
    "ralph",
    "agy_usage",
    "deepseek_balance",
    "antigravity_stats",
];

pub const DEFAULT_IGNORE_DIRS: &[&str] = &[".git", "node_modules", ".venv", "_archive"];

pub const SAFE_PORT_MIN: u16 = 1024;
pub const SAFE_PORT_MAX: u16 = 49151;
pub const MAX_PATH_PREFIX_LEN: usize = 128;

pub fn is_safe_port(port: u16) -> bool {
    (SAFE_PORT_MIN..=SAFE_PORT_MAX).contains(&port)
}

/// Validate and normalize a secret URL path prefix.
///
/// Empty input stays `""` for backward compatibility with legacy configs.
/// Non-empty prefixes are normalized to start with `/` and not end with `/`,
/// restricted to `[A-Za-z0-9/_-]`, max 128 bytes, without `..`, empty segments,
/// whitespace, or control characters.
pub fn normalize_path_prefix(raw: &str) -> Result<String, ConfigError> {
    if raw.is_empty() {
        return Ok(String::new());
    }
    if raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ConfigError::Invalid(
            "server.path_prefix must not contain whitespace or control characters".to_string(),
        ));
    }
    if raw.contains("..") {
        return Err(ConfigError::Invalid(
            "server.path_prefix must not contain '..'".to_string(),
        ));
    }
    if !raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-'))
    {
        return Err(ConfigError::Invalid(
            "server.path_prefix may only contain ASCII letters, digits, '/', '_', and '-'"
                .to_string(),
        ));
    }

    let core = raw.trim_matches('/');
    if core.is_empty() {
        return Ok(String::new());
    }
    if core.contains("//") {
        return Err(ConfigError::Invalid(
            "server.path_prefix must not contain empty path segments ('//')".to_string(),
        ));
    }

    let normalized = format!("/{core}");
    if normalized.len() > MAX_PATH_PREFIX_LEN {
        return Err(ConfigError::Invalid(format!(
            "server.path_prefix must be at most {MAX_PATH_PREFIX_LEN} characters"
        )));
    }
    Ok(normalized)
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("Configuration file not found: {0}. Run `vergil setup` or `vergil init` to create one.")]
    NotFound(PathBuf),

    #[error("Failed to read YAML config {path}: {message}")]
    Yaml { path: PathBuf, message: String },

    #[error("I/O error for {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("{0}")]
    Invalid(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitConfig {
    pub max_auth_failures: usize,
    pub lockout_seconds: u64,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            max_auth_failures: 5,
            lockout_seconds: 900,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub public_url: String,
    pub path_prefix: String,
    pub stealth_mode: bool,
    pub auth_token: String,
    pub allow_remote_stop: bool,
    pub rate_limit: RateLimitConfig,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 8787,
            public_url: String::new(),
            path_prefix: String::new(),
            stealth_mode: true,
            auth_token: String::new(),
            allow_remote_stop: true,
            rate_limit: RateLimitConfig::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SecurityConfig {
    pub allow_remote_start: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRunnerConfig {
    pub command: Vec<String>,
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModulesConfig {
    pub git: bool,
    pub bmad: bool,
    pub ralph: bool,
    pub agy_usage: bool,
    pub deepseek_balance: bool,
    pub antigravity_stats: bool,
}

impl Default for ModulesConfig {
    fn default() -> Self {
        Self {
            git: true,
            bmad: true,
            ralph: true,
            agy_usage: true,
            deepseek_balance: true,
            antigravity_stats: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AntigravityStatsConfig {
    pub roots: Vec<PathBuf>,
    pub cache_file: PathBuf,
}

impl Default for AntigravityStatsConfig {
    fn default() -> Self {
        Self {
            roots: vec![
                expand_path("~/.gemini/antigravity/brain"),
                expand_path("~/.gemini/antigravity-cli/brain"),
            ],
            cache_file: expand_path("~/.vergil/stats-cache.json"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeepSeekConfig {
    pub api_key_env: String,
    pub usage_ledger_file: PathBuf,
    pub usage_ledger_paths: Vec<PathBuf>,
    pub daily_baseline_file: PathBuf,
    pub warn_balance_usd: f64,
    pub danger_balance_usd: f64,
}

impl Default for DeepSeekConfig {
    fn default() -> Self {
        Self {
            api_key_env: "DEEPSEEK_API_KEY".to_string(),
            usage_ledger_file: expand_path("~/.vergil/usage-ledger.jsonl"),
            usage_ledger_paths: Vec::new(),
            daily_baseline_file: expand_path("~/.vergil/deepseek-daily.json"),
            warn_balance_usd: 1.50,
            danger_balance_usd: 0.50,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheTtlConfig {
    pub agy_usage: u64,
    pub deepseek_balance: u64,
    pub project_scan: u64,
}

impl Default for CacheTtlConfig {
    fn default() -> Self {
        Self {
            agy_usage: 60,
            deepseek_balance: 300,
            project_scan: 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VergilConfig {
    pub server: ServerConfig,
    pub security: SecurityConfig,
    pub project_runners: BTreeMap<String, ProjectRunnerConfig>,
    pub watch_roots: Vec<PathBuf>,
    pub ignore_dirs: Vec<String>,
    pub modules: ModulesConfig,
    pub antigravity_stats: AntigravityStatsConfig,
    pub deepseek: DeepSeekConfig,
    pub cache_ttl_seconds: CacheTtlConfig,
    pub config_path: Option<PathBuf>,
}

impl Default for VergilConfig {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            security: SecurityConfig::default(),
            project_runners: BTreeMap::new(),
            watch_roots: Vec::new(),
            ignore_dirs: DEFAULT_IGNORE_DIRS.iter().map(|s| (*s).to_string()).collect(),
            modules: ModulesConfig::default(),
            antigravity_stats: AntigravityStatsConfig::default(),
            deepseek: DeepSeekConfig::default(),
            cache_ttl_seconds: CacheTtlConfig::default(),
            config_path: None,
        }
    }
}

fn resolve_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            if !profile.is_empty() {
                return Some(PathBuf::from(profile));
            }
        }
        if let (Some(drive), Some(path)) = (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH"))
        {
            if !drive.is_empty() && !path.is_empty() {
                let mut combined = drive;
                combined.push(path);
                return Some(PathBuf::from(combined));
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            if !home.is_empty() {
                return Some(PathBuf::from(home));
            }
        }
        dirs::home_dir()
    }

    #[cfg(not(windows))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            if !home.is_empty() {
                return Some(PathBuf::from(home));
            }
        }
        dirs::home_dir()
    }
}

/// Expand Windows (`%VAR%`) and POSIX (`$VAR`, `${VAR}`) environment variables,
/// leaving unknown variables untouched just like Python's `os.path.expandvars`.
fn expand_env_vars(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;

    while i < len {
        if bytes[i] == b'%' {
            if let Some(end_rel) = input[i + 1..].find('%') {
                let var_name = &input[i + 1..i + 1 + end_rel];
                if !var_name.is_empty() {
                    if let Ok(val) = std::env::var(var_name) {
                        out.push_str(&val);
                    } else {
                        out.push_str(&input[i..=i + 1 + end_rel]);
                    }
                    i += end_rel + 2;
                    continue;
                }
            }
            out.push('%');
            i += 1;
        } else if bytes[i] == b'$' {
            if i + 1 < len && bytes[i + 1] == b'{' {
                if let Some(end_rel) = input[i + 2..].find('}') {
                    let var_name = &input[i + 2..i + 2 + end_rel];
                    if !var_name.is_empty() {
                        if let Ok(val) = std::env::var(var_name) {
                            out.push_str(&val);
                        } else {
                            out.push_str(&input[i..=i + 2 + end_rel]);
                        }
                        i += end_rel + 3;
                        continue;
                    }
                }
                out.push('$');
                i += 1;
            } else if i + 1 < len && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_') {
                let start = i + 1;
                let mut end = start + 1;
                while end < len && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                    end += 1;
                }
                let var_name = &input[start..end];
                if let Ok(val) = std::env::var(var_name) {
                    out.push_str(&val);
                } else {
                    out.push_str(&input[i..end]);
                }
                i = end;
            } else {
                out.push('$');
                i += 1;
            }
        } else {
            let ch = input[i..].chars().next().unwrap_or_default();
            out.push(ch);
            i += ch.len_utf8();
        }
    }

    out
}

/// Expand environment variables (`%USERPROFILE%`, `$HOME`, `${VAR}`) and leading `~`.
pub fn expand_path(raw: impl AsRef<str>) -> PathBuf {
    let expanded = expand_env_vars(raw.as_ref());
    if expanded == "~" {
        if let Some(home) = resolve_home_dir() {
            return home;
        }
    } else if let Some(rest) = expanded.strip_prefix("~/").or_else(|| expanded.strip_prefix("~\\"))
    {
        if let Some(home) = resolve_home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(expanded)
}

/// Lexically normalize an absolute or relative path without failing on missing paths
/// and without introducing Windows `\\?\` verbatim prefixes.
fn resolve_path_non_strict(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };

    let mut normalized = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Return `~/.vergil/config.yaml`, optionally creating `~/.vergil/`.
pub fn default_user_config_path(create_dir: bool) -> Result<PathBuf, ConfigError> {
    let home = resolve_home_dir()
        .ok_or_else(|| ConfigError::Invalid("Could not determine user home directory".to_string()))?;
    let vergil_dir = home.join(".vergil");
    if create_dir {
        fs::create_dir_all(&vergil_dir).map_err(|source| ConfigError::Io {
            path: vergil_dir.clone(),
            source,
        })?;
    }
    Ok(vergil_dir.join("config.yaml"))
}

/// Locate `config.yaml` using the exact Vergil resolution order:
/// 1. Explicit path, if provided.
/// 2. `VERGIL_CONFIG` environment variable, if set and non-empty.
/// 3. `./config.yaml` in the current working directory, if it exists as a file.
/// 4. `~/.vergil/config.yaml` (creating `~/.vergil/` when `create_dir` is true).
pub fn find_config_path(explicit: Option<&Path>, create_dir: bool) -> Result<PathBuf, ConfigError> {
    let env_path = std::env::var("VERGIL_CONFIG").ok();
    let cwd = std::env::current_dir().map_err(|source| ConfigError::Io {
        path: PathBuf::from("."),
        source,
    })?;
    find_config_path_with(explicit, env_path.as_deref(), &cwd, create_dir)
}

pub(crate) fn find_config_path_with(
    explicit: Option<&Path>,
    env_vergil_config: Option<&str>,
    cwd: &Path,
    create_dir: bool,
) -> Result<PathBuf, ConfigError> {
    if let Some(p) = explicit {
        return Ok(expand_path(p.to_string_lossy()));
    }

    if let Some(env_val) = env_vergil_config {
        if !env_val.is_empty() {
            return Ok(expand_path(env_val));
        }
    }

    let cwd_candidate = cwd.join("config.yaml");
    if cwd_candidate.is_file() {
        return Ok(cwd_candidate);
    }

    default_user_config_path(create_dir)
}

fn mapping_get<'a>(map: &'a Mapping, key: &str) -> Option<&'a Value> {
    map.get(Value::String(key.to_string()))
}

fn get_optional_mapping<'a>(
    parent: &'a Mapping,
    key: &str,
    field_name: &str,
) -> Result<Option<&'a Mapping>, ConfigError> {
    match mapping_get(parent, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Mapping(m)) => Ok(Some(m)),
        Some(_) => Err(ConfigError::Invalid(format!("{field_name} must be a mapping"))),
    }
}

fn require_bool(val: &Value, field_name: &str) -> Result<bool, ConfigError> {
    match val {
        Value::Bool(b) => Ok(*b),
        _ => Err(ConfigError::Invalid(format!("{field_name} must be a boolean"))),
    }
}

fn require_i64(
    val: &Value,
    field_name: &str,
    min: Option<i64>,
    max: Option<i64>,
) -> Result<i64, ConfigError> {
    let n = match val {
        Value::Number(num) => num
            .as_i64()
            .ok_or_else(|| ConfigError::Invalid(format!("{field_name} must be an integer")))?,
        _ => return Err(ConfigError::Invalid(format!("{field_name} must be an integer"))),
    };
    if let Some(lo) = min {
        if n < lo {
            return Err(ConfigError::Invalid(format!("{field_name} must be >= {lo}")));
        }
    }
    if let Some(hi) = max {
        if n > hi {
            return Err(ConfigError::Invalid(format!("{field_name} must be <= {hi}")));
        }
    }
    Ok(n)
}

fn require_number(val: &Value, field_name: &str, min: Option<f64>) -> Result<f64, ConfigError> {
    let n = match val {
        Value::Number(num) => num
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| ConfigError::Invalid(format!("{field_name} must be a number")))?,
        _ => return Err(ConfigError::Invalid(format!("{field_name} must be a number"))),
    };
    if let Some(lo) = min {
        if n < lo {
            return Err(ConfigError::Invalid(format!("{field_name} must be >= {lo}")));
        }
    }
    Ok(n)
}

fn scalar_to_string(val: &Value, field_name: &str) -> Result<String, ConfigError> {
    match val {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Null => Ok(String::new()),
        _ => Err(ConfigError::Invalid(format!("{field_name} must be a string"))),
    }
}

/// Validate and construct a [`VergilConfig`] from a parsed YAML [`Value`].
pub fn parse_config_value(
    raw: &Value,
    config_path: Option<PathBuf>,
) -> Result<VergilConfig, ConfigError> {
    let empty_map = Mapping::new();
    let root = match raw {
        Value::Null => &empty_map,
        Value::Mapping(m) => m,
        _ => {
            return Err(ConfigError::Invalid(
                "Top-level configuration must be a YAML mapping".to_string(),
            ))
        }
    };

    // server section
    let raw_server = get_optional_mapping(root, "server", "server")?.unwrap_or(&empty_map);
    let raw_rl =
        get_optional_mapping(raw_server, "rate_limit", "server.rate_limit")?.unwrap_or(&empty_map);

    let max_auth_failures = match mapping_get(raw_rl, "max_auth_failures") {
        None => 5usize,
        Some(v) => require_i64(v, "server.rate_limit.max_auth_failures", Some(1), None)? as usize,
    };
    let lockout_seconds = match mapping_get(raw_rl, "lockout_seconds") {
        None => 900u64,
        Some(v) => require_i64(v, "server.rate_limit.lockout_seconds", Some(1), None)? as u64,
    };

    let host = match mapping_get(raw_server, "host") {
        None => "127.0.0.1".to_string(),
        Some(v) => scalar_to_string(v, "server.host")?.trim().to_string(),
    };
    if host.is_empty() {
        return Err(ConfigError::Invalid("server.host must not be empty".to_string()));
    }

    let port = match mapping_get(raw_server, "port") {
        None => 8787u16,
        Some(v) => require_i64(
            v,
            "server.port",
            Some(i64::from(SAFE_PORT_MIN)),
            Some(i64::from(SAFE_PORT_MAX)),
        )? as u16,
    };

    let public_url = match mapping_get(raw_server, "public_url") {
        None => String::new(),
        Some(v) => scalar_to_string(v, "server.public_url")?
            .trim()
            .trim_end_matches('/')
            .to_string(),
    };

    let path_prefix = match mapping_get(raw_server, "path_prefix") {
        None | Some(Value::Null) => String::new(),
        Some(v) => {
            let raw = scalar_to_string(v, "server.path_prefix")?;
            normalize_path_prefix(&raw)?
        }
    };

    let stealth_mode = match mapping_get(raw_server, "stealth_mode") {
        None => true,
        Some(v) => require_bool(v, "server.stealth_mode")?,
    };

    let auth_token = match mapping_get(raw_server, "auth_token") {
        None => String::new(),
        Some(v) => scalar_to_string(v, "server.auth_token")?.trim().to_string(),
    };

    let allow_remote_stop = match mapping_get(raw_server, "allow_remote_stop") {
        None => true,
        Some(v) => require_bool(v, "server.allow_remote_stop")?,
    };

    let server_cfg = ServerConfig {
        host,
        port,
        public_url,
        path_prefix,
        stealth_mode,
        auth_token,
        allow_remote_stop,
        rate_limit: RateLimitConfig {
            max_auth_failures,
            lockout_seconds,
        },
    };

    // security section (fail-closed defaults)
    let raw_security = get_optional_mapping(root, "security", "security")?.unwrap_or(&empty_map);
    let security_cfg = SecurityConfig {
        allow_remote_start: match mapping_get(raw_security, "allow_remote_start") {
            None => false,
            Some(v) => require_bool(v, "security.allow_remote_start")?,
        },
    };

    // project_runners section (strictly non-empty argv lists, never raw shell strings)
    let raw_runners =
        get_optional_mapping(root, "project_runners", "project_runners")?.unwrap_or(&empty_map);
    let mut project_runners = BTreeMap::new();
    for (k, v) in raw_runners {
        let slug_key = k.as_str().ok_or_else(|| {
            ConfigError::Invalid("project_runners keys must be non-empty project slugs".to_string())
        })?;
        let slug_clean = slug_key.trim();
        if slug_clean.is_empty() {
            return Err(ConfigError::Invalid(
                "project_runners keys must be non-empty project slugs".to_string(),
            ));
        }

        let runner_map = v.as_mapping().ok_or_else(|| {
            ConfigError::Invalid(format!(
                "project_runners.{slug_clean} must be a mapping with 'command' list"
            ))
        })?;

        let raw_cmd = mapping_get(runner_map, "command").and_then(Value::as_sequence);
        let command = match raw_cmd {
            Some(seq) if !seq.is_empty() => {
                let mut args = Vec::with_capacity(seq.len());
                for item in seq {
                    match item.as_str() {
                        Some(s) if !s.trim().is_empty() => args.push(s.to_string()),
                        _ => {
                            return Err(ConfigError::Invalid(format!(
                                "project_runners.{slug_clean}.command must be a non-empty list of strings"
                            )));
                        }
                    }
                }
                args
            }
            _ => {
                return Err(ConfigError::Invalid(format!(
                    "project_runners.{slug_clean}.command must be a non-empty list of strings"
                )));
            }
        };

        let cwd = match mapping_get(runner_map, "cwd") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            }
            Some(_) => {
                return Err(ConfigError::Invalid(format!(
                    "project_runners.{slug_clean}.cwd must be a string or null"
                )));
            }
        };

        project_runners.insert(slug_clean.to_string(), ProjectRunnerConfig { command, cwd });
    }

    // watch_roots
    let mut watch_roots = Vec::new();
    if let Some(raw_roots_val) = mapping_get(root, "watch_roots") {
        let seq = raw_roots_val.as_sequence().ok_or_else(|| {
            ConfigError::Invalid("watch_roots must be a list of directory paths".to_string())
        })?;
        for (idx, entry) in seq.iter().enumerate() {
            let s = entry.as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| {
                ConfigError::Invalid(format!("watch_roots[{idx}] must be a non-empty path string"))
            })?;
            let expanded = expand_path(s);
            if expanded.exists() && !expanded.is_dir() {
                return Err(ConfigError::Invalid(format!(
                    "watch_roots[{idx}] exists but is not a directory: {}",
                    expanded.display()
                )));
            }
            watch_roots.push(resolve_path_non_strict(&expanded));
        }
    }

    // ignore_dirs
    let ignore_dirs = match mapping_get(root, "ignore_dirs") {
        None => DEFAULT_IGNORE_DIRS.iter().map(|s| (*s).to_string()).collect(),
        Some(v) => {
            let seq = v.as_sequence().ok_or_else(|| {
                ConfigError::Invalid("ignore_dirs must be a list of directory names".to_string())
            })?;
            let mut dirs = Vec::with_capacity(seq.len());
            for item in seq {
                let s = item.as_str().ok_or_else(|| {
                    ConfigError::Invalid("ignore_dirs must be a list of directory names".to_string())
                })?;
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    dirs.push(trimmed.to_string());
                }
            }
            dirs
        }
    };

    // modules
    let raw_modules = get_optional_mapping(root, "modules", "modules")?.unwrap_or(&empty_map);
    let mut unknown_modules = BTreeSet::new();
    for key in raw_modules.keys() {
        let name = key.as_str().map(str::to_string).unwrap_or_else(|| format!("{key:?}"));
        if !KNOWN_MODULES.contains(&name.as_str()) {
            unknown_modules.insert(name);
        }
    }
    if !unknown_modules.is_empty() {
        let joined = unknown_modules.into_iter().collect::<Vec<_>>().join(", ");
        return Err(ConfigError::Invalid(format!("Unknown module(s) in config: {joined}")));
    }
    let modules_cfg = ModulesConfig {
        git: match mapping_get(raw_modules, "git") {
            None => true,
            Some(v) => require_bool(v, "modules.git")?,
        },
        bmad: match mapping_get(raw_modules, "bmad") {
            None => true,
            Some(v) => require_bool(v, "modules.bmad")?,
        },
        ralph: match mapping_get(raw_modules, "ralph") {
            None => true,
            Some(v) => require_bool(v, "modules.ralph")?,
        },
        agy_usage: match mapping_get(raw_modules, "agy_usage") {
            None => true,
            Some(v) => require_bool(v, "modules.agy_usage")?,
        },
        deepseek_balance: match mapping_get(raw_modules, "deepseek_balance") {
            None => true,
            Some(v) => require_bool(v, "modules.deepseek_balance")?,
        },
        antigravity_stats: match mapping_get(raw_modules, "antigravity_stats") {
            None => true,
            Some(v) => require_bool(v, "modules.antigravity_stats")?,
        },
    };

    // antigravity_stats
    let raw_ag =
        get_optional_mapping(root, "antigravity_stats", "antigravity_stats")?.unwrap_or(&empty_map);
    let ag_roots = match mapping_get(raw_ag, "roots") {
        None => vec![
            resolve_path_non_strict(&expand_path("~/.gemini/antigravity/brain")),
            resolve_path_non_strict(&expand_path("~/.gemini/antigravity-cli/brain")),
        ],
        Some(v) => {
            let seq = v.as_sequence().ok_or_else(|| {
                ConfigError::Invalid("antigravity_stats.roots must be a list of paths".to_string())
            })?;
            let mut roots = Vec::with_capacity(seq.len());
            for (idx, entry) in seq.iter().enumerate() {
                let s = entry.as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| {
                    ConfigError::Invalid(format!(
                        "antigravity_stats.roots[{idx}] must be a non-empty path"
                    ))
                })?;
                let expanded = expand_path(s);
                if expanded.exists() && !expanded.is_dir() {
                    return Err(ConfigError::Invalid(format!(
                        "antigravity_stats.roots[{idx}] is not a directory: {}",
                        expanded.display()
                    )));
                }
                roots.push(resolve_path_non_strict(&expanded));
            }
            roots
        }
    };
    let ag_cache_file = match mapping_get(raw_ag, "cache_file") {
        None => expand_path("~/.vergil/stats-cache.json"),
        Some(v) => expand_path(scalar_to_string(v, "antigravity_stats.cache_file")?),
    };
    let ag_cfg = AntigravityStatsConfig {
        roots: ag_roots,
        cache_file: ag_cache_file,
    };

    // deepseek
    let raw_ds = get_optional_mapping(root, "deepseek", "deepseek")?.unwrap_or(&empty_map);
    let warn_balance_usd = match mapping_get(raw_ds, "warn_balance_usd") {
        None => 1.50,
        Some(v) => require_number(v, "deepseek.warn_balance_usd", Some(0.0))?,
    };
    let danger_balance_usd = match mapping_get(raw_ds, "danger_balance_usd") {
        None => 0.50,
        Some(v) => require_number(v, "deepseek.danger_balance_usd", Some(0.0))?,
    };
    if danger_balance_usd > warn_balance_usd {
        return Err(ConfigError::Invalid(
            "deepseek.danger_balance_usd cannot exceed deepseek.warn_balance_usd".to_string(),
        ));
    }

    let api_key_env = match mapping_get(raw_ds, "api_key_env") {
        None => "DEEPSEEK_API_KEY".to_string(),
        Some(v) => {
            let trimmed = scalar_to_string(v, "deepseek.api_key_env")?.trim().to_string();
            if trimmed.is_empty() {
                "DEEPSEEK_API_KEY".to_string()
            } else {
                trimmed
            }
        }
    };
    let usage_ledger_file = match mapping_get(raw_ds, "usage_ledger_file") {
        None => expand_path("~/.vergil/usage-ledger.jsonl"),
        Some(v) => expand_path(scalar_to_string(v, "deepseek.usage_ledger_file")?),
    };
    let usage_ledger_paths = match mapping_get(raw_ds, "usage_ledger_paths") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => {
            let seq = v.as_sequence().ok_or_else(|| {
                ConfigError::Invalid(
                    "deepseek.usage_ledger_paths must be a list of paths".to_string(),
                )
            })?;
            let mut paths = Vec::with_capacity(seq.len());
            for (idx, item) in seq.iter().enumerate() {
                let s = item.as_str().ok_or_else(|| {
                    ConfigError::Invalid(format!(
                        "deepseek.usage_ledger_paths[{idx}] must be a path string"
                    ))
                })?;
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    paths.push(expand_path(trimmed));
                }
            }
            paths
        }
    };
    let daily_baseline_file = match mapping_get(raw_ds, "daily_baseline_file") {
        None => expand_path("~/.vergil/deepseek-daily.json"),
        Some(v) => expand_path(scalar_to_string(v, "deepseek.daily_baseline_file")?),
    };
    let ds_cfg = DeepSeekConfig {
        api_key_env,
        usage_ledger_file,
        usage_ledger_paths,
        daily_baseline_file,
        warn_balance_usd,
        danger_balance_usd,
    };

    // cache_ttl_seconds
    let raw_ttl =
        get_optional_mapping(root, "cache_ttl_seconds", "cache_ttl_seconds")?.unwrap_or(&empty_map);
    let ttl_cfg = CacheTtlConfig {
        agy_usage: match mapping_get(raw_ttl, "agy_usage") {
            None => 60,
            Some(v) => require_i64(v, "cache_ttl_seconds.agy_usage", Some(0), None)? as u64,
        },
        deepseek_balance: match mapping_get(raw_ttl, "deepseek_balance") {
            None => 300,
            Some(v) => require_i64(v, "cache_ttl_seconds.deepseek_balance", Some(0), None)? as u64,
        },
        project_scan: match mapping_get(raw_ttl, "project_scan") {
            None => 30,
            Some(v) => require_i64(v, "cache_ttl_seconds.project_scan", Some(0), None)? as u64,
        },
    };

    Ok(VergilConfig {
        server: server_cfg,
        security: security_cfg,
        project_runners,
        watch_roots,
        ignore_dirs,
        modules: modules_cfg,
        antigravity_stats: ag_cfg,
        deepseek: ds_cfg,
        cache_ttl_seconds: ttl_cfg,
        config_path,
    })
}

/// Strip leading UTF-8 BOM (`\u{feff}`), parse YAML, and validate.
pub fn parse_config_str(
    raw_yaml: &str,
    config_path: Option<PathBuf>,
) -> Result<VergilConfig, ConfigError> {
    let cleaned = raw_yaml.strip_prefix('\u{feff}').unwrap_or(raw_yaml);
    let value: Value = serde_yaml::from_str(cleaned).map_err(|err| ConfigError::Yaml {
        path: config_path.clone().unwrap_or_else(|| PathBuf::from("<memory>")),
        message: err.to_string(),
    })?;
    parse_config_value(&value, config_path)
}

/// Load and validate `config.yaml` from disk.
pub fn load_config(path: Option<&Path>) -> Result<VergilConfig, ConfigError> {
    let resolved_path = find_config_path(path, true)?;
    if !resolved_path.is_file() {
        return Err(ConfigError::NotFound(resolved_path));
    }
    let raw_text = fs::read_to_string(&resolved_path).map_err(|source| ConfigError::Io {
        path: resolved_path.clone(),
        source,
    })?;
    parse_config_str(&raw_text, Some(resolved_path))
}

fn path_to_posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[derive(Serialize)]
struct SerializableRateLimit {
    max_auth_failures: usize,
    lockout_seconds: u64,
}

#[derive(Serialize)]
struct SerializableServer<'a> {
    host: &'a str,
    port: u16,
    public_url: &'a str,
    #[serde(skip_serializing_if = "String::is_empty")]
    path_prefix: String,
    stealth_mode: bool,
    auth_token: &'a str,
    allow_remote_stop: bool,
    rate_limit: SerializableRateLimit,
}

#[derive(Serialize)]
struct SerializableSecurity {
    allow_remote_start: bool,
}

#[derive(Serialize)]
struct SerializableProjectRunner<'a> {
    command: &'a [String],
    cwd: Option<&'a str>,
}

#[derive(Serialize)]
struct SerializableModules {
    git: bool,
    bmad: bool,
    ralph: bool,
    agy_usage: bool,
    deepseek_balance: bool,
    antigravity_stats: bool,
}

#[derive(Serialize)]
struct SerializableAntigravityStats {
    roots: Vec<String>,
    cache_file: String,
}

#[derive(Serialize)]
struct SerializableDeepSeek<'a> {
    api_key_env: &'a str,
    usage_ledger_file: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    usage_ledger_paths: Vec<String>,
    daily_baseline_file: String,
    warn_balance_usd: f64,
    danger_balance_usd: f64,
}

#[derive(Serialize)]
struct SerializableCacheTtl {
    agy_usage: u64,
    deepseek_balance: u64,
    project_scan: u64,
}

#[derive(Serialize)]
struct SerializableConfig<'a> {
    server: SerializableServer<'a>,
    security: SerializableSecurity,
    project_runners: BTreeMap<&'a str, SerializableProjectRunner<'a>>,
    watch_roots: Vec<String>,
    ignore_dirs: &'a [String],
    modules: SerializableModules,
    antigravity_stats: SerializableAntigravityStats,
    deepseek: SerializableDeepSeek<'a>,
    cache_ttl_seconds: SerializableCacheTtl,
}

/// Serialize a [`VergilConfig`] to a YAML string matching `config.py`'s layout.
pub fn config_to_yaml(cfg: &VergilConfig) -> Result<String, ConfigError> {
    let project_runners = cfg
        .project_runners
        .iter()
        .map(|(slug, runner)| {
            (
                slug.as_str(),
                SerializableProjectRunner {
                    command: &runner.command,
                    cwd: runner.cwd.as_deref(),
                },
            )
        })
        .collect();

    let serializable = SerializableConfig {
        server: SerializableServer {
            host: &cfg.server.host,
            port: cfg.server.port,
            public_url: &cfg.server.public_url,
            path_prefix: cfg.server.path_prefix.clone(),
            stealth_mode: cfg.server.stealth_mode,
            auth_token: &cfg.server.auth_token,
            allow_remote_stop: cfg.server.allow_remote_stop,
            rate_limit: SerializableRateLimit {
                max_auth_failures: cfg.server.rate_limit.max_auth_failures,
                lockout_seconds: cfg.server.rate_limit.lockout_seconds,
            },
        },
        security: SerializableSecurity {
            allow_remote_start: cfg.security.allow_remote_start,
        },
        project_runners,
        watch_roots: cfg.watch_roots.iter().map(|p| path_to_posix(p)).collect(),
        ignore_dirs: &cfg.ignore_dirs,
        modules: SerializableModules {
            git: cfg.modules.git,
            bmad: cfg.modules.bmad,
            ralph: cfg.modules.ralph,
            agy_usage: cfg.modules.agy_usage,
            deepseek_balance: cfg.modules.deepseek_balance,
            antigravity_stats: cfg.modules.antigravity_stats,
        },
        antigravity_stats: SerializableAntigravityStats {
            roots: cfg.antigravity_stats.roots.iter().map(|p| path_to_posix(p)).collect(),
            cache_file: path_to_posix(&cfg.antigravity_stats.cache_file),
        },
        deepseek: SerializableDeepSeek {
            api_key_env: &cfg.deepseek.api_key_env,
            usage_ledger_file: path_to_posix(&cfg.deepseek.usage_ledger_file),
            usage_ledger_paths: cfg
                .deepseek
                .usage_ledger_paths
                .iter()
                .map(|p| path_to_posix(p))
                .collect(),
            daily_baseline_file: path_to_posix(&cfg.deepseek.daily_baseline_file),
            warn_balance_usd: cfg.deepseek.warn_balance_usd,
            danger_balance_usd: cfg.deepseek.danger_balance_usd,
        },
        cache_ttl_seconds: SerializableCacheTtl {
            agy_usage: cfg.cache_ttl_seconds.agy_usage,
            deepseek_balance: cfg.cache_ttl_seconds.deepseek_balance,
            project_scan: cfg.cache_ttl_seconds.project_scan,
        },
    };

    serde_yaml::to_string(&serializable).map_err(|err| ConfigError::Yaml {
        path: cfg.config_path.clone().unwrap_or_else(|| PathBuf::from("<memory>")),
        message: err.to_string(),
    })
}

/// Atomically write a [`VergilConfig`] to disk using a sibling `.tmp` file and rename.
pub fn save_config(cfg: &VergilConfig, path: &Path) -> Result<PathBuf, ConfigError> {
    let target = expand_path(path.to_string_lossy());
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|source| ConfigError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
    }

    let yaml = config_to_yaml(cfg)?;

    let file_name = target
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.yaml".to_string());
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_path = target.with_file_name(format!("{file_name}.{pid}.{seq}.tmp"));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(yaml.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(ConfigError::Io { path: tmp_path, source });
    }

    if let Err(source) = fs::rename(&tmp_path, &target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(ConfigError::Io { path: target, source });
    }

    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn defaults_load_from_empty_yaml() {
        let cfg = parse_config_str("", None).expect("empty YAML should load defaults");
        assert_eq!(cfg.server.host, "127.0.0.1");
        assert_eq!(cfg.server.port, 8787);
        assert_eq!(cfg.server.public_url, "");
        assert_eq!(cfg.server.path_prefix, "");
        assert!(cfg.server.stealth_mode);
        assert_eq!(cfg.server.auth_token, "");
        assert!(cfg.server.allow_remote_stop);
        assert_eq!(cfg.server.rate_limit.max_auth_failures, 5);
        assert_eq!(cfg.server.rate_limit.lockout_seconds, 900);
        assert!(!cfg.security.allow_remote_start);
        assert!(cfg.project_runners.is_empty());
        assert!(cfg.watch_roots.is_empty());
        assert_eq!(cfg.ignore_dirs, vec![".git", "node_modules", ".venv", "_archive"]);
        assert!(cfg.modules.git);
        assert!(cfg.modules.bmad);
        assert!(cfg.modules.ralph);
        assert!(cfg.modules.agy_usage);
        assert!(cfg.modules.deepseek_balance);
        assert!(cfg.modules.antigravity_stats);
        assert_eq!(cfg.deepseek.api_key_env, "DEEPSEEK_API_KEY");
        assert!((cfg.deepseek.warn_balance_usd - 1.50).abs() < f64::EPSILON);
        assert!((cfg.deepseek.danger_balance_usd - 0.50).abs() < f64::EPSILON);
        assert_eq!(cfg.cache_ttl_seconds.agy_usage, 60);
        assert_eq!(cfg.cache_ttl_seconds.deepseek_balance, 300);
        assert_eq!(cfg.cache_ttl_seconds.project_scan, 30);
    }

    #[test]
    fn rejects_unknown_module() {
        let yaml = r#"
modules:
  git: true
  unknown_mod: false
"#;
        let err = parse_config_str(yaml, None).expect_err("unknown module must fail");
        assert!(err.to_string().contains("unknown_mod"), "unexpected error: {err}");
    }

    #[test]
    fn rejects_invalid_port() {
        for bad_yaml in [
            "server:\n  port: 0\n",
            "server:\n  port: 80\n",
            "server:\n  port: 1023\n",
            "server:\n  port: 49152\n",
            "server:\n  port: 65535\n",
            "server:\n  port: 70000\n",
            "server:\n  port: true\n",
            "server:\n  port: \"8787\"\n",
        ] {
            assert!(
                parse_config_str(bad_yaml, None).is_err(),
                "expected error for:\n{bad_yaml}"
            );
        }

        for good_port in [1024u16, 8787u16, 49151u16] {
            assert!(is_safe_port(good_port));
            let yaml = format!("server:\n  port: {good_port}\n");
            let parsed = parse_config_str(&yaml, None).expect("safe port must be accepted");
            assert_eq!(parsed.server.port, good_port);
        }
        assert!(!is_safe_port(80));
        assert!(!is_safe_port(1023));
        assert!(!is_safe_port(49152));
        assert!(!is_safe_port(65535));
    }

    #[test]
    fn path_prefix_normalization_validation_and_stealth_default() {
        // Normalization: leading slash added, trailing slashes removed
        let cfg = parse_config_str(
            "server:\n  path_prefix: \"v/0123456789abcdef0123456789abcdef/\"\n",
            None,
        )
        .expect("valid relative path_prefix");
        assert_eq!(
            cfg.server.path_prefix,
            "/v/0123456789abcdef0123456789abcdef"
        );
        assert!(cfg.server.stealth_mode);

        // Explicit stealth_mode: false and empty path_prefix omitted on YAML serialization
        let cfg_no_stealth = parse_config_str(
            "server:\n  path_prefix: \"\"\n  stealth_mode: false\n",
            None,
        )
        .expect("empty prefix + stealth false");
        assert_eq!(cfg_no_stealth.server.path_prefix, "");
        assert!(!cfg_no_stealth.server.stealth_mode);
        let yaml_out = config_to_yaml(&cfg_no_stealth).expect("serialize");
        assert!(!yaml_out.contains("path_prefix"));
        assert!(yaml_out.contains("stealth_mode: false"));

        // Non-empty path_prefix is serialized
        let yaml_with_prefix = config_to_yaml(&cfg).expect("serialize with prefix");
        assert!(yaml_with_prefix.contains("path_prefix: /v/0123456789abcdef0123456789abcdef"));
        assert!(yaml_with_prefix.contains("stealth_mode: true"));

        // Boundary length: 128 chars allowed, 129 rejected
        let max_valid = format!("/{}", "a".repeat(127));
        assert_eq!(max_valid.len(), 128);
        assert_eq!(normalize_path_prefix(&max_valid).unwrap(), max_valid);
        let too_long = format!("/{}", "a".repeat(128));
        assert!(normalize_path_prefix(&too_long).is_err());

        // Invalid prefixes rejected
        for bad in [
            "/v/../admin",
            "..",
            "/v/with space",
            " /v/leading-space",
            "/v/tab\there",
            "/v/newline\nhere",
            "/v/ctrl\x07char",
            "/v/query?x=1",
            "/v/dot.segment",
            "/v//double-slash",
        ] {
            assert!(
                normalize_path_prefix(bad).is_err(),
                "expected invalid path_prefix to be rejected: {bad:?}"
            );
        }
    }

    #[test]
    fn rejects_danger_greater_than_warn() {
        let yaml = r#"
deepseek:
  warn_balance_usd: 1.00
  danger_balance_usd: 1.50
"#;
        let err = parse_config_str(yaml, None).expect_err("danger > warn must fail");
        assert!(
            err.to_string().contains("danger_balance_usd"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn rejects_empty_or_blank_project_runner_command() {
        for bad_yaml in [
            "project_runners:\n  demo-app:\n    command: []\n",
            "project_runners:\n  demo-app:\n    command: [\"   \"]\n",
            "project_runners:\n  demo-app:\n    command: \"cargo test\"\n",
            "project_runners:\n  demo-app: {}\n",
        ] {
            assert!(
                parse_config_str(bad_yaml, None).is_err(),
                "expected error for:\n{bad_yaml}"
            );
        }
    }

    #[test]
    fn strips_utf8_bom_and_expands_env_and_tilde() {
        let tmp = TempDir::new().expect("tempdir");
        let cfg_file = tmp.path().join("config.yaml");
        let bom_yaml = "\u{feff}server:\n  port: 9090\n  public_url: \"https://example.ts.net/\"\n";
        fs::write(&cfg_file, bom_yaml).expect("write bom yaml");

        let loaded = load_config(Some(&cfg_file)).expect("load config with BOM");
        assert_eq!(loaded.server.port, 9090);
        assert_eq!(loaded.server.public_url, "https://example.ts.net");

        // Tilde expansion
        let expanded_tilde = expand_path("~/.vergil/config.yaml");
        assert!(!expanded_tilde.to_string_lossy().starts_with('~'));

        // Env var expansion (USERPROFILE on Windows, HOME on Unix)
        #[cfg(windows)]
        {
            let expanded_env = expand_path("%USERPROFILE%\\.vergil\\config.yaml");
            assert!(!expanded_env.to_string_lossy().contains("%USERPROFILE%"));
        }
        #[cfg(not(windows))]
        {
            let expanded_env = expand_path("$HOME/.vergil/config.yaml");
            assert!(!expanded_env.to_string_lossy().contains("$HOME"));
        }
    }

    #[test]
    fn config_path_resolution_order() {
        let tmp = TempDir::new().expect("tempdir");
        let explicit = tmp.path().join("explicit.yaml");
        let env_path = tmp.path().join("env.yaml");
        let cwd_dir = tmp.path().join("cwd");
        fs::create_dir_all(&cwd_dir).expect("mkdir cwd");

        // 1. Explicit wins over VERGIL_CONFIG and ./config.yaml
        let cwd_cfg = cwd_dir.join("config.yaml");
        fs::write(&cwd_cfg, "server:\n  port: 8000\n").expect("write cwd config");
        let resolved = find_config_path_with(
            Some(&explicit),
            Some(&env_path.to_string_lossy()),
            &cwd_dir,
            false,
        )
        .expect("explicit");
        assert_eq!(resolved, explicit);

        // 2. VERGIL_CONFIG wins over ./config.yaml
        let resolved =
            find_config_path_with(None, Some(&env_path.to_string_lossy()), &cwd_dir, false)
                .expect("env");
        assert_eq!(resolved, env_path);

        // 3. ./config.yaml wins over ~/.vergil/config.yaml when present
        let resolved = find_config_path_with(None, None, &cwd_dir, false).expect("cwd");
        assert_eq!(resolved, cwd_cfg);

        // 4. Falls back to ~/.vergil/config.yaml when ./config.yaml does not exist
        fs::remove_file(&cwd_cfg).expect("remove cwd config");
        let resolved = find_config_path_with(None, None, &cwd_dir, false).expect("fallback");
        assert!(resolved.ends_with(Path::new(".vergil").join("config.yaml")));
    }

    #[test]
    fn save_config_atomic_round_trip() {
        let tmp = TempDir::new().expect("tempdir");
        let watch_dir = tmp.path().join("projects");
        fs::create_dir_all(&watch_dir).expect("mkdir watch_dir");
        let target = tmp.path().join("nested").join("config.yaml");

        let mut cfg = VergilConfig::default();
        cfg.server.host = "0.0.0.0".to_string();
        cfg.server.port = 8899;
        cfg.server.public_url = "https://pc.tailnet.ts.net".to_string();
        cfg.server.auth_token = "abc123token".to_string();
        cfg.server.allow_remote_stop = false;
        cfg.server.rate_limit = RateLimitConfig {
            max_auth_failures: 3,
            lockout_seconds: 120,
        };
        cfg.security.allow_remote_start = true;
        cfg.project_runners.insert(
            "demo-app".to_string(),
            ProjectRunnerConfig {
                command: vec!["powershell".to_string(), "-File".to_string(), "run.ps1".to_string()],
                cwd: Some("C:/Projects/demo-app".to_string()),
            },
        );
        cfg.watch_roots = vec![resolve_path_non_strict(&watch_dir)];
        cfg.ignore_dirs = vec![".git".to_string(), "target".to_string()];
        cfg.modules.bmad = false;
        cfg.deepseek.warn_balance_usd = 2.25;
        cfg.deepseek.danger_balance_usd = 0.75;
        cfg.cache_ttl_seconds = CacheTtlConfig {
            agy_usage: 45,
            deepseek_balance: 180,
            project_scan: 15,
        };

        // First write
        let saved_path = save_config(&cfg, &target).expect("save first");
        assert_eq!(saved_path, target);

        // Overwrite existing file atomically (important on Windows)
        cfg.server.port = 8900;
        save_config(&cfg, &target).expect("save overwrite");

        // Ensure no leftover .tmp files in directory
        let leftovers: Vec<_> = fs::read_dir(target.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files found: {leftovers:?}");

        let reloaded = load_config(Some(&target)).expect("reload config");
        assert_eq!(reloaded.server, cfg.server);
        assert_eq!(reloaded.security, cfg.security);
        assert_eq!(reloaded.project_runners, cfg.project_runners);
        assert_eq!(reloaded.watch_roots, cfg.watch_roots);
        assert_eq!(reloaded.ignore_dirs, cfg.ignore_dirs);
        assert_eq!(reloaded.modules, cfg.modules);
        assert_eq!(reloaded.deepseek, cfg.deepseek);
        assert_eq!(reloaded.cache_ttl_seconds, cfg.cache_ttl_seconds);
        assert_eq!(reloaded.config_path, Some(target));
    }

    #[test]
    fn deepseek_usage_ledger_paths_round_trip_and_backward_compat() {
        let tmp = TempDir::new().expect("tempdir");

        // 1. Legacy config.yaml without `usage_ledger_paths` loads with empty list
        //    and omits `usage_ledger_paths` when serialized.
        let legacy_yaml = r#"
server:
  port: 8787
deepseek:
  api_key_env: DEEPSEEK_API_KEY
  warn_balance_usd: 1.5
  danger_balance_usd: 0.5
"#;
        let legacy_cfg = parse_config_str(legacy_yaml, None).expect("legacy yaml must parse");
        assert!(legacy_cfg.deepseek.usage_ledger_paths.is_empty());
        let legacy_out = config_to_yaml(&legacy_cfg).expect("serialize legacy");
        assert!(
            !legacy_out.contains("usage_ledger_paths"),
            "empty usage_ledger_paths should be skipped in serialized YAML:\n{legacy_out}"
        );

        // 2. Explicit `usage_ledger_paths` parses with tilde expansion, drops blank entries,
        //    serializes as POSIX paths, and round-trips cleanly.
        let custom_dir = tmp.path().join("extra").join("ledgers");
        let custom_file = tmp.path().join("single-ledger.jsonl");
        let yaml_with_paths = format!(
            "deepseek:\n  usage_ledger_paths:\n    - \"~/.vergil/extra-ledger.jsonl\"\n    - \"   \"\n    - \"{}\"\n    - \"{}\"\n",
            path_to_posix(&custom_dir),
            path_to_posix(&custom_file)
        );
        let parsed = parse_config_str(&yaml_with_paths, None).expect("parse usage_ledger_paths");
        assert_eq!(parsed.deepseek.usage_ledger_paths.len(), 3);
        assert!(!parsed.deepseek.usage_ledger_paths[0]
            .to_string_lossy()
            .starts_with('~'));
        assert_eq!(parsed.deepseek.usage_ledger_paths[1], custom_dir);
        assert_eq!(parsed.deepseek.usage_ledger_paths[2], custom_file);

        let serialized = config_to_yaml(&parsed).expect("serialize with paths");
        assert!(serialized.contains("usage_ledger_paths:"));
        assert!(!serialized.contains('\\'));

        let target = tmp.path().join("roundtrip.yaml");
        save_config(&parsed, &target).expect("save roundtrip");
        let reloaded = load_config(Some(&target)).expect("reload roundtrip");
        assert_eq!(
            reloaded.deepseek.usage_ledger_paths,
            parsed.deepseek.usage_ledger_paths
        );

        // 3. Invalid non-sequence type is rejected.
        let bad_yaml = "deepseek:\n  usage_ledger_paths: \"not-a-list\"\n";
        assert!(parse_config_str(bad_yaml, None).is_err());
    }
}
