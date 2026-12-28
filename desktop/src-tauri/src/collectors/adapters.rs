//! Extensible `AgentAdapter` engine for Vergil Desktop (v3.0 Phase 4 / Story 4A).
//!
//! Produces dynamic, high-signal card metrics (`AgentMetric`, max 4) and privacy-guarded
//! `LiveEvent` previews across real AI coding agents in strict priority order:
//! 1. `VergilYamlAdapter` (100): `.vergil.yaml` (or `.vergil/state.json`) declarative metadata (read-only)
//! 2. `ClaudeCodeAdapter` (85): live `claude` CLI + `~/.claude/projects/` bounded 64 KiB JSONL tail
//! 3. `AntigravityAdapter` (80): live `agy` CLI + `config.antigravity_stats.roots` session metadata
//! 4. `CodexCliAdapter` (75): live `codex` CLI + `~/.codex/sessions/` bounded JSONL head/tail
//! 5. `IdeExtensionAgentAdapter` (65): VS Code Cline (`"cline"`) & Roo Code (`"roo_code"`) tasks
//! 6. `GenericCliAdapter` (50): remaining CLI agents (`aider`, `opencode`, `goose`, `gemini`) + fallback

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};
use serde_yaml::Value as YamlValue;
use walkdir::WalkDir;

use crate::config::{expand_path, VergilConfig};

use super::passive::{
    find_matching_agent, find_matching_agent_by_name, DetectionLayer, PassiveDetection,
    ProcessSnapshot, ACTIVE_WINDOW_SECONDS,
};
use super::progress::ProgressInfo;
use super::projects::{
    extract_path_basename, first_truthy_json, is_within_root, json_value_to_string,
    metadata_mtime_nanos, nanos_to_local_dt, parse_timestamp_str, parse_timestamp_value,
    read_tail_text_bounded, resolve_non_strict, sanitize_command_preview, truncate_clean_text,
    BmadInfo, GitInfo, LiveEvent,
};

pub const MAX_AGENT_METRICS: usize = 4;
pub const MAX_ADAPTER_EVENTS: usize = 5;

const MAX_DECLARATIVE_FILE_BYTES: u64 = 64 * 1024;
const MAX_METADATA_FILE_BYTES: u64 = 128 * 1024;
const JSONL_TAIL_BYTES: u64 = 64 * 1024;
const JSONL_HEAD_BYTES: u64 = 8 * 1024;
const IDE_HISTORY_HEAD_BYTES: u64 = 16 * 1024;
const MAX_CLAUDE_DIRS_FALLBACK: usize = 24;
const MAX_CLAUDE_FILES_PER_DIR: usize = 16;
const MAX_ANTIGRAVITY_DIRS_SCAN: usize = 24;
const MAX_ANTIGRAVITY_FILES_PER_DIR: usize = 8;
const MAX_CODEX_WALK_ENTRIES: usize = 256;
const MAX_CODEX_FILES_SCAN: usize = 20;
const MAX_IDE_TASKS_SCAN: usize = 12;

const ALLOWED_TONES: &[&str] = &["ok", "warn", "danger", "accent", "muted"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentMetric {
    pub key: String,
    pub label: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<String>,
}

impl AgentMetric {
    pub fn new(
        key: impl Into<String>,
        label: impl Into<String>,
        value: impl Into<String>,
        tone: Option<&str>,
    ) -> Self {
        Self {
            key: truncate_clean_text(&key.into(), 32),
            label: truncate_clean_text(&label.into(), 32),
            value: truncate_clean_text(&value.into(), 48),
            tone: tone.and_then(normalize_tone),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSnapshot {
    pub adapter_id: String,
    pub agent_name: String,
    pub state_hint: Option<String>,
    pub active_task: Option<String>,
    pub pid: Option<u32>,
    pub pid_alive: bool,
    pub last_activity_at: Option<DateTime<Local>>,
    pub metrics: Vec<AgentMetric>,
    pub recent_events: Vec<LiveEvent>,
}

/// External OS directories probed by adapters. Production resolves standard OS paths;
/// tests inject isolated `tempfile::tempdir()` roots.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdapterExternalDirs {
    pub claude_projects_dir: Option<PathBuf>,
    pub codex_sessions_dir: Option<PathBuf>,
    pub vscode_global_storage_dir: Option<PathBuf>,
}

impl AdapterExternalDirs {
    pub fn from_os() -> Self {
        Self {
            claude_projects_dir: Some(expand_path("~/.claude/projects")),
            codex_sessions_dir: Some(expand_path("~/.codex/sessions")),
            vscode_global_storage_dir: default_vscode_global_storage_dir(),
        }
    }

    pub fn none() -> Self {
        Self::default()
    }
}

fn default_vscode_global_storage_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            if !appdata.is_empty() {
                return Some(
                    PathBuf::from(appdata)
                        .join("Code")
                        .join("User")
                        .join("globalStorage"),
                );
            }
        }
    }
    dirs::config_dir().map(|base| base.join("Code").join("User").join("globalStorage"))
}

pub struct AdapterContext<'a> {
    pub project_dir: &'a Path,
    pub config: &'a VergilConfig,
    pub process_snapshot: &'a ProcessSnapshot,
    pub passive: Option<&'a PassiveDetection>,
    pub bmad: Option<&'a BmadInfo>,
    pub progress: Option<&'a ProgressInfo>,
    pub git: Option<&'a GitInfo>,
    pub now: DateTime<Local>,
    pub allow_remote_logs: bool,
    pub claude_projects_dir: Option<PathBuf>,
    pub codex_sessions_dir: Option<PathBuf>,
    pub vscode_global_storage_dir: Option<PathBuf>,
}

pub trait AgentAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn priority(&self) -> u8;
    fn probe(&self, ctx: &AdapterContext<'_>) -> Option<AgentSnapshot>;
}

pub struct AdapterRegistry {
    adapters: Vec<Box<dyn AgentAdapter>>,
}

impl Default for AdapterRegistry {
    fn default() -> Self {
        Self::new(vec![
            Box::new(VergilYamlAdapter),
            Box::new(ClaudeCodeAdapter),
            Box::new(AntigravityAdapter),
            Box::new(CodexCliAdapter),
            Box::new(IdeExtensionAgentAdapter),
            Box::new(GenericCliAdapter),
        ])
    }
}

impl AdapterRegistry {
    pub fn new(mut adapters: Vec<Box<dyn AgentAdapter>>) -> Self {
        adapters.sort_by(|a, b| {
            b.priority()
                .cmp(&a.priority())
                .then_with(|| a.id().cmp(b.id()))
        });
        Self { adapters }
    }

    pub fn register(&mut self, adapter: Box<dyn AgentAdapter>) {
        self.adapters.push(adapter);
        self.adapters.sort_by(|a, b| {
            b.priority()
                .cmp(&a.priority())
                .then_with(|| a.id().cmp(b.id()))
        });
    }

    pub fn adapters(&self) -> &[Box<dyn AgentAdapter>] {
        &self.adapters
    }

    /// Run registered adapters in descending priority order and return the first match,
    /// enforcing metric limits and the `allow_remote_logs` privacy boundary.
    pub fn probe(&self, ctx: &AdapterContext<'_>) -> Option<AgentSnapshot> {
        for adapter in &self.adapters {
            if let Some(mut snap) = adapter.probe(ctx) {
                snap.metrics.truncate(MAX_AGENT_METRICS);
                for metric in &mut snap.metrics {
                    metric.tone = metric.tone.as_deref().and_then(normalize_tone);
                }
                if !ctx.allow_remote_logs {
                    snap.recent_events.clear();
                } else if snap.recent_events.len() > MAX_ADAPTER_EVENTS {
                    let start = snap.recent_events.len() - MAX_ADAPTER_EVENTS;
                    snap.recent_events = snap.recent_events.split_off(start);
                }
                return Some(snap);
            }
        }
        None
    }
}

// =========================================================================
// Shared Safe I/O, Path Matching & Formatting Helpers
// =========================================================================

fn normalize_tone(raw: &str) -> Option<String> {
    let low = raw.trim().to_ascii_lowercase();
    ALLOWED_TONES
        .iter()
        .copied()
        .find(|&t| t == low)
        .map(str::to_string)
}

fn normalize_state_hint(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "RUNNING" => Some("RUNNING".to_string()),
        "STOPPING" => Some("STOPPING".to_string()),
        "QUOTA_WAIT" => Some("QUOTA_WAIT".to_string()),
        "BLOCKED" => Some("BLOCKED".to_string()),
        "ACTIVE" => Some("ACTIVE".to_string()),
        "IDLE" => Some("IDLE".to_string()),
        _ => None,
    }
}

fn tone_for_state(state: &str) -> Option<&'static str> {
    match state {
        "RUNNING" | "ACTIVE" => Some("ok"),
        "STOPPING" | "QUOTA_WAIT" => Some("warn"),
        "BLOCKED" => Some("danger"),
        "IDLE" => Some("muted"),
        _ => None,
    }
}

fn read_bounded_exact_utf8(path: &Path, root: &Path, max_bytes: u64) -> Option<String> {
    if !path.is_file() || !is_within_root(path, root) {
        return None;
    }
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let lossy = String::from_utf8_lossy(&bytes);
    Some(lossy.strip_prefix('\u{feff}').unwrap_or(&lossy).to_string())
}

fn read_head_bounded_utf8(path: &Path, root: &Path, max_bytes: u64) -> Option<String> {
    if !path.is_file() || !is_within_root(path, root) {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut buf = Vec::with_capacity(max_bytes.min(16 * 1024) as usize);
    file.take(max_bytes).read_to_end(&mut buf).ok()?;
    let lossy = String::from_utf8_lossy(&buf);
    Some(lossy.strip_prefix('\u{feff}').unwrap_or(&lossy).to_string())
}

fn read_tail_bounded_utf8(path: &Path, root: &Path, max_bytes: u64) -> Option<String> {
    if !path.is_file() || !is_within_root(path, root) {
        return None;
    }
    read_tail_text_bounded(path, max_bytes).ok()
}

fn file_mtime_dt(path: &Path) -> Option<DateTime<Local>> {
    let meta = fs::metadata(path).ok()?;
    nanos_to_local_dt(metadata_mtime_nanos(&meta))
}

fn strip_quotes_and_verbatim(raw: &str) -> String {
    let mut s = raw.trim().trim_matches('"').trim_matches('\'').to_string();
    if let Some(rest) = s
        .strip_prefix("file:///")
        .or_else(|| s.strip_prefix("FILE:///"))
    {
        let decoded = rest
            .replace("%20", " ")
            .replace("%3A", ":")
            .replace("%3a", ":");
        if decoded.len() >= 2 && decoded.as_bytes()[1] == b':' {
            s = decoded;
        } else {
            s = format!("/{decoded}");
        }
    }
    if let Some(rest) = s
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| s.strip_prefix(r"\\?\unc\"))
    {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    s
}

fn is_trivial_root_path(path: &Path) -> bool {
    let mut non_root_count = 0usize;
    for comp in path.components() {
        match comp {
            std::path::Component::Prefix(_) | std::path::Component::RootDir => {}
            _ => non_root_count += 1,
        }
    }
    non_root_count == 0
}

fn path_matches_project(candidate_raw: &str, project_dir: &Path) -> bool {
    let cleaned = strip_quotes_and_verbatim(candidate_raw);
    if cleaned.is_empty() {
        return false;
    }
    let cand = Path::new(&cleaned);
    if !cand.is_absolute() || is_trivial_root_path(cand) {
        return false;
    }
    is_within_root(cand, project_dir)
}

fn encode_claude_project_slug(raw: &str) -> String {
    let cleaned = strip_quotes_and_verbatim(raw);
    cleaned
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

fn is_recent_activity(now: DateTime<Local>, dt: DateTime<Local>) -> bool {
    let age_secs = now.signed_duration_since(dt).num_seconds();
    (-5..=ACTIVE_WINDOW_SECONDS).contains(&age_secs)
}

fn format_relative_age(now: DateTime<Local>, dt: DateTime<Local>) -> String {
    let secs = now.signed_duration_since(dt).num_seconds().max(0);
    if secs < 60 {
        "az önce".to_string()
    } else if secs < 3600 {
        format!("{}dk önce", secs / 60)
    } else if secs < 86_400 {
        format!("{}sa önce", secs / 3600)
    } else {
        format!("{}g önce", secs / 86_400)
    }
}

fn parse_epoch_or_iso_json(val: Option<&JsonValue>) -> Option<DateTime<Local>> {
    let v = val?;
    match v {
        JsonValue::Number(n) => {
            let f = n.as_f64()?;
            if !f.is_finite() {
                return None;
            }
            let secs = if f >= 1e12 { f / 1000.0 } else { f };
            let secs_val = JsonValue::from(secs);
            parse_timestamp_value(Some(&secs_val))
        }
        JsonValue::String(s) => {
            if let Some(dt) = parse_timestamp_str(s) {
                return Some(dt);
            }
            let num: f64 = s.trim().parse().ok()?;
            let secs = if num >= 1e12 { num / 1000.0 } else { num };
            let secs_val = JsonValue::from(secs);
            parse_timestamp_value(Some(&secs_val))
        }
        _ => None,
    }
}

fn shorten_model_name(raw: &str) -> String {
    truncate_clean_text(raw.trim(), 32)
}

fn shorten_session_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= 10 {
        trimmed.to_string()
    } else {
        trimmed.chars().take(8).collect()
    }
}

fn push_metric_unique(metrics: &mut Vec<AgentMetric>, metric: AgentMetric) {
    if metrics.len() >= MAX_AGENT_METRICS {
        return;
    }
    if metric.key.is_empty() || metric.value.is_empty() {
        return;
    }
    if metrics.iter().any(|m| m.key == metric.key) {
        return;
    }
    metrics.push(metric);
}

fn distill_tool_preview_from_params(params: &JsonMap<String, JsonValue>) -> Option<String> {
    const PATH_KEYS: &[&str] = &[
        "file_path",
        "path",
        "Path",
        "TargetFile",
        "AbsolutePath",
        "DirectoryPath",
        "notebook_path",
    ];
    for key in PATH_KEYS {
        if let Some(raw) = params.get(*key).and_then(|v| v.as_str()) {
            if let Some(base) = extract_path_basename(raw) {
                return Some(base);
            }
        }
    }

    const CMD_KEYS: &[&str] = &["command", "cmd", "CommandLine", "Command"];
    for key in CMD_KEYS {
        if let Some(raw) = params.get(*key).and_then(|v| v.as_str()) {
            if let Some(preview) = sanitize_command_preview(raw) {
                return Some(preview);
            }
        }
    }

    None
}

// =========================================================================
// 1. VergilYamlAdapter (priority 100) — read-only declarative metadata
// =========================================================================

pub struct VergilYamlAdapter;

fn yaml_scalar_to_string(val: &YamlValue) -> Option<String> {
    match val {
        YamlValue::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        YamlValue::Number(n) => Some(n.to_string()),
        YamlValue::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn yaml_get_str(map: &serde_yaml::Mapping, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(v) = map.get(YamlValue::String((*key).to_string())) {
            if let Some(s) = yaml_scalar_to_string(v) {
                return Some(s);
            }
        }
    }
    None
}

fn parse_metrics_from_yaml(val: &YamlValue) -> Vec<AgentMetric> {
    let mut out = Vec::new();
    match val {
        YamlValue::Sequence(items) => {
            for (idx, item) in items.iter().enumerate() {
                if out.len() >= MAX_AGENT_METRICS {
                    break;
                }
                let Some(m) = item.as_mapping() else {
                    continue;
                };
                let Some(value) = yaml_get_str(m, &["value", "val"]) else {
                    continue;
                };
                let key = yaml_get_str(m, &["key", "id"]).unwrap_or_else(|| format!("metric_{idx}"));
                let label = yaml_get_str(m, &["label", "name"]).unwrap_or_else(|| key.clone());
                let tone = yaml_get_str(m, &["tone"]);
                push_metric_unique(&mut out, AgentMetric::new(key, label, value, tone.as_deref()));
            }
        }
        YamlValue::Mapping(map) => {
            for (k, v) in map {
                if out.len() >= MAX_AGENT_METRICS {
                    break;
                }
                let Some(key) = yaml_scalar_to_string(k) else {
                    continue;
                };
                match v {
                    YamlValue::Mapping(sub) => {
                        let Some(value) = yaml_get_str(sub, &["value", "val"]) else {
                            continue;
                        };
                        let label = yaml_get_str(sub, &["label", "name"]).unwrap_or_else(|| key.clone());
                        let tone = yaml_get_str(sub, &["tone"]);
                        push_metric_unique(
                            &mut out,
                            AgentMetric::new(key, label, value, tone.as_deref()),
                        );
                    }
                    other => {
                        let Some(value) = yaml_scalar_to_string(other) else {
                            continue;
                        };
                        push_metric_unique(&mut out, AgentMetric::new(&key, &key, value, None));
                    }
                }
            }
        }
        _ => {}
    }
    out
}

fn parse_metrics_from_json(val: &JsonValue) -> Vec<AgentMetric> {
    let mut out = Vec::new();
    match val {
        JsonValue::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                if out.len() >= MAX_AGENT_METRICS {
                    break;
                }
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let Some(value) = first_truthy_json(obj, &["value", "val"]).map(json_value_to_string)
                else {
                    continue;
                };
                let key = first_truthy_json(obj, &["key", "id"])
                    .map(json_value_to_string)
                    .unwrap_or_else(|| format!("metric_{idx}"));
                let label = first_truthy_json(obj, &["label", "name"])
                    .map(json_value_to_string)
                    .unwrap_or_else(|| key.clone());
                let tone = first_truthy_json(obj, &["tone"]).map(json_value_to_string);
                push_metric_unique(&mut out, AgentMetric::new(key, label, value, tone.as_deref()));
            }
        }
        JsonValue::Object(map) => {
            for (key, v) in map {
                if out.len() >= MAX_AGENT_METRICS {
                    break;
                }
                if let Some(sub) = v.as_object() {
                    let Some(value) =
                        first_truthy_json(sub, &["value", "val"]).map(json_value_to_string)
                    else {
                        continue;
                    };
                    let label = first_truthy_json(sub, &["label", "name"])
                        .map(json_value_to_string)
                        .unwrap_or_else(|| key.clone());
                    let tone = first_truthy_json(sub, &["tone"]).map(json_value_to_string);
                    push_metric_unique(
                        &mut out,
                        AgentMetric::new(key.as_str(), label, value, tone.as_deref()),
                    );
                } else if !v.is_null() && !v.is_array() {
                    let value = json_value_to_string(v);
                    if !value.trim().is_empty() {
                        push_metric_unique(
                            &mut out,
                            AgentMetric::new(key.as_str(), key.as_str(), value, None),
                        );
                    }
                }
            }
        }
        _ => {}
    }
    out
}

impl VergilYamlAdapter {
    fn probe_yaml(&self, ctx: &AdapterContext<'_>) -> Option<AgentSnapshot> {
        let yaml_path = ctx.project_dir.join(".vergil.yaml");
        let content = read_bounded_exact_utf8(&yaml_path, ctx.project_dir, MAX_DECLARATIVE_FILE_BYTES)?;
        let parsed: YamlValue = serde_yaml::from_str(&content).ok()?;
        let map = parsed.as_mapping()?;

        let agent = yaml_get_str(map, &["agent", "agent_name"]);
        let task = yaml_get_str(map, &["task", "active_task", "active_story"]);
        let raw_status = yaml_get_str(map, &["status", "state"]);
        let status_hint = raw_status.as_deref().and_then(normalize_state_hint);
        let model = yaml_get_str(map, &["model"]);
        let mut metrics = map
            .get(YamlValue::String("metrics".to_string()))
            .map(parse_metrics_from_yaml)
            .unwrap_or_default();

        // Forward-compatible with Phase 5 `.vergil.yaml` schema (commands/security ignored, read-only):
        // only match when at least one declarative status/agent/task/metrics field is present.
        if agent.is_none()
            && task.is_none()
            && raw_status.is_none()
            && model.is_none()
            && metrics.is_empty()
        {
            return None;
        }

        if let Some(ref m) = model {
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("model", "Model", shorten_model_name(m), Some("accent")),
            );
        }
        if let Some(ref st) = status_hint {
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("status", "Durum", st.as_str(), tone_for_state(st)),
            );
        } else if let Some(ref raw_st) = raw_status {
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("status", "Durum", raw_st.as_str(), Some("muted")),
            );
        }
        if let Some(ref t) = task {
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("task", "Görev", truncate_clean_text(t, 36), None),
            );
        }
        if metrics.is_empty() {
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("source", "Kaynak", ".vergil.yaml", Some("muted")),
            );
        }

        let explicit_ts = yaml_get_str(map, &["last_activity_at", "updated_at"])
            .and_then(|s| parse_timestamp_str(&s));
        let last_activity_at = [
            explicit_ts,
            file_mtime_dt(&yaml_path),
            ctx.passive.and_then(|p| p.last_activity_at),
        ]
        .into_iter()
        .flatten()
        .max();

        let (pid, pid_alive) = match ctx.passive {
            Some(p) if p.layer == DetectionLayer::StateJson || p.pid_alive => (p.pid, p.pid_alive),
            _ => (None, false),
        };

        Some(AgentSnapshot {
            adapter_id: self.id().to_string(),
            agent_name: agent.unwrap_or_default(),
            state_hint: status_hint,
            active_task: task,
            pid,
            pid_alive,
            last_activity_at,
            metrics,
            recent_events: Vec::new(),
        })
    }

    fn probe_state_json(&self, ctx: &AdapterContext<'_>) -> Option<AgentSnapshot> {
        let state_path = ctx.project_dir.join(".vergil").join("state.json");
        let content =
            read_bounded_exact_utf8(&state_path, ctx.project_dir, MAX_DECLARATIVE_FILE_BYTES)?;
        let JsonValue::Object(map) = serde_json::from_str::<JsonValue>(&content).ok()? else {
            return None;
        };

        let agent = first_truthy_json(&map, &["agent", "agent_name"])
            .map(json_value_to_string)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let task = first_truthy_json(&map, &["task", "active_task", "active_story"])
            .map(json_value_to_string)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let raw_status = first_truthy_json(&map, &["status", "state"])
            .map(json_value_to_string)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let status_hint = raw_status.as_deref().and_then(normalize_state_hint);
        let model = first_truthy_json(&map, &["model"])
            .map(json_value_to_string)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let mut metrics = map
            .get("metrics")
            .map(parse_metrics_from_json)
            .unwrap_or_default();

        if agent.is_none()
            && task.is_none()
            && raw_status.is_none()
            && model.is_none()
            && metrics.is_empty()
        {
            return None;
        }

        if let Some(ref m) = model {
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("model", "Model", shorten_model_name(m), Some("accent")),
            );
        }
        if let Some(ref st) = status_hint {
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("status", "Durum", st.as_str(), tone_for_state(st)),
            );
        }
        if let Some(ref t) = task {
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("task", "Görev", truncate_clean_text(t, 36), None),
            );
        }
        if metrics.is_empty() {
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("source", "Kaynak", "state.json", Some("muted")),
            );
        }

        let last_activity_at = [
            parse_epoch_or_iso_json(map.get("last_activity_at")),
            parse_epoch_or_iso_json(map.get("updated_at")),
            ctx.passive.and_then(|p| p.last_activity_at),
        ]
        .into_iter()
        .flatten()
        .max();

        let (pid, pid_alive) = match ctx.passive {
            Some(p) if p.layer == DetectionLayer::StateJson => (p.pid, p.pid_alive),
            _ => (None, false),
        };

        Some(AgentSnapshot {
            adapter_id: self.id().to_string(),
            agent_name: agent.unwrap_or_default(),
            state_hint: status_hint,
            active_task: task,
            pid,
            pid_alive,
            last_activity_at,
            metrics,
            recent_events: Vec::new(),
        })
    }
}

impl AgentAdapter for VergilYamlAdapter {
    fn id(&self) -> &'static str {
        "vergil_yaml"
    }

    fn display_name(&self) -> &'static str {
        "Vergil Config"
    }

    fn priority(&self) -> u8 {
        100
    }

    fn probe(&self, ctx: &AdapterContext<'_>) -> Option<AgentSnapshot> {
        self.probe_yaml(ctx).or_else(|| self.probe_state_json(ctx))
    }
}

// =========================================================================
// 2. ClaudeCodeAdapter (priority 85) — live `claude` + `~/.claude/projects/`
// =========================================================================

pub struct ClaudeCodeAdapter;

struct ClaudeSessionData {
    model: Option<String>,
    last_tool: Option<String>,
    tool_calls: usize,
    step_count: usize,
    active_task: Option<String>,
    last_activity_at: Option<DateTime<Local>>,
    recent_events: Vec<LiveEvent>,
}

fn find_newest_jsonl_in_dir(dir: &Path, root: &Path, max_files: usize) -> Option<(i128, PathBuf)> {
    let entries = fs::read_dir(dir).ok()?;
    let mut files: Vec<(i128, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        if !path.is_file() || !is_within_root(&path, root) {
            continue;
        }
        if let Ok(meta) = fs::metadata(&path) {
            files.push((metadata_mtime_nanos(&meta), path));
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    files.truncate(max_files);
    files.into_iter().next()
}

fn parse_claude_jsonl_tail(
    path: &Path,
    root: &Path,
    project_dir: &Path,
    require_cwd_match: bool,
    allow_remote_logs: bool,
) -> Option<ClaudeSessionData> {
    let tail = read_tail_bounded_utf8(path, root, JSONL_TAIL_BYTES)?;
    let fallback_mtime = file_mtime_dt(path);

    let mut matched_cwd = !require_cwd_match;
    let mut saw_mismatched_cwd = false;
    let mut model: Option<String> = None;
    let mut last_tool: Option<String> = None;
    let mut tool_calls = 0usize;
    let mut step_count = 0usize;
    let mut active_task: Option<String> = None;
    let mut last_activity_at: Option<DateTime<Local>> = None;
    let mut events: Vec<LiveEvent> = Vec::new();

    for line in tail.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(JsonValue::Object(obj)) = serde_json::from_str::<JsonValue>(trimmed) else {
            continue;
        };

        if let Some(cwd_str) = first_truthy_json(&obj, &["cwd", "projectPath", "project_dir"])
            .and_then(|v| v.as_str())
        {
            if path_matches_project(cwd_str, project_dir) {
                matched_cwd = true;
                saw_mismatched_cwd = false;
            } else if require_cwd_match {
                saw_mismatched_cwd = true;
            }
        }

        let line_ts = parse_epoch_or_iso_json(first_truthy_json(
            &obj,
            &["timestamp", "created_at", "time", "at"],
        ));
        if let Some(ts) = line_ts {
            last_activity_at = match last_activity_at {
                Some(prev) if prev >= ts => Some(prev),
                _ => Some(ts),
            };
        }
        let time_str = line_ts
            .or(fallback_mtime)
            .map(|dt| dt.format("%H:%M:%S").to_string())
            .unwrap_or_else(|| "--:--:--".to_string());

        if let Some(summary) = first_truthy_json(&obj, &["summary", "task"])
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            active_task = Some(truncate_clean_text(summary, 80));
        }

        // Check model in top-level or `message.model`
        if let Some(m) = obj
            .get("message")
            .and_then(|v| v.as_object())
            .and_then(|msg| msg.get("model"))
            .and_then(|v| v.as_str())
            .or_else(|| obj.get("model").and_then(|v| v.as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            model = Some(shorten_model_name(m));
        }

        let entry_type = obj
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        let mut found_tool_in_line = false;

        // Inspect Claude Code `message.content` array for `tool_use` blocks
        if let Some(content) = obj
            .get("message")
            .and_then(|v| v.as_object())
            .and_then(|msg| msg.get("content"))
            .and_then(|v| v.as_array())
        {
            for block in content {
                let Some(bobj) = block.as_object() else {
                    continue;
                };
                if bobj.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                    if let Some(name) = bobj
                        .get("name")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        found_tool_in_line = true;
                        tool_calls += 1;
                        step_count += 1;
                        last_tool = Some(truncate_clean_text(name, 32));
                        if allow_remote_logs {
                            let preview = bobj
                                .get("input")
                                .and_then(|v| v.as_object())
                                .and_then(distill_tool_preview_from_params);
                            let text = match preview {
                                Some(p) => format!("{name} → {p}"),
                                None => name.to_string(),
                            };
                            events.push(LiveEvent {
                                time: time_str.clone(),
                                kind: "tool".to_string(),
                                text: truncate_clean_text(&text, 120),
                            });
                        }
                    }
                }
            }
        }

        // Also support flattened tool lines (`type: "tool_use"`, `tool_name` / `tool`)
        if !found_tool_in_line && (entry_type == "tool_use" || entry_type == "tool") {
            if let Some(name) = first_truthy_json(&obj, &["tool_name", "tool", "name"])
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                found_tool_in_line = true;
                tool_calls += 1;
                step_count += 1;
                last_tool = Some(truncate_clean_text(name, 32));
                if allow_remote_logs {
                    let preview = obj
                        .get("input")
                        .and_then(|v| v.as_object())
                        .and_then(distill_tool_preview_from_params);
                    let text = match preview {
                        Some(p) => format!("{name} → {p}"),
                        None => name.to_string(),
                    };
                    events.push(LiveEvent {
                        time: time_str.clone(),
                        kind: "tool".to_string(),
                        text: truncate_clean_text(&text, 120),
                    });
                }
            }
        }

        if !found_tool_in_line && entry_type == "assistant" {
            step_count += 1;
            if allow_remote_logs {
                let label = match model.as_deref() {
                    Some(m) => format!("yanıt ({m})"),
                    None => "ajan yanıtı".to_string(),
                };
                events.push(LiveEvent {
                    time: time_str,
                    kind: "agent".to_string(),
                    text: truncate_clean_text(&label, 120),
                });
            }
        }
    }

    if !matched_cwd || (require_cwd_match && saw_mismatched_cwd) {
        return None;
    }

    if events.len() > MAX_ADAPTER_EVENTS {
        events = events.split_off(events.len() - MAX_ADAPTER_EVENTS);
    }

    Some(ClaudeSessionData {
        model,
        last_tool,
        tool_calls,
        step_count,
        active_task,
        last_activity_at: last_activity_at.or(fallback_mtime),
        recent_events: events,
    })
}

fn find_claude_session(
    claude_root: &Path,
    project_dir: &Path,
    allow_remote_logs: bool,
) -> Option<ClaudeSessionData> {
    if !claude_root.is_dir() {
        return None;
    }

    let norm_proj = resolve_non_strict(project_dir);
    let expected_slug = encode_claude_project_slug(&norm_proj.to_string_lossy());

    let entries = fs::read_dir(claude_root).ok()?;
    let mut exact_dirs: Vec<(i128, PathBuf)> = Vec::new();
    let mut other_dirs: Vec<(i128, PathBuf)> = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || !is_within_root(&path, claude_root) {
            continue;
        }
        let mtime_ns = fs::metadata(&path)
            .map(|m| metadata_mtime_nanos(&m))
            .unwrap_or(0);
        let dir_slug = path
            .file_name()
            .map(|n| encode_claude_project_slug(&n.to_string_lossy()))
            .unwrap_or_default();
        if dir_slug == expected_slug {
            exact_dirs.push((mtime_ns, path));
        } else {
            other_dirs.push((mtime_ns, path));
        }
    }

    exact_dirs.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (_, dir) in exact_dirs {
        if let Some((_, newest_jsonl)) =
            find_newest_jsonl_in_dir(&dir, claude_root, MAX_CLAUDE_FILES_PER_DIR)
        {
            if let Some(session) = parse_claude_jsonl_tail(
                &newest_jsonl,
                claude_root,
                project_dir,
                false,
                allow_remote_logs,
            ) {
                return Some(session);
            }
        }
    }

    // Bounded fallback scan of recent project folders for matching `cwd`
    other_dirs.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (_, dir) in other_dirs.into_iter().take(MAX_CLAUDE_DIRS_FALLBACK) {
        if let Some((_, newest_jsonl)) =
            find_newest_jsonl_in_dir(&dir, claude_root, MAX_CLAUDE_FILES_PER_DIR)
        {
            if let Some(session) = parse_claude_jsonl_tail(
                &newest_jsonl,
                claude_root,
                project_dir,
                true,
                allow_remote_logs,
            ) {
                return Some(session);
            }
        }
    }

    None
}

impl AgentAdapter for ClaudeCodeAdapter {
    fn id(&self) -> &'static str {
        "claude_code"
    }

    fn display_name(&self) -> &'static str {
        "Claude Code"
    }

    fn priority(&self) -> u8 {
        85
    }

    fn probe(&self, ctx: &AdapterContext<'_>) -> Option<AgentSnapshot> {
        let live_proc = find_matching_agent_by_name(ctx.process_snapshot, ctx.project_dir, "claude");
        let session = ctx
            .claude_projects_dir
            .as_deref()
            .and_then(|root| find_claude_session(root, ctx.project_dir, ctx.allow_remote_logs));

        if live_proc.is_none() && session.is_none() {
            return None;
        }

        let mut metrics = Vec::with_capacity(MAX_AGENT_METRICS);
        let mut active_task = None;
        let mut last_activity_at = None;
        let mut recent_events = Vec::new();

        if let Some(sess) = session {
            if let Some(model) = sess.model {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new("model", "Model", model, Some("accent")),
                );
            }
            if let Some(tool) = sess.last_tool {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new("last_tool", "Son Araç", tool, Some("ok")),
                );
            }
            if sess.tool_calls > 0 {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new(
                        "tools",
                        "Araç",
                        format!("{} çağrı", sess.tool_calls),
                        Some("muted"),
                    ),
                );
            } else if sess.step_count > 0 {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new(
                        "steps",
                        "Adım",
                        sess.step_count.to_string(),
                        Some("muted"),
                    ),
                );
            }
            active_task = sess.active_task;
            last_activity_at = sess.last_activity_at;
            if ctx.allow_remote_logs {
                recent_events = sess.recent_events;
            }
        }

        let (pid, pid_alive) = match live_proc {
            Some(ref proc_match) => {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new(
                        "process",
                        "Süreç",
                        format!("PID {}", proc_match.pid),
                        Some("ok"),
                    ),
                );
                (Some(proc_match.pid), true)
            }
            None => (None, false),
        };

        if let Some(dt) = last_activity_at {
            let tone = if is_recent_activity(ctx.now, dt) {
                Some("ok")
            } else {
                Some("muted")
            };
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("activity", "Etkinlik", format_relative_age(ctx.now, dt), tone),
            );
        }

        let state_hint = if pid_alive {
            Some("RUNNING".to_string())
        } else if last_activity_at.is_some_and(|dt| is_recent_activity(ctx.now, dt)) {
            Some("ACTIVE".to_string())
        } else {
            None
        };

        Some(AgentSnapshot {
            adapter_id: self.id().to_string(),
            agent_name: self.display_name().to_string(),
            state_hint,
            active_task,
            pid,
            pid_alive,
            last_activity_at,
            metrics,
            recent_events,
        })
    }
}

// =========================================================================
// 3. AntigravityAdapter (priority 80) — live `agy` + `antigravity_stats.roots`
// =========================================================================

pub struct AntigravityAdapter;

struct AntigravitySessionData {
    session_id: String,
    model: Option<String>,
    active_task: Option<String>,
    steps: Option<u64>,
    last_activity_at: Option<DateTime<Local>>,
    recent_events: Vec<LiveEvent>,
}

fn json_object_matches_project(obj: &JsonMap<String, JsonValue>, project_dir: &Path) -> bool {
    const PATH_KEYS: &[&str] = &[
        "workspace",
        "workspace_path",
        "workspacePath",
        "project_dir",
        "projectDir",
        "project_path",
        "projectPath",
        "cwd",
        "repo_root",
        "repoRoot",
        "root",
        "path",
        "target_file",
    ];
    for key in PATH_KEYS {
        if let Some(s) = obj.get(*key).and_then(|v| v.as_str()) {
            if path_matches_project(s, project_dir) {
                return true;
            }
        }
    }

    const ARRAY_KEYS: &[&str] = &["workspaces", "active_workspaces", "activeWorkspaces", "roots"];
    for key in ARRAY_KEYS {
        if let Some(arr) = obj.get(*key).and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    if path_matches_project(s, project_dir) {
                        return true;
                    }
                } else if let Some(sub) = item.as_object() {
                    if let Some(s) = first_truthy_json(sub, &["path", "root", "uri"])
                        .and_then(|v| v.as_str())
                    {
                        if path_matches_project(s, project_dir) {
                            return true;
                        }
                    }
                }
            }
        }
    }

    false
}

fn inspect_antigravity_session_dir(
    session_dir: &Path,
    root: &Path,
    project_dir: &Path,
    allow_remote_logs: bool,
) -> Option<AntigravitySessionData> {
    if !session_dir.is_dir() || !is_within_root(session_dir, root) {
        return None;
    }

    let entries = fs::read_dir(session_dir).ok()?;
    let mut json_files: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() || !is_within_root(&p, root) {
            continue;
        }
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if name == "metadata.json"
            || name == "session.json"
            || name == "conversation.json"
            || name.ends_with(".metadata.json")
        {
            json_files.push(p);
        }
    }
    json_files.sort();
    json_files.truncate(MAX_ANTIGRAVITY_FILES_PER_DIR);

    let mut matched = false;
    let mut model: Option<String> = None;
    let mut active_task: Option<String> = None;
    let mut steps: Option<u64> = None;
    let fallback_mtime = file_mtime_dt(session_dir);
    let mut last_activity_at: Option<DateTime<Local>> = None;
    let mut recent_events = Vec::new();

    for file_path in &json_files {
        let Some(text) = read_bounded_exact_utf8(file_path, root, MAX_METADATA_FILE_BYTES) else {
            continue;
        };
        let Ok(JsonValue::Object(obj)) = serde_json::from_str::<JsonValue>(&text) else {
            continue;
        };

        if json_object_matches_project(&obj, project_dir) {
            matched = true;
        }
        if model.is_none() {
            model = first_truthy_json(&obj, &["model", "model_name", "modelName", "selected_model"])
                .and_then(|v| v.as_str())
                .map(shorten_model_name);
        }
        if active_task.is_none() {
            active_task = first_truthy_json(&obj, &["task", "active_task", "title", "summary", "goal"])
                .and_then(|v| v.as_str())
                .map(|s| truncate_clean_text(s, 80))
                .filter(|s| !s.is_empty());
        }
        if steps.is_none() {
            steps = first_truthy_json(&obj, &["steps", "step_count", "turns", "turn_count", "message_count"])
                .and_then(|v| v.as_u64());
        }
        let ts = [
            parse_epoch_or_iso_json(obj.get("updated_at")),
            parse_epoch_or_iso_json(obj.get("updatedAt")),
            parse_epoch_or_iso_json(obj.get("last_activity_at")),
            parse_epoch_or_iso_json(obj.get("timestamp")),
        ]
        .into_iter()
        .flatten()
        .max();
        if let Some(t) = ts {
            last_activity_at = match last_activity_at {
                Some(prev) if prev >= t => Some(prev),
                _ => Some(t),
            };
        }
    }

    if !matched {
        return None;
    }

    let resolved_activity = last_activity_at.or(fallback_mtime);

    let session_id = session_dir
        .file_name()
        .map(|n| shorten_session_id(&n.to_string_lossy()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "session".to_string());

    if allow_remote_logs {
        if let Some(ref task) = active_task {
            let time_str = resolved_activity
                .map(|dt| dt.format("%H:%M:%S").to_string())
                .unwrap_or_else(|| "--:--:--".to_string());
            recent_events.push(LiveEvent {
                time: time_str,
                kind: "step".to_string(),
                text: truncate_clean_text(task, 120),
            });
        }
    }

    Some(AntigravitySessionData {
        session_id,
        model,
        active_task,
        steps,
        last_activity_at: resolved_activity,
        recent_events,
    })
}

fn find_antigravity_session(
    roots: &[PathBuf],
    project_dir: &Path,
    allow_remote_logs: bool,
) -> Option<AntigravitySessionData> {
    let mut best: Option<AntigravitySessionData> = None;

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut dirs: Vec<(i128, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() && is_within_root(&p, root) {
                let mtime_ns = fs::metadata(&p)
                    .map(|m| metadata_mtime_nanos(&m))
                    .unwrap_or(0);
                dirs.push((mtime_ns, p));
            }
        }
        dirs.sort_by_key(|a| std::cmp::Reverse(a.0));

        for (_, session_dir) in dirs.into_iter().take(MAX_ANTIGRAVITY_DIRS_SCAN) {
            if let Some(cand) =
                inspect_antigravity_session_dir(&session_dir, root, project_dir, allow_remote_logs)
            {
                let replace = match &best {
                    None => true,
                    Some(prev) => cand.last_activity_at > prev.last_activity_at,
                };
                if replace {
                    best = Some(cand);
                }
            }
        }
    }

    best
}

impl AgentAdapter for AntigravityAdapter {
    fn id(&self) -> &'static str {
        "antigravity"
    }

    fn display_name(&self) -> &'static str {
        "Antigravity"
    }

    fn priority(&self) -> u8 {
        80
    }

    fn probe(&self, ctx: &AdapterContext<'_>) -> Option<AgentSnapshot> {
        let live_proc = find_matching_agent_by_name(ctx.process_snapshot, ctx.project_dir, "agy");
        let session = find_antigravity_session(
            &ctx.config.antigravity_stats.roots,
            ctx.project_dir,
            ctx.allow_remote_logs,
        );

        if live_proc.is_none() && session.is_none() {
            return None;
        }

        let mut metrics = Vec::with_capacity(MAX_AGENT_METRICS);
        let mut active_task = None;
        let mut last_activity_at = None;
        let mut recent_events = Vec::new();

        if let Some(sess) = session {
            if let Some(model) = sess.model {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new("model", "Model", model, Some("accent")),
                );
            }
            push_metric_unique(
                &mut metrics,
                AgentMetric::new(
                    "session",
                    "Oturum",
                    sess.session_id,
                    if live_proc.is_some() {
                        Some("ok")
                    } else {
                        Some("muted")
                    },
                ),
            );
            if let Some(steps) = sess.steps.filter(|&s| s > 0) {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new("steps", "Adım", steps.to_string(), Some("muted")),
                );
            }
            active_task = sess.active_task;
            last_activity_at = sess.last_activity_at;
            if ctx.allow_remote_logs {
                recent_events = sess.recent_events;
            }
        }

        let (pid, pid_alive) = match live_proc {
            Some(ref proc_match) => {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new(
                        "process",
                        "Süreç",
                        format!("PID {}", proc_match.pid),
                        Some("ok"),
                    ),
                );
                (Some(proc_match.pid), true)
            }
            None => (None, false),
        };

        if let Some(dt) = last_activity_at {
            let tone = if is_recent_activity(ctx.now, dt) {
                Some("ok")
            } else {
                Some("muted")
            };
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("activity", "Etkinlik", format_relative_age(ctx.now, dt), tone),
            );
        }

        let state_hint = if pid_alive {
            Some("RUNNING".to_string())
        } else if last_activity_at.is_some_and(|dt| is_recent_activity(ctx.now, dt)) {
            Some("ACTIVE".to_string())
        } else {
            None
        };

        Some(AgentSnapshot {
            adapter_id: self.id().to_string(),
            agent_name: self.display_name().to_string(),
            state_hint,
            active_task,
            pid,
            pid_alive,
            last_activity_at,
            metrics,
            recent_events,
        })
    }
}

// =========================================================================
// 4. CodexCliAdapter (priority 75) — live `codex` + `~/.codex/sessions/`
// =========================================================================

pub struct CodexCliAdapter;

struct CodexSessionData {
    session_id: Option<String>,
    model: Option<String>,
    last_tool: Option<String>,
    tool_calls: usize,
    turn_count: usize,
    last_activity_at: Option<DateTime<Local>>,
    recent_events: Vec<LiveEvent>,
}

fn extract_codex_cwd_and_meta(
    text: &str,
    project_dir: &Path,
) -> (bool, Option<String>, Option<String>) {
    let mut matched = false;
    let mut session_id = None;
    let mut model = None;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(JsonValue::Object(obj)) = serde_json::from_str::<JsonValue>(trimmed) else {
            continue;
        };
        let payload = obj.get("payload").and_then(|v| v.as_object());

        if let Some(cwd) = payload
            .and_then(|p| first_truthy_json(p, &["cwd", "project_dir", "workspace"]))
            .or_else(|| first_truthy_json(&obj, &["cwd", "project_dir", "workspace"]))
            .and_then(|v| v.as_str())
        {
            if path_matches_project(cwd, project_dir) {
                matched = true;
            }
        }

        if session_id.is_none() {
            session_id = payload
                .and_then(|p| first_truthy_json(p, &["id", "session_id"]))
                .or_else(|| first_truthy_json(&obj, &["session_id", "id"]))
                .and_then(|v| v.as_str())
                .map(shorten_session_id);
        }

        if let Some(m) = payload
            .and_then(|p| first_truthy_json(p, &["model", "model_name"]))
            .or_else(|| first_truthy_json(&obj, &["model", "model_name"]))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            model = Some(shorten_model_name(m));
        }
    }

    (matched, session_id, model)
}

fn parse_codex_jsonl(
    path: &Path,
    root: &Path,
    project_dir: &Path,
    allow_remote_logs: bool,
) -> Option<CodexSessionData> {
    let head = read_head_bounded_utf8(path, root, JSONL_HEAD_BYTES)?;
    let (head_matched, head_session_id, head_model) = extract_codex_cwd_and_meta(&head, project_dir);

    let tail = read_tail_bounded_utf8(path, root, JSONL_TAIL_BYTES)?;
    let (tail_matched, tail_session_id, tail_model) = extract_codex_cwd_and_meta(&tail, project_dir);

    if !head_matched && !tail_matched {
        return None;
    }

    let fallback_mtime = file_mtime_dt(path);
    let mut model = tail_model.or(head_model);
    let session_id = head_session_id.or(tail_session_id).or_else(|| {
        path.file_stem()
            .map(|s| shorten_session_id(&s.to_string_lossy()))
    });
    let mut last_tool: Option<String> = None;
    let mut tool_calls = 0usize;
    let mut turn_count = 0usize;
    let mut last_activity_at: Option<DateTime<Local>> = None;
    let mut events = Vec::new();

    for line in tail.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(JsonValue::Object(obj)) = serde_json::from_str::<JsonValue>(trimmed) else {
            continue;
        };

        let line_ts = parse_epoch_or_iso_json(first_truthy_json(
            &obj,
            &["timestamp", "created_at", "time", "at"],
        ));
        if let Some(ts) = line_ts {
            last_activity_at = match last_activity_at {
                Some(prev) if prev >= ts => Some(prev),
                _ => Some(ts),
            };
        }
        let time_str = line_ts
            .or(fallback_mtime)
            .map(|dt| dt.format("%H:%M:%S").to_string())
            .unwrap_or_else(|| "--:--:--".to_string());

        let payload = obj.get("payload").and_then(|v| v.as_object());
        if let Some(m) = payload
            .and_then(|p| first_truthy_json(p, &["model", "model_name"]))
            .or_else(|| first_truthy_json(&obj, &["model", "model_name"]))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            model = Some(shorten_model_name(m));
        }

        let top_type = obj
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let payload_type = payload
            .and_then(|p| p.get("type"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        if matches!(
            payload_type.as_str(),
            "function_call" | "custom_tool_call" | "tool_call"
        ) || matches!(top_type.as_str(), "function_call" | "tool_call")
        {
            if let Some(name) = payload
                .and_then(|p| first_truthy_json(p, &["name", "tool", "tool_name"]))
                .or_else(|| first_truthy_json(&obj, &["name", "tool", "tool_name"]))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                tool_calls += 1;
                turn_count += 1;
                last_tool = Some(truncate_clean_text(name, 32));
                if allow_remote_logs {
                    let preview = payload
                        .and_then(|p| p.get("arguments"))
                        .and_then(|arg| match arg {
                            JsonValue::Object(m) => distill_tool_preview_from_params(m),
                            JsonValue::String(s) => serde_json::from_str::<JsonValue>(s)
                                .ok()
                                .and_then(|v| v.as_object().and_then(distill_tool_preview_from_params)),
                            _ => None,
                        });
                    let text = match preview {
                        Some(p) => format!("{name} → {p}"),
                        None => name.to_string(),
                    };
                    events.push(LiveEvent {
                        time: time_str,
                        kind: "tool".to_string(),
                        text: truncate_clean_text(&text, 120),
                    });
                }
            }
        } else if matches!(
            payload_type.as_str(),
            "agent_message" | "message" | "task_complete"
        ) || top_type == "turn_context"
        {
            turn_count += 1;
        }
    }

    if events.len() > MAX_ADAPTER_EVENTS {
        events = events.split_off(events.len() - MAX_ADAPTER_EVENTS);
    }

    Some(CodexSessionData {
        session_id,
        model,
        last_tool,
        tool_calls,
        turn_count,
        last_activity_at: last_activity_at.or(fallback_mtime),
        recent_events: events,
    })
}

fn find_codex_session(
    codex_root: &Path,
    project_dir: &Path,
    allow_remote_logs: bool,
) -> Option<CodexSessionData> {
    if !codex_root.is_dir() {
        return None;
    }

    let mut files: Vec<(i128, PathBuf)> = Vec::new();
    for entry in WalkDir::new(codex_root)
        .max_depth(4)
        .into_iter()
        .flatten()
        .take(MAX_CODEX_WALK_ENTRIES)
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        if !is_within_root(path, codex_root) {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            files.push((metadata_mtime_nanos(&meta), path.to_path_buf()));
        }
    }

    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, file_path) in files.into_iter().take(MAX_CODEX_FILES_SCAN) {
        if let Some(sess) = parse_codex_jsonl(&file_path, codex_root, project_dir, allow_remote_logs)
        {
            return Some(sess);
        }
    }
    None
}

impl AgentAdapter for CodexCliAdapter {
    fn id(&self) -> &'static str {
        "codex_cli"
    }

    fn display_name(&self) -> &'static str {
        "Codex CLI"
    }

    fn priority(&self) -> u8 {
        75
    }

    fn probe(&self, ctx: &AdapterContext<'_>) -> Option<AgentSnapshot> {
        let live_proc = find_matching_agent_by_name(ctx.process_snapshot, ctx.project_dir, "codex");
        let session = ctx
            .codex_sessions_dir
            .as_deref()
            .and_then(|root| find_codex_session(root, ctx.project_dir, ctx.allow_remote_logs));

        if live_proc.is_none() && session.is_none() {
            return None;
        }

        let mut metrics = Vec::with_capacity(MAX_AGENT_METRICS);
        let mut last_activity_at = None;
        let mut recent_events = Vec::new();

        if let Some(sess) = session {
            if let Some(model) = sess.model {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new("model", "Model", model, Some("accent")),
                );
            }
            if let Some(tool) = sess.last_tool {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new("last_tool", "Son Araç", tool, Some("ok")),
                );
            }
            if sess.tool_calls > 0 {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new(
                        "tools",
                        "Araç",
                        format!("{} çağrı", sess.tool_calls),
                        Some("muted"),
                    ),
                );
            } else if let Some(sid) = sess.session_id {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new("session", "Oturum", sid, Some("muted")),
                );
            } else if sess.turn_count > 0 {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new("steps", "Adım", sess.turn_count.to_string(), Some("muted")),
                );
            }
            last_activity_at = sess.last_activity_at;
            if ctx.allow_remote_logs {
                recent_events = sess.recent_events;
            }
        }

        let (pid, pid_alive) = match live_proc {
            Some(ref proc_match) => {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new(
                        "process",
                        "Süreç",
                        format!("PID {}", proc_match.pid),
                        Some("ok"),
                    ),
                );
                (Some(proc_match.pid), true)
            }
            None => (None, false),
        };

        if let Some(dt) = last_activity_at {
            let tone = if is_recent_activity(ctx.now, dt) {
                Some("ok")
            } else {
                Some("muted")
            };
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("activity", "Etkinlik", format_relative_age(ctx.now, dt), tone),
            );
        }

        let state_hint = if pid_alive {
            Some("RUNNING".to_string())
        } else if last_activity_at.is_some_and(|dt| is_recent_activity(ctx.now, dt)) {
            Some("ACTIVE".to_string())
        } else {
            None
        };

        Some(AgentSnapshot {
            adapter_id: self.id().to_string(),
            agent_name: self.display_name().to_string(),
            state_hint,
            active_task: None,
            pid,
            pid_alive,
            last_activity_at,
            metrics,
            recent_events,
        })
    }
}

// =========================================================================
// 5. IdeExtensionAgentAdapter (priority 65) — VS Code Cline & Roo Code
// =========================================================================

pub struct IdeExtensionAgentAdapter;

const IDE_EXTENSION_SPECS: &[(&str, &str, &str)] = &[
    ("saoudrizwan.claude-dev", "cline", "Cline"),
    ("rooveterinaryinc.roo-cline", "roo_code", "Roo Code"),
];

struct IdeTaskMatch {
    adapter_id: &'static str,
    agent_name: &'static str,
    active_task: Option<String>,
    model: Option<String>,
    steps: usize,
    last_activity_at: Option<DateTime<Local>>,
    recent_events: Vec<LiveEvent>,
}

fn text_mentions_project_cwd(raw: &str, project_dir: &Path) -> bool {
    const MARKER: &str = "Current Working Directory (";
    let mut rest = raw;
    while let Some(idx) = rest.find(MARKER) {
        let after = &rest[idx + MARKER.len()..];
        if let Some(close) = after.find(')') {
            let candidate = after[..close].trim();
            if path_matches_project(candidate, project_dir) {
                return true;
            }
            rest = &after[close + 1..];
        } else {
            break;
        }
    }
    false
}

fn task_dir_latest_mtime_ns(task_dir: &Path) -> i128 {
    let mut best = fs::metadata(task_dir)
        .map(|m| metadata_mtime_nanos(&m))
        .unwrap_or(0);
    for fname in [
        "ui_messages.json",
        "task_metadata.json",
        "api_conversation_history.json",
    ] {
        if let Ok(meta) = fs::metadata(task_dir.join(fname)) {
            best = best.max(metadata_mtime_nanos(&meta));
        }
    }
    best
}

fn inspect_ide_task_dir(
    task_dir: &Path,
    tasks_root: &Path,
    adapter_id: &'static str,
    agent_name: &'static str,
    project_dir: &Path,
    allow_remote_logs: bool,
) -> Option<IdeTaskMatch> {
    if !task_dir.is_dir() || !is_within_root(task_dir, tasks_root) {
        return None;
    }

    let mut matched = false;
    let mut model: Option<String> = None;
    let mut active_task: Option<String> = None;
    let mut steps = 0usize;
    let fallback_mtime = nanos_to_local_dt(task_dir_latest_mtime_ns(task_dir));
    let mut last_activity_at: Option<DateTime<Local>> = None;
    let mut recent_events = Vec::new();

    // 1. Inspect `task_metadata.json` (bounded)
    let meta_path = task_dir.join("task_metadata.json");
    if let Some(meta_text) = read_bounded_exact_utf8(&meta_path, tasks_root, MAX_METADATA_FILE_BYTES)
    {
        if let Ok(JsonValue::Object(obj)) = serde_json::from_str::<JsonValue>(&meta_text) {
            if json_object_matches_project(&obj, project_dir) {
                matched = true;
            }
            if let Some(files) = obj.get("files_in_context").and_then(|v| v.as_array()) {
                for entry in files {
                    if let Some(p) = entry
                        .as_object()
                        .and_then(|m| m.get("path"))
                        .and_then(|v| v.as_str())
                    {
                        if path_matches_project(p, project_dir) {
                            matched = true;
                            break;
                        }
                    }
                }
            }
            if let Some(usages) = obj.get("model_usage").and_then(|v| v.as_array()) {
                for u in usages.iter().rev() {
                    if let Some(m) = u
                        .as_object()
                        .and_then(|o| first_truthy_json(o, &["model_id", "model", "modelId"]))
                        .and_then(|v| v.as_str())
                    {
                        model = Some(shorten_model_name(m));
                        break;
                    }
                }
            }
            if model.is_none() {
                model = first_truthy_json(&obj, &["model", "model_id", "modelId"])
                    .and_then(|v| v.as_str())
                    .map(shorten_model_name);
            }
            if active_task.is_none() {
                active_task = first_truthy_json(&obj, &["task", "title", "summary"])
                    .and_then(|v| v.as_str())
                    .map(|s| truncate_clean_text(s, 80))
                    .filter(|s| !s.is_empty());
            }
            if let Some(ts) = parse_epoch_or_iso_json(first_truthy_json(
                &obj,
                &["updated_at", "updatedAt", "last_activity_at", "ts"],
            )) {
                last_activity_at = match last_activity_at {
                    Some(prev) if prev >= ts => Some(prev),
                    _ => Some(ts),
                };
            }
        }
    }

    // 2. Inspect `ui_messages.json` (bounded)
    let ui_path = task_dir.join("ui_messages.json");
    if let Some(ui_text) = read_bounded_exact_utf8(&ui_path, tasks_root, MAX_METADATA_FILE_BYTES) {
        if let Ok(JsonValue::Array(items)) = serde_json::from_str::<JsonValue>(&ui_text) {
            steps = items.len();
            for item in &items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                if json_object_matches_project(obj, project_dir) {
                    matched = true;
                }
                if let Some(ts) = parse_epoch_or_iso_json(first_truthy_json(
                    obj,
                    &["ts", "timestamp", "created_at"],
                )) {
                    last_activity_at = match last_activity_at {
                        Some(prev) if prev >= ts => Some(prev),
                        _ => Some(ts),
                    };
                }
                let say = obj
                    .get("say")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let ask = obj
                    .get("ask")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let text = obj.get("text").and_then(|v| v.as_str()).unwrap_or("");

                if say == "task" && active_task.is_none() && !text.trim().is_empty() {
                    active_task = Some(truncate_clean_text(text, 80));
                }

                // Cline/Roo Code tool messages often embed JSON `{ "tool": "...", "path": "..." }` in `text`
                if (say == "tool" || ask == "tool") && text.trim_start().starts_with('{') {
                    if let Ok(JsonValue::Object(tool_obj)) = serde_json::from_str::<JsonValue>(text)
                    {
                        if json_object_matches_project(&tool_obj, project_dir) {
                            matched = true;
                        }
                        if allow_remote_logs {
                            let tool_name = tool_obj
                                .get("tool")
                                .and_then(|v| v.as_str())
                                .unwrap_or("tool");
                            let target = distill_tool_preview_from_params(&tool_obj);
                            let label = match target {
                                Some(t) => format!("{tool_name} → {t}"),
                                None => tool_name.to_string(),
                            };
                            let time_str = parse_epoch_or_iso_json(obj.get("ts"))
                                .or(last_activity_at)
                                .or(fallback_mtime)
                                .map(|dt| dt.format("%H:%M:%S").to_string())
                                .unwrap_or_else(|| "--:--:--".to_string());
                            recent_events.push(LiveEvent {
                                time: time_str,
                                kind: "tool".to_string(),
                                text: truncate_clean_text(&label, 120),
                            });
                        }
                    }
                }
            }
        }
    }

    // 3. Fallback: inspect bounded head of `api_conversation_history.json` for `Current Working Directory (...)`
    if !matched {
        let hist_path = task_dir.join("api_conversation_history.json");
        if let Some(head) = read_head_bounded_utf8(&hist_path, tasks_root, IDE_HISTORY_HEAD_BYTES) {
            if text_mentions_project_cwd(&head, project_dir) {
                matched = true;
            }
        }
    }

    if !matched {
        return None;
    }

    if recent_events.len() > MAX_ADAPTER_EVENTS {
        recent_events = recent_events.split_off(recent_events.len() - MAX_ADAPTER_EVENTS);
    }

    Some(IdeTaskMatch {
        adapter_id,
        agent_name,
        active_task,
        model,
        steps,
        last_activity_at: last_activity_at.or(fallback_mtime),
        recent_events,
    })
}

impl AgentAdapter for IdeExtensionAgentAdapter {
    fn id(&self) -> &'static str {
        "ide_extension"
    }

    fn display_name(&self) -> &'static str {
        "IDE Extension Agent"
    }

    fn priority(&self) -> u8 {
        65
    }

    fn probe(&self, ctx: &AdapterContext<'_>) -> Option<AgentSnapshot> {
        let global_storage = ctx.vscode_global_storage_dir.as_deref()?;
        if !global_storage.is_dir() {
            return None;
        }

        let mut best: Option<IdeTaskMatch> = None;

        for &(ext_dir, adapter_id, agent_name) in IDE_EXTENSION_SPECS {
            let tasks_root = global_storage.join(ext_dir).join("tasks");
            if !tasks_root.is_dir() || !is_within_root(&tasks_root, global_storage) {
                continue;
            }
            let Ok(entries) = fs::read_dir(&tasks_root) else {
                continue;
            };
            let mut task_dirs: Vec<(i128, PathBuf)> = Vec::new();
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() && is_within_root(&p, &tasks_root) {
                    task_dirs.push((task_dir_latest_mtime_ns(&p), p));
                }
            }
            task_dirs.sort_by_key(|a| std::cmp::Reverse(a.0));

            for (_, task_dir) in task_dirs.into_iter().take(MAX_IDE_TASKS_SCAN) {
                if let Some(cand) = inspect_ide_task_dir(
                    &task_dir,
                    &tasks_root,
                    adapter_id,
                    agent_name,
                    ctx.project_dir,
                    ctx.allow_remote_logs,
                ) {
                    let replace = match &best {
                        None => true,
                        Some(prev) => cand.last_activity_at > prev.last_activity_at,
                    };
                    if replace {
                        best = Some(cand);
                    }
                    // Since task_dirs are sorted newest-first, first match per extension is newest.
                    break;
                }
            }
        }

        let matched = best?;

        let mut metrics = Vec::with_capacity(MAX_AGENT_METRICS);
        push_metric_unique(
            &mut metrics,
            AgentMetric::new("extension", "Eklenti", matched.agent_name, Some("accent")),
        );
        if let Some(ref model) = matched.model {
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("model", "Model", model.as_str(), Some("accent")),
            );
        }
        if matched.steps > 0 {
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("steps", "Adım", matched.steps.to_string(), Some("muted")),
            );
        }
        if let Some(dt) = matched.last_activity_at {
            let tone = if is_recent_activity(ctx.now, dt) {
                Some("ok")
            } else {
                Some("muted")
            };
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("activity", "Etkinlik", format_relative_age(ctx.now, dt), tone),
            );
        }

        let state_hint = if matched
            .last_activity_at
            .is_some_and(|dt| is_recent_activity(ctx.now, dt))
        {
            Some("ACTIVE".to_string())
        } else {
            None
        };

        Some(AgentSnapshot {
            adapter_id: matched.adapter_id.to_string(),
            agent_name: matched.agent_name.to_string(),
            state_hint,
            active_task: matched.active_task,
            pid: None,
            pid_alive: false,
            last_activity_at: matched.last_activity_at,
            metrics,
            recent_events: if ctx.allow_remote_logs {
                matched.recent_events
            } else {
                Vec::new()
            },
        })
    }
}

// =========================================================================
// 6. GenericCliAdapter (priority 50) — aider/opencode/goose/gemini + fallback
// =========================================================================

pub struct GenericCliAdapter;

impl AgentAdapter for GenericCliAdapter {
    fn id(&self) -> &'static str {
        "generic_cli"
    }

    fn display_name(&self) -> &'static str {
        "CLI Agent"
    }

    fn priority(&self) -> u8 {
        50
    }

    fn probe(&self, ctx: &AdapterContext<'_>) -> Option<AgentSnapshot> {
        let live_proc = find_matching_agent(ctx.process_snapshot, ctx.project_dir);

        let agent_name = live_proc
            .as_ref()
            .map(|m| m.agent.to_string())
            .or_else(|| {
                ctx.passive
                    .and_then(|p| p.detected_agent.as_ref())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_default();

        let (pid, pid_alive) = match live_proc {
            Some(ref m) => (Some(m.pid), true),
            None => match ctx.passive {
                Some(p) => (p.pid, p.pid_alive),
                None => (None, false),
            },
        };

        let mut metrics = Vec::with_capacity(MAX_AGENT_METRICS);

        if !agent_name.is_empty() {
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("agent", "Ajan", agent_name.as_str(), Some("accent")),
            );
        }

        if let Some(live_pid) = pid.filter(|_| pid_alive) {
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("process", "Süreç", format!("PID {live_pid}"), Some("ok")),
            );
        }

        if let Some(progress) = ctx.progress {
            let tone = if progress.done >= progress.total && progress.total > 0 {
                Some("ok")
            } else {
                Some("accent")
            };
            push_metric_unique(
                &mut metrics,
                AgentMetric::new("progress", "İlerleme", progress.label.as_str(), tone),
            );
        } else if let Some(bmad) = ctx.bmad.filter(|b| b.total > 0) {
            let tone = if bmad.done >= bmad.total {
                Some("ok")
            } else {
                Some("accent")
            };
            push_metric_unique(
                &mut metrics,
                AgentMetric::new(
                    "progress",
                    "BMAD",
                    format!("{}/{}", bmad.done, bmad.total),
                    tone,
                ),
            );
        }

        if let Some(git) = ctx.git {
            if git.dirty_count > 0 {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new(
                        "git_dirty",
                        "Değişiklik",
                        format!("{} dosya", git.dirty_count),
                        Some("warn"),
                    ),
                );
            }
            if let Some(ref branch) = git.branch {
                push_metric_unique(
                    &mut metrics,
                    AgentMetric::new("branch", "Dal", truncate_clean_text(branch, 28), Some("muted")),
                );
            }
        }

        if agent_name.is_empty() && metrics.is_empty() {
            return None;
        }

        let state_hint = if pid_alive {
            Some("RUNNING".to_string())
        } else {
            None
        };

        let active_task = ctx.passive.and_then(|p| p.active_story.clone());
        let last_activity_at = ctx.passive.and_then(|p| p.last_activity_at);

        Some(AgentSnapshot {
            adapter_id: self.id().to_string(),
            agent_name,
            state_hint,
            active_task,
            pid,
            pid_alive,
            last_activity_at,
            metrics,
            recent_events: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    use tempfile::TempDir;

    use crate::collectors::passive::ProcessEntry;
    use crate::collectors::projects::GitCommit;

    fn fixed_now(rfc3339: &str) -> DateTime<Local> {
        DateTime::parse_from_rfc3339(rfc3339)
            .expect("valid test timestamp")
            .with_timezone(&Local)
    }

    fn test_config() -> VergilConfig {
        let mut cfg = VergilConfig::default();
        cfg.antigravity_stats.roots = Vec::new();
        cfg
    }

    fn base_ctx<'a>(
        project_dir: &'a Path,
        config: &'a VergilConfig,
        snapshot: &'a ProcessSnapshot,
        now: DateTime<Local>,
    ) -> AdapterContext<'a> {
        AdapterContext {
            project_dir,
            config,
            process_snapshot: snapshot,
            passive: None,
            bmad: None,
            progress: None,
            git: None,
            now,
            allow_remote_logs: true,
            claude_projects_dir: None,
            codex_sessions_dir: None,
            vscode_global_storage_dir: None,
        }
    }

    fn proc_entry(pid: u32, name: &str, cwd: &Path) -> ProcessEntry {
        ProcessEntry {
            pid,
            parent_pid: None,
            name: name.to_string(),
            exe: None,
            cmd: vec![name.to_string()],
            cwd: Some(cwd.to_path_buf()),
            start_time_secs: 1_798_300_000.0,
            is_zombie: false,
        }
    }

    #[test]
    fn vergil_yaml_adapter_reads_declarative_fields_bom_and_ignores_phase5_commands() {
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path().join("sample-proj");
        fs::create_dir_all(&proj).unwrap();

        let yaml = format!(
            "\u{feff}{}",
            r#"version: 1
agent: custom-agent
task: Build adapter registry
status: active
commands:
  start: ["echo", "must-never-run"]
security:
  sandbox: true
metrics:
  - key: model
    label: Model
    value: custom-model-v2
    tone: accent
  - key: queue
    label: Kuyruk
    value: "3 görev"
    tone: ok
  - key: bad_tone
    label: Test
    value: val
    tone: invalid_tone
  - key: fourth
    label: Dördüncü
    value: "4"
  - key: fifth
    label: Beşinci
    value: "5"
"#
        );
        fs::write(proj.join(".vergil.yaml"), yaml).unwrap();

        let cfg = test_config();
        let snap = ProcessSnapshot::default();
        let ctx = base_ctx(&proj, &cfg, &snap, fixed_now("2026-12-28T20:00:00+03:00"));

        let result = AdapterRegistry::default().probe(&ctx).expect("yaml snapshot");
        assert_eq!(result.adapter_id, "vergil_yaml");
        assert_eq!(result.agent_name, "custom-agent");
        assert_eq!(result.state_hint.as_deref(), Some("ACTIVE"));
        assert_eq!(result.active_task.as_deref(), Some("Build adapter registry"));
        assert_eq!(result.metrics.len(), MAX_AGENT_METRICS);
        assert_eq!(result.metrics[0].key, "model");
        assert_eq!(result.metrics[0].tone.as_deref(), Some("accent"));
        assert_eq!(result.metrics[2].key, "bad_tone");
        assert_eq!(result.metrics[2].tone, None);

        // Falls back to `.vergil/state.json` when `.vergil.yaml` is absent
        fs::remove_file(proj.join(".vergil.yaml")).unwrap();
        fs::create_dir_all(proj.join(".vergil")).unwrap();
        fs::write(
            proj.join(".vergil").join("state.json"),
            r#"{"agent":"state-bot","task":"Sync","status":"RUNNING","metrics":{"stage":"verify"}}"#,
        )
        .unwrap();

        let state_res = AdapterRegistry::default()
            .probe(&ctx)
            .expect("state.json snapshot");
        assert_eq!(state_res.adapter_id, "vergil_yaml");
        assert_eq!(state_res.agent_name, "state-bot");
        assert_eq!(state_res.state_hint.as_deref(), Some("RUNNING"));
        assert_eq!(state_res.active_task.as_deref(), Some("Sync"));
        assert!(state_res.metrics.iter().any(|m| m.key == "stage" && m.value == "verify"));
    }

    #[test]
    fn claude_code_adapter_reads_bounded_tail_metrics_and_respects_log_privacy() {
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path().join("workspace-alpha");
        let claude_root = tmp.path().join("claude-projects");
        fs::create_dir_all(&proj).unwrap();

        let encoded = encode_claude_project_slug(&resolve_non_strict(&proj).to_string_lossy());
        let proj_session_dir = claude_root.join(encoded);
        fs::create_dir_all(&proj_session_dir).unwrap();

        // Write > 64 KiB of old lines followed by recent tool calls and model updates
        let mut content = String::new();
        let filler = "x".repeat(256);
        for i in 0..320 {
            content.push_str(&format!(
                r#"{{"type":"assistant","timestamp":"2026-12-28T18:00:00+03:00","message":{{"model":"old-model","content":[{{"type":"text","text":"old-{i}-{filler}"}}]}}}}"#
            ));
            content.push('\n');
        }
        let proj_json = serde_json::to_string(&proj.to_string_lossy().to_string()).unwrap();
        for idx in 1..=6 {
            let line = format!(
                r#"{{"type":"assistant","cwd":{proj_json},"timestamp":"2026-12-28T19:58:0{idx}+03:00","message":{{"model":"claude-sonnet-4","content":[{{"type":"tool_use","name":"Edit","input":{{"file_path":"/repo/src/mod_{idx}.rs","content":"PRIVATE_BODY"}}}}]}}}}"#
            );
            content.push_str(&line);
            content.push('\n');
        }
        content.push_str(&format!(
            r#"{{"type":"assistant","cwd":{proj_json},"timestamp":"2026-12-28T19:59:10+03:00","message":{{"model":"claude-sonnet-4","content":[{{"type":"tool_use","name":"Bash","input":{{"command":"API_KEY=sk-secret999 cargo test"}}}}]}}}}"#
        ));
        content.push('\n');

        let jsonl_path = proj_session_dir.join("session-001.jsonl");
        fs::write(&jsonl_path, content).unwrap();
        assert!(fs::metadata(&jsonl_path).unwrap().len() > JSONL_TAIL_BYTES);

        let cfg = test_config();
        let snap = ProcessSnapshot::default();
        let now = fixed_now("2026-12-28T20:00:00+03:00");

        let mut ctx_logs_on = base_ctx(&proj, &cfg, &snap, now);
        ctx_logs_on.claude_projects_dir = Some(claude_root.clone());
        ctx_logs_on.allow_remote_logs = true;

        let res = AdapterRegistry::default()
            .probe(&ctx_logs_on)
            .expect("claude snapshot");
        assert_eq!(res.adapter_id, "claude_code");
        assert_eq!(res.agent_name, "Claude Code");
        assert_eq!(res.state_hint.as_deref(), Some("ACTIVE"));
        assert!(res.metrics.len() <= MAX_AGENT_METRICS);
        assert!(res
            .metrics
            .iter()
            .any(|m| m.key == "model" && m.value == "claude-sonnet-4"));
        assert!(res
            .metrics
            .iter()
            .any(|m| m.key == "last_tool" && m.value == "Bash"));
        assert_eq!(res.recent_events.len(), MAX_ADAPTER_EVENTS);
        let last_event = res.recent_events.last().unwrap();
        assert_eq!(last_event.kind, "tool");
        assert!(last_event.text.contains("Bash"));
        assert!(last_event.text.contains("API_KEY=***"));
        assert!(!last_event.text.contains("sk-secret999"));
        assert!(res
            .recent_events
            .iter()
            .all(|e| !e.text.contains("PRIVATE_BODY")));

        // Privacy lock: allow_remote_logs == false strips recent_events completely
        let mut ctx_logs_off = base_ctx(&proj, &cfg, &snap, now);
        ctx_logs_off.claude_projects_dir = Some(claude_root);
        ctx_logs_off.allow_remote_logs = false;
        let res_off = AdapterRegistry::default()
            .probe(&ctx_logs_off)
            .expect("claude snapshot without logs");
        assert_eq!(res_off.adapter_id, "claude_code");
        assert!(!res_off.metrics.is_empty());
        assert!(res_off.recent_events.is_empty());
    }

    #[test]
    fn antigravity_adapter_matches_brain_session_and_live_agy_process() {
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path().join("proj-ag");
        let other_proj = tmp.path().join("proj-other");
        let brain_root = tmp.path().join("ag-brain");
        fs::create_dir_all(&proj).unwrap();
        fs::create_dir_all(&other_proj).unwrap();

        let other_session = brain_root.join("other-conv-1111");
        fs::create_dir_all(&other_session).unwrap();
        fs::write(
            other_session.join("metadata.json"),
            serde_json::json!({
                "workspacePath": other_proj.to_string_lossy(),
                "model": "other-model",
                "updated_at": "2026-12-28T19:59:59+03:00"
            })
            .to_string(),
        )
        .unwrap();

        let matched_session = brain_root.join("abcdef12-3456-7890-abcd-ef1234567890");
        fs::create_dir_all(&matched_session).unwrap();
        fs::write(
            matched_session.join("metadata.json"),
            serde_json::json!({
                "workspacePath": proj.to_string_lossy(),
                "model": "gemini-2.5-pro",
                "title": "Refactor collectors",
                "steps": 14,
                "updated_at": "2026-12-28T19:58:00+03:00"
            })
            .to_string(),
        )
        .unwrap();

        let mut cfg = test_config();
        cfg.antigravity_stats.roots = vec![brain_root];
        let snap = ProcessSnapshot {
            processes: vec![proc_entry(4242, "agy.exe", &proj)],
        };
        let ctx = base_ctx(&proj, &cfg, &snap, fixed_now("2026-12-28T20:00:00+03:00"));

        let res = AdapterRegistry::default()
            .probe(&ctx)
            .expect("antigravity snapshot");
        assert_eq!(res.adapter_id, "antigravity");
        assert_eq!(res.agent_name, "Antigravity");
        assert_eq!(res.state_hint.as_deref(), Some("RUNNING"));
        assert_eq!(res.pid, Some(4242));
        assert!(res.pid_alive);
        assert_eq!(res.active_task.as_deref(), Some("Refactor collectors"));
        assert!(res
            .metrics
            .iter()
            .any(|m| m.key == "model" && m.value == "gemini-2.5-pro"));
        assert!(res
            .metrics
            .iter()
            .any(|m| m.key == "session" && m.value == "abcdef12"));
        assert!(res
            .metrics
            .iter()
            .any(|m| m.key == "process" && m.value == "PID 4242"));
    }

    #[test]
    fn codex_cli_adapter_matches_nested_rollout_head_cwd_and_tail_metrics() {
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path().join("proj-codex");
        let codex_root = tmp.path().join("codex-sessions");
        let day_dir = codex_root.join("2026").join("12").join("28");
        fs::create_dir_all(&proj).unwrap();
        fs::create_dir_all(&day_dir).unwrap();

        // Session > 64 KiB so `session_meta` cwd is only in the head while latest tool is in the tail
        let mut lines = String::new();
        lines.push_str(
            &serde_json::json!({
                "timestamp": "2026-12-28T19:00:00+03:00",
                "type": "session_meta",
                "payload": {
                    "id": "codex-sess-998877",
                    "cwd": proj.to_string_lossy(),
                    "model": "gpt-5-codex"
                }
            })
            .to_string(),
        );
        lines.push('\n');

        let pad = "p".repeat(300);
        for i in 0..260 {
            lines.push_str(&format!(
                r#"{{"timestamp":"2026-12-28T19:10:00+03:00","type":"event_msg","payload":{{"type":"agent_message","note":"pad-{i}-{pad}"}}}}"#
            ));
            lines.push('\n');
        }
        lines.push_str(
            &serde_json::json!({
                "timestamp": "2026-12-28T19:59:30+03:00",
                "type": "response_item",
                "payload": {
                    "type": "function_call",
                    "name": "apply_patch",
                    "arguments": "{\"path\":\"/repo/src/lib.rs\"}"
                }
            })
            .to_string(),
        );
        lines.push('\n');

        let rollout = day_dir.join("rollout-20261228-190000-abc.jsonl");
        fs::write(&rollout, lines).unwrap();
        assert!(fs::metadata(&rollout).unwrap().len() > JSONL_TAIL_BYTES);

        let cfg = test_config();
        let snap = ProcessSnapshot::default();
        let mut ctx = base_ctx(&proj, &cfg, &snap, fixed_now("2026-12-28T20:00:00+03:00"));
        ctx.codex_sessions_dir = Some(codex_root);

        let res = AdapterRegistry::default()
            .probe(&ctx)
            .expect("codex snapshot");
        assert_eq!(res.adapter_id, "codex_cli");
        assert_eq!(res.agent_name, "Codex CLI");
        assert_eq!(res.state_hint.as_deref(), Some("ACTIVE"));
        assert!(res
            .metrics
            .iter()
            .any(|m| m.key == "model" && m.value == "gpt-5-codex"));
        assert!(res
            .metrics
            .iter()
            .any(|m| m.key == "last_tool" && m.value == "apply_patch"));
        assert_eq!(res.recent_events.len(), 1);
        assert!(res.recent_events[0].text.contains("apply_patch"));
        assert!(res.recent_events[0].text.contains("lib.rs"));
    }

    #[test]
    fn ide_extension_adapter_detects_cline_and_roo_code_without_plain_vscode_false_positive() {
        let tmp = TempDir::new().unwrap();
        let proj_cline = tmp.path().join("proj-cline");
        let proj_roo = tmp.path().join("proj-roo");
        let proj_plain = tmp.path().join("proj-plain");
        let vscode_storage = tmp.path().join("vscode-global-storage");
        fs::create_dir_all(&proj_cline).unwrap();
        fs::create_dir_all(&proj_roo).unwrap();
        fs::create_dir_all(&proj_plain).unwrap();

        // Cline task fixture
        let cline_task = vscode_storage
            .join("saoudrizwan.claude-dev")
            .join("tasks")
            .join("1798300000001");
        fs::create_dir_all(&cline_task).unwrap();
        fs::write(
            cline_task.join("task_metadata.json"),
            serde_json::json!({
                "files_in_context": [{"path": proj_cline.join("src").join("main.rs").to_string_lossy()}],
                "model_usage": [{"model_id": "claude-3-7-sonnet"}]
            })
            .to_string(),
        )
        .unwrap();
        let now = fixed_now("2026-12-28T20:00:00+03:00");
        let recent_ms = (now.timestamp() - 45) * 1000;
        fs::write(
            cline_task.join("ui_messages.json"),
            serde_json::json!([
                {"ts": recent_ms - 5000, "type": "say", "say": "task", "text": "Add dark mode toggle"},
                {"ts": recent_ms, "type": "say", "say": "tool", "text": "{\"tool\":\"editedExistingFile\",\"path\":\"/app/src/theme.css\"}"}
            ])
            .to_string(),
        )
        .unwrap();

        // Roo Code task fixture matched via api_conversation_history.json Current Working Directory
        let roo_task = vscode_storage
            .join("rooveterinaryinc.roo-cline")
            .join("tasks")
            .join("1798300000002");
        fs::create_dir_all(&roo_task).unwrap();
        fs::write(
            roo_task.join("api_conversation_history.json"),
            serde_json::json!([
                {
                    "role": "user",
                    "content": format!("# Current Working Directory ({})\nFix tests", proj_roo.to_string_lossy())
                }
            ])
            .to_string(),
        )
        .unwrap();
        fs::write(
            roo_task.join("ui_messages.json"),
            serde_json::json!([
                {"ts": recent_ms, "type": "say", "say": "task", "text": "Fix unit tests"}
            ])
            .to_string(),
        )
        .unwrap();

        let cfg = test_config();
        let snap_with_vscode = ProcessSnapshot {
            processes: vec![proc_entry(8888, "Code.exe", &proj_plain)],
        };

        // 1. Cline detected cleanly
        let mut ctx_cline = base_ctx(&proj_cline, &cfg, &snap_with_vscode, now);
        ctx_cline.vscode_global_storage_dir = Some(vscode_storage.clone());
        let res_cline = AdapterRegistry::default()
            .probe(&ctx_cline)
            .expect("cline snapshot");
        assert_eq!(res_cline.adapter_id, "cline");
        assert_eq!(res_cline.agent_name, "Cline");
        assert_eq!(res_cline.state_hint.as_deref(), Some("ACTIVE"));
        assert_eq!(res_cline.active_task.as_deref(), Some("Add dark mode toggle"));
        assert!(res_cline
            .metrics
            .iter()
            .any(|m| m.key == "model" && m.value == "claude-3-7-sonnet"));
        assert_eq!(res_cline.recent_events.len(), 1);
        assert!(res_cline.recent_events[0].text.contains("theme.css"));

        // 2. Roo Code detected cleanly
        let mut ctx_roo = base_ctx(&proj_roo, &cfg, &snap_with_vscode, now);
        ctx_roo.vscode_global_storage_dir = Some(vscode_storage.clone());
        let res_roo = AdapterRegistry::default()
            .probe(&ctx_roo)
            .expect("roo_code snapshot");
        assert_eq!(res_roo.adapter_id, "roo_code");
        assert_eq!(res_roo.agent_name, "Roo Code");
        assert_eq!(res_roo.active_task.as_deref(), Some("Fix unit tests"));

        // 3. Plain VS Code window with no Cline/Roo task -> None (zero false positive)
        let mut ctx_plain = base_ctx(&proj_plain, &cfg, &snap_with_vscode, now);
        ctx_plain.vscode_global_storage_dir = Some(vscode_storage);
        assert!(AdapterRegistry::default().probe(&ctx_plain).is_none());
    }

    #[test]
    fn registry_priority_order_vergil_yaml_beats_claude_beats_generic_cli() {
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path().join("priority-proj");
        fs::create_dir_all(&proj).unwrap();

        let cfg = test_config();
        let now = fixed_now("2026-12-28T20:00:00+03:00");
        let snap = ProcessSnapshot {
            processes: vec![
                proc_entry(1111, "aider", &proj),
                proc_entry(2222, "claude", &proj),
            ],
        };

        // 1. Both `.vergil.yaml`, live `claude`, and live `aider` exist -> `.vergil.yaml` (100) wins
        fs::write(
            proj.join(".vergil.yaml"),
            "agent: yaml-override\ntask: Priority Check\n",
        )
        .unwrap();
        let ctx = base_ctx(&proj, &cfg, &snap, now);
        let r1 = AdapterRegistry::default().probe(&ctx).unwrap();
        assert_eq!(r1.adapter_id, "vergil_yaml");
        assert_eq!(r1.agent_name, "yaml-override");

        // 2. Remove `.vergil.yaml` -> `ClaudeCodeAdapter` (85) beats `GenericCliAdapter` (50)
        fs::remove_file(proj.join(".vergil.yaml")).unwrap();
        let r2 = AdapterRegistry::default().probe(&ctx).unwrap();
        assert_eq!(r2.adapter_id, "claude_code");
        assert_eq!(r2.pid, Some(2222));

        // 3. Only `aider` running + git info -> `GenericCliAdapter` (50) handles it
        let snap_aider = ProcessSnapshot {
            processes: vec![proc_entry(1111, "aider", &proj)],
        };
        let git = GitInfo {
            branch: Some("main".to_string()),
            dirty_count: 3,
            commits: vec![GitCommit {
                hash: "abc1234".to_string(),
                message: "init".to_string(),
                at: "2026-12-28T19:00:00+03:00".to_string(),
            }],
        };
        let mut ctx_aider = base_ctx(&proj, &cfg, &snap_aider, now);
        ctx_aider.git = Some(&git);
        let r3 = AdapterRegistry::default().probe(&ctx_aider).unwrap();
        assert_eq!(r3.adapter_id, "generic_cli");
        assert_eq!(r3.agent_name, "aider");
        assert_eq!(r3.pid, Some(1111));
        assert!(r3.metrics.iter().any(|m| m.key == "agent" && m.value == "aider"));
        assert!(r3.metrics.iter().any(|m| m.key == "git_dirty"));
    }

    #[test]
    fn corrupt_files_and_missing_dirs_never_panic() {
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path().join("broken-proj");
        let missing_dir = tmp.path().join("does-not-exist");
        let claude_root = tmp.path().join("bad-claude");
        let codex_root = tmp.path().join("bad-codex");
        let vscode_root = tmp.path().join("bad-vscode");

        fs::create_dir_all(proj.join(".vergil")).unwrap();
        fs::write(proj.join(".vergil.yaml"), ":\n  - [not valid yaml ::: {{").unwrap();
        fs::write(proj.join(".vergil").join("state.json"), "{broken json!!!").unwrap();

        let encoded = encode_claude_project_slug(&resolve_non_strict(&proj).to_string_lossy());
        fs::create_dir_all(claude_root.join(&encoded)).unwrap();
        fs::write(claude_root.join(&encoded).join("bad.jsonl"), "{not json\n[]\n").unwrap();

        fs::create_dir_all(codex_root.join("2026")).unwrap();
        fs::write(codex_root.join("2026").join("bad.jsonl"), "garbage\n").unwrap();

        let cline_dir = vscode_root
            .join("saoudrizwan.claude-dev")
            .join("tasks")
            .join("bad-task");
        fs::create_dir_all(&cline_dir).unwrap();
        fs::write(cline_dir.join("task_metadata.json"), "{invalid").unwrap();
        fs::write(cline_dir.join("ui_messages.json"), "[invalid").unwrap();

        let mut cfg = test_config();
        cfg.antigravity_stats.roots = vec![missing_dir.clone()];
        let snap = ProcessSnapshot::default();
        let mut ctx = base_ctx(&proj, &cfg, &snap, fixed_now("2026-12-28T20:00:00+03:00"));
        ctx.claude_projects_dir = Some(claude_root);
        ctx.codex_sessions_dir = Some(codex_root);
        ctx.vscode_global_storage_dir = Some(vscode_root);

        // Should never panic and should cleanly ignore corrupt inputs
        let res = AdapterRegistry::default().probe(&ctx);
        // Matched claude folder has corrupt jsonl (0 valid lines, no model/tool),
        // returns empty-metrics snapshot or falls through safely without panicking.
        if let Some(s) = res {
            assert!(s.metrics.len() <= MAX_AGENT_METRICS);
        }

        // Completely missing directories -> clean None
        let mut ctx_missing = base_ctx(&proj, &cfg, &snap, fixed_now("2026-12-28T20:00:00+03:00"));
        ctx_missing.claude_projects_dir = Some(missing_dir.clone());
        ctx_missing.codex_sessions_dir = Some(missing_dir.clone());
        ctx_missing.vscode_global_storage_dir = Some(missing_dir);
        assert!(AdapterRegistry::default().probe(&ctx_missing).is_none());
    }
}
