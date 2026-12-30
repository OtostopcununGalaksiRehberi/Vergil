//! 3-tier project collector (`git` / `bmad` / `ralph`), deterministic 5-state machine,
//! and safe remote stop/start actions matching `server/vergil_server/collectors/projects.py`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};
use serde_yaml::Value as YamlValue;
use thiserror::Error;
use walkdir::WalkDir;

use crate::command_approvals::{
    parse_vergil_yaml_runner, ApprovalStatus, CommandApprovalStore,
};
use crate::config::{expand_path, ModulesConfig, VergilConfig};

use super::adapters::{
    AdapterContext, AdapterExternalDirs, AdapterRegistry, AgentMetric, AgentSnapshot,
    MAX_AGENT_METRICS,
};
use super::passive::{
    default_process_snapshot, detect_passive, detect_recent_file_activity, find_matching_agent,
    read_vergil_state_json, PassiveDetection, ProcessSnapshot, ProcessSnapshotFn,
};
use super::progress::{resolve_progress, ProgressInfo};

pub const REMOTE_STOP_HEADER: &str = "# VERGIL_REMOTE_STOP";
pub const PID_TIME_TOLERANCE_SECONDS: f64 = 2.0;
pub const START_COOLDOWN_SECONDS: f64 = 5.0;
pub const LIVE_EVENT_LIMIT: usize = 15;
pub const STOP_MD_PREVIEW_CHARS: usize = 300;
pub const RUNNER_LOG_REL_PATH: &str = ".verify/ralph/vergil-runner.log";
pub const MANAGED_RUNNER_REL_PATH: &str = ".vergil/managed-runner.json";
pub const MANAGED_RUNNER_LOG_REL_PATH: &str = ".vergil/vergil-runner.log";
pub const WATCH_ROOT_SUMMARY_NAME_LIMIT: usize = 5;
pub const MAX_RUNNER_LOG_TAIL_BYTES: u64 = 32 * 1024;
pub const MAX_RUNNER_LOG_TAIL_LINES: usize = 120;
const MAX_RUN_TAIL_BYTES: u64 = 1024 * 1024;
static MANAGED_RUNNER_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Access scope distinguishing remote P2P callers from the local Desktop UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessScope {
    Remote,
    Local,
}

/// Bounded tail of a project's `vergil-runner.log` file.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunnerLogTail {
    pub path: Option<String>,
    pub lines: Vec<String>,
    pub updated_at: Option<String>,
}

const BMAD_COMMON_PATHS: &[&str] = &[
    "sprint-status.yaml",
    "_bmad-output/implementation-artifacts/sprint-status.yaml",
    "docs/sprint-status.yaml",
    ".bmad/sprint-status.yaml",
];

const LOCAL_PROJECT_MANIFEST_FILES: &[&str] = &[
    ".vergil.yaml",
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "requirements.txt",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "CMakeLists.txt",
    "Makefile",
    "pubspec.yaml",
    "composer.json",
    "Gemfile",
];

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;

fn story_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(\d+-\d+[a-z]?)(?:[-_].*)?$").expect("valid story ID regex")
    })
}

fn iso_frac_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\d{2}:\d{2}:\d{2})\.(\d+)").expect("valid iso frac regex"))
}

fn run_filename_story_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\d{8}-\d{6}-(.+)$").expect("valid run filename story regex")
    })
}

#[derive(Debug, Error)]
pub enum ProjectError {
    #[error("{0}")]
    InvalidSlug(String),

    #[error("{0}")]
    NotFound(String),

    #[error("{detail}")]
    Action {
        status_code: u16,
        error: &'static str,
        detail: String,
    },
}

impl ProjectError {
    pub fn action(status_code: u16, error: &'static str, detail: impl Into<String>) -> Self {
        Self::Action {
            status_code,
            error,
            detail: detail.into(),
        }
    }

    pub fn status_code(&self) -> u16 {
        match self {
            Self::InvalidSlug(_) => 400,
            Self::NotFound(_) => 404,
            Self::Action { status_code, .. } => *status_code,
        }
    }

    pub fn error_code(&self) -> &'static str {
        match self {
            Self::InvalidSlug(_) => "invalid_slug",
            Self::NotFound(_) => "project_not_found",
            Self::Action { error, .. } => error,
        }
    }

    pub fn detail(&self) -> &str {
        match self {
            Self::InvalidSlug(msg) | Self::NotFound(msg) => msg,
            Self::Action { detail, .. } => detail,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectMarkers {
    pub has_git: bool,
    pub bmad_file: Option<PathBuf>,
    pub ralph_dir: Option<PathBuf>,
    pub has_local_marker: bool,
}

impl ProjectMarkers {
    pub fn is_project(&self) -> bool {
        self.has_git
            || self.bmad_file.is_some()
            || self.ralph_dir.is_some()
            || self.has_local_marker
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredRootEntry {
    pub name: String,
    pub path: PathBuf,
    pub markers: ProjectMarkers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchRootScan {
    pub exists: bool,
    pub direct_project: bool,
    pub resolved_root: PathBuf,
    pub projects: Vec<DiscoveredRootEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchRootSummary {
    pub path: String,
    pub exists: bool,
    pub direct_project: bool,
    pub project_count: usize,
    pub project_names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredProject {
    pub slug: String,
    pub name: String,
    pub path: PathBuf,
    pub root: PathBuf,
    pub has_git: bool,
    pub bmad_file: Option<PathBuf>,
    pub ralph_dir: Option<PathBuf>,
}

impl DiscoveredProject {
    pub fn tier(&self) -> &'static str {
        if self.ralph_dir.is_some() {
            "ralph"
        } else if self.bmad_file.is_some() {
            "bmad"
        } else if self.has_git {
            "git"
        } else {
            "local"
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitCommit {
    pub hash: String,
    pub message: String,
    pub at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitInfo {
    pub branch: Option<String>,
    pub dirty_count: usize,
    pub commits: Vec<GitCommit>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BmadInfo {
    pub done: usize,
    pub review: usize,
    pub in_progress: usize,
    pub backlog: usize,
    pub total: usize,
    pub next_story: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiveEvent {
    pub time: String,
    pub kind: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunnerInfo {
    pub pid: Option<u32>,
    pub pid_alive: bool,
    pub pid_started_at: Option<String>,
    pub active_story: Option<String>,
    pub quota_reset: Option<String>,
    pub last_activity_at: Option<String>,
    pub stop_md_exists: bool,
    pub stop_md_remote: bool,
    pub stop_md_preview: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectOverviewItem {
    pub slug: String,
    pub name: String,
    pub tier: String,
    pub state: String,
    pub branch: Option<String>,
    pub dirty_count: usize,
    pub active_story: Option<String>,
    pub bmad_done: Option<usize>,
    pub bmad_total: Option<usize>,
    pub last_activity_at: Option<String>,
    #[serde(default)]
    pub progress: Option<ProgressInfo>,
    #[serde(default)]
    pub detected_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_adapter: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_metrics: Vec<AgentMetric>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectDetail {
    pub slug: String,
    pub name: String,
    pub tier: String,
    pub state: String,
    pub allow_remote_stop: bool,
    pub can_start: bool,
    #[serde(default)]
    pub can_soft_stop: bool,
    #[serde(default)]
    pub can_cancel_soft_stop: bool,
    #[serde(default)]
    pub can_hard_stop: bool,
    pub runner: Option<RunnerInfo>,
    pub bmad: Option<BmadInfo>,
    #[serde(default)]
    pub progress: Option<ProgressInfo>,
    #[serde(default)]
    pub detected_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_adapter: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_metrics: Vec<AgentMetric>,
    pub live_events: Vec<LiveEvent>,
    pub git: Option<GitInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StopResponse {
    pub ok: bool,
    pub mode: String,
    pub new_state: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StartResponse {
    pub ok: bool,
    pub slug: String,
    pub pid: u32,
    pub log_path: String,
}

#[derive(Debug, Clone, Copy)]
pub struct ProcessProbe {
    pub running: bool,
    pub is_zombie: bool,
    pub create_time_secs: f64,
}

pub type ClockFn = Arc<dyn Fn() -> f64 + Send + Sync>;
pub type NowFn = Arc<dyn Fn() -> DateTime<Local> + Send + Sync>;
pub type ProcessInspector = Arc<dyn Fn(u32) -> Option<ProcessProbe> + Send + Sync>;
pub type GitRunner = Arc<dyn Fn(&Path, &[&str]) -> Option<String> + Send + Sync>;
pub type KillFn = Arc<dyn Fn(u32) -> Result<(), ProjectError> + Send + Sync>;
pub type SpawnFn =
    Arc<dyn Fn(&[String], &Path, &Path) -> Result<u32, std::io::Error> + Send + Sync>;

type GitMetaSig = Vec<(String, i128, u64)>;

#[derive(Debug, Clone)]
struct GitCacheEntry {
    meta_sig: GitMetaSig,
    scanned_at: f64,
    data: GitInfo,
}

#[derive(Debug, Clone)]
struct BmadCacheEntry {
    mtime_ns: i128,
    size: u64,
    data: BmadInfo,
}

#[derive(Default)]
struct ScanCache {
    last_scan_at: Option<f64>,
    ordered: Vec<DiscoveredProject>,
    by_slug: HashMap<String, DiscoveredProject>,
}

pub fn format_iso_seconds(dt: DateTime<Local>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Secs, false)
}

pub(crate) fn nanos_to_local_dt(nanos: i128) -> Option<DateTime<Local>> {
    let secs = nanos.div_euclid(1_000_000_000) as i64;
    let subsec_nanos = nanos.rem_euclid(1_000_000_000) as u32;
    DateTime::from_timestamp(secs, subsec_nanos).map(|dt| dt.with_timezone(&Local))
}

pub(crate) fn epoch_secs_to_local_dt(secs_f: f64) -> Option<DateTime<Local>> {
    if !secs_f.is_finite() {
        return None;
    }
    let secs = secs_f.floor();
    let frac = secs_f - secs;
    if secs < i64::MIN as f64 || secs > i64::MAX as f64 {
        return None;
    }
    let nanos = (frac * 1_000_000_000.0).round() as u32;
    let (adj_secs, adj_nanos) = if nanos >= 1_000_000_000 {
        ((secs as i64).checked_add(1)?, nanos - 1_000_000_000)
    } else {
        (secs as i64, nanos)
    };
    DateTime::from_timestamp(adj_secs, adj_nanos).map(|dt| dt.with_timezone(&Local))
}

pub(crate) fn metadata_mtime_nanos(meta: &fs::Metadata) -> i128 {
    meta.modified()
        .ok()
        .map(|st| match st.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i128,
            Err(e) => -(e.duration().as_nanos() as i128),
        })
        .unwrap_or(0)
}

/// Parse an ISO-8601 string or epoch number (`JsonValue`) into a local timezone-aware `DateTime`.
pub fn parse_timestamp_value(value: Option<&JsonValue>) -> Option<DateTime<Local>> {
    let val = value?;
    match val {
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Array(_) | JsonValue::Object(_) => None,
        JsonValue::Number(num) => num.as_f64().and_then(epoch_secs_to_local_dt),
        JsonValue::String(s) => parse_timestamp_str(s),
    }
}

/// Parse an ISO-8601 timestamp string into a local timezone-aware `DateTime`.
pub fn parse_timestamp_str(raw: &str) -> Option<DateTime<Local>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut text = if let Some(prefix) = trimmed.strip_suffix('Z').or_else(|| trimmed.strip_suffix('z')) {
        format!("{prefix}+00:00")
    } else {
        trimmed.to_string()
    };

    // Normalize fractional seconds up to 6 digits (matches Python's parse_timestamp behavior)
    if let Some(caps) = iso_frac_regex().captures(&text) {
        let hms = caps.get(1)?.as_str();
        let frac = caps.get(2)?.as_str();
        let mut norm = String::with_capacity(6);
        for ch in frac.chars().take(6) {
            norm.push(ch);
        }
        while norm.len() < 6 {
            norm.push('0');
        }
        let replacement = format!("{hms}.{norm}");
        text = iso_frac_regex().replace(&text, replacement.as_str()).into_owned();
    }

    // Replace space date/time separator with 'T' for RFC 3339 parsing
    let mut normalized_t = text.clone();
    if normalized_t.len() > 10 && normalized_t.as_bytes()[10] == b' ' {
        normalized_t.replace_range(10..11, "T");
    }

    if let Ok(dt) = DateTime::parse_from_rfc3339(&normalized_t) {
        return Some(dt.with_timezone(&Local));
    }

    // Offset without colon (+0300)
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f%z", "%Y-%m-%dT%H:%M:%S%z"] {
        if let Ok(dt) = DateTime::parse_from_str(&normalized_t, fmt) {
            return Some(dt.with_timezone(&Local));
        }
    }

    // Naive date-time formats -> attach local timezone
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(&normalized_t, fmt) {
            return Local
                .from_local_datetime(&ndt)
                .earliest()
                .or_else(|| Local.from_local_datetime(&ndt).latest());
        }
    }

    if let Ok(nd) = NaiveDate::parse_from_str(&normalized_t, "%Y-%m-%d") {
        let ndt = nd.and_hms_opt(0, 0, 0)?;
        return Local
            .from_local_datetime(&ndt)
            .earliest()
            .or_else(|| Local.from_local_datetime(&ndt).latest());
    }

    None
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

/// Resolve existing path prefix via `canonicalize` (resolving symlinks/junctions)
/// and normalize any non-existent trailing components without failing.
pub(crate) fn resolve_non_strict(path: &Path) -> PathBuf {
    let stripped = strip_verbatim_prefix(path.to_path_buf());
    let abs = if stripped.is_absolute() {
        stripped
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(stripped)
    } else {
        stripped
    };

    let comps: Vec<Component<'_>> = abs.components().collect();
    let mut existing_len = comps.len();
    let mut canonical_base: Option<PathBuf> = None;

    while existing_len > 0 {
        let mut candidate = PathBuf::new();
        for c in &comps[..existing_len] {
            candidate.push(c.as_os_str());
        }
        if let Ok(canon) = fs::canonicalize(&candidate) {
            canonical_base = Some(strip_verbatim_prefix(canon));
            break;
        }
        existing_len -= 1;
    }

    let mut result = canonical_base.unwrap_or_default();
    let tail_start = if result.as_os_str().is_empty() {
        0
    } else {
        existing_len
    };

    for comp in &comps[tail_start..] {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }

    strip_verbatim_prefix(result)
}

pub fn is_within_root(candidate: &Path, root: &Path) -> bool {
    let resolved_candidate = resolve_non_strict(candidate);
    let resolved_root = resolve_non_strict(root);
    if resolved_candidate.starts_with(&resolved_root) {
        return true;
    }

    // On Windows, fallback to case-insensitive component comparison when non-existent
    // path segments differ only in ASCII casing.
    #[cfg(windows)]
    {
        let cand_parts: Vec<String> = resolved_candidate
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        let root_parts: Vec<String> = resolved_root
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        cand_parts.len() >= root_parts.len() && cand_parts[..root_parts.len()] == root_parts[..]
    }

    #[cfg(not(windows))]
    {
        false
    }
}

pub fn validate_slug_syntax(slug: &str) -> Result<(), ProjectError> {
    if slug.is_empty()
        || slug == "."
        || slug == ".."
        || slug.contains('/')
        || slug.contains('\\')
        || slug.contains("..")
        || slug.contains('\0')
    {
        return Err(ProjectError::InvalidSlug(format!(
            "Invalid project slug: {slug:?}"
        )));
    }
    Ok(())
}

fn find_sprint_status(project_dir: &Path, ignore_dirs: &HashSet<String>) -> Option<PathBuf> {
    for rel in BMAD_COMMON_PATHS {
        let candidate = project_dir.join(rel);
        if candidate.is_file() && is_within_root(&candidate, project_dir) {
            return Some(candidate);
        }
    }

    // Bounded shallow walk (max directory depth 3 -> files up to depth 4)
    let walker = WalkDir::new(project_dir).max_depth(4).into_iter().filter_entry(|entry| {
        if entry.depth() == 0 {
            return true;
        }
        if entry.file_type().is_dir() {
            if entry.depth() > 3 {
                return false;
            }
            let name = entry.file_name().to_string_lossy();
            return !ignore_dirs.contains(name.as_ref()) && !name.starts_with('.');
        }
        true
    });

    for entry in walker.flatten() {
        if entry.file_type().is_file() && entry.file_name() == "sprint-status.yaml" {
            let path = entry.path();
            if is_within_root(path, project_dir) {
                return Some(path.to_path_buf());
            }
        }
    }

    None
}

fn has_local_project_marker(dir: &Path) -> bool {
    for rel in LOCAL_PROJECT_MANIFEST_FILES {
        let candidate = dir.join(rel);
        if candidate.is_file() && is_within_root(&candidate, dir) {
            return true;
        }
    }

    let vergil_state = dir.join(".vergil").join("state.json");
    if vergil_state.is_file() && is_within_root(&vergil_state, dir) {
        return true;
    }

    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            if (ext.eq_ignore_ascii_case("sln") || ext.eq_ignore_ascii_case("csproj"))
                && is_within_root(&path, dir)
            {
                return true;
            }
        }
    }

    false
}

fn find_direct_root_sprint_status(dir: &Path, modules: &ModulesConfig) -> Option<PathBuf> {
    for rel in BMAD_COMMON_PATHS {
        let candidate = dir.join(rel);
        if !(candidate.is_file() && is_within_root(&candidate, dir)) {
            continue;
        }
        // Avoid mistaking a parent workspace folder for a BMAD project when a child
        // project happens to be named `docs/` and carries its own project markers.
        if rel.contains('/') {
            if let Some(first_comp) = Path::new(rel).components().next() {
                let seg = first_comp.as_os_str().to_string_lossy();
                if !seg.starts_with('.') && seg != "_bmad-output" {
                    let child_dir = dir.join(first_comp.as_os_str());
                    let child_has_git = modules.git && child_dir.join(".git").exists();
                    let child_has_ralph =
                        modules.ralph && child_dir.join(".verify").join("ralph").is_dir();
                    if child_has_git || child_has_ralph || has_local_project_marker(&child_dir) {
                        continue;
                    }
                }
            }
        }
        return Some(candidate);
    }
    None
}

fn detect_project_markers_inner(
    dir: &Path,
    modules: &ModulesConfig,
    ignore_dirs: &HashSet<String>,
    direct_watch_root: bool,
) -> ProjectMarkers {
    let has_git = modules.git && dir.join(".git").exists();

    let ralph_candidate = dir.join(".verify").join("ralph");
    let ralph_dir = if modules.ralph
        && ralph_candidate.is_dir()
        && is_within_root(&ralph_candidate, dir)
    {
        Some(ralph_candidate)
    } else {
        None
    };

    let has_local_marker = has_local_project_marker(dir);

    let bmad_file = if modules.bmad {
        if !direct_watch_root || has_git || ralph_dir.is_some() || has_local_marker {
            find_sprint_status(dir, ignore_dirs)
        } else {
            find_direct_root_sprint_status(dir, modules)
        }
    } else {
        None
    };

    ProjectMarkers {
        has_git,
        bmad_file,
        ralph_dir,
        has_local_marker,
    }
}

/// Detect whether `dir` is a project root via high-priority markers
/// (`.verify/ralph`, depth <= 3 `sprint-status.yaml`, `.git`) or local markers
/// (`.vergil.yaml`, `.vergil/state.json`, and standard project manifests).
pub fn detect_project_markers(
    dir: &Path,
    modules: &ModulesConfig,
    ignore_dirs: &HashSet<String>,
) -> ProjectMarkers {
    detect_project_markers_inner(dir, modules, ignore_dirs, false)
}

fn canonical_dedup_key(path: &Path) -> String {
    let resolved = resolve_non_strict(path);
    let normalized = resolved.to_string_lossy().replace('\\', "/");
    let trimmed = if normalized.len() > 1 {
        normalized.trim_end_matches('/')
    } else {
        normalized.as_str()
    };
    #[cfg(windows)]
    {
        trimmed.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

/// Shared single-`watch_root` discovery logic used by both `ProjectCollector::scan`
/// and `ProjectCollector::summarize_watch_roots`.
pub fn discover_watch_root(
    root: &Path,
    modules: &ModulesConfig,
    ignore_dirs: &HashSet<String>,
) -> WatchRootScan {
    let resolved_root = resolve_non_strict(root);
    if !resolved_root.is_dir() {
        return WatchRootScan {
            exists: false,
            direct_project: false,
            resolved_root,
            projects: Vec::new(),
        };
    }

    // 1. Check the watch_root itself first: if it is a direct project root, register it
    //    as a single project and do NOT descend into its subdirectories (`src/`, `app/`, etc.).
    let root_markers = detect_project_markers_inner(&resolved_root, modules, ignore_dirs, true);
    if root_markers.is_project() {
        if let Some(name) = resolved_root
            .file_name()
            .or_else(|| root.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| validate_slug_syntax(n).is_ok())
        {
            return WatchRootScan {
                exists: true,
                direct_project: true,
                resolved_root: resolved_root.clone(),
                projects: vec![DiscoveredRootEntry {
                    name,
                    path: resolved_root,
                    markers: root_markers,
                }],
            };
        }
    }

    // 2. Otherwise treat watch_root as a parent workspace folder and scan 1st-level children.
    let Ok(read_dir) = fs::read_dir(&resolved_root) else {
        return WatchRootScan {
            exists: true,
            direct_project: false,
            resolved_root,
            projects: Vec::new(),
        };
    };

    let mut entries: Vec<PathBuf> = read_dir.flatten().map(|e| e.path()).collect();
    entries.sort_by(|a, b| {
        let an = a
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let bn = b
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        an.cmp(&bn)
    });

    let mut projects = Vec::new();
    for entry in entries {
        let Some(name_os) = entry.file_name() else {
            continue;
        };
        let name = name_os.to_string_lossy().into_owned();
        if ignore_dirs.contains(&name) || name.starts_with('.') {
            continue;
        }
        if !entry.is_dir() {
            continue;
        }

        let resolved_entry = resolve_non_strict(&entry);
        if !is_within_root(&resolved_entry, &resolved_root) {
            continue;
        }

        let markers = detect_project_markers(&resolved_entry, modules, ignore_dirs);
        if !markers.is_project() {
            continue;
        }

        projects.push(DiscoveredRootEntry {
            name,
            path: resolved_entry,
            markers,
        });
    }

    WatchRootScan {
        exists: true,
        direct_project: false,
        resolved_root,
        projects,
    }
}

pub(crate) fn read_text_utf8_sig_lossy(path: &Path) -> Result<String, std::io::Error> {
    let bytes = fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

pub(crate) fn read_json_safe(path: &Path) -> JsonMap<String, JsonValue> {
    if !path.is_file() {
        return JsonMap::new();
    }
    let Ok(content) = read_text_utf8_sig_lossy(path) else {
        return JsonMap::new();
    };
    match serde_json::from_str::<JsonValue>(&content) {
        Ok(JsonValue::Object(map)) => map,
        _ => JsonMap::new(),
    }
}

fn json_is_truthy(val: Option<&JsonValue>) -> bool {
    match val {
        None | Some(JsonValue::Null) => false,
        Some(JsonValue::Bool(b)) => *b,
        Some(JsonValue::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(JsonValue::String(s)) => !s.is_empty(),
        Some(JsonValue::Array(a)) => !a.is_empty(),
        Some(JsonValue::Object(o)) => !o.is_empty(),
    }
}

pub(crate) fn first_truthy_json<'a>(
    map: &'a JsonMap<String, JsonValue>,
    keys: &[&str],
) -> Option<&'a JsonValue> {
    for key in keys {
        if let Some(val) = map.get(*key) {
            if json_is_truthy(Some(val)) {
                return Some(val);
            }
        }
    }
    None
}

pub(crate) fn json_value_to_string(val: &JsonValue) -> String {
    match val {
        JsonValue::String(s) => s.clone(),
        JsonValue::Number(n) => n.to_string(),
        JsonValue::Bool(b) => b.to_string(),
        JsonValue::Null => String::new(),
        other => other.to_string(),
    }
}

fn yaml_scalar_to_string(val: &YamlValue) -> String {
    match val {
        YamlValue::String(s) => s.clone(),
        YamlValue::Number(n) => n.to_string(),
        YamlValue::Bool(b) => b.to_string(),
        YamlValue::Null => String::new(),
        _ => String::new(),
    }
}

pub fn extract_short_story_id(raw_key: &str) -> String {
    let trimmed = raw_key.trim();
    if let Some(caps) = story_id_regex().captures(trimmed) {
        if let Some(m) = caps.get(1) {
            return m.as_str().to_string();
        }
    }
    trimmed.to_string()
}

pub fn parse_bmad_yaml(path: &Path) -> Result<BmadInfo, String> {
    let content = read_text_utf8_sig_lossy(path).map_err(|e| e.to_string())?;
    parse_bmad_yaml_str(&content)
}

pub fn parse_bmad_yaml_str(content: &str) -> Result<BmadInfo, String> {
    let raw: YamlValue = serde_yaml::from_str(content).map_err(|e| e.to_string())?;
    let Some(root) = raw.as_mapping() else {
        return Ok(BmadInfo {
            done: 0,
            review: 0,
            in_progress: 0,
            backlog: 0,
            total: 0,
            next_story: None,
        });
    };

    let mut done = 0usize;
    let mut review = 0usize;
    let mut in_progress = 0usize;
    let mut backlog = 0usize;

    let explicit_next = root
        .get(YamlValue::String("next_story".to_string()))
        .and_then(|v| match v {
            YamlValue::Null => None,
            YamlValue::Bool(false) => None,
            other => {
                let s = yaml_scalar_to_string(other).trim().to_string();
                if s.is_empty() { None } else { Some(s) }
            }
        });

    let mut inferred_next: Option<String> = None;
    let mut items: Vec<(String, String)> = Vec::new();

    if let Some(YamlValue::Mapping(dev_status)) =
        root.get(YamlValue::String("development_status".to_string()))
    {
        for (k, v) in dev_status {
            let key_str = yaml_scalar_to_string(k).trim().to_string();
            let low = key_str.to_lowercase();
            if low.starts_with("epic-") || low.ends_with("-retrospective") {
                continue;
            }
            let status_str = match v {
                YamlValue::Mapping(m) => m
                    .get(YamlValue::String("status".to_string()))
                    .map(yaml_scalar_to_string)
                    .unwrap_or_default(),
                other => yaml_scalar_to_string(other),
            };
            items.push((key_str, status_str.trim().to_lowercase()));
        }
    } else if let Some(YamlValue::Sequence(stories)) =
        root.get(YamlValue::String("stories".to_string()))
    {
        for entry in stories {
            let Some(m) = entry.as_mapping() else {
                continue;
            };
            let key_str = ["id", "key", "story"]
                .iter()
                .find_map(|field| {
                    m.get(YamlValue::String((*field).to_string())).and_then(|v| {
                        let s = yaml_scalar_to_string(v).trim().to_string();
                        if s.is_empty() { None } else { Some(s) }
                    })
                })
                .unwrap_or_default();

            let status_str = m
                .get(YamlValue::String("status".to_string()))
                .map(yaml_scalar_to_string)
                .unwrap_or_default()
                .trim()
                .to_lowercase();

            if !key_str.is_empty() {
                items.push((key_str, status_str));
            }
        }
    }

    for (key_str, status) in items {
        match status.as_str() {
            "done" | "completed" | "complete" => done += 1,
            "review" | "in-review" | "in_review" => review += 1,
            "in-progress" | "in_progress" | "active" | "wip" | "running" => in_progress += 1,
            _ => {
                backlog += 1;
                if inferred_next.is_none() {
                    inferred_next = Some(extract_short_story_id(&key_str));
                }
            }
        }
    }

    let total = done + review + in_progress + backlog;
    let next_story = explicit_next.or(inferred_next);

    Ok(BmadInfo {
        done,
        review,
        in_progress,
        backlog,
        total,
        next_story,
    })
}

pub(crate) fn truncate_clean_text(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > max_chars {
        let keep = max_chars.saturating_sub(3);
        let prefix: String = collapsed.chars().take(keep).collect();
        format!("{prefix}...")
    } else {
        collapsed
    }
}

fn extract_story_slug_from_run_file(path: &Path) -> Option<String> {
    if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let caps = run_filename_story_regex().captures(stem)?;
    let slug = caps.get(1)?.as_str().trim();
    if slug.is_empty() {
        None
    } else {
        Some(slug.to_string())
    }
}

pub(crate) fn read_tail_text_bounded(path: &Path, max_bytes: u64) -> Result<String, std::io::Error> {
    use std::io::{Seek, SeekFrom};

    let mut file = fs::File::open(path)?;
    let file_len = file.metadata()?.len();
    let truncated = file_len > max_bytes;
    let to_read = if truncated {
        file.seek(SeekFrom::Start(file_len - max_bytes))?;
        max_bytes
    } else {
        file_len
    };

    let mut buf = Vec::with_capacity(to_read as usize);
    file.take(to_read).read_to_end(&mut buf)?;
    let lossy = String::from_utf8_lossy(&buf);

    if truncated {
        match lossy.find('\n') {
            Some(pos) => Ok(lossy[pos + 1..].to_string()),
            None => Ok(String::new()),
        }
    } else {
        Ok(lossy.strip_prefix('\u{feff}').unwrap_or(&lossy).to_string())
    }
}

pub(crate) fn extract_path_basename(raw_path: &str) -> Option<String> {
    let trimmed = raw_path.trim().trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return None;
    }
    let base = trimmed
        .rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())?
        .trim();
    if base.is_empty() || base == "." || base == ".." || base.ends_with(':') {
        return None;
    }
    Some(truncate_clean_text(base, 48))
}

fn is_secret_key_name(key: &str) -> bool {
    let low = key.to_ascii_lowercase();
    low.contains("key")
        || low.contains("token")
        || low.contains("secret")
        || low.contains("pass")
        || low.contains("pwd")
        || low.contains("auth")
        || low.contains("cred")
}

fn looks_like_secret_value(val: &str) -> bool {
    let trimmed = val.trim_matches(['"', '\'']);
    trimmed.starts_with("sk-")
        || trimmed.starts_with("ghp_")
        || trimmed.starts_with("gho_")
        || trimmed.starts_with("github_pat_")
        || trimmed.starts_with("AIza")
        || trimmed.starts_with("xox")
}

pub(crate) fn sanitize_command_preview(raw_cmd: &str) -> Option<String> {
    let first_line = raw_cmd.lines().map(str::trim).find(|l| !l.is_empty())?;
    let mut parts: Vec<String> = Vec::new();
    let mut redact_next = false;

    for tok in first_line.split_whitespace() {
        if redact_next {
            parts.push("***".to_string());
            redact_next = false;
            continue;
        }
        let low = tok.to_ascii_lowercase();
        if tok == "-H"
            || matches!(
                low.as_str(),
                "--token" | "--api-key" | "--password" | "--secret" | "--header" | "bearer"
            )
        {
            parts.push(tok.to_string());
            redact_next = true;
            continue;
        }
        if let Some((k, v)) = tok.split_once('=') {
            if is_secret_key_name(k) || looks_like_secret_value(v) {
                parts.push(format!("{k}=***"));
                continue;
            }
        }
        if looks_like_secret_value(tok) {
            parts.push("***".to_string());
            continue;
        }
        parts.push(tok.to_string());
    }

    if parts.is_empty() {
        return None;
    }
    Some(truncate_clean_text(&parts.join(" "), 40))
}

fn extract_tool_target_preview(step_obj: &JsonMap<String, JsonValue>) -> Option<String> {
    let params = step_obj
        .get("tool_info")
        .and_then(|v| v.as_object())
        .and_then(|ti| ti.get("parameters"))
        .and_then(|v| v.as_object())?;

    const PATH_KEYS: &[&str] = &[
        "Path",
        "path",
        "file_path",
        "TargetFile",
        "AbsolutePath",
        "DirectoryPath",
        "SearchPath",
    ];
    for key in PATH_KEYS {
        if let Some(raw) = params.get(*key).and_then(|v| v.as_str()) {
            if let Some(base) = extract_path_basename(raw) {
                return Some(base);
            }
        }
    }

    const CMD_KEYS: &[&str] = &["CommandLine", "command", "cmd", "Command"];
    for key in CMD_KEYS {
        if let Some(raw) = params.get(*key).and_then(|v| v.as_str()) {
            if let Some(preview) = sanitize_command_preview(raw) {
                return Some(preview);
            }
        }
    }

    None
}

fn format_duration_short(secs: f64) -> Option<String> {
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    let rounded_tenths = (secs * 10.0).round() / 10.0;
    Some(format!("{rounded_tenths:.1}s"))
}

fn format_compact_tokens(count: u64) -> String {
    if count >= 1_000_000 {
        let rounded = (count as f64 / 100_000.0).round() / 10.0;
        format!("{rounded:.1}M")
    } else if count >= 1_000 {
        let rounded = (count as f64 / 100.0).round() / 10.0;
        format!("{rounded:.1}k")
    } else {
        count.to_string()
    }
}

fn format_usage_summary(step_obj: &JsonMap<String, JsonValue>) -> Option<String> {
    let usage = step_obj.get("usage").and_then(|v| v.as_object())?;
    let input_tokens = usage.get("input_tokens").and_then(|v| v.as_u64());
    let output_tokens = usage.get("output_tokens").and_then(|v| v.as_u64());
    match (input_tokens, output_tokens) {
        (Some(inp), Some(out)) => Some(format!(
            "{} in / {} out",
            format_compact_tokens(inp),
            format_compact_tokens(out)
        )),
        (Some(inp), None) => Some(format!("{} in", format_compact_tokens(inp))),
        (None, Some(out)) => Some(format!("{} out", format_compact_tokens(out))),
        (None, None) => None,
    }
}

struct ParsedStepUpdate {
    step_index: Option<u64>,
    event: LiveEvent,
}

fn distill_agy_step_update(
    obj: &JsonMap<String, JsonValue>,
    fallback_mtime_dt: Option<DateTime<Local>>,
) -> Option<ParsedStepUpdate> {
    let event_name = obj.get("event").and_then(|v| v.as_str())?.trim();
    if !event_name.eq_ignore_ascii_case("step_update") {
        return None;
    }
    let step = obj.get("step_update").and_then(|v| v.as_object())?;

    let step_type = step
        .get("step_type")
        .and_then(|v| v.as_str())?
        .trim()
        .to_ascii_lowercase();

    let step_index = step.get("step_index").and_then(|v| v.as_u64());
    let state = step
        .get("state")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let is_active = state == "ACTIVE";

    let ts_val = first_truthy_json(step, &["time", "timestamp", "created_at", "at", "updated_at"])
        .or_else(|| first_truthy_json(obj, &["time", "timestamp", "created_at", "at"]));
    let time_str = parse_timestamp_value(ts_val)
        .or(fallback_mtime_dt)
        .map(|dt| dt.format("%H:%M:%S").to_string())
        .unwrap_or_else(|| "--:--:--".to_string());

    let duration_str = step
        .get("duration_seconds")
        .and_then(|v| v.as_f64())
        .and_then(format_duration_short);

    let prefix_idx = step_index
        .map(|idx| format!("#{idx} "))
        .unwrap_or_default();

    let (kind, raw_text) = match step_type.as_str() {
        "tool" => {
            let tool_name = step
                .get("tool_name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    step.get("tool_info")
                        .and_then(|v| v.as_object())
                        .and_then(|ti| ti.get("name"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or("tool");

            let mut text = format!("{prefix_idx}{tool_name}");
            if let Some(target) = extract_tool_target_preview(step) {
                text.push_str(&format!(" → {target}"));
            }
            if is_active {
                text.push_str(" (çalışıyor)");
            } else if let Some(dur) = duration_str {
                text.push_str(&format!(" ({dur})"));
            }
            ("tool".to_string(), text)
        }
        "agent_response" => {
            let mut text = format!("{prefix_idx}ajan yanıtı");
            if is_active {
                text.push_str(" (çalışıyor)");
            } else {
                let usage_str = format_usage_summary(step);
                match (duration_str, usage_str) {
                    (Some(dur), Some(usage)) => text.push_str(&format!(" ({dur} • {usage})")),
                    (Some(dur), None) => text.push_str(&format!(" ({dur})")),
                    (None, Some(usage)) => text.push_str(&format!(" ({usage})")),
                    (None, None) => {}
                }
            }
            ("agent".to_string(), text)
        }
        _ => return None,
    };

    Some(ParsedStepUpdate {
        step_index,
        event: LiveEvent {
            time: time_str,
            kind,
            text: truncate_clean_text(&raw_text, 140),
        },
    })
}

fn distill_run_event(obj: &JsonMap<String, JsonValue>) -> Option<LiveEvent> {
    let ts_val = first_truthy_json(obj, &["time", "timestamp", "created_at", "at"]);
    let time_str = parse_timestamp_value(ts_val)
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_else(|| "--:--".to_string());

    let kind_raw = first_truthy_json(obj, &["kind", "type"])
        .map(json_value_to_string)
        .unwrap_or_else(|| "event".to_string())
        .trim()
        .to_lowercase();

    let kind = if kind_raw.contains("tool") {
        "tool".to_string()
    } else if kind_raw.contains("err") || kind_raw.contains("fail") {
        "error".to_string()
    } else if kind_raw.contains("story") || kind_raw.contains("step") || kind_raw.contains("phase") {
        "step".to_string()
    } else if kind_raw.contains("quota") {
        "quota".to_string()
    } else {
        let truncated: String = kind_raw.chars().take(20).collect();
        if truncated.is_empty() {
            "event".to_string()
        } else {
            truncated
        }
    };

    let text = if let Some(v) = first_truthy_json(obj, &["text", "message", "summary"]) {
        json_value_to_string(v)
    } else {
        let tool_name = first_truthy_json(obj, &["tool", "name", "command"])
            .map(json_value_to_string);
        let status = first_truthy_json(obj, &["status", "result"]).map(json_value_to_string);
        match (tool_name, status) {
            (Some(t), Some(s)) => format!("{t} ({s})"),
            (Some(t), None) => t,
            (None, _) => {
                let c = first_truthy_json(obj, &["content"])?;
                json_value_to_string(c)
            }
        }
    };

    let clean_text = truncate_clean_text(&text, 140);

    Some(LiveEvent {
        time: time_str,
        kind,
        text: clean_text,
    })
}

struct RunTailSummary {
    live_events: Vec<LiveEvent>,
    newest_mtime_dt: Option<DateTime<Local>>,
    newest_story_run: Option<(i128, String)>,
}

fn read_tail_events(ralph_dir: &Path, limit: usize) -> RunTailSummary {
    let runs_dir = ralph_dir.join("runs");
    if !runs_dir.is_dir() {
        return RunTailSummary {
            live_events: Vec::new(),
            newest_mtime_dt: None,
            newest_story_run: None,
        };
    }

    let Ok(entries) = fs::read_dir(&runs_dir) else {
        return RunTailSummary {
            live_events: Vec::new(),
            newest_mtime_dt: None,
            newest_story_run: None,
        };
    };

    let mut jsonl_files: Vec<(i128, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            if let Ok(meta) = fs::metadata(&path) {
                jsonl_files.push((metadata_mtime_nanos(&meta), path));
            }
        }
    }

    if jsonl_files.is_empty() {
        return RunTailSummary {
            live_events: Vec::new(),
            newest_mtime_dt: None,
            newest_story_run: None,
        };
    }

    jsonl_files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let newest_story_run = jsonl_files.iter().find_map(|(mtime_ns, path)| {
        extract_story_slug_from_run_file(path).map(|slug| (*mtime_ns, slug))
    });

    let (newest_mtime_ns, ref newest_file) = jsonl_files[0];
    let newest_dt = nanos_to_local_dt(newest_mtime_ns);

    let Ok(content) = read_tail_text_bounded(newest_file, MAX_RUN_TAIL_BYTES) else {
        return RunTailSummary {
            live_events: Vec::new(),
            newest_mtime_dt: newest_dt,
            newest_story_run,
        };
    };

    let mut events = Vec::new();
    let mut step_positions: HashMap<u64, usize> = HashMap::new();

    for line in content.lines() {
        let stripped = line.trim();
        if stripped.is_empty() {
            continue;
        }
        let Ok(JsonValue::Object(obj)) = serde_json::from_str::<JsonValue>(stripped) else {
            continue;
        };
        let is_step_update = obj
            .get("event")
            .and_then(|v| v.as_str())
            .is_some_and(|e| e.trim().eq_ignore_ascii_case("step_update"));
        if is_step_update {
            if let Some(parsed) = distill_agy_step_update(&obj, newest_dt) {
                if let Some(step_idx) = parsed.step_index {
                    if let Some(&existing_pos) = step_positions.get(&step_idx) {
                        events[existing_pos] = parsed.event;
                    } else {
                        let pos = events.len();
                        events.push(parsed.event);
                        step_positions.insert(step_idx, pos);
                    }
                } else {
                    events.push(parsed.event);
                }
            }
        } else if let Some(distilled) = distill_run_event(&obj) {
            events.push(distilled);
        }
    }

    if events.len() > limit {
        events = events.split_off(events.len() - limit);
    }

    RunTailSummary {
        live_events: events,
        newest_mtime_dt: newest_dt,
        newest_story_run,
    }
}

fn first_non_empty_line(content: &str) -> &str {
    for line in content.lines() {
        let stripped = line.trim();
        if !stripped.is_empty() {
            return stripped;
        }
    }
    ""
}

fn inspect_stop_md(ralph_dir: &Path) -> (bool, bool, Option<String>) {
    let stop_md = ralph_dir.join("STOP.md");
    if !stop_md.is_file() {
        return (false, false, None);
    }
    let Ok(content) = read_text_utf8_sig_lossy(&stop_md) else {
        return (true, false, None);
    };

    let first_line = first_non_empty_line(&content);
    let is_remote = first_line == REMOTE_STOP_HEADER;
    let preview: String = content.trim().chars().take(STOP_MD_PREVIEW_CHARS).collect();
    (true, is_remote, Some(preview))
}

fn resolve_git_meta_signature(project_dir: &Path) -> GitMetaSig {
    let git_entry = project_dir.join(".git");
    let mut git_dir = git_entry.clone();
    if git_entry.is_file() {
        if let Ok(text) = read_text_utf8_sig_lossy(&git_entry) {
            let line = text.trim();
            if line.to_ascii_lowercase().starts_with("gitdir:") {
                if let Some((_, rel)) = line.split_once(':') {
                    git_dir = resolve_non_strict(&project_dir.join(rel.trim()));
                }
            }
        }
    }

    let mut watched = vec![
        git_dir.join("HEAD"),
        git_dir.join("index"),
        git_dir.join("packed-refs"),
    ];

    let head_file = git_dir.join("HEAD");
    if head_file.is_file() {
        if let Ok(head_text) = read_text_utf8_sig_lossy(&head_file) {
            let trimmed = head_text.trim();
            if let Some(ref_rel) = trimmed.strip_prefix("ref:") {
                watched.push(git_dir.join(ref_rel.trim()));
            }
        }
    }

    let mut sig = Vec::with_capacity(watched.len());
    for p in watched {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match fs::metadata(&p) {
            Ok(meta) => sig.push((name, metadata_mtime_nanos(&meta), meta.len())),
            Err(_) => sig.push((name, 0, 0)),
        }
    }
    sig
}

struct CmdOutput {
    success: bool,
    stdout: String,
    stderr: String,
}

fn run_command_with_timeout(mut cmd: Command, timeout: Duration) -> Option<CmdOutput> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().ok()?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });

    let stderr_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    let stderr_bytes = stderr_handle.join().unwrap_or_default();

    let status = status?;
    Some(CmdOutput {
        success: status.success(),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
    })
}

pub fn default_git_runner(project_dir: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(project_dir).args(args);
    let out = run_command_with_timeout(cmd, Duration::from_secs(5))?;
    if out.success {
        Some(out.stdout)
    } else {
        None
    }
}

pub fn default_process_inspector(pid: u32) -> Option<ProcessProbe> {
    let mut sys = sysinfo::System::new();
    let spid = sysinfo::Pid::from_u32(pid);
    sys.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&[spid]),
        true,
        sysinfo::ProcessRefreshKind::nothing(),
    );
    let proc = sys.process(spid)?;
    let is_zombie = matches!(
        proc.status(),
        sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead
    );
    Some(ProcessProbe {
        running: true,
        is_zombie,
        create_time_secs: proc.start_time() as f64,
    })
}

pub fn default_kill_process_tree(pid: u32) -> Result<(), ProjectError> {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"]);
        let out = run_command_with_timeout(cmd, Duration::from_secs(15)).ok_or_else(|| {
            ProjectError::action(
                500,
                "force_kill_failed",
                format!("taskkill timed out or failed to execute for PID {pid}"),
            )
        })?;
        if !out.success {
            let msg = if !out.stderr.trim().is_empty() {
                out.stderr.trim().to_string()
            } else {
                out.stdout.trim().to_string()
            };
            return Err(ProjectError::action(
                500,
                "force_kill_failed",
                format!("taskkill failed for PID {pid}: {msg}"),
            ));
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System};

        let mut sys = System::new();
        sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
        let root_pid = Pid::from_u32(pid);
        if sys.process(root_pid).is_none() {
            return Ok(());
        }

        // Collect all descendant PIDs + root PID
        let mut targets = vec![root_pid];
        let mut idx = 0;
        while idx < targets.len() {
            let parent = targets[idx];
            idx += 1;
            for (child_pid, proc) in sys.processes() {
                if proc.parent() == Some(parent) && !targets.contains(child_pid) {
                    targets.push(*child_pid);
                }
            }
        }

        for p in &targets {
            if let Some(proc) = sys.process(*p) {
                let _ = proc.kill_with(Signal::Term);
            }
        }

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&targets),
                true,
                ProcessRefreshKind::nothing(),
            );
            if targets.iter().all(|p| sys.process(*p).is_none()) {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(50));
        }

        for p in &targets {
            if let Some(proc) = sys.process(*p) {
                let _ = proc.kill_with(Signal::Kill);
            }
        }
        Ok(())
    }
}

pub fn default_spawn_detached(
    command: &[String],
    cwd: &Path,
    log_path: &Path,
) -> Result<u32, std::io::Error> {
    if let Some(parent) = log_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let stdout_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;
    let stderr_file = stdout_file.try_clone()?;

    let mut cmd = Command::new(&command[0]);
    cmd.args(&command[1..])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let child = cmd.spawn()?;
    Ok(child.id())
}

fn extract_positive_pid(val: Option<&JsonValue>) -> Option<u32> {
    match val {
        Some(JsonValue::Number(n)) => {
            let v = n.as_u64()?;
            if v == 0 {
                None
            } else {
                u32::try_from(v).ok()
            }
        }
        _ => None,
    }
}

pub(crate) fn check_pid_alive(
    recorded_pid: Option<&JsonValue>,
    recorded_start: Option<&JsonValue>,
    inspector: &ProcessInspector,
) -> (Option<u32>, bool, Option<String>) {
    let Some(pid) = extract_positive_pid(recorded_pid) else {
        return (None, false, None);
    };

    let expected_dt = parse_timestamp_value(recorded_start);
    let expected_iso = expected_dt.map(format_iso_seconds);

    let Some(probe) = inspector(pid) else {
        return (Some(pid), false, expected_iso);
    };

    if !probe.running || probe.is_zombie {
        return (Some(pid), false, expected_iso);
    }

    let actual_create_time = probe.create_time_secs;
    let actual_iso = epoch_secs_to_local_dt(actual_create_time).map(format_iso_seconds);

    if let Some(exp_dt) = expected_dt {
        let expected_ts =
            exp_dt.timestamp() as f64 + (exp_dt.timestamp_subsec_nanos() as f64 / 1_000_000_000.0);
        if (actual_create_time - expected_ts).abs() > PID_TIME_TOLERANCE_SECONDS {
            // PID has been reused by a different process
            return (Some(pid), false, expected_iso);
        }
        return (Some(pid), true, expected_iso);
    }

    // No recorded start timestamp -> report actual process start time
    (Some(pid), true, actual_iso)
}

struct RalphCollection {
    state: &'static str,
    runner: Option<RunnerInfo>,
    live_events: Vec<LiveEvent>,
    last_activity_dt: Option<DateTime<Local>>,
    watch_state_mtime: Option<DateTime<Local>>,
    watch_state_explicit_blocked: bool,
}

struct ManagedRunnerInspection {
    pid: Option<u32>,
    pid_alive: bool,
    pid_started_at: Option<String>,
    started_dt: Option<DateTime<Local>>,
}

struct ProjectRuntime {
    state: &'static str,
    runner: Option<RunnerInfo>,
    live_events: Vec<LiveEvent>,
    last_activity_dt: Option<DateTime<Local>>,
    detected_agent: Option<String>,
    passive: Option<PassiveDetection>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ManagedRunnerState {
    pid: u32,
    started_at_unix_secs: f64,
    started_at: String,
    source: String,
}

enum StartRunnerResolution {
    Ready { command: Vec<String>, cwd: PathBuf },
    Unapproved(ApprovalStatus),
    NotConfigured,
    InvalidConfig(&'static str, String),
}

fn read_managed_runner_json(project_dir: &Path) -> Option<JsonMap<String, JsonValue>> {
    let path = project_dir.join(".vergil").join("managed-runner.json");
    if !path.is_file() || !is_within_root(&path, project_dir) {
        return None;
    }
    let map = read_json_safe(&path);
    if map.is_empty() {
        None
    } else {
        Some(map)
    }
}

fn write_managed_runner_atomic(
    project_dir: &Path,
    watch_root: &Path,
    record: &ManagedRunnerState,
) -> Result<(), ProjectError> {
    let vergil_dir = project_dir.join(".vergil");
    let target_path = vergil_dir.join("managed-runner.json");
    if !is_within_root(&vergil_dir, project_dir)
        || !is_within_root(&target_path, project_dir)
        || !is_within_root(&target_path, watch_root)
    {
        return Err(ProjectError::InvalidSlug(
            "Managed runner metadata path escapes project boundary".to_string(),
        ));
    }

    fs::create_dir_all(&vergil_dir).map_err(|exc| {
        ProjectError::action(
            500,
            "managed_runner_write_failed",
            format!("Could not create .vergil directory: {exc}"),
        )
    })?;

    let mut bytes = serde_json::to_vec_pretty(record).map_err(|exc| {
        ProjectError::action(
            500,
            "managed_runner_write_failed",
            format!("Could not serialize managed-runner.json: {exc}"),
        )
    })?;
    bytes.push(b'\n');

    let seq = MANAGED_RUNNER_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = vergil_dir.join(format!(
        "managed-runner.json.{}.{seq}.tmp",
        std::process::id()
    ));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(exc) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(ProjectError::action(
            500,
            "managed_runner_write_failed",
            format!("Could not write managed-runner.json temp file: {exc}"),
        ));
    }

    if let Err(exc) = fs::rename(&tmp_path, &target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(ProjectError::action(
            500,
            "managed_runner_write_failed",
            format!("Could not replace managed-runner.json atomically: {exc}"),
        ));
    }

    Ok(())
}

pub struct ProjectCollector {
    config: Arc<VergilConfig>,
    clock: ClockFn,
    now_fn: NowFn,
    process_inspector: ProcessInspector,
    process_snapshot_fn: ProcessSnapshotFn,
    git_runner: GitRunner,
    kill_fn: KillFn,
    spawn_fn: SpawnFn,
    approval_store_path: Option<PathBuf>,
    adapter_registry: Arc<AdapterRegistry>,
    adapter_external_dirs: AdapterExternalDirs,
    scan_cache: Mutex<ScanCache>,
    git_cache: Mutex<HashMap<PathBuf, GitCacheEntry>>,
    bmad_cache: Mutex<HashMap<PathBuf, BmadCacheEntry>>,
    start_lock: Mutex<HashMap<String, f64>>,
}

impl ProjectCollector {
    pub fn new(config: Arc<VergilConfig>, now_fn: NowFn) -> Self {
        let origin = Instant::now();
        let clock: ClockFn = Arc::new(move || origin.elapsed().as_secs_f64());
        Self::with_hooks(
            config,
            clock,
            now_fn,
            Arc::new(default_process_inspector),
            Arc::new(default_git_runner),
            Arc::new(default_kill_process_tree),
            Arc::new(default_spawn_detached),
        )
    }

    pub fn with_hooks(
        config: Arc<VergilConfig>,
        clock: ClockFn,
        now_fn: NowFn,
        process_inspector: ProcessInspector,
        git_runner: GitRunner,
        kill_fn: KillFn,
        spawn_fn: SpawnFn,
    ) -> Self {
        let approval_store_path = config
            .config_path
            .as_deref()
            .and_then(|p| CommandApprovalStore::path_for_config(Some(p)).ok());
        Self {
            config,
            clock,
            now_fn,
            process_inspector,
            process_snapshot_fn: Arc::new(default_process_snapshot),
            git_runner,
            kill_fn,
            spawn_fn,
            approval_store_path,
            adapter_registry: Arc::new(AdapterRegistry::default()),
            adapter_external_dirs: AdapterExternalDirs::from_os(),
            scan_cache: Mutex::new(ScanCache::default()),
            git_cache: Mutex::new(HashMap::new()),
            bmad_cache: Mutex::new(HashMap::new()),
            start_lock: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_approval_store_path(mut self, path: PathBuf) -> Self {
        self.approval_store_path = Some(path);
        self
    }

    fn resolve_approval_store_path(&self) -> Option<PathBuf> {
        if let Some(ref path) = self.approval_store_path {
            return Some(path.clone());
        }
        CommandApprovalStore::path_for_config(self.config.config_path.as_deref()).ok()
    }

    fn inspect_managed_runner(&self, project_dir: &Path) -> Option<ManagedRunnerInspection> {
        let map = read_managed_runner_json(project_dir)?;
        let recorded_pid = map.get("pid");
        let recorded_start = first_truthy_json(
            &map,
            &["started_at_unix_secs", "pid_started_at", "started_at"],
        );
        let (pid, pid_alive, pid_started_at) =
            check_pid_alive(recorded_pid, recorded_start, &self.process_inspector);
        let started_dt = parse_timestamp_value(recorded_start);
        Some(ManagedRunnerInspection {
            pid,
            pid_alive,
            pid_started_at,
            started_dt,
        })
    }

    fn resolve_start_candidate(&self, proj: &DiscoveredProject) -> StartRunnerResolution {
        let resolved_proj = resolve_non_strict(&proj.path);
        let resolved_root = resolve_non_strict(&proj.root);

        // 1. Trusted local config.project_runners[slug] takes precedence (100% preserved).
        if let Some(runner_cfg) = self.config.project_runners.get(&proj.slug) {
            let command_list = &runner_cfg.command;
            if command_list.is_empty() || command_list.iter().any(|arg| arg.trim().is_empty()) {
                return StartRunnerResolution::InvalidConfig(
                    "invalid_runner_command",
                    format!(
                        "Runner command for '{}' must be a non-empty list of strings",
                        proj.slug
                    ),
                );
            }

            let resolved_cwd = if let Some(raw_cwd) = &runner_cfg.cwd {
                let expanded = expand_path(raw_cwd);
                let candidate_cwd = if expanded.is_absolute() {
                    expanded
                } else {
                    resolved_proj.join(expanded)
                };
                let cwd = resolve_non_strict(&candidate_cwd);
                if !(is_within_root(&cwd, &resolved_proj) && is_within_root(&cwd, &resolved_root))
                {
                    return StartRunnerResolution::InvalidConfig(
                        "invalid_runner_cwd",
                        "Configured runner cwd escapes project boundary".to_string(),
                    );
                }
                cwd
            } else {
                resolved_proj
            };

            return StartRunnerResolution::Ready {
                command: command_list.clone(),
                cwd: resolved_cwd,
            };
        }

        // 2. Project `.vergil.yaml` `start_cmd` — strictly gated by local SHA-256 desktop approval.
        if let Some(spec) = parse_vergil_yaml_runner(&proj.path) {
            if !(is_within_root(&spec.cwd, &resolved_proj)
                && is_within_root(&spec.cwd, &resolved_root))
            {
                return StartRunnerResolution::InvalidConfig(
                    "invalid_runner_cwd",
                    "Configured .vergil.yaml cwd escapes project boundary".to_string(),
                );
            }

            let status = self
                .resolve_approval_store_path()
                .and_then(|path| CommandApprovalStore::load(path).ok())
                .map(|store| store.evaluate(&proj.slug, &proj.path, &spec))
                .unwrap_or(ApprovalStatus::Pending);

            if status == ApprovalStatus::Approved {
                return StartRunnerResolution::Ready {
                    command: spec.command,
                    cwd: spec.cwd,
                };
            }
            return StartRunnerResolution::Unapproved(status);
        }

        StartRunnerResolution::NotConfigured
    }

    pub fn with_process_snapshot_fn(mut self, process_snapshot_fn: ProcessSnapshotFn) -> Self {
        self.process_snapshot_fn = process_snapshot_fn;
        self
    }

    pub fn with_adapter_registry(mut self, adapter_registry: Arc<AdapterRegistry>) -> Self {
        self.adapter_registry = adapter_registry;
        self
    }

    pub fn with_adapter_external_dirs(
        mut self,
        adapter_external_dirs: AdapterExternalDirs,
    ) -> Self {
        self.adapter_external_dirs = adapter_external_dirs;
        self
    }

    #[allow(clippy::too_many_arguments)]
    fn probe_adapter(
        &self,
        proj: &DiscoveredProject,
        snapshot: &ProcessSnapshot,
        passive: Option<&PassiveDetection>,
        bmad: Option<&BmadInfo>,
        progress: Option<&ProgressInfo>,
        git: Option<&GitInfo>,
        now: DateTime<Local>,
        allow_logs: bool,
    ) -> Option<AgentSnapshot> {
        let ctx = AdapterContext {
            project_dir: &proj.path,
            config: &self.config,
            process_snapshot: snapshot,
            passive,
            bmad,
            progress,
            git,
            now,
            allow_remote_logs: allow_logs,
            claude_projects_dir: self.adapter_external_dirs.claude_projects_dir.clone(),
            codex_sessions_dir: self.adapter_external_dirs.codex_sessions_dir.clone(),
            vscode_global_storage_dir: self
                .adapter_external_dirs
                .vscode_global_storage_dir
                .clone(),
        };
        self.adapter_registry.probe(&ctx)
    }

    /// Scan `watch_roots` and build the strict `{slug: DiscoveredProject}` whitelist.
    pub fn scan(&self, force: bool) -> Vec<DiscoveredProject> {
        let now = (self.clock)();
        let ttl = self.config.cache_ttl_seconds.project_scan as f64;

        let mut cache = self.scan_cache.lock().unwrap_or_else(|e| e.into_inner());
        if !force {
            if let Some(last) = cache.last_scan_at {
                if (now - last) < ttl {
                    return cache.ordered.clone();
                }
            }
        }

        let ignore: HashSet<String> = self.config.ignore_dirs.iter().cloned().collect();
        let modules = &self.config.modules;

        let mut ordered: Vec<DiscoveredProject> = Vec::new();
        let mut by_slug: HashMap<String, DiscoveredProject> = HashMap::new();
        let mut seen_paths: HashSet<String> = HashSet::new();

        for root in &self.config.watch_roots {
            let root_scan = discover_watch_root(root, modules, &ignore);
            if !root_scan.exists {
                continue;
            }

            for entry in root_scan.projects {
                let dedup_key = canonical_dedup_key(&entry.path);
                if !seen_paths.insert(dedup_key) {
                    continue;
                }

                let base_slug = entry.name.clone();
                let mut slug = base_slug.clone();
                let mut suffix = 2usize;
                while by_slug.contains_key(&slug) {
                    slug = format!("{base_slug}-{suffix}");
                    suffix += 1;
                }

                let project = DiscoveredProject {
                    slug: slug.clone(),
                    name: entry.name,
                    path: entry.path,
                    root: root_scan.resolved_root.clone(),
                    has_git: entry.markers.has_git,
                    bmad_file: entry.markers.bmad_file,
                    ralph_dir: entry.markers.ralph_dir,
                };
                by_slug.insert(slug, project.clone());
                ordered.push(project);
            }
        }

        cache.ordered = ordered.clone();
        cache.by_slug = by_slug;
        cache.last_scan_at = Some(now);
        ordered
    }

    /// Summarize each configured `watch_root` using the exact same discovery rule as `scan`.
    pub fn summarize_watch_roots(&self) -> Vec<WatchRootSummary> {
        let ignore: HashSet<String> = self.config.ignore_dirs.iter().cloned().collect();
        let modules = &self.config.modules;

        self.config
            .watch_roots
            .iter()
            .map(|root| {
                let root_scan = discover_watch_root(root, modules, &ignore);
                let project_names = root_scan
                    .projects
                    .iter()
                    .take(WATCH_ROOT_SUMMARY_NAME_LIMIT)
                    .map(|p| p.name.clone())
                    .collect();

                WatchRootSummary {
                    path: root.to_string_lossy().replace('\\', "/"),
                    exists: root_scan.exists,
                    direct_project: root_scan.direct_project,
                    project_count: root_scan.projects.len(),
                    project_names,
                }
            })
            .collect()
    }

    /// Resolve `{slug}` strictly against scanned `watch_roots` whitelist.
    pub fn resolve_project(&self, slug: &str) -> Result<DiscoveredProject, ProjectError> {
        validate_slug_syntax(slug)?;
        let _ = self.scan(false);
        let mut proj = {
            let cache = self.scan_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.by_slug.get(slug).cloned()
        };

        if proj.is_none() {
            let _ = self.scan(true);
            let cache = self.scan_cache.lock().unwrap_or_else(|e| e.into_inner());
            proj = cache.by_slug.get(slug).cloned();
        }

        let Some(proj) = proj else {
            return Err(ProjectError::NotFound(format!("Project not found: {slug}")));
        };

        if !is_within_root(&proj.path, &proj.root) {
            return Err(ProjectError::InvalidSlug(format!(
                "Resolved path escapes watch_root for slug: {slug}"
            )));
        }

        Ok(proj)
    }

    fn collect_git(&self, proj: &DiscoveredProject) -> Option<GitInfo> {
        if !proj.has_git {
            return None;
        }

        let now = (self.clock)();
        let ttl = self.config.cache_ttl_seconds.project_scan as f64;
        let sig = resolve_git_meta_signature(&proj.path);

        {
            let cache = self.git_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = cache.get(&proj.path) {
                if cached.meta_sig == sig && (now - cached.scanned_at) < ttl {
                    return Some(cached.data.clone());
                }
            }
        }

        let branch_out = (self.git_runner)(&proj.path, &["rev-parse", "--abbrev-ref", "HEAD"]);
        let mut branch = branch_out.and_then(|s| {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        });
        if branch.as_deref() == Some("HEAD") {
            let short_out = (self.git_runner)(&proj.path, &["rev-parse", "--short", "HEAD"]);
            branch = short_out
                .and_then(|s| {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed.to_string())
                    }
                })
                .or_else(|| Some("HEAD".to_string()));
        }

        let status_out = (self.git_runner)(&proj.path, &["status", "--porcelain"]);
        let dirty_count = status_out
            .map(|s| s.lines().filter(|line| !line.trim().is_empty()).count())
            .unwrap_or(0);

        let log_out = (self.git_runner)(
            &proj.path,
            &["log", "-n", "5", "--format=%h%x1f%s%x1f%aI"],
        );
        let mut commits = Vec::new();
        if let Some(log_text) = log_out {
            for line in log_text.lines() {
                let parts: Vec<&str> = line.split('\x1f').collect();
                if parts.len() == 3 {
                    commits.push(GitCommit {
                        hash: parts[0].trim().to_string(),
                        message: parts[1].trim().to_string(),
                        at: parts[2].trim().to_string(),
                    });
                }
            }
        }

        let data = GitInfo {
            branch,
            dirty_count,
            commits,
        };

        let mut cache = self.git_cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(
            proj.path.clone(),
            GitCacheEntry {
                meta_sig: sig,
                scanned_at: now,
                data: data.clone(),
            },
        );
        Some(data)
    }

    fn collect_bmad(&self, proj: &DiscoveredProject) -> Option<BmadInfo> {
        let bmad_file = proj.bmad_file.as_ref()?;
        if !bmad_file.is_file() {
            return None;
        }
        let meta = fs::metadata(bmad_file).ok()?;
        let mtime_ns = metadata_mtime_nanos(&meta);
        let size = meta.len();

        {
            let cache = self.bmad_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = cache.get(bmad_file) {
                if cached.mtime_ns == mtime_ns && cached.size == size {
                    return Some(cached.data.clone());
                }
            }
        }

        let data = parse_bmad_yaml(bmad_file).ok()?;
        let mut cache = self.bmad_cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(
            bmad_file.clone(),
            BmadCacheEntry {
                mtime_ns,
                size,
                data: data.clone(),
            },
        );
        Some(data)
    }

    fn collect_ralph(&self, proj: &DiscoveredProject) -> RalphCollection {
        let Some(ralph_dir) = proj.ralph_dir.as_ref().filter(|p| p.is_dir()) else {
            return RalphCollection {
                state: "IDLE",
                runner: None,
                live_events: Vec::new(),
                last_activity_dt: None,
                watch_state_mtime: None,
                watch_state_explicit_blocked: false,
            };
        };

        let watch_state_path = ralph_dir.join("watch-state.json");
        let watch_state_mtime_ns = fs::metadata(&watch_state_path)
            .ok()
            .map(|meta| metadata_mtime_nanos(&meta));
        let watch_state_mtime = watch_state_mtime_ns.and_then(nanos_to_local_dt);
        let watch_state = read_json_safe(&watch_state_path);
        let latest = read_json_safe(&ralph_dir.join("latest.json"));
        let (stop_exists, stop_remote, stop_preview) = inspect_stop_md(ralph_dir);
        let run_tail = read_tail_events(ralph_dir, LIVE_EVENT_LIMIT);
        let live_events = run_tail.live_events;
        let run_mtime_dt = run_tail.newest_mtime_dt;

        let recorded_pid = watch_state.get("pid");
        let recorded_start = first_truthy_json(
            &watch_state,
            &["pid_started_at", "pid_create_time", "started_at", "create_time"],
        );
        let (pid, pid_alive, pid_started_iso) =
            check_pid_alive(recorded_pid, recorded_start, &self.process_inspector);

        let stale_run_story = if !pid_alive {
            run_tail.newest_story_run.and_then(|(run_mtime_ns, slug)| {
                let is_newer = watch_state_mtime_ns.is_none_or(|ws_ns| run_mtime_ns > ws_ns);
                if is_newer { Some(slug) } else { None }
            })
        } else {
            None
        };

        let active_story = stale_run_story.or_else(|| {
            first_truthy_json(&watch_state, &["active_story", "story"])
                .or_else(|| first_truthy_json(&latest, &["active_story", "story"]))
                .map(json_value_to_string)
        });

        let quota_reset_raw = first_truthy_json(&watch_state, &["quota_reset"])
            .or_else(|| first_truthy_json(&latest, &["quota_reset"]));
        let quota_reset_dt = parse_timestamp_value(quota_reset_raw);
        let now_dt = (self.now_fn)();
        let quota_reset_future = quota_reset_dt.is_some_and(|dt| dt > now_dt);
        let quota_reset_iso = match quota_reset_dt {
            Some(dt) => Some(format_iso_seconds(dt)),
            None => quota_reset_raw.map(json_value_to_string),
        };

        let raw_ws_state = first_truthy_json(&watch_state, &["state", "status"])
            .map(json_value_to_string)
            .unwrap_or_default()
            .trim()
            .to_uppercase();
        let raw_latest_state = first_truthy_json(&latest, &["state", "status", "outcome"])
            .map(json_value_to_string)
            .unwrap_or_default()
            .trim()
            .to_uppercase();

        let is_quota_wait = quota_reset_future
            || (raw_ws_state == "QUOTA_WAIT"
                && (quota_reset_dt.is_none() || quota_reset_future))
            || (raw_latest_state == "QUOTA_WAIT"
                && (quota_reset_dt.is_none() || quota_reset_future));

        let watch_state_explicit_blocked =
            raw_ws_state == "BLOCKED" || json_is_truthy(watch_state.get("blocked"));

        let is_blocked = watch_state_explicit_blocked
            || json_is_truthy(latest.get("blocked"))
            || matches!(raw_ws_state.as_str(), "ERROR" | "FAILED")
            || matches!(raw_latest_state.as_str(), "BLOCKED" | "ERROR" | "FAILED")
            || (stop_exists && !stop_remote);

        // Deterministic 5-state machine: RUNNING | STOPPING | QUOTA_WAIT | BLOCKED | IDLE
        let state = if pid_alive {
            if stop_exists {
                "STOPPING"
            } else if is_quota_wait {
                "QUOTA_WAIT"
            } else {
                "RUNNING"
            }
        } else if is_quota_wait {
            "QUOTA_WAIT"
        } else if is_blocked {
            "BLOCKED"
        } else {
            "IDLE"
        };

        let last_activity_dt = [
            parse_timestamp_value(watch_state.get("last_activity_at")),
            parse_timestamp_value(watch_state.get("updated_at")),
            parse_timestamp_value(latest.get("last_activity_at")),
            parse_timestamp_value(latest.get("updated_at")),
            parse_timestamp_value(latest.get("timestamp")),
            run_mtime_dt,
        ]
        .into_iter()
        .flatten()
        .max();

        let last_activity_iso = last_activity_dt.map(format_iso_seconds);

        let runner = RunnerInfo {
            pid,
            pid_alive,
            pid_started_at: pid_started_iso,
            active_story,
            quota_reset: quota_reset_iso,
            last_activity_at: last_activity_iso,
            stop_md_exists: stop_exists,
            stop_md_remote: stop_remote,
            stop_md_preview: stop_preview,
        };

        RalphCollection {
            state,
            runner: Some(runner),
            live_events,
            last_activity_dt,
            watch_state_mtime,
            watch_state_explicit_blocked,
        }
    }

    fn resolve_runtime(
        &self,
        proj: &DiscoveredProject,
        snapshot: &ProcessSnapshot,
    ) -> ProjectRuntime {
        if proj.ralph_dir.as_ref().is_some_and(|p| p.is_dir()) {
            let ralph = self.collect_ralph(proj);
            let ralph_pid_alive = ralph.runner.as_ref().is_some_and(|r| r.pid_alive);
            let stop_exists = ralph.runner.as_ref().is_some_and(|r| r.stop_md_exists);

            if ralph_pid_alive {
                let detected_agent =
                    find_matching_agent(snapshot, &proj.path).map(|m| m.agent.to_string());
                return ProjectRuntime {
                    state: ralph.state,
                    runner: ralph.runner,
                    live_events: ralph.live_events,
                    last_activity_dt: ralph.last_activity_dt,
                    detected_agent,
                    passive: None,
                };
            }

            // Vergil-started managed runner PID (before watch-state.json updates)
            if let Some(managed) = self
                .inspect_managed_runner(&proj.path)
                .filter(|m| m.pid_alive)
            {
                let state = if stop_exists { "STOPPING" } else { "RUNNING" };
                let merged_activity = [ralph.last_activity_dt, managed.started_dt]
                    .into_iter()
                    .flatten()
                    .max();
                let runner = ralph.runner.map(|mut rr| {
                    rr.pid = managed.pid;
                    rr.pid_alive = true;
                    rr.pid_started_at = managed.pid_started_at.clone();
                    if merged_activity.is_some() {
                        rr.last_activity_at = merged_activity.map(format_iso_seconds);
                    }
                    rr
                });
                let detected_agent =
                    find_matching_agent(snapshot, &proj.path).map(|m| m.agent.to_string());
                return ProjectRuntime {
                    state,
                    runner,
                    live_events: ralph.live_events,
                    last_activity_dt: merged_activity,
                    detected_agent,
                    passive: None,
                };
            }

            // Stale / dead watch-state.json PID: check Layer 2 live CLI agent first.
            if let Some(matched) = find_matching_agent(snapshot, &proj.path) {
                let state = if stop_exists { "STOPPING" } else { "RUNNING" };
                let runner = ralph.runner.map(|mut rr| {
                    rr.pid = Some(matched.pid);
                    rr.pid_alive = true;
                    rr.pid_started_at = matched.pid_started_at.clone();
                    rr
                });
                return ProjectRuntime {
                    state,
                    runner,
                    live_events: ralph.live_events,
                    last_activity_dt: ralph.last_activity_dt,
                    detected_agent: Some(matched.agent.to_string()),
                    passive: None,
                };
            }

            if ralph.state == "QUOTA_WAIT" {
                return ProjectRuntime {
                    state: ralph.state,
                    runner: ralph.runner,
                    live_events: ralph.live_events,
                    last_activity_dt: ralph.last_activity_dt,
                    detected_agent: None,
                    passive: None,
                };
            }

            // No live CLI agent: check Layer 3 recent file activity if newer than watch-state.json.
            if !stop_exists && !ralph.watch_state_explicit_blocked {
                if let Some(recent_mtime) = detect_recent_file_activity(
                    &proj.path,
                    (self.now_fn)(),
                    &self.config.ignore_dirs,
                ) {
                    if ralph
                        .watch_state_mtime
                        .is_none_or(|ws_mtime| recent_mtime > ws_mtime)
                    {
                        let merged_activity = [ralph.last_activity_dt, Some(recent_mtime)]
                            .into_iter()
                            .flatten()
                            .max();
                        let runner = ralph.runner.map(|mut rr| {
                            if merged_activity.is_some() {
                                rr.last_activity_at = merged_activity.map(format_iso_seconds);
                            }
                            rr
                        });
                        return ProjectRuntime {
                            state: "ACTIVE",
                            runner,
                            live_events: ralph.live_events,
                            last_activity_dt: merged_activity,
                            detected_agent: None,
                            passive: None,
                        };
                    }
                }
            }

            return ProjectRuntime {
                state: ralph.state,
                runner: ralph.runner,
                live_events: ralph.live_events,
                last_activity_dt: ralph.last_activity_dt,
                detected_agent: None,
                passive: None,
            };
        }

        let passive = detect_passive(
            &proj.path,
            snapshot,
            &self.process_inspector,
            (self.now_fn)(),
            &self.config.ignore_dirs,
        );
        let mut runner = if passive.pid.is_some() || passive.active_story.is_some() {
            Some(RunnerInfo {
                pid: passive.pid,
                pid_alive: passive.pid_alive,
                pid_started_at: passive.pid_started_at.clone(),
                active_story: passive.active_story.clone(),
                quota_reset: None,
                last_activity_at: passive.last_activity_at.map(format_iso_seconds),
                stop_md_exists: false,
                stop_md_remote: false,
                stop_md_preview: None,
            })
        } else {
            None
        };

        let mut state = passive.state;
        let mut last_activity_dt = passive.last_activity_at;
        let detected_agent = passive.detected_agent.clone();

        // Check Vergil-managed runner PID (`.vergil/managed-runner.json`) with start-time verification.
        if !passive.pid_alive {
            if let Some(managed) = self.inspect_managed_runner(&proj.path) {
                if managed.pid_alive {
                    state = "RUNNING";
                    last_activity_dt = [last_activity_dt, managed.started_dt]
                        .into_iter()
                        .flatten()
                        .max();
                    runner = Some(RunnerInfo {
                        pid: managed.pid,
                        pid_alive: true,
                        pid_started_at: managed.pid_started_at,
                        active_story: passive.active_story.clone(),
                        quota_reset: None,
                        last_activity_at: last_activity_dt.map(format_iso_seconds),
                        stop_md_exists: false,
                        stop_md_remote: false,
                        stop_md_preview: None,
                    });
                } else if runner.is_none() && managed.pid.is_some() {
                    runner = Some(RunnerInfo {
                        pid: managed.pid,
                        pid_alive: false,
                        pid_started_at: managed.pid_started_at,
                        active_story: passive.active_story.clone(),
                        quota_reset: None,
                        last_activity_at: last_activity_dt.map(format_iso_seconds),
                        stop_md_exists: false,
                        stop_md_remote: false,
                        stop_md_preview: None,
                    });
                }
            }
        }

        ProjectRuntime {
            state,
            runner,
            live_events: Vec::new(),
            last_activity_dt,
            detected_agent,
            passive: Some(passive),
        }
    }

    fn resolve_force_stop_pid(&self, proj: &DiscoveredProject) -> Result<u32, ProjectError> {
        let mut missing_start_err: Option<ProjectError> = None;

        // 1. Ralph watch-state.json (preserves existing behavior for Ralph projects)
        if let Some(ralph_dir) = proj.ralph_dir.as_ref().filter(|p| p.is_dir()) {
            let watch_state = read_json_safe(&ralph_dir.join("watch-state.json"));
            if let Some(recorded_pid) = watch_state.get("pid") {
                let recorded_start = first_truthy_json(
                    &watch_state,
                    &["pid_started_at", "pid_create_time", "started_at", "create_time"],
                );
                if recorded_start.is_none() {
                    let err = ProjectError::action(
                        409,
                        "missing_pid_start_time",
                        "Refusing force stop: watch-state.json does not include pid_started_at",
                    );
                    let recorded_alive = extract_positive_pid(Some(recorded_pid))
                        .and_then(|pid| (self.process_inspector)(pid))
                        .is_some_and(|p| p.running && !p.is_zombie);
                    if recorded_alive {
                        return Err(err);
                    }
                    missing_start_err = Some(err);
                } else {
                    let (pid, pid_alive, _) =
                        check_pid_alive(Some(recorded_pid), recorded_start, &self.process_inspector);
                    if let Some(pid) = pid.filter(|_| pid_alive) {
                        return Ok(pid);
                    }
                }
            }
        }

        // 2. Vergil-started managed runner (`.vergil/managed-runner.json`) — PID + start-time verified
        if let Some(managed_map) = read_managed_runner_json(&proj.path) {
            if let Some(recorded_pid) = managed_map.get("pid") {
                let recorded_start = first_truthy_json(
                    &managed_map,
                    &["started_at_unix_secs", "pid_started_at", "started_at"],
                );
                if recorded_start.is_none() {
                    let err = ProjectError::action(
                        409,
                        "missing_pid_start_time",
                        "Refusing force stop: .vergil/managed-runner.json does not include started_at",
                    );
                    let recorded_alive = extract_positive_pid(Some(recorded_pid))
                        .and_then(|pid| (self.process_inspector)(pid))
                        .is_some_and(|p| p.running && !p.is_zombie);
                    if recorded_alive {
                        return Err(err);
                    }
                    if missing_start_err.is_none() {
                        missing_start_err = Some(err);
                    }
                } else {
                    let (pid, pid_alive, _) =
                        check_pid_alive(Some(recorded_pid), recorded_start, &self.process_inspector);
                    if let Some(pid) = pid.filter(|_| pid_alive) {
                        return Ok(pid);
                    }
                }
            }
        }

        // 3. Layer 1: `.vergil/state.json`
        if let Some(state_map) = read_vergil_state_json(&proj.path) {
            if let Some(recorded_pid) = state_map.get("pid") {
                let recorded_start = first_truthy_json(
                    &state_map,
                    &["pid_started_at", "pid_create_time", "started_at", "create_time"],
                );
                if recorded_start.is_none() {
                    let err = ProjectError::action(
                        409,
                        "missing_pid_start_time",
                        "Refusing force stop: .vergil/state.json does not include pid_started_at",
                    );
                    let recorded_alive = extract_positive_pid(Some(recorded_pid))
                        .and_then(|pid| (self.process_inspector)(pid))
                        .is_some_and(|p| p.running && !p.is_zombie);
                    if recorded_alive {
                        return Err(err);
                    }
                    if missing_start_err.is_none() {
                        missing_start_err = Some(err);
                    }
                } else {
                    let (pid, pid_alive, _) =
                        check_pid_alive(Some(recorded_pid), recorded_start, &self.process_inspector);
                    if let Some(pid) = pid.filter(|_| pid_alive) {
                        return Ok(pid);
                    }
                }
            }
        }

        // 3. Layer 2: Live CLI agent process from snapshot (re-verified via process_inspector)
        let snapshot = (self.process_snapshot_fn)();
        if let Some(matched) = find_matching_agent(&snapshot, &proj.path) {
            if matched.start_time_secs <= 0.0 {
                return Err(ProjectError::action(
                    409,
                    "missing_pid_start_time",
                    "Refusing force stop: detected CLI agent does not have a valid pid_started_at",
                ));
            }
            let pid_val = JsonValue::from(matched.pid);
            let start_val = JsonValue::from(matched.start_time_secs);
            let (pid, pid_alive, _) =
                check_pid_alive(Some(&pid_val), Some(&start_val), &self.process_inspector);
            if let Some(pid) = pid.filter(|_| pid_alive) {
                return Ok(pid);
            }
        }

        if let Some(err) = missing_start_err {
            return Err(err);
        }

        Err(ProjectError::action(
            409,
            "runner_not_alive",
            "Runner process is not alive or PID start time does not match",
        ))
    }

    /// Build the `projects[]` payload for `GET /api/v1/overview`.
    pub fn list_overview(&self) -> Vec<ProjectOverviewItem> {
        let projects = self.scan(false);
        let snapshot = (self.process_snapshot_fn)();
        let now_dt = (self.now_fn)();
        let mut results = Vec::with_capacity(projects.len());

        for proj in &projects {
            let git_data = self.collect_git(proj);
            let bmad_data = self.collect_bmad(proj);
            let runtime = self.resolve_runtime(proj, &snapshot);

            let mut active_story = runtime.runner.as_ref().and_then(|r| r.active_story.clone());
            let progress = resolve_progress(&proj.path, bmad_data.as_ref(), active_story.as_deref());

            let adapter_snapshot = self.probe_adapter(
                proj,
                &snapshot,
                runtime.passive.as_ref(),
                bmad_data.as_ref(),
                progress.as_ref(),
                git_data.as_ref(),
                now_dt,
                self.config.security.allow_remote_logs,
            );

            let mut detected_agent = runtime.detected_agent;
            let mut state = runtime.state.to_string();
            let mut adapter_activity_dt = None;
            let mut agent_adapter = None;
            let mut agent_metrics = Vec::new();

            if let Some(snap) = adapter_snapshot {
                if detected_agent.is_none() && !snap.agent_name.trim().is_empty() {
                    detected_agent = Some(snap.agent_name.clone());
                }
                if active_story.is_none() && snap.active_task.is_some() {
                    active_story = snap.active_task.clone();
                }
                if state == "IDLE" {
                    if let Some(hint) = snap.state_hint.as_deref() {
                        if hint != "IDLE" {
                            state = hint.to_string();
                        }
                    }
                }
                adapter_activity_dt = snap.last_activity_at;
                agent_adapter = Some(snap.adapter_id);
                agent_metrics = snap.metrics.into_iter().take(MAX_AGENT_METRICS).collect();
            }

            let commit_dt = git_data
                .as_ref()
                .and_then(|g| g.commits.first())
                .and_then(|c| parse_timestamp_str(&c.at));

            let last_activity_at = [runtime.last_activity_dt, commit_dt, adapter_activity_dt]
                .into_iter()
                .flatten()
                .max()
                .map(format_iso_seconds);

            results.push(ProjectOverviewItem {
                slug: proj.slug.clone(),
                name: proj.name.clone(),
                tier: proj.tier().to_string(),
                state,
                branch: git_data.as_ref().and_then(|g| g.branch.clone()),
                dirty_count: git_data.as_ref().map_or(0, |g| g.dirty_count),
                active_story,
                bmad_done: bmad_data.as_ref().map(|b| b.done),
                bmad_total: bmad_data.as_ref().map(|b| b.total),
                last_activity_at,
                progress,
                detected_agent,
                agent_adapter,
                agent_metrics,
            });
        }

        results
    }

    /// Inspect a project's runner configuration and `.vergil.yaml` SHA-256 approval status.
    pub fn inspect_runner_setup(
        &self,
        slug: &str,
    ) -> Result<(Option<ApprovalStatus>, bool), ProjectError> {
        let proj = self.resolve_project(slug)?;
        let has_config_runner = self.config.project_runners.contains_key(&proj.slug);
        let approval_status = parse_vergil_yaml_runner(&proj.path).map(|spec| {
            self.resolve_approval_store_path()
                .and_then(|path| CommandApprovalStore::load(path).ok())
                .map(|store| store.evaluate(&proj.slug, &proj.path, &spec))
                .unwrap_or(ApprovalStatus::Pending)
        });
        let has_configured_runner = has_config_runner || approval_status.is_some();
        Ok((approval_status, has_configured_runner))
    }

    /// Read a bounded tail (max 32 KiB, max 120 lines, UTF-8 lossy) of the project's
    /// `.verify/ralph/vergil-runner.log` or `.vergil/vergil-runner.log` (picking whichever
    /// exists and has the newer mtime). Returns an empty tail without error if absent.
    pub fn read_runner_log_tail(
        &self,
        slug: &str,
        max_lines: usize,
    ) -> Result<RunnerLogTail, ProjectError> {
        use std::io::{Seek, SeekFrom};

        let proj = self.resolve_project(slug)?;
        let resolved_proj = resolve_non_strict(&proj.path);
        let resolved_root = resolve_non_strict(&proj.root);

        let candidates = [
            (
                resolved_proj
                    .join(".verify")
                    .join("ralph")
                    .join("vergil-runner.log"),
                RUNNER_LOG_REL_PATH,
            ),
            (
                resolved_proj.join(".vergil").join("vergil-runner.log"),
                MANAGED_RUNNER_LOG_REL_PATH,
            ),
        ];

        let mut chosen: Option<(PathBuf, &'static str, i128)> = None;
        for (candidate_path, rel_path) in candidates {
            if !candidate_path.is_file() {
                continue;
            }
            if !(is_within_root(&candidate_path, &resolved_proj)
                && is_within_root(&candidate_path, &resolved_root))
            {
                continue;
            }
            let Ok(meta) = fs::metadata(&candidate_path) else {
                continue;
            };
            let mtime_ns = metadata_mtime_nanos(&meta);
            if chosen
                .as_ref()
                .is_none_or(|(_, _, best_mtime)| mtime_ns > *best_mtime)
            {
                chosen = Some((candidate_path, rel_path, mtime_ns));
            }
        }

        let Some((log_path, rel_path, mtime_ns)) = chosen else {
            return Ok(RunnerLogTail::default());
        };

        let updated_at = nanos_to_local_dt(mtime_ns).map(format_iso_seconds);
        let line_limit = max_lines.min(MAX_RUNNER_LOG_TAIL_LINES);
        if line_limit == 0 {
            return Ok(RunnerLogTail {
                path: Some(rel_path.to_string()),
                lines: Vec::new(),
                updated_at,
            });
        }

        let Ok(mut file) = fs::File::open(&log_path) else {
            return Ok(RunnerLogTail::default());
        };
        let Ok(meta) = file.metadata() else {
            return Ok(RunnerLogTail::default());
        };
        let file_len = meta.len();
        let truncated = file_len > MAX_RUNNER_LOG_TAIL_BYTES;
        let to_read = if truncated {
            if file
                .seek(SeekFrom::Start(file_len - MAX_RUNNER_LOG_TAIL_BYTES))
                .is_err()
            {
                return Ok(RunnerLogTail::default());
            }
            MAX_RUNNER_LOG_TAIL_BYTES
        } else {
            file_len
        };

        let mut buf = Vec::with_capacity(to_read as usize);
        if file.take(to_read).read_to_end(&mut buf).is_err() {
            return Ok(RunnerLogTail::default());
        }

        let lossy = String::from_utf8_lossy(&buf);
        let slice = if truncated {
            match lossy.find('\n') {
                Some(pos) => &lossy[pos + 1..],
                None => lossy.as_ref(),
            }
        } else {
            lossy.strip_prefix('\u{feff}').unwrap_or(lossy.as_ref())
        };

        let mut lines: Vec<String> = slice.lines().map(ToString::to_string).collect();
        if lines.len() > line_limit {
            lines = lines.split_off(lines.len() - line_limit);
        }

        Ok(RunnerLogTail {
            path: Some(rel_path.to_string()),
            lines,
            updated_at,
        })
    }

    /// Build payload for `GET /api/v1/projects/{slug}` (remote P2P scope).
    pub fn get_detail(&self, slug: &str) -> Result<ProjectDetail, ProjectError> {
        self.get_detail_with_scope(slug, AccessScope::Remote)
    }

    /// Build detailed project payload under the given [`AccessScope`].
    ///
    /// When `scope == AccessScope::Local`, remote access toggles (`allow_remote_logs`,
    /// `allow_remote_stop`, `allow_remote_start`) do not block the local desktop user,
    /// while all safety gates (`.vergil.yaml` SHA-256 approval, `cwd` root boundary,
    /// `STOP.md` protection, cooldown, and PID+start-time verification) remain mandatory.
    pub fn get_detail_with_scope(
        &self,
        slug: &str,
        scope: AccessScope,
    ) -> Result<ProjectDetail, ProjectError> {
        let proj = self.resolve_project(slug)?;
        let snapshot = (self.process_snapshot_fn)();
        let now_dt = (self.now_fn)();
        let git_data = self.collect_git(&proj);
        let bmad_data = self.collect_bmad(&proj);
        let runtime = self.resolve_runtime(&proj, &snapshot);

        let allow_logs = scope == AccessScope::Local || self.config.security.allow_remote_logs;
        let allow_stop = scope == AccessScope::Local || self.config.security.allow_remote_stop;
        let allow_start = scope == AccessScope::Local || self.config.security.allow_remote_start;

        let active_story = runtime.runner.as_ref().and_then(|r| r.active_story.clone());
        let progress = resolve_progress(&proj.path, bmad_data.as_ref(), active_story.as_deref());

        let adapter_snapshot = self.probe_adapter(
            &proj,
            &snapshot,
            runtime.passive.as_ref(),
            bmad_data.as_ref(),
            progress.as_ref(),
            git_data.as_ref(),
            now_dt,
            allow_logs,
        );

        let mut detected_agent = runtime.detected_agent;
        let mut state = runtime.state.to_string();
        let mut runner = runtime.runner;
        let mut agent_adapter = None;
        let mut agent_metrics = Vec::new();
        let mut adapter_events = Vec::new();

        if let Some(snap) = adapter_snapshot {
            if detected_agent.is_none() && !snap.agent_name.trim().is_empty() {
                detected_agent = Some(snap.agent_name.clone());
            }
            if let Some(ref task) = snap.active_task {
                if let Some(ref mut r) = runner {
                    if r.active_story.is_none() {
                        r.active_story = Some(task.clone());
                    }
                }
            }
            if state == "IDLE" {
                if let Some(hint) = snap.state_hint.as_deref() {
                    if hint != "IDLE" {
                        state = hint.to_string();
                    }
                }
            }
            agent_adapter = Some(snap.adapter_id);
            agent_metrics = snap.metrics.into_iter().take(MAX_AGENT_METRICS).collect();
            adapter_events = snap.recent_events;
        }

        let pid_alive = runner.as_ref().is_some_and(|r| r.pid_alive);
        let has_ralph = proj.ralph_dir.as_ref().is_some_and(|p| p.is_dir());
        let (stop_exists, stop_remote, _) = inspect_stop_md(&proj.path.join(".verify").join("ralph"));
        let has_non_vergil_stop = stop_exists && !stop_remote;

        let has_start_runner = matches!(
            self.resolve_start_candidate(&proj),
            StartRunnerResolution::Ready { .. }
        );
        let can_start = allow_start && has_start_runner && !pid_alive && !has_non_vergil_stop;
        let can_soft_stop = allow_stop
            && has_ralph
            && !stop_exists
            && (pid_alive || matches!(state.as_str(), "RUNNING" | "QUOTA_WAIT" | "ACTIVE"));
        let can_cancel_soft_stop = allow_stop && has_ralph && stop_exists && stop_remote;
        let can_hard_stop = allow_stop && pid_alive;

        let live_events = if allow_logs {
            if !runtime.live_events.is_empty() {
                runtime.live_events
            } else {
                adapter_events
            }
        } else {
            if let Some(ref mut r) = runner {
                r.stop_md_preview = None;
            }
            Vec::new()
        };

        Ok(ProjectDetail {
            slug: proj.slug.clone(),
            name: proj.name.clone(),
            tier: proj.tier().to_string(),
            state,
            allow_remote_stop: self.config.security.allow_remote_stop,
            can_start,
            can_soft_stop,
            can_cancel_soft_stop,
            can_hard_stop,
            runner,
            bmad: bmad_data,
            progress,
            detected_agent,
            agent_adapter,
            agent_metrics,
            live_events,
            git: git_data,
        })
    }

    /// Launch a strictly whitelisted project runner detached (remote P2P scope).
    pub fn execute_start(&self, slug: &str) -> Result<StartResponse, ProjectError> {
        self.start_project_with_scope(slug, AccessScope::Remote)
    }

    /// Launch a strictly whitelisted project runner detached under the given [`AccessScope`].
    pub fn start_project_with_scope(
        &self,
        slug: &str,
        scope: AccessScope,
    ) -> Result<StartResponse, ProjectError> {
        validate_slug_syntax(slug)?;

        if scope == AccessScope::Remote && !self.config.security.allow_remote_start {
            return Err(ProjectError::action(
                403,
                "remote_start_disabled",
                "Remote start is disabled in server configuration",
            ));
        }

        let proj = self.resolve_project(slug)?;
        let resolved_proj = resolve_non_strict(&proj.path);
        let resolved_root = resolve_non_strict(&proj.root);
        if !is_within_root(&resolved_proj, &resolved_root) {
            return Err(ProjectError::InvalidSlug(format!(
                "Resolved path escapes watch_root for slug: {slug}"
            )));
        }

        let (command_list, resolved_cwd) = match self.resolve_start_candidate(&proj) {
            StartRunnerResolution::Ready { command, cwd } => (command, cwd),
            StartRunnerResolution::Unapproved(ApprovalStatus::Pending) => {
                return Err(ProjectError::action(
                    403,
                    "command_not_approved",
                    format!(
                        "Project '{}' .vergil.yaml start_cmd requires desktop approval before starting",
                        proj.slug
                    ),
                ));
            }
            StartRunnerResolution::Unapproved(ApprovalStatus::Changed) => {
                return Err(ProjectError::action(
                    403,
                    "command_not_approved",
                    format!(
                        "Project '{}' .vergil.yaml start_cmd changed since approval and must be re-approved on desktop",
                        proj.slug
                    ),
                ));
            }
            StartRunnerResolution::Unapproved(ApprovalStatus::Approved) => {
                return Err(ProjectError::action(
                    403,
                    "command_not_approved",
                    format!("Command approval validation failed for project '{}'", proj.slug),
                ));
            }
            StartRunnerResolution::NotConfigured => {
                return Err(ProjectError::action(
                    403,
                    "runner_not_configured",
                    format!("No whitelisted runner configured for project '{}'", proj.slug),
                ));
            }
            StartRunnerResolution::InvalidConfig(code, detail) => {
                return Err(ProjectError::action(403, code, detail));
            }
        };

        if !resolved_cwd.is_dir() {
            return Err(ProjectError::action(
                400,
                "runner_cwd_not_found",
                format!(
                    "Runner working directory does not exist: {}",
                    resolved_cwd.display()
                ),
            ));
        }

        let ralph_dir = resolved_proj.join(".verify").join("ralph");
        if !is_within_root(&ralph_dir, &resolved_root) {
            return Err(ProjectError::InvalidSlug(
                "Ralph directory escapes watch_root".to_string(),
            ));
        }

        let stop_md = ralph_dir.join("STOP.md");
        let (log_path, log_rel_path) = if proj.ralph_dir.as_ref().is_some_and(|p| p.is_dir()) {
            (ralph_dir.join("vergil-runner.log"), RUNNER_LOG_REL_PATH)
        } else {
            (
                resolved_proj.join(".vergil").join("vergil-runner.log"),
                MANAGED_RUNNER_LOG_REL_PATH,
            )
        };
        if !is_within_root(&stop_md, &resolved_root)
            || !is_within_root(&log_path, &resolved_proj)
            || !is_within_root(&log_path, &resolved_root)
        {
            return Err(ProjectError::InvalidSlug(
                "Runner control/log path escapes watch_root".to_string(),
            ));
        }

        let mut last_starts = self.start_lock.lock().unwrap_or_else(|e| e.into_inner());
        let now_mono = (self.clock)();
        if let Some(&last_started) = last_starts.get(&proj.slug) {
            if (now_mono - last_started) < START_COOLDOWN_SECONDS {
                return Err(ProjectError::action(
                    409,
                    "start_cooldown",
                    "Project was started recently; please wait a few seconds before retrying",
                ));
            }
        }

        let snapshot = (self.process_snapshot_fn)();
        let runtime = self.resolve_runtime(&proj, &snapshot);
        if runtime.runner.as_ref().is_some_and(|r| r.pid_alive) {
            return Err(ProjectError::action(
                409,
                "runner_already_running",
                format!("Runner for project '{}' is already running", proj.slug),
            ));
        }

        if stop_md.is_file() {
            let content = read_text_utf8_sig_lossy(&stop_md).map_err(|exc| {
                ProjectError::action(500, "stop_md_read_failed", format!("Could not read STOP.md: {exc}"))
            })?;
            if first_non_empty_line(&content) != REMOTE_STOP_HEADER {
                return Err(ProjectError::action(
                    409,
                    "stop_md_blocked",
                    "Refusing to start: STOP.md exists and is not a Vergil remote stop file",
                ));
            }
            fs::remove_file(&stop_md).map_err(|exc| {
                ProjectError::action(500, "stop_md_delete_failed", format!("Could not delete STOP.md: {exc}"))
            })?;
        }

        let pid = (self.spawn_fn)(&command_list, &resolved_cwd, &log_path).map_err(|exc| {
            ProjectError::action(
                500,
                "runner_launch_failed",
                format!("Failed to launch runner for '{}': {exc}", proj.slug),
            )
        })?;

        let (started_at_unix_secs, started_at) = match (self.process_inspector)(pid) {
            Some(probe) if probe.running && !probe.is_zombie && probe.create_time_secs > 0.0 => {
                let iso = epoch_secs_to_local_dt(probe.create_time_secs)
                    .map(format_iso_seconds)
                    .unwrap_or_else(|| format_iso_seconds((self.now_fn)()));
                (probe.create_time_secs, iso)
            }
            _ => {
                let now_dt = (self.now_fn)();
                let unix_secs = now_dt.timestamp() as f64
                    + (now_dt.timestamp_subsec_nanos() as f64 / 1_000_000_000.0);
                (unix_secs, format_iso_seconds(now_dt))
            }
        };
        let managed_record = ManagedRunnerState {
            pid,
            started_at_unix_secs,
            started_at,
            source: "vergil_start".to_string(),
        };
        write_managed_runner_atomic(&resolved_proj, &resolved_root, &managed_record)?;

        last_starts.insert(proj.slug.clone(), now_mono);
        Ok(StartResponse {
            ok: true,
            slug: proj.slug,
            pid,
            log_path: log_rel_path.to_string(),
        })
    }

    /// Execute `graceful` / `cancel_graceful` / `force` stop action safely (remote P2P scope).
    pub fn execute_stop(
        &self,
        slug: &str,
        mode: &str,
        confirm_slug: Option<&str>,
    ) -> Result<StopResponse, ProjectError> {
        self.stop_project_with_scope(slug, mode, confirm_slug, AccessScope::Remote)
    }

    /// Execute `graceful` / `cancel_graceful` / `force` stop action safely under [`AccessScope`].
    pub fn stop_project_with_scope(
        &self,
        slug: &str,
        mode: &str,
        confirm_slug: Option<&str>,
        scope: AccessScope,
    ) -> Result<StopResponse, ProjectError> {
        if scope == AccessScope::Remote && !self.config.security.allow_remote_stop {
            return Err(ProjectError::action(
                403,
                "remote_stop_disabled",
                "Remote stop actions are disabled in server configuration",
            ));
        }

        let proj = self.resolve_project(slug)?;

        match mode {
            "graceful" => {
                let Some(ralph_dir) = proj.ralph_dir.as_ref().filter(|p| p.is_dir()) else {
                    return Err(ProjectError::action(
                        409,
                        "soft_stop_not_supported",
                        format!(
                            "Soft stop is not supported: project '{}' does not have a .verify/ralph directory",
                            proj.slug
                        ),
                    ));
                };
                let stop_md = ralph_dir.join("STOP.md");
                if !is_within_root(&stop_md, &proj.root) {
                    return Err(ProjectError::InvalidSlug(
                        "STOP.md path escapes watch_root".to_string(),
                    ));
                }

                if stop_md.is_file() {
                    // Never overwrite an existing STOP.md
                    let post_snapshot = (self.process_snapshot_fn)();
                    let state = self.resolve_runtime(&proj, &post_snapshot).state;
                    return Ok(StopResponse {
                        ok: true,
                        mode: "graceful".to_string(),
                        new_state: state.to_string(),
                        detail: "STOP.md already exists".to_string(),
                    });
                }
                let timestamp = format_iso_seconds((self.now_fn)());
                let body = format!(
                    "{REMOTE_STOP_HEADER}\nRequested remotely via Vergil at {timestamp}\n"
                );
                fs::write(&stop_md, body).map_err(|exc| {
                    ProjectError::action(
                        500,
                        "stop_md_write_failed",
                        format!("Could not write STOP.md: {exc}"),
                    )
                })?;
                let post_snapshot = (self.process_snapshot_fn)();
                let state = self.resolve_runtime(&proj, &post_snapshot).state;
                Ok(StopResponse {
                    ok: true,
                    mode: "graceful".to_string(),
                    new_state: state.to_string(),
                    detail: "STOP.md created".to_string(),
                })
            }

            "cancel_graceful" => {
                let Some(ralph_dir) = proj.ralph_dir.as_ref().filter(|p| p.is_dir()) else {
                    return Err(ProjectError::action(
                        409,
                        "soft_stop_not_supported",
                        format!(
                            "Soft stop cancel is not supported: project '{}' does not have a .verify/ralph directory",
                            proj.slug
                        ),
                    ));
                };
                let stop_md = ralph_dir.join("STOP.md");
                if !is_within_root(&stop_md, &proj.root) {
                    return Err(ProjectError::InvalidSlug(
                        "STOP.md path escapes watch_root".to_string(),
                    ));
                }

                if !stop_md.is_file() {
                    let post_snapshot = (self.process_snapshot_fn)();
                    let state = self.resolve_runtime(&proj, &post_snapshot).state;
                    return Ok(StopResponse {
                        ok: true,
                        mode: "cancel_graceful".to_string(),
                        new_state: state.to_string(),
                        detail: "STOP.md not present".to_string(),
                    });
                }
                let content = read_text_utf8_sig_lossy(&stop_md).map_err(|exc| {
                    ProjectError::action(
                        500,
                        "stop_md_read_failed",
                        format!("Could not read STOP.md: {exc}"),
                    )
                })?;
                if first_non_empty_line(&content) != REMOTE_STOP_HEADER {
                    return Err(ProjectError::action(
                        409,
                        "stop_md_not_remote",
                        "Refusing to delete STOP.md because line 1 is not # VERGIL_REMOTE_STOP",
                    ));
                }
                fs::remove_file(&stop_md).map_err(|exc| {
                    ProjectError::action(
                        500,
                        "stop_md_delete_failed",
                        format!("Could not delete STOP.md: {exc}"),
                    )
                })?;
                let post_snapshot = (self.process_snapshot_fn)();
                let state = self.resolve_runtime(&proj, &post_snapshot).state;
                Ok(StopResponse {
                    ok: true,
                    mode: "cancel_graceful".to_string(),
                    new_state: state.to_string(),
                    detail: "STOP.md removed".to_string(),
                })
            }

            "force" => {
                if confirm_slug != Some(proj.slug.as_str()) {
                    return Err(ProjectError::action(
                        400,
                        "confirm_slug_mismatch",
                        "confirm_slug must exactly match project slug for force stop",
                    ));
                }

                let pid = self.resolve_force_stop_pid(&proj)?;
                (self.kill_fn)(pid)?;
                let post_snapshot = (self.process_snapshot_fn)();
                let new_state = self.resolve_runtime(&proj, &post_snapshot).state;
                Ok(StopResponse {
                    ok: true,
                    mode: "force".to_string(),
                    new_state: new_state.to_string(),
                    detail: format!("Process tree {pid} terminated"),
                })
            }

            other => Err(ProjectError::action(
                400,
                "invalid_mode",
                format!("Unsupported stop mode: {other:?}"),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use chrono::FixedOffset;
    use tempfile::TempDir;

    use crate::config::ProjectRunnerConfig;

    fn fixed_now(rfc3339: &str) -> DateTime<Local> {
        DateTime::parse_from_rfc3339(rfc3339)
            .expect("valid test timestamp")
            .with_timezone(&Local)
    }

    fn base_config(roots: Vec<PathBuf>) -> VergilConfig {
        let mut cfg = VergilConfig {
            watch_roots: roots,
            ..VergilConfig::default()
        };
        cfg.cache_ttl_seconds.project_scan = 30;
        cfg.security.allow_remote_stop = true;
        cfg.security.allow_remote_start = false;
        cfg
    }

    fn make_collector(
        cfg: VergilConfig,
        clock: Arc<Mutex<f64>>,
        now_dt: DateTime<Local>,
        inspector: ProcessInspector,
        git_runner: GitRunner,
        kill_fn: KillFn,
        spawn_fn: SpawnFn,
    ) -> ProjectCollector {
        let clock_ref = Arc::clone(&clock);
        ProjectCollector::with_hooks(
            Arc::new(cfg),
            Arc::new(move || *clock_ref.lock().unwrap()),
            Arc::new(move || now_dt),
            inspector,
            git_runner,
            kill_fn,
            spawn_fn,
        )
        .with_process_snapshot_fn(Arc::new(ProcessSnapshot::default))
        .with_adapter_external_dirs(AdapterExternalDirs::none())
    }

    fn noop_git() -> GitRunner {
        Arc::new(|_, _| None)
    }

    fn noop_inspector() -> ProcessInspector {
        Arc::new(|_| None)
    }

    fn noop_kill() -> KillFn {
        Arc::new(|_| Ok(()))
    }

    fn noop_spawn(pid: u32) -> SpawnFn {
        Arc::new(move |_, _, _| Ok(pid))
    }

    #[test]
    fn discovery_tier_priority_slug_collision_ignore_and_ttl() {
        let tmp = TempDir::new().unwrap();
        let root1 = tmp.path().join("root1");
        let root2 = tmp.path().join("root2");
        fs::create_dir_all(&root1).unwrap();
        fs::create_dir_all(&root2).unwrap();

        // Ignored & hidden directories
        fs::create_dir_all(root1.join(".hidden").join(".git")).unwrap();
        fs::create_dir_all(root1.join("node_modules").join(".git")).unwrap();

        // Plain dir without git/bmad/ralph -> skipped
        fs::create_dir_all(root1.join("plain")).unwrap();

        // Git-only project
        fs::create_dir_all(root1.join("alpha").join(".git")).unwrap();

        // BMAD + Git -> tier "bmad"
        fs::create_dir_all(root1.join("beta").join(".git")).unwrap();
        fs::create_dir_all(root1.join("beta").join("docs")).unwrap();
        fs::write(
            root1.join("beta").join("docs").join("sprint-status.yaml"),
            "development_status:\n  1-1-init: done\n",
        )
        .unwrap();

        // Ralph + BMAD + Git -> tier "ralph"
        fs::create_dir_all(root1.join("gamma").join(".git")).unwrap();
        fs::write(
            root1.join("gamma").join("sprint-status.yaml"),
            "development_status:\n  1-1-init: done\n",
        )
        .unwrap();
        fs::create_dir_all(root1.join("gamma").join(".verify").join("ralph")).unwrap();

        // Slug collisions across roots: alpha -> alpha-2, alpha-3
        fs::create_dir_all(root2.join("alpha").join(".git")).unwrap();
        let root3 = tmp.path().join("root3");
        fs::create_dir_all(root3.join("alpha").join(".git")).unwrap();

        // Depth 3 BMAD discovery vs depth 4 ignored
        let deep_ok = root1.join("deep_ok").join("a").join("b").join("c");
        fs::create_dir_all(&deep_ok).unwrap();
        fs::write(deep_ok.join("sprint-status.yaml"), "stories: []\n").unwrap();

        let deep_too_far = root1
            .join("deep_too_far")
            .join("a")
            .join("b")
            .join("c")
            .join("d");
        fs::create_dir_all(&deep_too_far).unwrap();
        fs::write(deep_too_far.join("sprint-status.yaml"), "stories: []\n").unwrap();

        let cfg = base_config(vec![root1.clone(), root2, root3]);
        let clock = Arc::new(Mutex::new(100.0));
        let collector = make_collector(
            cfg,
            Arc::clone(&clock),
            fixed_now("2026-12-26T21:10:00+03:00"),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            noop_spawn(999),
        );

        let scanned = collector.scan(false);
        let slugs: Vec<(&str, &str)> = scanned
            .iter()
            .map(|p| (p.slug.as_str(), p.tier()))
            .collect();
        assert_eq!(
            slugs,
            vec![
                ("alpha", "git"),
                ("beta", "bmad"),
                ("deep_ok", "bmad"),
                ("gamma", "ralph"),
                ("alpha-2", "git"),
                ("alpha-3", "git"),
            ]
        );

        // Add a new project within TTL -> cached scan still returns old list
        fs::create_dir_all(root1.join("delta").join(".git")).unwrap();
        *clock.lock().unwrap() = 110.0;
        assert_eq!(collector.scan(false).len(), 6);

        // Advance past TTL (30s) -> rescans and picks up delta
        *clock.lock().unwrap() = 131.0;
        assert_eq!(collector.scan(false).len(), 7);
    }

    #[test]
    fn slug_validation_rejects_traversal_and_invalid_chars() {
        for bad in ["", ".", "..", "../secret", "a/b", r"a\b", "a..b", "foo\0bar"] {
            let err = validate_slug_syntax(bad).expect_err(&format!("should reject {bad:?}"));
            assert_eq!(err.status_code(), 400);
            assert_eq!(err.error_code(), "invalid_slug");
        }
        assert!(validate_slug_syntax("demo-app").is_ok());
        assert!(validate_slug_syntax("vergil-desktop_2").is_ok());
    }

    #[test]
    fn bmad_parser_supports_development_status_and_stories_list() {
        let dev_yaml = r#"
development_status:
  epic-1: in-progress
  1-1-project-setup: done
  1-2a-auth-middleware: completed
  1-2b-rate-limit: in-review
  1-3-http-router: in-progress
  2-1a-git-collector: ready-for-dev
  2-2-bmad-parser: backlog
  epic-1-retrospective: optional
"#;
        let parsed = parse_bmad_yaml_str(dev_yaml).unwrap();
        assert_eq!(
            parsed,
            BmadInfo {
                done: 2,
                review: 1,
                in_progress: 1,
                backlog: 2,
                total: 6,
                next_story: Some("2-1a".to_string()),
            }
        );

        let stories_yaml = r#"
stories:
  - id: 3-1_runner_status
    status: complete
  - key: 3-2b-stop-action
    status: review
  - story: 3-3-start-action
    status: wip
  - id: 4-1a-android-ui
    status: todo
  - id: custom-story-name
    status: backlog
"#;
        let parsed_stories = parse_bmad_yaml_str(stories_yaml).unwrap();
        assert_eq!(
            parsed_stories,
            BmadInfo {
                done: 1,
                review: 1,
                in_progress: 1,
                backlog: 2,
                total: 5,
                next_story: Some("4-1a".to_string()),
            }
        );

        // Explicit next_story overrides inferred next story
        let explicit_yaml = "next_story: 9-9z\nstories:\n  - id: 1-1-alpha\n    status: backlog\n";
        let parsed_explicit = parse_bmad_yaml_str(explicit_yaml).unwrap();
        assert_eq!(parsed_explicit.next_story.as_deref(), Some("9-9z"));
    }

    #[test]
    fn git_collector_worktree_detached_head_and_signature_cache() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let proj_dir = watch.join("WT");
        let real_git_dir = tmp.path().join("real-git-dir");
        fs::create_dir_all(&proj_dir).unwrap();
        fs::create_dir_all(real_git_dir.join("refs").join("heads")).unwrap();

        fs::write(
            proj_dir.join(".git"),
            format!("gitdir: {}\n", real_git_dir.display()),
        )
        .unwrap();
        fs::write(real_git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(real_git_dir.join("refs").join("heads").join("main"), "abc123\n").unwrap();

        let call_count = Arc::new(AtomicUsize::new(0));
        let count_ref = Arc::clone(&call_count);
        let git_runner: GitRunner = Arc::new(move |_dir, args| {
            count_ref.fetch_add(1, Ordering::SeqCst);
            match args {
                ["rev-parse", "--abbrev-ref", "HEAD"] => Some("HEAD\n".to_string()),
                ["rev-parse", "--short", "HEAD"] => Some("76773cc\n".to_string()),
                ["status", "--porcelain"] => Some(" M src/lib.rs\n?? new.rs\n".to_string()),
                ["log", "-n", "5", "--format=%h%x1f%s%x1f%aI"] => {
                    Some("76773cc\x1ffeat(2-2a): subtitle delay\x1f2026-12-26T11:30:00+03:00\n".to_string())
                }
                _ => None,
            }
        });

        let cfg = base_config(vec![watch]);
        let clock = Arc::new(Mutex::new(10.0));
        let collector = make_collector(
            cfg,
            Arc::clone(&clock),
            fixed_now("2026-12-26T21:10:00+03:00"),
            noop_inspector(),
            git_runner,
            noop_kill(),
            noop_spawn(1),
        );

        let d1 = collector.get_detail("WT").unwrap();
        let git1 = d1.git.expect("git info");
        assert_eq!(git1.branch.as_deref(), Some("76773cc"));
        assert_eq!(git1.dirty_count, 2);
        assert_eq!(git1.commits.len(), 1);
        assert_eq!(git1.commits[0].hash, "76773cc");
        assert_eq!(git1.commits[0].message, "feat(2-2a): subtitle delay");
        let calls_after_first = call_count.load(Ordering::SeqCst);
        assert_eq!(calls_after_first, 4);

        // Same signature + within TTL -> cache hit (0 extra git invocations)
        *clock.lock().unwrap() = 20.0;
        let _ = collector.get_detail("WT").unwrap();
        assert_eq!(call_count.load(Ordering::SeqCst), calls_after_first);

        // Mutating active ref file invalidates cache even within TTL
        fs::write(
            real_git_dir.join("refs").join("heads").join("main"),
            "def45678901234567890\n",
        )
        .unwrap();
        let _ = collector.get_detail("WT").unwrap();
        assert!(call_count.load(Ordering::SeqCst) > calls_after_first);
    }

    #[test]
    fn ralph_five_state_machine_pid_reuse_and_live_events() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let ralph = watch.join("demo-app").join(".verify").join("ralph");
        let runs = ralph.join("runs");
        fs::create_dir_all(&runs).unwrap();

        let now = fixed_now("2026-12-26T21:10:00+03:00");
        let proc_start_dt = fixed_now("2026-12-26T18:02:11+03:00");
        let proc_start_ts = proc_start_dt.timestamp() as f64;

        // Write 20 jsonl events with a >140 char message -> tail 15 & truncated to 140 chars
        let mut lines = String::new();
        for i in 1..=20 {
            let long_msg = format!("event-{i:02} {}", "x".repeat(160));
            lines.push_str(&format!(
                r#"{{"timestamp":"2026-12-26T21:04:00+03:00","kind":"tool_call","text":"{long_msg}"}}"#
            ));
            lines.push('\n');
        }
        fs::write(runs.join("run-001.jsonl"), lines).unwrap();

        let pid_state: Arc<Mutex<Option<ProcessProbe>>> = Arc::new(Mutex::new(Some(ProcessProbe {
            running: true,
            is_zombie: false,
            create_time_secs: proc_start_ts,
        })));
        let pid_ref = Arc::clone(&pid_state);
        let inspector: ProcessInspector = Arc::new(move |pid| {
            if pid == 14820 {
                *pid_ref.lock().unwrap()
            } else {
                None
            }
        });

        let cfg = base_config(vec![watch]);
        let clock = Arc::new(Mutex::new(10.0));
        let collector = make_collector(
            cfg,
            clock,
            now,
            inspector,
            noop_git(),
            noop_kill(),
            noop_spawn(1),
        );

        // 1. RUNNING (pid_alive=true, no stop, no quota_wait)
        fs::write(
            ralph.join("watch-state.json"),
            r#"{"pid":14820,"pid_started_at":"2026-12-26T18:02:11+03:00","active_story":"2-2b"}"#,
        )
        .unwrap();
        let d = collector.get_detail("demo-app").unwrap();
        assert_eq!(d.state, "RUNNING");
        assert!(d.runner.as_ref().unwrap().pid_alive);
        assert_eq!(d.live_events.len(), 15);
        assert_eq!(d.live_events[0].kind, "tool");
        assert!(d.live_events[0].text.starts_with("event-06 "));
        assert_eq!(d.live_events[0].text.chars().count(), 140);
        assert!(d.live_events[0].text.ends_with("..."));

        // 2. STOPPING (pid_alive=true + STOP.md exists)
        fs::write(ralph.join("STOP.md"), format!("{REMOTE_STOP_HEADER}\nplease stop\n")).unwrap();
        let d = collector.get_detail("demo-app").unwrap();
        assert_eq!(d.state, "STOPPING");
        let runner = d.runner.as_ref().unwrap();
        assert!(runner.stop_md_exists);
        assert!(runner.stop_md_remote);
        assert!(runner.stop_md_preview.as_deref().unwrap().contains(REMOTE_STOP_HEADER));

        // 3. QUOTA_WAIT while pid_alive (no STOP.md, future quota_reset)
        fs::remove_file(ralph.join("STOP.md")).unwrap();
        fs::write(
            ralph.join("watch-state.json"),
            r#"{"pid":14820,"pid_started_at":"2026-12-26T18:02:11+03:00","quota_reset":"2026-12-26T22:00:00+03:00"}"#,
        )
        .unwrap();
        assert_eq!(collector.get_detail("demo-app").unwrap().state, "QUOTA_WAIT");

        // 4. PID reuse protection (>2.0s drift -> pid_alive=false) -> still QUOTA_WAIT because future reset
        *pid_state.lock().unwrap() = Some(ProcessProbe {
            running: true,
            is_zombie: false,
            create_time_secs: proc_start_ts + 5.0,
        });
        let d = collector.get_detail("demo-app").unwrap();
        assert!(!d.runner.as_ref().unwrap().pid_alive);
        assert_eq!(d.state, "QUOTA_WAIT");

        // 5. BLOCKED (pid_alive=false, manual STOP.md or blocked state, no quota_wait)
        fs::write(
            ralph.join("watch-state.json"),
            r#"{"pid":14820,"pid_started_at":"2026-12-26T18:02:11+03:00"}"#,
        )
        .unwrap();
        fs::write(ralph.join("STOP.md"), "Manual human stop reason\n").unwrap();
        assert_eq!(collector.get_detail("demo-app").unwrap().state, "BLOCKED");

        // 6. IDLE (pid_alive=false, remote STOP.md does NOT block when dead, no blocked flag)
        fs::write(ralph.join("STOP.md"), format!("{REMOTE_STOP_HEADER}\nremote\n")).unwrap();
        assert_eq!(collector.get_detail("demo-app").unwrap().state, "IDLE");

        // Also verify real OS process inspection works for our own PID
        let self_probe = default_process_inspector(std::process::id()).expect("current process found");
        assert!(self_probe.running);
        assert!(!self_probe.is_zombie);
        assert!(self_probe.create_time_secs > 1_000_000_000.0);
    }

    #[test]
    fn stop_actions_graceful_cancel_and_force_safety() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let ralph = watch.join("demo-app").join(".verify").join("ralph");
        fs::create_dir_all(&ralph).unwrap();

        let proc_start_dt = fixed_now("2026-12-26T18:02:11+03:00");
        let proc_start_ts = proc_start_dt.timestamp() as f64;
        let alive = Arc::new(Mutex::new(true));
        let alive_ref = Arc::clone(&alive);
        let killed_pids = Arc::new(Mutex::new(Vec::<u32>::new()));
        let killed_ref = Arc::clone(&killed_pids);
        let alive_kill_ref = Arc::clone(&alive);

        let inspector: ProcessInspector = Arc::new(move |pid| {
            if pid == 14820 && *alive_ref.lock().unwrap() {
                Some(ProcessProbe {
                    running: true,
                    is_zombie: false,
                    create_time_secs: proc_start_ts,
                })
            } else {
                None
            }
        });

        let kill_fn: KillFn = Arc::new(move |pid| {
            killed_ref.lock().unwrap().push(pid);
            *alive_kill_ref.lock().unwrap() = false;
            Ok(())
        });

        let cfg = base_config(vec![watch]);
        let clock = Arc::new(Mutex::new(10.0));
        let collector = make_collector(
            cfg,
            clock,
            fixed_now("2026-12-26T21:10:00+03:00"),
            inspector,
            noop_git(),
            kill_fn,
            noop_spawn(1),
        );

        fs::write(
            ralph.join("watch-state.json"),
            r#"{"pid":14820,"pid_started_at":"2026-12-26T18:02:11+03:00"}"#,
        )
        .unwrap();

        // graceful creates STOP.md -> state transitions to STOPPING
        let res = collector.execute_stop("demo-app", "graceful", None).unwrap();
        assert!(res.ok);
        assert_eq!(res.new_state, "STOPPING");
        assert_eq!(res.detail, "STOP.md created");
        assert!(ralph.join("STOP.md").is_file());

        // cancel_graceful removes Vergil STOP.md -> state returns to RUNNING
        let res = collector.execute_stop("demo-app", "cancel_graceful", None).unwrap();
        assert_eq!(res.new_state, "RUNNING");
        assert_eq!(res.detail, "STOP.md removed");
        assert!(!ralph.join("STOP.md").exists());

        // Manual STOP.md is NEVER overwritten by graceful and rejected (409) by cancel_graceful
        fs::write(ralph.join("STOP.md"), "Human note: do not touch\n").unwrap();
        let res = collector.execute_stop("demo-app", "graceful", None).unwrap();
        assert_eq!(res.detail, "STOP.md already exists");
        assert_eq!(
            fs::read_to_string(ralph.join("STOP.md")).unwrap(),
            "Human note: do not touch\n"
        );
        let err = collector
            .execute_stop("demo-app", "cancel_graceful", None)
            .unwrap_err();
        assert_eq!(err.status_code(), 409);
        assert_eq!(err.error_code(), "stop_md_not_remote");
        fs::remove_file(ralph.join("STOP.md")).unwrap();

        // force: confirm_slug mismatch -> 400
        let err = collector
            .execute_stop("demo-app", "force", Some("WRONG"))
            .unwrap_err();
        assert_eq!(err.status_code(), 400);
        assert_eq!(err.error_code(), "confirm_slug_mismatch");

        // force: missing pid_started_at -> 409
        fs::write(ralph.join("watch-state.json"), r#"{"pid":14820}"#).unwrap();
        let err = collector
            .execute_stop("demo-app", "force", Some("demo-app"))
            .unwrap_err();
        assert_eq!(err.status_code(), 409);
        assert_eq!(err.error_code(), "missing_pid_start_time");

        // force: valid pid + pid_started_at -> terminates process tree and transitions to IDLE
        fs::write(
            ralph.join("watch-state.json"),
            r#"{"pid":14820,"pid_started_at":"2026-12-26T18:02:11+03:00"}"#,
        )
        .unwrap();
        let res = collector.execute_stop("demo-app", "force", Some("demo-app")).unwrap();
        assert!(res.ok);
        assert_eq!(res.mode, "force");
        assert_eq!(res.new_state, "IDLE");
        assert_eq!(*killed_pids.lock().unwrap(), vec![14820]);
    }

    #[test]
    fn start_fail_closed_stop_md_rules_cooldown_and_can_start() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let ralph = watch.join("demo-app").join(".verify").join("ralph");
        fs::create_dir_all(&ralph).unwrap();

        // 1. Disabled by default -> 403 and can_start=false
        let cfg_disabled = base_config(vec![watch.clone()]);
        let clock = Arc::new(Mutex::new(100.0));
        let collector_disabled = make_collector(
            cfg_disabled,
            Arc::clone(&clock),
            fixed_now("2026-12-26T21:10:00+03:00"),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            noop_spawn(5001),
        );
        assert!(!collector_disabled.get_detail("demo-app").unwrap().can_start);
        let err = collector_disabled.execute_start("demo-app").unwrap_err();
        assert_eq!(err.status_code(), 403);
        assert_eq!(err.error_code(), "remote_start_disabled");

        // 2. Enabled but slug not configured -> 403
        let mut cfg_no_runner = base_config(vec![watch.clone()]);
        cfg_no_runner.security.allow_remote_start = true;
        let collector_no_runner = make_collector(
            cfg_no_runner,
            Arc::clone(&clock),
            fixed_now("2026-12-26T21:10:00+03:00"),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            noop_spawn(5001),
        );
        assert!(!collector_no_runner.get_detail("demo-app").unwrap().can_start);
        let err = collector_no_runner.execute_start("demo-app").unwrap_err();
        assert_eq!(err.status_code(), 403);
        assert_eq!(err.error_code(), "runner_not_configured");

        // 3. Enabled + configured runner
        let mut cfg = base_config(vec![watch]);
        cfg.security.allow_remote_start = true;
        cfg.project_runners.insert(
            "demo-app".to_string(),
            ProjectRunnerConfig {
                command: vec!["runner".to_string(), "--watch".to_string()],
                cwd: None,
            },
        );

        let spawned = Arc::new(Mutex::new(Vec::<(Vec<String>, PathBuf, PathBuf)>::new()));
        let spawned_ref = Arc::clone(&spawned);
        let spawn_fn: SpawnFn = Arc::new(move |cmd, cwd, log_path| {
            spawned_ref
                .lock()
                .unwrap()
                .push((cmd.to_vec(), cwd.to_path_buf(), log_path.to_path_buf()));
            Ok(15240)
        });

        let collector = make_collector(
            cfg,
            Arc::clone(&clock),
            fixed_now("2026-12-26T21:10:00+03:00"),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            spawn_fn,
        );

        // Non-Vergil STOP.md blocks start (409) and sets can_start=false
        fs::write(ralph.join("STOP.md"), "Manual stop\n").unwrap();
        assert!(!collector.get_detail("demo-app").unwrap().can_start);
        let err = collector.execute_start("demo-app").unwrap_err();
        assert_eq!(err.status_code(), 409);
        assert_eq!(err.error_code(), "stop_md_blocked");

        // Vergil STOP.md allows start (can_start=true) and is removed before launch
        fs::write(ralph.join("STOP.md"), format!("{REMOTE_STOP_HEADER}\nremote\n")).unwrap();
        assert!(collector.get_detail("demo-app").unwrap().can_start);
        let res = collector.execute_start("demo-app").unwrap();
        assert!(res.ok);
        assert_eq!(res.slug, "demo-app");
        assert_eq!(res.pid, 15240);
        assert_eq!(res.log_path, RUNNER_LOG_REL_PATH);
        assert!(!ralph.join("STOP.md").exists());
        assert_eq!(spawned.lock().unwrap().len(), 1);

        // Cooldown within 5s -> 409
        *clock.lock().unwrap() = 103.5;
        let err = collector.execute_start("demo-app").unwrap_err();
        assert_eq!(err.status_code(), 409);
        assert_eq!(err.error_code(), "start_cooldown");

        // After 5s cooldown expires -> launch allowed again
        *clock.lock().unwrap() = 105.5;
        let res2 = collector.execute_start("demo-app").unwrap();
        assert_eq!(res2.pid, 15240);
        assert_eq!(spawned.lock().unwrap().len(), 2);
    }

    #[test]
    fn parse_timestamp_handles_z_fractional_naive_and_epoch() {
        let tz = FixedOffset::east_opt(3 * 3600).unwrap();
        let dt_z = parse_timestamp_str("2026-12-26T18:10:00Z").unwrap();
        assert_eq!(dt_z.with_timezone(&tz).format("%H:%M:%S").to_string(), "21:10:00");

        let dt_frac = parse_timestamp_str("2026-12-26T18:10:00.123456789+00:00").unwrap();
        assert_eq!(dt_frac.timestamp(), dt_z.timestamp());

        let dt_epoch = parse_timestamp_value(Some(&serde_json::json!(1798308600))).unwrap();
        assert_eq!(dt_epoch.timestamp(), 1798308600);

        assert!(parse_timestamp_value(Some(&serde_json::json!(true))).is_none());
        assert!(parse_timestamp_str("   ").is_none());
    }

    #[test]
    fn default_spawn_detached_appends_to_vergil_runner_log() {
        let tmp = TempDir::new().unwrap();
        let log_path = tmp.path().join(".verify").join("ralph").join("vergil-runner.log");

        #[cfg(windows)]
        let cmd = vec![
            "cmd".to_string(),
            "/C".to_string(),
            "echo vergil-detached-ok".to_string(),
        ];
        #[cfg(not(windows))]
        let cmd = vec![
            "sh".to_string(),
            "-c".to_string(),
            "echo vergil-detached-ok".to_string(),
        ];

        let pid = default_spawn_detached(&cmd, tmp.path(), &log_path).expect("spawn detached");
        assert!(pid > 0);

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut content = String::new();
        while Instant::now() < deadline {
            if let Ok(text) = fs::read_to_string(&log_path) {
                content = text;
                if content.contains("vergil-detached-ok") {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert!(
            content.contains("vergil-detached-ok"),
            "expected log output, got: {content:?}"
        );
    }

    #[test]
    fn capability_flags_for_ralph_non_ralph_and_remote_stop_disabled() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");

        // 1. Ralph project
        let ralph_proj = watch.join("RALPH");
        let ralph_dir = ralph_proj.join(".verify").join("ralph");
        fs::create_dir_all(&ralph_dir).unwrap();

        // 2. Non-Ralph Git project (will run CLI agent / become ACTIVE / IDLE)
        let git_proj = watch.join("PLAIN");
        fs::create_dir_all(git_proj.join(".git")).unwrap();
        fs::create_dir_all(git_proj.join("src")).unwrap();

        let proc_start_dt = fixed_now("2026-12-26T18:02:11+03:00");
        let proc_start_ts = proc_start_dt.timestamp() as f64;
        let ralph_alive = Arc::new(Mutex::new(true));
        let ralph_alive_ref = Arc::clone(&ralph_alive);
        let agent_alive = Arc::new(Mutex::new(true));
        let agent_alive_ref = Arc::clone(&agent_alive);
        let agent_snap_ref = Arc::clone(&agent_alive);

        let inspector: ProcessInspector = Arc::new(move |pid| match pid {
            14820 if *ralph_alive_ref.lock().unwrap() => Some(ProcessProbe {
                running: true,
                is_zombie: false,
                create_time_secs: proc_start_ts,
            }),
            55100 if *agent_alive_ref.lock().unwrap() => Some(ProcessProbe {
                running: true,
                is_zombie: false,
                create_time_secs: proc_start_ts,
            }),
            _ => None,
        });

        let git_proj_for_snap = git_proj.clone();
        let snapshot_calls = Arc::new(AtomicUsize::new(0));
        let snapshot_calls_ref = Arc::clone(&snapshot_calls);
        let snapshot_fn: ProcessSnapshotFn = Arc::new(move || {
            snapshot_calls_ref.fetch_add(1, Ordering::SeqCst);
            if *agent_snap_ref.lock().unwrap() {
                ProcessSnapshot {
                    processes: vec![crate::collectors::passive::ProcessEntry {
                        pid: 55100,
                        parent_pid: None,
                        name: "claude.exe".to_string(),
                        exe: None,
                        cmd: vec!["claude.exe".to_string()],
                        cwd: Some(git_proj_for_snap.clone()),
                        start_time_secs: proc_start_ts,
                        is_zombie: false,
                    }],
                }
            } else {
                ProcessSnapshot::default()
            }
        });

        fs::write(
            ralph_dir.join("watch-state.json"),
            r#"{"pid":14820,"pid_started_at":"2026-12-26T18:02:11+03:00","active_story":"2-1"}"#,
        )
        .unwrap();
        fs::write(git_proj.join("TASKS.md"), "- [x] Done\n- [ ] Next task\n").unwrap();

        let mut cfg = base_config(vec![watch.clone()]);
        cfg.security.allow_remote_start = true;
        cfg.project_runners.insert(
            "RALPH".to_string(),
            ProjectRunnerConfig {
                command: vec!["runner".to_string()],
                cwd: None,
            },
        );
        cfg.project_runners.insert(
            "PLAIN".to_string(),
            ProjectRunnerConfig {
                command: vec!["runner".to_string()],
                cwd: None,
            },
        );

        let clock = Arc::new(Mutex::new(10.0));
        let now_dt = Arc::new(Mutex::new(fixed_now("2026-12-26T21:10:00+03:00")));
        let now_ref = Arc::clone(&now_dt);
        let clock_ref = Arc::clone(&clock);
        let collector = ProjectCollector::with_hooks(
            Arc::new(cfg.clone()),
            Arc::new(move || *clock_ref.lock().unwrap()),
            Arc::new(move || *now_ref.lock().unwrap()),
            Arc::clone(&inspector),
            noop_git(),
            noop_kill(),
            noop_spawn(1),
        )
        .with_process_snapshot_fn(Arc::clone(&snapshot_fn));

        // Overview uses a SINGLE process snapshot across all projects
        let before = snapshot_calls.load(Ordering::SeqCst);
        let overview = collector.list_overview();
        assert_eq!(snapshot_calls.load(Ordering::SeqCst) - before, 1);
        assert_eq!(overview.len(), 2);
        let plain_ov = overview.iter().find(|p| p.slug == "PLAIN").unwrap();
        assert_eq!(plain_ov.state, "RUNNING");
        assert_eq!(plain_ov.detected_agent.as_deref(), Some("claude"));
        assert_eq!(
            plain_ov.progress.as_ref().map(|p| (p.source.as_str(), p.label.as_str())),
            Some(("markdown", "1/2"))
        );

        // Ralph RUNNING without STOP.md
        let d_ralph = collector.get_detail("RALPH").unwrap();
        assert_eq!(d_ralph.state, "RUNNING");
        assert!(!d_ralph.can_start);
        assert!(d_ralph.can_soft_stop);
        assert!(!d_ralph.can_cancel_soft_stop);
        assert!(d_ralph.can_hard_stop);

        // Ralph STOPPING with remote STOP.md
        fs::write(ralph_dir.join("STOP.md"), format!("{REMOTE_STOP_HEADER}\nstop\n")).unwrap();
        let d_ralph_stop = collector.get_detail("RALPH").unwrap();
        assert_eq!(d_ralph_stop.state, "STOPPING");
        assert!(!d_ralph_stop.can_soft_stop);
        assert!(d_ralph_stop.can_cancel_soft_stop);
        assert!(d_ralph_stop.can_hard_stop);
        fs::remove_file(ralph_dir.join("STOP.md")).unwrap();

        // Non-Ralph RUNNING via Layer 2 CLI agent -> can_hard_stop=true, soft stops=false
        let d_plain_run = collector.get_detail("PLAIN").unwrap();
        assert_eq!(d_plain_run.state, "RUNNING");
        assert_eq!(d_plain_run.detected_agent.as_deref(), Some("claude"));
        assert!(!d_plain_run.can_start);
        assert!(!d_plain_run.can_soft_stop);
        assert!(!d_plain_run.can_cancel_soft_stop);
        assert!(d_plain_run.can_hard_stop);
        assert_eq!(d_plain_run.runner.as_ref().and_then(|r| r.pid), Some(55100));
        assert!(d_plain_run.runner.as_ref().is_some_and(|r| r.pid_alive));

        // Non-Ralph ACTIVE (no CLI agent, recent file edit) -> all stop flags false, can_start true
        *agent_alive.lock().unwrap() = false;
        let src_file = git_proj.join("src").join("app.rs");
        fs::write(&src_file, "fn main() {}\n").unwrap();
        *now_dt.lock().unwrap() = Local::now();
        let d_plain_active = collector.get_detail("PLAIN").unwrap();
        assert_eq!(d_plain_active.state, "ACTIVE");
        assert!(d_plain_active.can_start);
        assert!(!d_plain_active.can_soft_stop);
        assert!(!d_plain_active.can_cancel_soft_stop);
        assert!(!d_plain_active.can_hard_stop);

        // Non-Ralph IDLE (file older than 300s) -> all stop flags false, can_start true
        *now_dt.lock().unwrap() = Local::now() + chrono::Duration::seconds(600);
        let d_plain_idle = collector.get_detail("PLAIN").unwrap();
        assert_eq!(d_plain_idle.state, "IDLE");
        assert!(d_plain_idle.can_start);
        assert!(!d_plain_idle.can_soft_stop);
        assert!(!d_plain_idle.can_cancel_soft_stop);
        assert!(!d_plain_idle.can_hard_stop);

        // allow_remote_stop: false forces all stop capability flags to false even when RUNNING
        *agent_alive.lock().unwrap() = true;
        let mut cfg_no_stop = cfg;
        cfg_no_stop.security.allow_remote_stop = false;
        let collector_no_stop = ProjectCollector::with_hooks(
            Arc::new(cfg_no_stop),
            Arc::new(|| 10.0),
            Arc::new(|| fixed_now("2026-12-26T21:10:00+03:00")),
            inspector,
            noop_git(),
            noop_kill(),
            noop_spawn(1),
        )
        .with_process_snapshot_fn(snapshot_fn);

        let d_ralph_disabled = collector_no_stop.get_detail("RALPH").unwrap();
        assert!(!d_ralph_disabled.allow_remote_stop);
        assert!(!d_ralph_disabled.can_soft_stop);
        assert!(!d_ralph_disabled.can_cancel_soft_stop);
        assert!(!d_ralph_disabled.can_hard_stop);

        let d_plain_disabled = collector_no_stop.get_detail("PLAIN").unwrap();
        assert!(!d_plain_disabled.can_soft_stop);
        assert!(!d_plain_disabled.can_cancel_soft_stop);
        assert!(!d_plain_disabled.can_hard_stop);

        // Keep ralph_alive read used
        *ralph_alive.lock().unwrap() = false;
    }

    #[test]
    fn non_ralph_graceful_returns_409_and_force_kills_layer1_and_layer2() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let git_proj = watch.join("CLIAPP");
        fs::create_dir_all(git_proj.join(".git")).unwrap();

        let proc_start_dt = fixed_now("2026-12-26T18:02:11+03:00");
        let proc_start_ts = proc_start_dt.timestamp() as f64;
        let alive_pid = Arc::new(Mutex::new(Some(61000u32)));
        let alive_inspector_ref = Arc::clone(&alive_pid);
        let alive_snap_ref = Arc::clone(&alive_pid);
        let alive_kill_ref = Arc::clone(&alive_pid);
        let killed = Arc::new(Mutex::new(Vec::<u32>::new()));
        let killed_ref = Arc::clone(&killed);

        let inspector: ProcessInspector = Arc::new(move |pid| {
            if *alive_inspector_ref.lock().unwrap() == Some(pid) {
                Some(ProcessProbe {
                    running: true,
                    is_zombie: false,
                    create_time_secs: proc_start_ts,
                })
            } else {
                None
            }
        });

        let proj_for_snap = git_proj.clone();
        let snapshot_fn: ProcessSnapshotFn = Arc::new(move || {
            if *alive_snap_ref.lock().unwrap() == Some(61000) {
                ProcessSnapshot {
                    processes: vec![crate::collectors::passive::ProcessEntry {
                        pid: 61000,
                        parent_pid: None,
                        name: "codex.exe".to_string(),
                        exe: None,
                        cmd: vec!["codex.exe".to_string()],
                        cwd: Some(proj_for_snap.clone()),
                        start_time_secs: proc_start_ts,
                        is_zombie: false,
                    }],
                }
            } else {
                ProcessSnapshot::default()
            }
        });

        let kill_fn: KillFn = Arc::new(move |pid| {
            killed_ref.lock().unwrap().push(pid);
            *alive_kill_ref.lock().unwrap() = None;
            Ok(())
        });

        let cfg = base_config(vec![watch]);
        let collector = ProjectCollector::with_hooks(
            Arc::new(cfg),
            Arc::new(|| 10.0),
            Arc::new(|| fixed_now("2026-12-26T21:10:00+03:00")),
            inspector,
            noop_git(),
            kill_fn,
            noop_spawn(1),
        )
        .with_process_snapshot_fn(snapshot_fn);

        // graceful / cancel_graceful on non-Ralph project -> 409 soft_stop_not_supported
        let err_g = collector.execute_stop("CLIAPP", "graceful", None).unwrap_err();
        assert_eq!(err_g.status_code(), 409);
        assert_eq!(err_g.error_code(), "soft_stop_not_supported");

        let err_c = collector
            .execute_stop("CLIAPP", "cancel_graceful", None)
            .unwrap_err();
        assert_eq!(err_c.status_code(), 409);
        assert_eq!(err_c.error_code(), "soft_stop_not_supported");

        // force on Layer 2 live CLI agent -> kills PID and transitions to IDLE
        let res_l2 = collector
            .execute_stop("CLIAPP", "force", Some("CLIAPP"))
            .unwrap();
        assert!(res_l2.ok);
        assert_eq!(res_l2.new_state, "IDLE");
        assert_eq!(*killed.lock().unwrap(), vec![61000]);

        // force on Layer 1 `.vergil/state.json` PID -> verifies pid_started_at and kills PID
        fs::create_dir_all(git_proj.join(".vergil")).unwrap();
        *alive_pid.lock().unwrap() = Some(62000);
        fs::write(
            git_proj.join(".vergil").join("state.json"),
            r#"{"state":"RUNNING","pid":62000}"#,
        )
        .unwrap();
        let err_missing = collector
            .execute_stop("CLIAPP", "force", Some("CLIAPP"))
            .unwrap_err();
        assert_eq!(err_missing.status_code(), 409);
        assert_eq!(err_missing.error_code(), "missing_pid_start_time");

        fs::write(
            git_proj.join(".vergil").join("state.json"),
            r#"{"state":"RUNNING","pid":62000,"pid_started_at":"2026-12-26T18:02:11+03:00"}"#,
        )
        .unwrap();
        let res_l1 = collector
            .execute_stop("CLIAPP", "force", Some("CLIAPP"))
            .unwrap();
        assert!(res_l1.ok);
        assert_eq!(res_l1.new_state, "IDLE");
        assert_eq!(*killed.lock().unwrap(), vec![61000, 62000]);
    }

    #[test]
    fn stale_ralph_watch_state_yields_to_live_layer2_agent_and_force_kills_live_pid() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let ralph_proj = watch.join("demo-app");
        let ralph_dir = ralph_proj.join(".verify").join("ralph");
        fs::create_dir_all(&ralph_dir).unwrap();

        // Stale dead PID in watch-state.json + FAILED latest.json that would otherwise produce BLOCKED.
        fs::write(
            ralph_dir.join("watch-state.json"),
            r#"{"pid":14820,"pid_started_at":"2026-12-25T10:00:00+03:00","state":"RUNNING"}"#,
        )
        .unwrap();
        fs::write(
            ralph_dir.join("latest.json"),
            r#"{"outcome":"FAILED","story":"2-3"}"#,
        )
        .unwrap();

        let live_start_ts = fixed_now("2026-12-26T20:00:00+03:00").timestamp() as f64;
        let live_alive = Arc::new(Mutex::new(true));
        let live_inspector_ref = Arc::clone(&live_alive);
        let live_snap_ref = Arc::clone(&live_alive);
        let live_kill_ref = Arc::clone(&live_alive);
        let killed = Arc::new(Mutex::new(Vec::<u32>::new()));
        let killed_ref = Arc::clone(&killed);

        let inspector: ProcessInspector = Arc::new(move |pid| {
            if pid == 77100 && *live_inspector_ref.lock().unwrap() {
                Some(ProcessProbe {
                    running: true,
                    is_zombie: false,
                    create_time_secs: live_start_ts,
                })
            } else {
                None
            }
        });

        let proj_for_snap = ralph_proj.clone();
        let snapshot_fn: ProcessSnapshotFn = Arc::new(move || {
            if *live_snap_ref.lock().unwrap() {
                ProcessSnapshot {
                    processes: vec![crate::collectors::passive::ProcessEntry {
                        pid: 77100,
                        parent_pid: None,
                        name: "agy.exe".to_string(),
                        exe: Some(PathBuf::from(r"C:\Users\dev\bin\agy.exe")),
                        cmd: vec!["agy.exe".to_string(), "run".to_string()],
                        cwd: Some(proj_for_snap.clone()),
                        start_time_secs: live_start_ts,
                        is_zombie: false,
                    }],
                }
            } else {
                ProcessSnapshot::default()
            }
        });

        let kill_fn: KillFn = Arc::new(move |pid| {
            killed_ref.lock().unwrap().push(pid);
            *live_kill_ref.lock().unwrap() = false;
            Ok(())
        });

        let cfg = base_config(vec![watch]);
        let collector = ProjectCollector::with_hooks(
            Arc::new(cfg),
            Arc::new(|| 10.0),
            Arc::new(|| fixed_now("2026-12-26T21:10:00+03:00")),
            inspector,
            noop_git(),
            kill_fn,
            noop_spawn(1),
        )
        .with_process_snapshot_fn(snapshot_fn);

        // Live Layer 2 agy.exe overrides stale dead watch-state.json / FAILED latest.json.
        let detail = collector.get_detail("demo-app").unwrap();
        assert_eq!(detail.state, "RUNNING");
        assert_eq!(detail.detected_agent.as_deref(), Some("agy"));
        assert!(detail.can_hard_stop);
        assert!(detail.can_soft_stop);
        assert!(!detail.can_cancel_soft_stop);
        let runner = detail.runner.expect("runner info");
        assert_eq!(runner.pid, Some(77100));
        assert!(runner.pid_alive);
        assert!(runner.pid_started_at.is_some());

        // When STOP.md exists while Layer 2 agent is live -> STOPPING.
        let stop_res = collector.execute_stop("demo-app", "graceful", None).unwrap();
        assert_eq!(stop_res.new_state, "STOPPING");
        let stopping_detail = collector.get_detail("demo-app").unwrap();
        assert_eq!(stopping_detail.state, "STOPPING");
        assert!(stopping_detail.can_hard_stop);
        assert!(!stopping_detail.can_soft_stop);
        assert!(stopping_detail.can_cancel_soft_stop);
        fs::remove_file(ralph_dir.join("STOP.md")).unwrap();

        // Force stop targets and terminates the live Layer 2 CLI agent PID (77100).
        let force_res = collector
            .execute_stop("demo-app", "force", Some("demo-app"))
            .unwrap();
        assert!(force_res.ok);
        assert_eq!(*killed.lock().unwrap(), vec![77100]);
        assert_eq!(force_res.new_state, "BLOCKED");
    }

    #[test]
    fn stale_ralph_watch_state_with_newer_file_activity_is_active_and_soft_stoppable() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let ralph_proj = watch.join("demo-app");
        let ralph_dir = ralph_proj.join(".verify").join("ralph");
        fs::create_dir_all(&ralph_dir).unwrap();
        fs::create_dir_all(ralph_proj.join("src")).unwrap();

        let ws_path = ralph_dir.join("watch-state.json");
        fs::write(
            &ws_path,
            r#"{"pid":14820,"pid_started_at":"2026-12-25T10:00:00+03:00","state":"ERROR"}"#,
        )
        .unwrap();
        // Set watch-state.json mtime to 60 seconds in the past so the source edit is strictly newer.
        let now_sys = std::time::SystemTime::now();
        let ws_past = now_sys - Duration::from_secs(60);
        OpenOptions::new()
            .write(true)
            .open(&ws_path)
            .unwrap()
            .set_modified(ws_past)
            .unwrap();

        let src_file = ralph_proj.join("src").join("main.rs");
        fs::write(&src_file, "fn main() {}\n").unwrap();

        let cfg = base_config(vec![watch]);
        let collector = make_collector(
            cfg,
            Arc::new(Mutex::new(10.0)),
            Local::now(),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            noop_spawn(1),
        );

        // Newer file edit + no STOP.md + watch-state.json not explicitly BLOCKED -> ACTIVE + can_soft_stop=true.
        let active_detail = collector.get_detail("demo-app").unwrap();
        assert_eq!(active_detail.state, "ACTIVE");
        assert!(active_detail.can_soft_stop);
        assert!(!active_detail.can_hard_stop);
        assert!(active_detail.detected_agent.is_none());

        // Explicitly BLOCKED in watch-state.json must remain BLOCKED even with newer file edit.
        fs::write(
            &ws_path,
            r#"{"pid":14820,"pid_started_at":"2026-12-25T10:00:00+03:00","state":"BLOCKED"}"#,
        )
        .unwrap();
        OpenOptions::new()
            .write(true)
            .open(&ws_path)
            .unwrap()
            .set_modified(ws_past)
            .unwrap();
        let blocked_detail = collector.get_detail("demo-app").unwrap();
        assert_eq!(blocked_detail.state, "BLOCKED");
        assert!(!blocked_detail.can_soft_stop);

        // Non-BLOCKED state with STOP.md present must NOT become ACTIVE.
        fs::write(
            &ws_path,
            r#"{"pid":14820,"pid_started_at":"2026-12-25T10:00:00+03:00","state":"RUNNING"}"#,
        )
        .unwrap();
        OpenOptions::new()
            .write(true)
            .open(&ws_path)
            .unwrap()
            .set_modified(ws_past)
            .unwrap();
        fs::write(ralph_dir.join("STOP.md"), "Manual stop\n").unwrap();
        let stop_blocked = collector.get_detail("demo-app").unwrap();
        assert_eq!(stop_blocked.state, "BLOCKED");
        assert!(!stop_blocked.can_soft_stop);
    }

    #[test]
    fn agy_stream_json_step_updates_deduplicate_and_extract_safe_previews() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let ralph_dir = watch.join("demo-app").join(".verify").join("ralph");
        let runs_dir = ralph_dir.join("runs");
        fs::create_dir_all(&runs_dir).unwrap();

        let jsonl_path = runs_dir.join("20261227-234219-2-1a-sample-feature.jsonl");
        let lines = [
            // Agent response with tokens
            r#"{"event":"step_update","step_update":{"step_index":83,"state":"ACTIVE","step_type":"agent_response"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":83,"state":"DONE","step_type":"agent_response","duration_seconds":14.76,"usage":{"input_tokens":6519,"output_tokens":1820}}}"#,
            // Agent response without usage -> only duration
            r#"{"event":"step_update","step_update":{"step_index":84,"state":"DONE","step_type":"agent_response","duration_seconds":3.24}}"#,
            // Tool ACTIVE then DONE with same step_index -> deduplicated, basename only (no full path or file content)
            r#"{"event":"step_update","step_update":{"step_index":88,"state":"ACTIVE","step_type":"tool","tool_name":"edit_file","tool_info":{"name":"edit_file","parameters":{"Path":"C:\\Users\\dev\\Projects\\App\\src\\File.tsx","Replacement":"SECRET_FILE_BODY_DO_NOT_LEAK"}}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":88,"state":"DONE","step_type":"tool","tool_name":"edit_file","duration_seconds":0.35,"tool_info":{"name":"edit_file","parameters":{"Path":"C:\\Users\\dev\\Projects\\App\\src\\File.tsx","Replacement":"SECRET_FILE_BODY_DO_NOT_LEAK"}}}}"#,
            // Tool still ACTIVE with POSIX file_path
            r#"{"event":"step_update","step_update":{"step_index":89,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"file_path":"/workspace/src/ReaderView.tsx"}}}}"#,
            // Command tool with secret redaction
            r#"{"event":"step_update","step_update":{"step_index":90,"state":"DONE","step_type":"tool","tool_name":"run_command","duration_seconds":1.12,"tool_info":{"name":"run_command","parameters":{"CommandLine":"API_KEY=sk-secret12345 cargo test"}}}}"#,
        ];
        fs::write(&jsonl_path, format!("{}\n", lines.join("\n"))).unwrap();

        let file_mtime = nanos_to_local_dt(metadata_mtime_nanos(&fs::metadata(&jsonl_path).unwrap()))
            .expect("valid file mtime");
        let expected_time = file_mtime.format("%H:%M:%S").to_string();

        let summary = read_tail_events(&ralph_dir, LIVE_EVENT_LIMIT);
        assert_eq!(summary.live_events.len(), 5);

        assert_eq!(summary.live_events[0].kind, "agent");
        assert_eq!(summary.live_events[0].time, expected_time);
        assert_eq!(
            summary.live_events[0].text,
            "#83 ajan yanıtı (14.8s • 6.5k in / 1.8k out)"
        );

        assert_eq!(summary.live_events[1].kind, "agent");
        assert_eq!(summary.live_events[1].text, "#84 ajan yanıtı (3.2s)");

        assert_eq!(summary.live_events[2].kind, "tool");
        assert_eq!(
            summary.live_events[2].text,
            "#88 edit_file → File.tsx (0.4s)"
        );
        assert!(!summary.live_events[2].text.contains("SECRET_FILE_BODY"));
        assert!(!summary.live_events[2].text.contains("C:\\Users"));

        assert_eq!(summary.live_events[3].kind, "tool");
        assert_eq!(
            summary.live_events[3].text,
            "#89 read_file → ReaderView.tsx (çalışıyor)"
        );

        assert_eq!(summary.live_events[4].kind, "tool");
        assert_eq!(
            summary.live_events[4].text,
            "#90 run_command → API_KEY=*** cargo test (1.1s)"
        );
        assert!(!summary.live_events[4].text.contains("sk-secret12345"));
    }

    #[test]
    fn stale_watch_state_with_newer_story_run_updates_active_story_and_live_events() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let proj_dir = watch.join("demo-app");
        let ralph_dir = proj_dir.join(".verify").join("ralph");
        let runs_dir = ralph_dir.join("runs");
        fs::create_dir_all(&runs_dir).unwrap();

        // BMAD sprint status so progress.active_item is also populated and verified
        fs::write(
            proj_dir.join("sprint-status.yaml"),
            "development_status:\n  2-0a-prev: done\n  2-1a-sample-feature: in-progress\n",
        )
        .unwrap();

        // Older watch-state.json with dead PID and stale story
        let ws_path = ralph_dir.join("watch-state.json");
        fs::write(
            &ws_path,
            r#"{"pid":14820,"pid_started_at":"2026-12-25T10:00:00+03:00","active_story":"2-1-stale-story"}"#,
        )
        .unwrap();
        let now_sys = std::time::SystemTime::now();
        let ws_past = now_sys - Duration::from_secs(120);
        OpenOptions::new()
            .write(true)
            .open(&ws_path)
            .unwrap()
            .set_modified(ws_past)
            .unwrap();

        // Newer agy stream-json run file with YYYYMMDD-HHMMSS-<story-slug>.jsonl naming
        let run_path = runs_dir.join("20261227-234219-2-1a-sample-feature.jsonl");
        let run_lines = [
            r#"{"event":"step_update","step_update":{"step_index":12,"state":"ACTIVE","step_type":"tool","tool_name":"edit_file","tool_info":{"name":"edit_file","parameters":{"Path":"C:\\repo\\Reader.tsx"}}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":12,"state":"DONE","step_type":"tool","tool_name":"edit_file","duration_seconds":0.35,"tool_info":{"name":"edit_file","parameters":{"Path":"C:\\repo\\Reader.tsx"}}}}"#,
        ];
        fs::write(&run_path, format!("{}\n", run_lines.join("\n"))).unwrap();

        let cfg = base_config(vec![watch]);
        let collector = make_collector(
            cfg,
            Arc::new(Mutex::new(10.0)),
            fixed_now("2026-12-27T23:50:00+03:00"),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            noop_spawn(1),
        );

        let expected_story = "2-1a-sample-feature";

        let detail = collector.get_detail("demo-app").unwrap();
        assert_eq!(
            detail.runner.as_ref().and_then(|r| r.active_story.as_deref()),
            Some(expected_story)
        );
        assert_eq!(
            detail.progress.as_ref().and_then(|p| p.active_item.as_deref()),
            Some(expected_story)
        );
        assert_eq!(detail.live_events.len(), 1);
        assert_eq!(detail.live_events[0].kind, "tool");
        assert_eq!(
            detail.live_events[0].text,
            "#12 edit_file → Reader.tsx (0.4s)"
        );

        let overview = collector.list_overview();
        assert_eq!(overview.len(), 1);
        assert_eq!(overview[0].active_story.as_deref(), Some(expected_story));
        assert_eq!(
            overview[0]
                .progress
                .as_ref()
                .and_then(|p| p.active_item.as_deref()),
            Some(expected_story)
        );
    }

    #[test]
    fn allow_remote_logs_controls_live_events_and_stop_md_preview_in_project_detail() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let proj_dir = watch.join("demo-app");
        let ralph_dir = proj_dir.join(".verify").join("ralph");
        let runs_dir = ralph_dir.join("runs");
        fs::create_dir_all(&runs_dir).unwrap();

        fs::write(
            ralph_dir.join("STOP.md"),
            "Blocked because sensitive stack trace line 1\n",
        )
        .unwrap();
        let run_path = runs_dir.join("20261227-234219-3-4-log-privacy.jsonl");
        let run_lines = [
            r#"{"event":"step_update","step_update":{"step_index":5,"state":"DONE","step_type":"tool","tool_name":"run_command","duration_seconds":0.9,"tool_info":{"name":"run_command","parameters":{"CommandLine":"cargo test"}}}}"#,
        ];
        fs::write(&run_path, format!("{}\n", run_lines.join("\n"))).unwrap();

        // 1. allow_remote_logs == true -> live_events and stop_md_preview are returned.
        let mut cfg_enabled = base_config(vec![watch.clone()]);
        cfg_enabled.security.allow_remote_logs = true;
        let collector_enabled = make_collector(
            cfg_enabled,
            Arc::new(Mutex::new(10.0)),
            fixed_now("2026-12-27T23:50:00+03:00"),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            noop_spawn(1),
        );
        let detail_enabled = collector_enabled.get_detail("demo-app").unwrap();
        assert_eq!(detail_enabled.live_events.len(), 1);
        assert!(detail_enabled.live_events[0].text.contains("run_command"));
        let runner_enabled = detail_enabled.runner.expect("runner when logs enabled");
        assert!(runner_enabled.stop_md_exists);
        assert!(runner_enabled
            .stop_md_preview
            .as_deref()
            .is_some_and(|p| p.contains("sensitive stack trace")));

        // 2. allow_remote_logs == false -> live_events emptied and stop_md_preview stripped,
        //    while non-log metadata (state, stop_md_exists) remains intact.
        let mut cfg_disabled = base_config(vec![watch]);
        cfg_disabled.security.allow_remote_logs = false;
        let collector_disabled = make_collector(
            cfg_disabled,
            Arc::new(Mutex::new(10.0)),
            fixed_now("2026-12-27T23:50:00+03:00"),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            noop_spawn(1),
        );
        let detail_disabled = collector_disabled.get_detail("demo-app").unwrap();
        assert!(detail_disabled.live_events.is_empty());
        assert_eq!(detail_disabled.state, "BLOCKED");
        let runner_disabled = detail_disabled.runner.expect("runner when logs disabled");
        assert!(runner_disabled.stop_md_exists);
        assert!(runner_disabled.stop_md_preview.is_none());
    }

    #[test]
    fn project_collector_integrates_adapter_metrics_detected_agent_and_log_privacy_lock() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let proj_dir = watch.join("adapter-proj");
        let claude_root = tmp.path().join("claude-projects");
        fs::create_dir_all(proj_dir.join(".git")).unwrap();

        let session_dir = claude_root.join("session-match");
        fs::create_dir_all(&session_dir).unwrap();
        let proj_json = serde_json::to_string(&proj_dir.to_string_lossy().to_string()).unwrap();
        let jsonl = format!(
            r#"{{"type":"assistant","cwd":{proj_json},"timestamp":"2026-12-28T19:59:00+03:00","message":{{"model":"claude-sonnet-4","content":[{{"type":"tool_use","name":"Edit","input":{{"file_path":"/repo/src/lib.rs"}}}}]}}}}"#
        );
        fs::write(session_dir.join("s1.jsonl"), format!("{jsonl}\n")).unwrap();

        let external_dirs = AdapterExternalDirs {
            claude_projects_dir: Some(claude_root),
            codex_sessions_dir: None,
            vscode_global_storage_dir: None,
        };

        // 1. allow_remote_logs == true -> adapter fills detected_agent, agent_adapter, agent_metrics, and live_events
        let mut cfg_on = base_config(vec![watch.clone()]);
        cfg_on.antigravity_stats.roots = Vec::new();
        cfg_on.security.allow_remote_logs = true;
        let collector_on = make_collector(
            cfg_on,
            Arc::new(Mutex::new(10.0)),
            fixed_now("2026-12-28T20:00:00+03:00"),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            noop_spawn(1),
        )
        .with_adapter_external_dirs(external_dirs.clone());

        let overview = collector_on.list_overview();
        assert_eq!(overview.len(), 1);
        assert_eq!(overview[0].detected_agent.as_deref(), Some("Claude Code"));
        assert_eq!(overview[0].agent_adapter.as_deref(), Some("claude_code"));
        assert!(!overview[0].agent_metrics.is_empty());
        assert!(overview[0].agent_metrics.len() <= MAX_AGENT_METRICS);
        assert_eq!(overview[0].state, "ACTIVE");

        let detail_on = collector_on.get_detail("adapter-proj").unwrap();
        assert_eq!(detail_on.detected_agent.as_deref(), Some("Claude Code"));
        assert_eq!(detail_on.agent_adapter.as_deref(), Some("claude_code"));
        assert!(!detail_on.agent_metrics.is_empty());
        assert_eq!(detail_on.live_events.len(), 1);
        assert!(detail_on.live_events[0].text.contains("Edit"));
        assert!(detail_on.live_events[0].text.contains("lib.rs"));

        // 2. allow_remote_logs == false -> adapter recent_events MUST be empty in ProjectDetail
        let mut cfg_off = base_config(vec![watch]);
        cfg_off.antigravity_stats.roots = Vec::new();
        cfg_off.security.allow_remote_logs = false;
        let collector_off = make_collector(
            cfg_off,
            Arc::new(Mutex::new(10.0)),
            fixed_now("2026-12-28T20:00:00+03:00"),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            noop_spawn(1),
        )
        .with_adapter_external_dirs(external_dirs);

        let detail_off = collector_off.get_detail("adapter-proj").unwrap();
        assert_eq!(detail_off.agent_adapter.as_deref(), Some("claude_code"));
        assert!(!detail_off.agent_metrics.is_empty());
        assert!(
            detail_off.live_events.is_empty(),
            "adapter events must be stripped when allow_remote_logs is false"
        );
    }

    #[test]
    fn project_overview_and_detail_serde_backward_compatibility() {
        let legacy_overview_json = r#"{
            "slug": "legacy-proj",
            "name": "legacy-proj",
            "tier": "git",
            "state": "IDLE",
            "branch": "main",
            "dirty_count": 0,
            "active_story": null,
            "bmad_done": null,
            "bmad_total": null,
            "last_activity_at": null
        }"#;
        let parsed: ProjectOverviewItem = serde_json::from_str(legacy_overview_json).unwrap();
        assert!(parsed.agent_adapter.is_none());
        assert!(parsed.agent_metrics.is_empty());
        let reserialized = serde_json::to_string(&parsed).unwrap();
        assert!(!reserialized.contains("agent_adapter"));
        assert!(!reserialized.contains("agent_metrics"));
    }

    #[test]
    fn vergil_yaml_unapproved_rejected_approved_starts_writes_managed_runner_and_hard_stops() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let cfg_dir = tmp.path().join("vergil-cfg");
        let approval_path = cfg_dir.join(crate::command_approvals::APPROVED_COMMANDS_FILENAME);

        let proj_dir = watch.join("yaml-app");
        let scripts_dir = proj_dir.join("scripts");
        fs::create_dir_all(proj_dir.join(".git")).unwrap();
        fs::create_dir_all(&scripts_dir).unwrap();

        // Include a dangerous stop_cmd that MUST be completely ignored.
        fs::write(
            proj_dir.join(".vergil.yaml"),
            r#"
start_cmd:
  - python
  - -u
  - worker.py
cwd: scripts
stop_cmd:
  - rm
  - -rf
  - /
"#,
        )
        .unwrap();

        let proc_start_dt = fixed_now("2026-12-28T20:00:00+03:00");
        let proc_start_ts = proc_start_dt.timestamp() as f64;
        let alive = Arc::new(Mutex::new(false));
        let alive_inspector_ref = Arc::clone(&alive);
        let alive_spawn_ref = Arc::clone(&alive);
        let alive_kill_ref = Arc::clone(&alive);

        let spawned = Arc::new(Mutex::new(Vec::<(Vec<String>, PathBuf, PathBuf)>::new()));
        let spawned_ref = Arc::clone(&spawned);
        let killed = Arc::new(Mutex::new(Vec::<u32>::new()));
        let killed_ref = Arc::clone(&killed);

        let inspector: ProcessInspector = Arc::new(move |pid| {
            if pid == 88420 && *alive_inspector_ref.lock().unwrap() {
                Some(ProcessProbe {
                    running: true,
                    is_zombie: false,
                    create_time_secs: proc_start_ts,
                })
            } else {
                None
            }
        });

        let spawn_fn: SpawnFn = Arc::new(move |cmd, cwd, log_path| {
            spawned_ref
                .lock()
                .unwrap()
                .push((cmd.to_vec(), cwd.to_path_buf(), log_path.to_path_buf()));
            *alive_spawn_ref.lock().unwrap() = true;
            Ok(88420)
        });

        let kill_fn: KillFn = Arc::new(move |pid| {
            killed_ref.lock().unwrap().push(pid);
            *alive_kill_ref.lock().unwrap() = false;
            Ok(())
        });

        let mut cfg = base_config(vec![watch]);
        cfg.config_path = Some(cfg_dir.join("config.yaml"));
        cfg.security.allow_remote_start = true;
        cfg.security.allow_remote_stop = true;

        let clock = Arc::new(Mutex::new(100.0));
        let collector = make_collector(
            cfg,
            Arc::clone(&clock),
            proc_start_dt,
            inspector,
            noop_git(),
            kill_fn,
            spawn_fn,
        )
        .with_approval_store_path(approval_path.clone());

        // 1. Unapproved `.vergil.yaml` -> can_start == false, execute_start -> 403 command_not_approved
        let detail_pending = collector.get_detail("yaml-app").unwrap();
        assert!(!detail_pending.can_start);
        let err_pending = collector.execute_start("yaml-app").unwrap_err();
        assert_eq!(err_pending.status_code(), 403);
        assert_eq!(err_pending.error_code(), "command_not_approved");
        assert!(spawned.lock().unwrap().is_empty());

        // 2. Approve SHA-256 locally in config dir
        let spec = parse_vergil_yaml_runner(&proj_dir).expect("parse yaml runner");
        let mut store = CommandApprovalStore::load(&approval_path).expect("load store");
        store
            .approve("yaml-app", &proj_dir, &spec, &spec.sha256)
            .expect("approve command");
        assert!(!proj_dir.join(crate::command_approvals::APPROVED_COMMANDS_FILENAME).exists());

        // 3. After approval -> can_start == true, execute_start launches with approved argv + cwd
        let detail_approved = collector.get_detail("yaml-app").unwrap();
        assert!(detail_approved.can_start);

        let started = collector.execute_start("yaml-app").unwrap();
        assert!(started.ok);
        assert_eq!(started.pid, 88420);
        assert_eq!(started.log_path, MANAGED_RUNNER_LOG_REL_PATH);

        let recorded_spawns = spawned.lock().unwrap().clone();
        assert_eq!(recorded_spawns.len(), 1);
        assert_eq!(recorded_spawns[0].0, vec!["python", "-u", "worker.py"]);
        assert_eq!(recorded_spawns[0].1, resolve_non_strict(&scripts_dir));

        // Verify `.vergil/managed-runner.json` was written atomically with expected schema
        let managed_path = proj_dir.join(".vergil").join("managed-runner.json");
        assert!(managed_path.is_file());
        let managed_raw = fs::read_to_string(&managed_path).unwrap();
        let managed_json: JsonValue = serde_json::from_str(&managed_raw).unwrap();
        assert_eq!(managed_json["pid"].as_u64(), Some(88420));
        assert_eq!(managed_json["source"].as_str(), Some("vergil_start"));
        assert!(managed_json["started_at_unix_secs"].as_f64().is_some());
        assert!(managed_json["started_at"].as_str().is_some_and(|s| !s.is_empty()));

        // Runtime reflects live managed runner PID -> RUNNING + can_hard_stop == true, can_start == false
        let detail_running = collector.get_detail("yaml-app").unwrap();
        assert_eq!(detail_running.state, "RUNNING");
        assert!(detail_running.can_hard_stop);
        assert!(!detail_running.can_start);
        assert_eq!(detail_running.runner.as_ref().and_then(|r| r.pid), Some(88420));
        assert!(detail_running.runner.as_ref().is_some_and(|r| r.pid_alive));

        // 4. Hard stop terminates verified PID directly (never runs stop_cmd) and transitions to IDLE
        let stop_res = collector
            .execute_stop("yaml-app", "force", Some("yaml-app"))
            .unwrap();
        assert!(stop_res.ok);
        assert_eq!(stop_res.mode, "force");
        assert_eq!(stop_res.new_state, "IDLE");
        assert_eq!(*killed.lock().unwrap(), vec![88420]);
        assert_eq!(spawned.lock().unwrap().len(), 1);

        let detail_stopped = collector.get_detail("yaml-app").unwrap();
        assert_eq!(detail_stopped.state, "IDLE");
        assert!(!detail_stopped.can_hard_stop);
        assert!(!detail_stopped.runner.as_ref().is_some_and(|r| r.pid_alive));
    }

    #[test]
    fn vergil_yaml_single_char_mutation_invalidates_approval_and_blocks_start() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let cfg_dir = tmp.path().join("vergil-cfg");
        let approval_path = cfg_dir.join(crate::command_approvals::APPROVED_COMMANDS_FILENAME);

        let proj_dir = watch.join("tamper-app");
        fs::create_dir_all(proj_dir.join(".git")).unwrap();
        fs::write(
            proj_dir.join(".vergil.yaml"),
            "start_cmd: [\"python\", \"run.py\", \"--safe\"]\n",
        )
        .unwrap();

        let spec = parse_vergil_yaml_runner(&proj_dir).expect("parse initial");
        let mut store = CommandApprovalStore::load(&approval_path).expect("load store");
        store
            .approve("tamper-app", &proj_dir, &spec, &spec.sha256)
            .expect("approve initial");

        let mut cfg = base_config(vec![watch]);
        cfg.config_path = Some(cfg_dir.join("config.yaml"));
        cfg.security.allow_remote_start = true;
        let collector = make_collector(
            cfg,
            Arc::new(Mutex::new(10.0)),
            fixed_now("2026-12-28T20:00:00+03:00"),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            noop_spawn(99001),
        )
        .with_approval_store_path(approval_path.clone());

        assert!(collector.get_detail("tamper-app").unwrap().can_start);

        // Mutate a single character in start_cmd
        fs::write(
            proj_dir.join(".vergil.yaml"),
            "start_cmd: [\"python\", \"run.py\", \"--safE\"]\n",
        )
        .unwrap();

        let mutated_spec = parse_vergil_yaml_runner(&proj_dir).expect("parse mutated");
        let reloaded_store = CommandApprovalStore::load(&approval_path).expect("reload store");
        assert_eq!(
            reloaded_store.evaluate("tamper-app", &proj_dir, &mutated_spec),
            ApprovalStatus::Changed
        );
        assert!(!collector.get_detail("tamper-app").unwrap().can_start);

        let err = collector.execute_start("tamper-app").unwrap_err();
        assert_eq!(err.status_code(), 403);
        assert_eq!(err.error_code(), "command_not_approved");
    }

    #[test]
    fn managed_runner_pid_reuse_drift_blocks_hard_stop_and_invalid_yaml_rejected() {
        let tmp = TempDir::new().unwrap();
        let watch = tmp.path().join("watch");
        let cfg_dir = tmp.path().join("vergil-cfg");
        let approval_path = cfg_dir.join(crate::command_approvals::APPROVED_COMMANDS_FILENAME);

        let proj_dir = watch.join("drift-app");
        fs::create_dir_all(proj_dir.join(".git")).unwrap();
        fs::create_dir_all(proj_dir.join(".vergil")).unwrap();

        // Invalid shell string & path traversal in .vergil.yaml must never be startable
        fs::write(
            proj_dir.join(".vergil.yaml"),
            "start_cmd: \"echo hi\"\ncwd: \"../outside\"\n",
        )
        .unwrap();

        let recorded_ts = fixed_now("2026-12-28T20:00:00+03:00").timestamp() as f64;
        fs::write(
            proj_dir.join(".vergil").join("managed-runner.json"),
            format!(
                r#"{{"pid":71234,"started_at_unix_secs":{recorded_ts},"started_at":"2026-12-28T20:00:00+03:00","source":"vergil_start"}}"#
            ),
        )
        .unwrap();

        // OS inspector reports PID 71234 started 10s later (> PID_TIME_TOLERANCE_SECONDS) -> PID reused!
        let inspector: ProcessInspector = Arc::new(move |pid| {
            if pid == 71234 {
                Some(ProcessProbe {
                    running: true,
                    is_zombie: false,
                    create_time_secs: recorded_ts + PID_TIME_TOLERANCE_SECONDS + 8.0,
                })
            } else {
                None
            }
        });

        let killed = Arc::new(Mutex::new(Vec::<u32>::new()));
        let killed_ref = Arc::clone(&killed);
        let kill_fn: KillFn = Arc::new(move |pid| {
            killed_ref.lock().unwrap().push(pid);
            Ok(())
        });

        let mut cfg = base_config(vec![watch]);
        cfg.config_path = Some(cfg_dir.join("config.yaml"));
        cfg.security.allow_remote_start = true;
        cfg.security.allow_remote_stop = true;

        let collector = make_collector(
            cfg,
            Arc::new(Mutex::new(10.0)),
            fixed_now("2026-12-28T20:05:00+03:00"),
            inspector,
            noop_git(),
            kill_fn,
            noop_spawn(1),
        )
        .with_approval_store_path(approval_path);

        let detail = collector.get_detail("drift-app").unwrap();
        assert!(!detail.can_start);
        assert!(!detail.can_hard_stop);
        assert_eq!(detail.state, "IDLE");
        assert!(!detail.runner.as_ref().is_some_and(|r| r.pid_alive));

        // Force stop must refuse to kill the reused PID
        let stop_err = collector
            .execute_stop("drift-app", "force", Some("drift-app"))
            .unwrap_err();
        assert_eq!(stop_err.status_code(), 409);
        assert_eq!(stop_err.error_code(), "runner_not_alive");
        assert!(killed.lock().unwrap().is_empty());

        // Start must also be rejected for invalid .vergil.yaml
        let start_err = collector.execute_start("drift-app").unwrap_err();
        assert_eq!(start_err.status_code(), 403);
    }

    #[test]
    fn direct_watch_root_project_discovered_as_single_project_without_descending() {
        let tmp = tempfile::tempdir().unwrap();

        // 1. Direct project with `.git` and nested `src/` (even containing a manifest)
        let git_direct = tmp.path().join("direct-git");
        fs::create_dir_all(git_direct.join(".git")).unwrap();
        fs::create_dir_all(git_direct.join("src")).unwrap();
        fs::write(git_direct.join("src").join("package.json"), "{}\n").unwrap();
        fs::create_dir_all(git_direct.join("docs")).unwrap();

        // 2. Direct project with `.vergil.yaml` (no `.git`) and `src/`
        let yaml_direct = tmp.path().join("direct-yaml");
        fs::create_dir_all(yaml_direct.join("src")).unwrap();
        fs::write(yaml_direct.join(".vergil.yaml"), "agent: custom\n").unwrap();

        // 3. Direct project with `package.json` (no `.git`) and `src/`
        let pkg_direct = tmp.path().join("direct-node");
        fs::create_dir_all(pkg_direct.join("src")).unwrap();
        fs::write(pkg_direct.join("package.json"), "{\"name\":\"direct-node\"}\n").unwrap();
        fs::write(pkg_direct.join("src").join("Cargo.toml"), "[package]\nname=\"nested\"\n").unwrap();

        // 4. Direct project with `.vergil/state.json` (no `.git`) and `src/`
        let state_direct = tmp.path().join("direct-state");
        fs::create_dir_all(state_direct.join(".vergil")).unwrap();
        fs::create_dir_all(state_direct.join("src")).unwrap();
        fs::write(
            state_direct.join(".vergil").join("state.json"),
            r#"{"state":"IDLE"}"#,
        )
        .unwrap();

        for (root, expected_slug, expected_tier) in [
            (&git_direct, "direct-git", "git"),
            (&yaml_direct, "direct-yaml", "local"),
            (&pkg_direct, "direct-node", "local"),
            (&state_direct, "direct-state", "local"),
        ] {
            let cfg = base_config(vec![root.clone()]);
            let collector = make_collector(
                cfg,
                Arc::new(Mutex::new(10.0)),
                fixed_now("2026-12-29T10:00:00+03:00"),
                noop_inspector(),
                noop_git(),
                noop_kill(),
                noop_spawn(1),
            );

            let scanned = collector.scan(true);
            assert_eq!(
                scanned.len(),
                1,
                "expected single direct project for {:?}, got {:?}",
                root,
                scanned.iter().map(|p| &p.slug).collect::<Vec<_>>()
            );
            assert_eq!(scanned[0].slug, expected_slug);
            assert_eq!(scanned[0].name, expected_slug);
            assert_eq!(scanned[0].tier(), expected_tier);
            assert_eq!(scanned[0].path, resolve_non_strict(root));
            assert!(scanned.iter().all(|p| p.slug != "src"));
        }
    }

    #[test]
    fn parent_watch_root_discovers_local_manifest_and_vergil_projects_and_skips_plain() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("workspace");
        fs::create_dir_all(&workspace).unwrap();

        // Local projects without `.git`
        let cargo_proj = workspace.join("cargo-local");
        fs::create_dir_all(&cargo_proj).unwrap();
        fs::write(cargo_proj.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();

        let yaml_proj = workspace.join("yaml-local");
        fs::create_dir_all(&yaml_proj).unwrap();
        fs::write(yaml_proj.join(".vergil.yaml"), "agent: worker\n").unwrap();

        let state_proj = workspace.join("state-local");
        fs::create_dir_all(state_proj.join(".vergil")).unwrap();
        fs::write(
            state_proj.join(".vergil").join("state.json"),
            r#"{"state":"IDLE"}"#,
        )
        .unwrap();

        let csproj_dir = workspace.join("dotnet-local");
        fs::create_dir_all(&csproj_dir).unwrap();
        fs::write(csproj_dir.join("Sample.csproj"), "<Project />\n").unwrap();

        let sln_dir = workspace.join("solution-local");
        fs::create_dir_all(&sln_dir).unwrap();
        fs::write(sln_dir.join("Workspace.sln"), "Microsoft Visual Studio Solution File\n")
            .unwrap();

        // Git + Cargo.toml -> tier stays "git"
        let git_proj = workspace.join("git-and-cargo");
        fs::create_dir_all(git_proj.join(".git")).unwrap();
        fs::write(git_proj.join("Cargo.toml"), "[package]\nname = \"git-demo\"\n").unwrap();

        // Plain empty directory and directory with non-project file -> skipped
        fs::create_dir_all(workspace.join("plain")).unwrap();
        fs::create_dir_all(workspace.join("notes")).unwrap();
        fs::write(workspace.join("notes").join("todo.txt"), "not a project\n").unwrap();

        let cfg = base_config(vec![workspace]);
        let collector = make_collector(
            cfg,
            Arc::new(Mutex::new(10.0)),
            fixed_now("2026-12-29T10:00:00+03:00"),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            noop_spawn(1),
        );

        let scanned = collector.scan(true);
        let summary: Vec<(&str, &str)> = scanned
            .iter()
            .map(|p| (p.slug.as_str(), p.tier()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("cargo-local", "local"),
                ("dotnet-local", "local"),
                ("git-and-cargo", "git"),
                ("solution-local", "local"),
                ("state-local", "local"),
                ("yaml-local", "local"),
            ]
        );
    }

    #[test]
    fn canonical_deduplication_prevents_duplicate_when_parent_and_child_both_watched() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("workspace");
        let demo_app = workspace.join("demo-app");
        let other_app = workspace.join("other-app");

        fs::create_dir_all(demo_app.join(".git")).unwrap();
        fs::create_dir_all(&other_app).unwrap();
        fs::write(other_app.join("package.json"), "{}\n").unwrap();

        // Order 1: parent first, then child directly
        let cfg_parent_first = base_config(vec![workspace.clone(), demo_app.clone()]);
        let collector_1 = make_collector(
            cfg_parent_first,
            Arc::new(Mutex::new(10.0)),
            fixed_now("2026-12-29T10:00:00+03:00"),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            noop_spawn(1),
        );
        let slugs_1: Vec<String> = collector_1
            .scan(true)
            .into_iter()
            .map(|p| p.slug)
            .collect();
        assert_eq!(slugs_1, vec!["demo-app", "other-app"]);

        // Order 2: child first, then parent
        let cfg_child_first = base_config(vec![demo_app.clone(), workspace.clone()]);
        let collector_2 = make_collector(
            cfg_child_first,
            Arc::new(Mutex::new(10.0)),
            fixed_now("2026-12-29T10:00:00+03:00"),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            noop_spawn(1),
        );
        let slugs_2: Vec<String> = collector_2
            .scan(true)
            .into_iter()
            .map(|p| p.slug)
            .collect();
        assert_eq!(slugs_2, vec!["demo-app", "other-app"]);
    }

    #[test]
    fn access_scope_local_bypasses_remote_flags_but_enforces_approval_and_safety_gates() {
        let tmp = tempfile::tempdir().unwrap();
        let watch = tmp.path().join("workspace");
        let approval_path = tmp.path().join("approved_commands.json");

        // Project 1: approved .vergil.yaml + ralph live events
        let approved_dir = watch.join("approved-proj");
        let approved_ralph = approved_dir.join(".verify").join("ralph");
        fs::create_dir_all(approved_ralph.join("runs")).unwrap();
        fs::write(
            approved_dir.join(".vergil.yaml"),
            "start_cmd: [\"cargo\", \"test\"]\n",
        )
        .unwrap();
        fs::write(
            approved_ralph.join("runs").join("run-01.jsonl"),
            "{\"timestamp\":\"2026-12-30T08:00:00+03:00\",\"kind\":\"step\",\"text\":\"Running build\"}\n",
        )
        .unwrap();

        let spec = parse_vergil_yaml_runner(&approved_dir).expect("valid yaml spec");
        let mut store = CommandApprovalStore::load(&approval_path).expect("load store");
        store
            .approve("approved-proj", &approved_dir, &spec, &spec.sha256)
            .expect("approve");

        // Project 2: unapproved .vergil.yaml
        let unapproved_dir = watch.join("unapproved-proj");
        fs::create_dir_all(unapproved_dir.join(".git")).unwrap();
        fs::write(
            unapproved_dir.join(".vergil.yaml"),
            "start_cmd: [\"cargo\", \"check\"]\n",
        )
        .unwrap();

        // Project 3: configured in config.project_runners
        let runner_dir = watch.join("runner-proj");
        fs::create_dir_all(runner_dir.join(".git")).unwrap();

        // Remote access completely disabled!
        let mut cfg = base_config(vec![watch]);
        cfg.security.allow_remote_logs = false;
        cfg.security.allow_remote_start = false;
        cfg.security.allow_remote_stop = false;
        cfg.project_runners.insert(
            "runner-proj".to_string(),
            ProjectRunnerConfig {
                command: vec!["demo-runner".to_string()],
                cwd: None,
            },
        );

        let now = fixed_now("2026-12-30T08:30:00+03:00");
        let start_ts = now.timestamp() as f64 - 30.0;
        let alive_flag = Arc::new(Mutex::new(false));
        let alive_ref = Arc::clone(&alive_flag);
        let inspector: ProcessInspector = Arc::new(move |pid| {
            if pid == 44100 && *alive_ref.lock().unwrap() {
                Some(ProcessProbe {
                    running: true,
                    is_zombie: false,
                    create_time_secs: start_ts,
                })
            } else {
                None
            }
        });

        let killed = Arc::new(Mutex::new(Vec::<u32>::new()));
        let killed_ref = Arc::clone(&killed);
        let alive_kill_ref = Arc::clone(&alive_flag);
        let kill_fn: KillFn = Arc::new(move |pid| {
            killed_ref.lock().unwrap().push(pid);
            *alive_kill_ref.lock().unwrap() = false;
            Ok(())
        });

        let clock = Arc::new(Mutex::new(100.0));
        let collector = make_collector(
            cfg,
            Arc::clone(&clock),
            now,
            inspector,
            noop_git(),
            kill_fn,
            noop_spawn(44100),
        )
        .with_approval_store_path(approval_path);

        // Remote scope is blocked for logs, start, and stop
        let remote_detail = collector
            .get_detail_with_scope("approved-proj", AccessScope::Remote)
            .unwrap();
        assert!(remote_detail.live_events.is_empty());
        assert!(!remote_detail.can_start);
        assert!(!remote_detail.can_soft_stop);
        assert!(!remote_detail.can_hard_stop);
        assert_eq!(
            collector
                .start_project_with_scope("approved-proj", AccessScope::Remote)
                .unwrap_err()
                .error_code(),
            "remote_start_disabled"
        );
        assert_eq!(
            collector
                .start_project_with_scope("runner-proj", AccessScope::Remote)
                .unwrap_err()
                .error_code(),
            "remote_start_disabled"
        );
        assert_eq!(
            collector
                .stop_project_with_scope("approved-proj", "graceful", None, AccessScope::Remote)
                .unwrap_err()
                .error_code(),
            "remote_stop_disabled"
        );

        // Local scope can read logs and start approved .vergil.yaml + project_runners
        let local_detail = collector
            .get_detail_with_scope("approved-proj", AccessScope::Local)
            .unwrap();
        assert_eq!(local_detail.live_events.len(), 1);
        assert!(local_detail.can_start);

        let started_approved = collector
            .start_project_with_scope("approved-proj", AccessScope::Local)
            .expect("approved .vergil.yaml should start locally");
        assert!(started_approved.ok);
        assert_eq!(started_approved.pid, 44100);

        let started_runner = collector
            .start_project_with_scope("runner-proj", AccessScope::Local)
            .expect("project_runners entry should start locally");
        assert!(started_runner.ok);

        // Unapproved .vergil.yaml MUST remain strictly rejected in Local scope too!
        let unapproved_detail = collector
            .get_detail_with_scope("unapproved-proj", AccessScope::Local)
            .unwrap();
        assert!(!unapproved_detail.can_start);
        let unapproved_err = collector
            .start_project_with_scope("unapproved-proj", AccessScope::Local)
            .expect_err("unapproved .vergil.yaml must be blocked even locally");
        assert_eq!(unapproved_err.status_code(), 403);
        assert_eq!(unapproved_err.error_code(), "command_not_approved");

        // Local stop works when remote stop is disabled, still enforcing confirm_slug & PID verification
        *alive_flag.lock().unwrap() = true;
        fs::write(
            approved_ralph.join("watch-state.json"),
            format!(r#"{{"pid":44100,"pid_started_at":{start_ts}}}"#),
        )
        .unwrap();
        let bad_confirm = collector
            .stop_project_with_scope("approved-proj", "force", Some("wrong"), AccessScope::Local)
            .expect_err("force stop still requires confirm_slug locally");
        assert_eq!(bad_confirm.error_code(), "confirm_slug_mismatch");

        let force_ok = collector
            .stop_project_with_scope(
                "approved-proj",
                "force",
                Some("approved-proj"),
                AccessScope::Local,
            )
            .expect("local force stop should succeed with matching slug and verified PID");
        assert!(force_ok.ok);
        assert_eq!(*killed.lock().unwrap(), vec![44100]);
    }

    #[test]
    fn read_runner_log_tail_handles_missing_caps_lines_bounds_32kib_and_picks_newer_file() {
        let tmp = tempfile::tempdir().unwrap();
        let watch = tmp.path().join("workspace");
        let proj = watch.join("log-proj");
        let ralph_dir = proj.join(".verify").join("ralph");
        let vergil_dir = proj.join(".vergil");
        fs::create_dir_all(&ralph_dir).unwrap();
        fs::create_dir_all(&vergil_dir).unwrap();

        let cfg = base_config(vec![watch]);
        let collector = make_collector(
            cfg,
            Arc::new(Mutex::new(10.0)),
            fixed_now("2026-12-30T08:30:00+03:00"),
            noop_inspector(),
            noop_git(),
            noop_kill(),
            noop_spawn(1),
        );

        // 1. Neither log file exists -> empty list, no error
        let empty = collector.read_runner_log_tail("log-proj", 80).unwrap();
        assert!(empty.path.is_none());
        assert!(empty.lines.is_empty());
        assert!(empty.updated_at.is_none());

        // 2. Write > 32 KiB + invalid UTF-8 bytes + 200 lines into .vergil/vergil-runner.log
        let mut big_bytes = Vec::new();
        for idx in 1..=600 {
            big_bytes.extend_from_slice(
                format!("line-{idx:04} {}\n", "a".repeat(80)).as_bytes(),
            );
        }
        big_bytes.extend_from_slice(b"lossy-\xff\xfe-tail\n");
        let managed_log = vergil_dir.join("vergil-runner.log");
        fs::write(&managed_log, &big_bytes).unwrap();
        assert!(fs::metadata(&managed_log).unwrap().len() > MAX_RUNNER_LOG_TAIL_BYTES);

        // Hard-capped at MAX_RUNNER_LOG_TAIL_LINES (120) even when requesting 500
        let tail_120 = collector.read_runner_log_tail("log-proj", 500).unwrap();
        assert_eq!(tail_120.path.as_deref(), Some(MANAGED_RUNNER_LOG_REL_PATH));
        assert!(tail_120.updated_at.is_some());
        assert_eq!(tail_120.lines.len(), MAX_RUNNER_LOG_TAIL_LINES);
        assert!(tail_120.lines.last().unwrap().contains("lossy-"));

        // Smaller max_lines respected
        let tail_5 = collector.read_runner_log_tail("log-proj", 5).unwrap();
        assert_eq!(tail_5.lines.len(), 5);
        assert!(tail_5.lines[3].starts_with("line-0600 "));
        assert!(tail_5.lines[4].contains("lossy-"));

        // 3. Create newer .verify/ralph/vergil-runner.log -> preferred over older .vergil log
        thread::sleep(Duration::from_millis(25));
        let ralph_log = ralph_dir.join("vergil-runner.log");
        fs::write(&ralph_log, "ralph-line-1\nralph-line-2\n").unwrap();
        let newer_tail = collector.read_runner_log_tail("log-proj", 50).unwrap();
        assert_eq!(newer_tail.path.as_deref(), Some(RUNNER_LOG_REL_PATH));
        assert_eq!(newer_tail.lines, vec!["ralph-line-1", "ralph-line-2"]);
    }
}
