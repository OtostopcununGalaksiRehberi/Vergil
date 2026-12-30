//! Local usage stats collectors for additional coding agents:
//! Claude Code, Codex CLI, Cline (Desktop SQLite + VS Code JSON), and OpenCode (SQLite).
//!
//! Features:
//! - Separate incremental `(mtime_ns, size)` JSON cache (`~/.vergil/agent-stats-cache.json`)
//!   with atomic writes and injectable paths for deterministic testing.
//! - Strictly read-only SQLite access (`SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`,
//!   250 ms busy timeout, `PRAGMA table_info` schema probing) that never writes or panics.
//! - Double-count protection tailored to each agent's storage semantics.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, UNIX_EPOCH};

use chrono::{DateTime, Local};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};
use walkdir::WalkDir;

use crate::collectors::quotas::format_compact_tokens;
use crate::collectors::stats::{StatsCard, StatsRow};
use crate::collectors::{first_token_u64, parse_timestamp_str, parse_timestamp_value};

pub const AGENT_CACHE_SCHEMA_VERSION: u32 = 1;
const SQLITE_BUSY_TIMEOUT: Duration = Duration::from_millis(250);

static AGENT_CACHE_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Injectable filesystem roots/files for all 4 local coding agents and their shared cache.
#[derive(Debug, Clone)]
pub struct AgentStatsPaths {
    pub claude_projects_root: PathBuf,
    pub codex_sessions_root: PathBuf,
    pub cline_sessions_db: PathBuf,
    pub cline_vscode_tasks_root: PathBuf,
    pub opencode_db: PathBuf,
    pub cache_file: PathBuf,
}

impl AgentStatsPaths {
    /// Default per-user locations for the current OS.
    pub fn default_system() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let vscode_config_root = default_vscode_config_root(&home);
        Self {
            claude_projects_root: home.join(".claude").join("projects"),
            codex_sessions_root: home.join(".codex").join("sessions"),
            cline_sessions_db: home.join(".cline").join("data").join("sessions.db"),
            cline_vscode_tasks_root: vscode_config_root
                .join("Code")
                .join("User")
                .join("globalStorage")
                .join("saoudrizwan.claude-dev")
                .join("tasks"),
            opencode_db: home
                .join(".local")
                .join("share")
                .join("opencode")
                .join("opencode.db"),
            cache_file: home.join(".vergil").join("agent-stats-cache.json"),
        }
    }

    /// Empty/nonexistent paths rooted under `dir`, useful for isolated unit tests.
    pub fn empty_in(dir: &Path) -> Self {
        Self {
            claude_projects_root: dir.join("claude").join("projects"),
            codex_sessions_root: dir.join("codex").join("sessions"),
            cline_sessions_db: dir.join("cline").join("data").join("sessions.db"),
            cline_vscode_tasks_root: dir.join("vscode-cline").join("tasks"),
            opencode_db: dir.join("opencode").join("opencode.db"),
            cache_file: dir.join("agent-stats-cache.json"),
        }
    }
}

fn default_vscode_config_root(home: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let p = PathBuf::from(appdata);
            if !p.as_os_str().is_empty() {
                return p;
            }
        }
    }
    dirs::config_dir().unwrap_or_else(|| home.join(".config"))
}

/// Aggregated token & cost summary for a single agent over a range.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentUsageSummary {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub total_tokens: u64,
    pub cost_usd: f64,
    pub has_cost: bool,
    pub session_count: u64,
    pub request_count: u64,
}

impl AgentUsageSummary {
    pub fn has_activity(&self) -> bool {
        self.total_tokens > 0 || (self.has_cost && self.cost_usd > 0.0)
    }

    pub fn cache_hit_pct(&self) -> f64 {
        let denom = self
            .input_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens);
        if denom > 0 {
            (self.cache_read_tokens as f64 / denom as f64) * 100.0
        } else {
            0.0
        }
    }
}

/// Paired summary across `"all"` (for card visibility) and the requested range.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentRangeSummary {
    pub all: AgentUsageSummary,
    pub in_range: AgentUsageSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct ClaudeUsageRecord {
    request_id: Option<String>,
    session_id: String,
    timestamp_ms: Option<i64>,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    cost_usd: f64,
}

impl ClaudeUsageRecord {
    fn total_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.output_tokens)
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct CodexSessionRecord {
    timestamp_ms: Option<i64>,
    uncached_input_tokens: u64,
    cache_read_tokens: u64,
    output_tokens: u64,
    reasoning_output_tokens: u64,
    total_tokens: u64,
    event_count: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
struct ClineMessageMetrics {
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    cost_usd: f64,
    message_count: u64,
    latest_timestamp_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct ClineVsCodeRequest {
    timestamp_ms: Option<i64>,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedEntry<T> {
    mtime_ns: u64,
    size: u64,
    data: T,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AgentStatsCacheFile {
    version: u32,
    #[serde(default)]
    claude_files: HashMap<String, CachedEntry<Vec<ClaudeUsageRecord>>>,
    #[serde(default)]
    codex_files: HashMap<String, CachedEntry<Option<CodexSessionRecord>>>,
    #[serde(default)]
    cline_message_files: HashMap<String, CachedEntry<ClineMessageMetrics>>,
    #[serde(default)]
    cline_vscode_files: HashMap<String, CachedEntry<Vec<ClineVsCodeRequest>>>,
}

impl Default for AgentStatsCacheFile {
    fn default() -> Self {
        Self {
            version: AGENT_CACHE_SCHEMA_VERSION,
            claude_files: HashMap::new(),
            codex_files: HashMap::new(),
            cline_message_files: HashMap::new(),
            cline_vscode_files: HashMap::new(),
        }
    }
}

/// Collects local usage statistics for Claude Code, Codex CLI, Cline, and OpenCode.
pub struct AgentStatsCollector {
    paths: AgentStatsPaths,
    cache: Mutex<Option<AgentStatsCacheFile>>,
}

impl AgentStatsCollector {
    pub fn new(paths: AgentStatsPaths) -> Self {
        Self {
            paths,
            cache: Mutex::new(None),
        }
    }

    pub fn from_defaults() -> Self {
        Self::new(AgentStatsPaths::default_system())
    }

    /// Collect all visible agent cards in canonical order:
    /// `"claude_code"`, `"codex"`, `"cline"`, `"opencode"`.
    pub fn collect_cards(&self, cutoff: Option<DateTime<Local>>) -> Vec<StatsCard> {
        let cutoff_ms = cutoff.map(|dt| dt.timestamp_millis());
        let mut cards = Vec::new();

        let claude = self.collect_claude_code(cutoff_ms);
        if claude.all.has_activity() {
            cards.push(build_agent_card(
                "claude_code",
                "CLAUDE CODE",
                &claude.in_range,
                true,
            ));
        }

        let codex = self.collect_codex_cli(cutoff_ms);
        if codex.all.has_activity() {
            cards.push(build_agent_card(
                "codex",
                "CODEX CLI",
                &codex.in_range,
                true,
            ));
        }

        let cline = self.collect_cline(cutoff_ms);
        if cline.all.has_activity() {
            cards.push(build_agent_card("cline", "CLINE", &cline.in_range, true));
        }

        let opencode = self.collect_opencode(cutoff_ms);
        if opencode.all.has_activity() {
            cards.push(build_agent_card(
                "opencode",
                "OPENCODE",
                &opencode.in_range,
                false,
            ));
        }

        cards
    }

    pub fn collect_claude_code(&self, cutoff_ms: Option<i64>) -> AgentRangeSummary {
        let files = discover_jsonl_files(&self.paths.claude_projects_root);
        let all_records: Vec<ClaudeUsageRecord>;

        {
            let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            let cache = guard.get_or_insert_with(|| load_cache(&self.paths.cache_file));
            let mut dirty = false;
            let mut active_keys: HashSet<String> = HashSet::new();
            let mut collected: Vec<ClaudeUsageRecord> = Vec::new();

            for path in files {
                let Ok(meta) = fs::metadata(&path) else {
                    continue;
                };
                let mtime_ns = file_mtime_ns(&meta);
                let size = meta.len();
                let key = normalize_path_key(&path);
                active_keys.insert(key.clone());

                let records = match cache.claude_files.get(&key) {
                    Some(entry) if entry.mtime_ns == mtime_ns && entry.size == size => {
                        entry.data.clone()
                    }
                    _ => {
                        let parsed = parse_claude_jsonl_file(&path);
                        cache.claude_files.insert(
                            key,
                            CachedEntry {
                                mtime_ns,
                                size,
                                data: parsed.clone(),
                            },
                        );
                        dirty = true;
                        parsed
                    }
                };
                collected.extend(records);
            }

            let before = cache.claude_files.len();
            cache.claude_files.retain(|k, _| active_keys.contains(k));
            if cache.claude_files.len() != before {
                dirty = true;
            }
            if dirty {
                save_cache(&self.paths.cache_file, cache);
            }
            all_records = collected;
        }

        // Cross-file deduplication by requestId (fallback: message.id already stored in request_id).
        let deduped = dedup_claude_records(all_records);

        let mut all_summary = AgentUsageSummary::default();
        let mut range_summary = AgentUsageSummary::default();
        let mut all_sessions: HashSet<String> = HashSet::new();
        let mut range_sessions: HashSet<String> = HashSet::new();

        for rec in deduped {
            accumulate_claude(&mut all_summary, &mut all_sessions, &rec);
            if in_range_ms(rec.timestamp_ms, cutoff_ms) {
                accumulate_claude(&mut range_summary, &mut range_sessions, &rec);
            }
        }

        all_summary.session_count = all_sessions.len() as u64;
        range_summary.session_count = range_sessions.len() as u64;

        AgentRangeSummary {
            all: all_summary,
            in_range: range_summary,
        }
    }

    pub fn collect_codex_cli(&self, cutoff_ms: Option<i64>) -> AgentRangeSummary {
        let files = discover_jsonl_files(&self.paths.codex_sessions_root);
        let sessions: Vec<CodexSessionRecord>;

        {
            let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            let cache = guard.get_or_insert_with(|| load_cache(&self.paths.cache_file));
            let mut dirty = false;
            let mut active_keys: HashSet<String> = HashSet::new();
            let mut collected: Vec<CodexSessionRecord> = Vec::new();

            for path in files {
                let Ok(meta) = fs::metadata(&path) else {
                    continue;
                };
                let mtime_ns = file_mtime_ns(&meta);
                let size = meta.len();
                let key = normalize_path_key(&path);
                active_keys.insert(key.clone());

                let maybe_session = match cache.codex_files.get(&key) {
                    Some(entry) if entry.mtime_ns == mtime_ns && entry.size == size => {
                        entry.data.clone()
                    }
                    _ => {
                        let parsed = parse_codex_jsonl_file(&path);
                        cache.codex_files.insert(
                            key,
                            CachedEntry {
                                mtime_ns,
                                size,
                                data: parsed.clone(),
                            },
                        );
                        dirty = true;
                        parsed
                    }
                };
                if let Some(session) = maybe_session {
                    collected.push(session);
                }
            }

            let before = cache.codex_files.len();
            cache.codex_files.retain(|k, _| active_keys.contains(k));
            if cache.codex_files.len() != before {
                dirty = true;
            }
            if dirty {
                save_cache(&self.paths.cache_file, cache);
            }
            sessions = collected;
        }

        let mut all_summary = AgentUsageSummary::default();
        let mut range_summary = AgentUsageSummary::default();

        for sess in sessions {
            accumulate_codex(&mut all_summary, &sess);
            if in_range_ms(sess.timestamp_ms, cutoff_ms) {
                accumulate_codex(&mut range_summary, &sess);
            }
        }

        AgentRangeSummary {
            all: all_summary,
            in_range: range_summary,
        }
    }

    pub fn collect_cline(&self, cutoff_ms: Option<i64>) -> AgentRangeSummary {
        let mut all_summary = AgentUsageSummary::default();
        let mut range_summary = AgentUsageSummary::default();
        let mut seen_session_ids: HashSet<String> = HashSet::new();

        // Read Cline Desktop SQLite rows first (read-only, no writes).
        let desktop_rows = read_cline_desktop_rows(&self.paths.cline_sessions_db);
        let vscode_files = discover_cline_vscode_files(&self.paths.cline_vscode_tasks_root);

        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let cache = guard.get_or_insert_with(|| load_cache(&self.paths.cache_file));
        let mut dirty = false;

        // 1. Process Cline Desktop sessions.db rows (with incremental cache for messages_path fallback).
        let mut active_msg_keys: HashSet<String> = HashSet::new();
        let db_parent = self.paths.cline_sessions_db.parent();

        for row in desktop_rows {
            if !row.session_id.is_empty() && !seen_session_ids.insert(row.session_id.clone()) {
                continue;
            }

            let mut input = row.input_tokens;
            let mut output = row.output_tokens;
            let mut cache_read = row.cache_read_tokens;
            let mut cache_write = row.cache_write_tokens;
            let mut cost = row.cost_usd;
            let mut ts_ms = row.timestamp_ms;
            let mut req_count: u64 = 1;

            let row_tokens = input
                .saturating_add(output)
                .saturating_add(cache_read)
                .saturating_add(cache_write);

            if row_tokens == 0 {
                if let Some(ref raw_msg_path) = row.messages_path {
                    if let Some(resolved_path) = resolve_messages_path(raw_msg_path, db_parent) {
                        if let Some(metrics) = read_cached_cline_messages(
                            &resolved_path,
                            cache,
                            &mut active_msg_keys,
                            &mut dirty,
                        ) {
                            input = metrics.input_tokens;
                            output = metrics.output_tokens;
                            cache_read = metrics.cache_read_tokens;
                            cache_write = metrics.cache_write_tokens;
                            if cost <= 0.0 && metrics.cost_usd > 0.0 {
                                cost = metrics.cost_usd;
                            }
                            if ts_ms.is_none() {
                                ts_ms = metrics.latest_timestamp_ms;
                            }
                            if metrics.message_count > 0 {
                                req_count = metrics.message_count;
                            }
                        }
                    }
                }
            }

            let total = input
                .saturating_add(output)
                .saturating_add(cache_read)
                .saturating_add(cache_write);
            if total == 0 && cost <= 0.0 {
                continue;
            }

            accumulate_cline_unit(
                &mut all_summary,
                input,
                output,
                cache_read,
                cache_write,
                cost,
                1,
                req_count,
            );
            if in_range_ms(ts_ms, cutoff_ms) {
                accumulate_cline_unit(
                    &mut range_summary,
                    input,
                    output,
                    cache_read,
                    cache_write,
                    cost,
                    1,
                    req_count,
                );
            }
        }

        let before_msg = cache.cline_message_files.len();
        cache
            .cline_message_files
            .retain(|k, _| active_msg_keys.contains(k));
        if cache.cline_message_files.len() != before_msg {
            dirty = true;
        }

        // 2. Process VS Code Cline tasks/*/ui_messages.json (deduplicated by task_id / session_id).
        let mut active_vscode_keys: HashSet<String> = HashSet::new();
        for (task_id, file_path) in vscode_files {
            let Ok(meta) = fs::metadata(&file_path) else {
                continue;
            };
            let mtime_ns = file_mtime_ns(&meta);
            let size = meta.len();
            let key = normalize_path_key(&file_path);
            active_vscode_keys.insert(key.clone());

            let requests = match cache.cline_vscode_files.get(&key) {
                Some(entry) if entry.mtime_ns == mtime_ns && entry.size == size => {
                    entry.data.clone()
                }
                _ => {
                    let parsed = parse_cline_vscode_file(&file_path, &task_id);
                    cache.cline_vscode_files.insert(
                        key,
                        CachedEntry {
                            mtime_ns,
                            size,
                            data: parsed.clone(),
                        },
                    );
                    dirty = true;
                    parsed
                }
            };

            // Task/session deduplication across VS Code tasks and Desktop sessions.db.
            if !task_id.is_empty() && !seen_session_ids.insert(task_id) {
                continue;
            }

            let mut task_counted_all = false;
            let mut task_counted_range = false;

            for req in requests {
                let total = req
                    .input_tokens
                    .saturating_add(req.output_tokens)
                    .saturating_add(req.cache_read_tokens)
                    .saturating_add(req.cache_write_tokens);
                if total == 0 && req.cost_usd <= 0.0 {
                    continue;
                }

                let sess_inc_all = if !task_counted_all {
                    task_counted_all = true;
                    1
                } else {
                    0
                };
                accumulate_cline_unit(
                    &mut all_summary,
                    req.input_tokens,
                    req.output_tokens,
                    req.cache_read_tokens,
                    req.cache_write_tokens,
                    req.cost_usd,
                    sess_inc_all,
                    1,
                );

                if in_range_ms(req.timestamp_ms, cutoff_ms) {
                    let sess_inc_range = if !task_counted_range {
                        task_counted_range = true;
                        1
                    } else {
                        0
                    };
                    accumulate_cline_unit(
                        &mut range_summary,
                        req.input_tokens,
                        req.output_tokens,
                        req.cache_read_tokens,
                        req.cache_write_tokens,
                        req.cost_usd,
                        sess_inc_range,
                        1,
                    );
                }
            }
        }

        let before_vscode = cache.cline_vscode_files.len();
        cache
            .cline_vscode_files
            .retain(|k, _| active_vscode_keys.contains(k));
        if cache.cline_vscode_files.len() != before_vscode {
            dirty = true;
        }

        if dirty {
            save_cache(&self.paths.cache_file, cache);
        }

        AgentRangeSummary {
            all: all_summary,
            in_range: range_summary,
        }
    }

    pub fn collect_opencode(&self, cutoff_ms: Option<i64>) -> AgentRangeSummary {
        let mut all_summary = AgentUsageSummary::default();
        let mut range_summary = AgentUsageSummary::default();

        let Some(conn) = open_sqlite_readonly(&self.paths.opencode_db) else {
            return AgentRangeSummary::default();
        };

        let cols = sqlite_table_columns(&conn, "session_v2");
        if cols.is_empty() {
            return AgentRangeSummary::default();
        }
        let has_any_metric = [
            "cost",
            "tokens_input",
            "tokens_output",
            "tokens_reasoning",
            "tokens_cache_read",
            "tokens_cache_write",
        ]
        .iter()
        .any(|c| cols.contains(*c));
        if !has_any_metric {
            return AgentRangeSummary::default();
        }

        let select_col = |name: &str| -> &'static str {
            if cols.contains(name) {
                match name {
                    "id" => "id",
                    "cost" => "cost",
                    "tokens_input" => "tokens_input",
                    "tokens_output" => "tokens_output",
                    "tokens_reasoning" => "tokens_reasoning",
                    "tokens_cache_read" => "tokens_cache_read",
                    "tokens_cache_write" => "tokens_cache_write",
                    "time_created" => "time_created",
                    "time_updated" => "time_updated",
                    _ => "NULL",
                }
            } else {
                "NULL"
            }
        };

        let sql = format!(
            "SELECT {}, {}, {}, {}, {}, {}, {}, {}, {} FROM session_v2",
            select_col("id"),
            select_col("cost"),
            select_col("tokens_input"),
            select_col("tokens_output"),
            select_col("tokens_reasoning"),
            select_col("tokens_cache_read"),
            select_col("tokens_cache_write"),
            select_col("time_created"),
            select_col("time_updated"),
        );

        let Ok(mut stmt) = conn.prepare(&sql) else {
            return AgentRangeSummary::default();
        };

        let Ok(mut rows) = stmt.query([]) else {
            return AgentRangeSummary::default();
        };

        let mut seen_ids: HashSet<String> = HashSet::new();

        while let Ok(Some(row)) = rows.next() {
            let id = row
                .get::<_, SqlValue>(0)
                .ok()
                .and_then(|v| sqlite_value_to_string(&v))
                .unwrap_or_default();
            if !id.is_empty() && !seen_ids.insert(id) {
                continue;
            }

            let cost = row
                .get::<_, SqlValue>(1)
                .ok()
                .and_then(|v| sqlite_value_to_f64(&v))
                .unwrap_or(0.0);
            let input = row
                .get::<_, SqlValue>(2)
                .ok()
                .and_then(|v| sqlite_value_to_u64(&v))
                .unwrap_or(0);
            let output = row
                .get::<_, SqlValue>(3)
                .ok()
                .and_then(|v| sqlite_value_to_u64(&v))
                .unwrap_or(0);
            let reasoning = row
                .get::<_, SqlValue>(4)
                .ok()
                .and_then(|v| sqlite_value_to_u64(&v))
                .unwrap_or(0);
            let cache_read = row
                .get::<_, SqlValue>(5)
                .ok()
                .and_then(|v| sqlite_value_to_u64(&v))
                .unwrap_or(0);
            let cache_write = row
                .get::<_, SqlValue>(6)
                .ok()
                .and_then(|v| sqlite_value_to_u64(&v))
                .unwrap_or(0);
            let time_created = row
                .get::<_, SqlValue>(7)
                .ok()
                .and_then(|v| sqlite_value_to_timestamp_ms(&v));
            let time_updated = row
                .get::<_, SqlValue>(8)
                .ok()
                .and_then(|v| sqlite_value_to_timestamp_ms(&v));

            let ts_ms = time_updated.or(time_created);
            let total = input
                .saturating_add(output)
                .saturating_add(reasoning)
                .saturating_add(cache_read)
                .saturating_add(cache_write);
            if total == 0 && cost <= 0.0 {
                continue;
            }

            accumulate_opencode(
                &mut all_summary,
                input,
                output,
                reasoning,
                cache_read,
                cache_write,
                total,
                cost,
            );
            if in_range_ms(ts_ms, cutoff_ms) {
                accumulate_opencode(
                    &mut range_summary,
                    input,
                    output,
                    reasoning,
                    cache_read,
                    cache_write,
                    total,
                    cost,
                );
            }
        }

        AgentRangeSummary {
            all: all_summary,
            in_range: range_summary,
        }
    }
}

/// Build a standardized Turkish `StatsCard` for one of the 4 coding agents.
pub fn build_agent_card(
    id: &str,
    title: &str,
    summary: &AgentUsageSummary,
    show_requests: bool,
) -> StatsCard {
    let hit_pct_int = summary.cache_hit_pct().round() as i64;
    let badge = if summary.has_cost && summary.cost_usd > 0.0 {
        format!("${:.2} • Hit %{hit_pct_int}", summary.cost_usd)
    } else if summary.session_count > 0 || !show_requests {
        format!("{} oturum • Hit %{hit_pct_int}", summary.session_count)
    } else if summary.request_count > 0 {
        format!("{} istek • Hit %{hit_pct_int}", summary.request_count)
    } else {
        "0 oturum • Hit %0".to_string()
    };

    let mut rows = vec![StatsRow {
        label: "Girdi / Çıktı".to_string(),
        value: format!(
            "{} / {}",
            format_compact_tokens(summary.input_tokens as i64),
            format_compact_tokens(summary.output_tokens as i64)
        ),
        emphasis: false,
    }];

    if summary.reasoning_tokens > 0 {
        rows.push(StatsRow {
            label: "Reasoning".to_string(),
            value: format_compact_tokens(summary.reasoning_tokens as i64),
            emphasis: false,
        });
    }

    rows.push(StatsRow {
        label: "Cache Okuma / Yazma".to_string(),
        value: format!(
            "{} / {}",
            format_compact_tokens(summary.cache_read_tokens as i64),
            format_compact_tokens(summary.cache_write_tokens as i64)
        ),
        emphasis: false,
    });

    rows.push(StatsRow {
        label: "Cache Hit %".to_string(),
        value: format!("%{hit_pct_int}"),
        emphasis: false,
    });

    if show_requests {
        rows.push(StatsRow {
            label: "Oturum / İstek".to_string(),
            value: format!("{} / {}", summary.session_count, summary.request_count),
            emphasis: false,
        });
    } else {
        rows.push(StatsRow {
            label: "Oturum".to_string(),
            value: summary.session_count.to_string(),
            emphasis: false,
        });
    }

    if summary.has_cost && summary.cost_usd > 0.0 {
        rows.push(StatsRow {
            label: "Maliyet".to_string(),
            value: format!("${:.2}", summary.cost_usd),
            emphasis: false,
        });
    }

    rows.push(StatsRow {
        label: "Toplam Token".to_string(),
        value: format_compact_tokens(summary.total_tokens as i64),
        emphasis: true,
    });

    StatsCard {
        id: id.to_string(),
        title: title.to_string(),
        badge,
        stale: false,
        rows,
    }
}

// ---------------------------------------------------------------------------
// Claude Code parser & deduplicator
// ---------------------------------------------------------------------------

fn parse_claude_jsonl_file(path: &Path) -> Vec<ClaudeUsageRecord> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let fallback_session = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut reader = BufReader::new(file);
    let mut raw_line = Vec::new();
    let mut first_line = true;
    let mut raw_records = Vec::new();

    loop {
        raw_line.clear();
        match reader.read_until(b'\n', &mut raw_line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => return Vec::new(),
        }

        let lossy = String::from_utf8_lossy(&raw_line);
        let mut s = lossy.as_ref();
        if first_line {
            s = s.strip_prefix('\u{feff}').unwrap_or(s);
            first_line = false;
        }
        let trimmed = s.trim();
        if trimmed.is_empty() {
            continue;
        }

        let Ok(JsonValue::Object(obj)) = serde_json::from_str::<JsonValue>(trimmed) else {
            continue;
        };

        let message_obj = obj.get("message").and_then(JsonValue::as_object);
        let usage = message_obj
            .and_then(|m| m.get("usage"))
            .and_then(JsonValue::as_object)
            .or_else(|| obj.get("usage").and_then(JsonValue::as_object));
        let Some(usage) = usage else {
            continue;
        };

        let input_tokens = first_token_u64(usage, &["input_tokens"]);
        let output_tokens = first_token_u64(usage, &["output_tokens"]);
        let cache_read_tokens = first_token_u64(usage, &["cache_read_input_tokens"]);
        let cache_write_tokens = first_token_u64(usage, &["cache_creation_input_tokens"]);
        if input_tokens == 0
            && output_tokens == 0
            && cache_read_tokens == 0
            && cache_write_tokens == 0
        {
            continue;
        }

        let request_id = opt_trimmed_str(obj.get("requestId"))
            .or_else(|| opt_trimmed_str(obj.get("request_id")))
            .or_else(|| message_obj.and_then(|m| opt_trimmed_str(m.get("id"))));

        let session_id = opt_trimmed_str(obj.get("sessionId"))
            .or_else(|| opt_trimmed_str(obj.get("session_id")))
            .unwrap_or_else(|| fallback_session.clone());

        let timestamp_ms = obj
            .get("timestamp")
            .or_else(|| obj.get("created_at"))
            .or_else(|| message_obj.and_then(|m| m.get("timestamp")))
            .and_then(parse_timestamp_value)
            .map(|dt| dt.timestamp_millis());

        let cost_usd = obj
            .get("costUSD")
            .or_else(|| obj.get("cost_usd"))
            .or_else(|| usage.get("cost_usd"))
            .and_then(json_non_negative_f64)
            .unwrap_or(0.0);

        raw_records.push(ClaudeUsageRecord {
            request_id,
            session_id,
            timestamp_ms,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            cost_usd,
        });
    }

    // Deduplicate streaming rows within this file before storing in cache.
    dedup_claude_records(raw_records)
}

/// Deduplicate Claude Code streaming rows sharing the same `requestId` (or fallback `message.id`).
/// Keeps the record with the highest `output_tokens` (and on tie, the later streaming record).
fn dedup_claude_records(records: Vec<ClaudeUsageRecord>) -> Vec<ClaudeUsageRecord> {
    let mut keyed: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<ClaudeUsageRecord> = Vec::with_capacity(records.len());

    for rec in records {
        if let Some(ref rid) = rec.request_id {
            if let Some(&idx) = keyed.get(rid) {
                let prev = &mut out[idx];
                let max_cost = prev.cost_usd.max(rec.cost_usd);
                let take_new = rec.output_tokens > prev.output_tokens
                    || (rec.output_tokens == prev.output_tokens
                        && rec.total_tokens() >= prev.total_tokens());
                if take_new {
                    *prev = rec;
                }
                prev.cost_usd = max_cost;
                continue;
            }
            let idx = out.len();
            keyed.insert(rid.clone(), idx);
            out.push(rec);
        } else {
            out.push(rec);
        }
    }

    out
}

fn accumulate_claude(
    summary: &mut AgentUsageSummary,
    sessions: &mut HashSet<String>,
    rec: &ClaudeUsageRecord,
) {
    summary.input_tokens = summary.input_tokens.saturating_add(rec.input_tokens);
    summary.output_tokens = summary.output_tokens.saturating_add(rec.output_tokens);
    summary.cache_read_tokens = summary
        .cache_read_tokens
        .saturating_add(rec.cache_read_tokens);
    summary.cache_write_tokens = summary
        .cache_write_tokens
        .saturating_add(rec.cache_write_tokens);
    summary.total_tokens = summary.total_tokens.saturating_add(rec.total_tokens());
    if rec.cost_usd > 0.0 {
        summary.cost_usd += rec.cost_usd;
        summary.has_cost = true;
    }
    summary.request_count = summary.request_count.saturating_add(1);
    if !rec.session_id.is_empty() {
        sessions.insert(rec.session_id.clone());
    }
}

// ---------------------------------------------------------------------------
// Codex CLI parser (cumulative snapshot priority + delta fallback)
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Copy)]
struct CodexRawUsage {
    input_tokens: u64,
    cached_input_tokens: u64,
    output_tokens: u64,
    reasoning_output_tokens: u64,
}

impl CodexRawUsage {
    fn from_json(obj: &JsonMap<String, JsonValue>) -> Option<Self> {
        let input_tokens = first_token_u64(obj, &["input_tokens"]);
        let cached_input_tokens = first_token_u64(obj, &["cached_input_tokens"]);
        let output_tokens = first_token_u64(obj, &["output_tokens"]);
        let reasoning_output_tokens = first_token_u64(obj, &["reasoning_output_tokens"]);
        if input_tokens == 0
            && cached_input_tokens == 0
            && output_tokens == 0
            && reasoning_output_tokens == 0
        {
            return None;
        }
        Some(Self {
            input_tokens,
            cached_input_tokens,
            output_tokens,
            reasoning_output_tokens,
        })
    }

    fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    fn add_assign(&mut self, other: Self) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.cached_input_tokens = self
            .cached_input_tokens
            .saturating_add(other.cached_input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.reasoning_output_tokens = self
            .reasoning_output_tokens
            .saturating_add(other.reasoning_output_tokens);
    }
}

fn parse_codex_jsonl_file(path: &Path) -> Option<CodexSessionRecord> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    let mut raw_line = Vec::new();
    let mut first_line = true;

    let mut best_total: Option<CodexRawUsage> = None;
    let mut delta_sum = CodexRawUsage::default();
    let mut delta_count: u64 = 0;
    let mut event_count: u64 = 0;
    let mut latest_event_ts: Option<i64> = None;
    let mut fallback_ts: Option<i64> = None;

    loop {
        raw_line.clear();
        match reader.read_until(b'\n', &mut raw_line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => return None,
        }

        let lossy = String::from_utf8_lossy(&raw_line);
        let mut s = lossy.as_ref();
        if first_line {
            s = s.strip_prefix('\u{feff}').unwrap_or(s);
            first_line = false;
        }
        let trimmed = s.trim();
        if trimmed.is_empty() {
            continue;
        }

        let Ok(JsonValue::Object(obj)) = serde_json::from_str::<JsonValue>(trimmed) else {
            continue;
        };

        let line_ts = obj
            .get("timestamp")
            .or_else(|| obj.get("payload").and_then(|p| p.get("timestamp")))
            .and_then(parse_timestamp_value)
            .map(|dt| dt.timestamp_millis());
        if let Some(ts) = line_ts {
            fallback_ts = Some(fallback_ts.map_or(ts, |prev| prev.max(ts)));
        }

        let payload_obj = obj.get("payload").and_then(JsonValue::as_object);
        let payload_type = payload_obj
            .and_then(|p| p.get("type"))
            .and_then(JsonValue::as_str);
        let top_type = obj.get("type").and_then(JsonValue::as_str);
        if payload_type != Some("token_count") && top_type != Some("token_count") {
            continue;
        }

        let info_obj = payload_obj
            .and_then(|p| p.get("info"))
            .and_then(JsonValue::as_object)
            .or_else(|| obj.get("info").and_then(JsonValue::as_object));
        let Some(info_obj) = info_obj else {
            continue;
        };

        let total_snap = info_obj
            .get("total_token_usage")
            .and_then(JsonValue::as_object)
            .and_then(CodexRawUsage::from_json);
        let last_snap = info_obj
            .get("last_token_usage")
            .and_then(JsonValue::as_object)
            .and_then(CodexRawUsage::from_json);

        if total_snap.is_none() && last_snap.is_none() {
            continue;
        }

        event_count = event_count.saturating_add(1);
        if let Some(ts) = line_ts {
            latest_event_ts = Some(latest_event_ts.map_or(ts, |prev| prev.max(ts)));
        }

        if let Some(snap) = total_snap {
            let take_new = match best_total {
                None => true,
                Some(prev) => snap.total_tokens() >= prev.total_tokens(),
            };
            if take_new {
                best_total = Some(snap);
            }
        }

        if let Some(delta) = last_snap {
            delta_sum.add_assign(delta);
            delta_count = delta_count.saturating_add(1);
        }
    }

    // Prefer cumulative `total_token_usage` snapshot; only sum `last_token_usage` deltas
    // if no `total_token_usage` appeared anywhere in the session file.
    let chosen = if let Some(snap) = best_total {
        snap
    } else if delta_count > 0 {
        delta_sum
    } else {
        return None;
    };

    // `cached_input_tokens` is already included inside `input_tokens`.
    let uncached_input_tokens = chosen
        .input_tokens
        .saturating_sub(chosen.cached_input_tokens);
    let cache_read_tokens = chosen.cached_input_tokens.min(chosen.input_tokens);
    let total_tokens = chosen.input_tokens.saturating_add(chosen.output_tokens);

    Some(CodexSessionRecord {
        timestamp_ms: latest_event_ts.or(fallback_ts),
        uncached_input_tokens,
        cache_read_tokens,
        output_tokens: chosen.output_tokens,
        reasoning_output_tokens: chosen.reasoning_output_tokens,
        total_tokens,
        event_count: event_count.max(1),
    })
}

fn accumulate_codex(summary: &mut AgentUsageSummary, sess: &CodexSessionRecord) {
    summary.input_tokens = summary
        .input_tokens
        .saturating_add(sess.uncached_input_tokens);
    summary.cache_read_tokens = summary
        .cache_read_tokens
        .saturating_add(sess.cache_read_tokens);
    summary.output_tokens = summary.output_tokens.saturating_add(sess.output_tokens);
    summary.reasoning_tokens = summary
        .reasoning_tokens
        .saturating_add(sess.reasoning_output_tokens);
    summary.total_tokens = summary.total_tokens.saturating_add(sess.total_tokens);
    summary.session_count = summary.session_count.saturating_add(1);
    summary.request_count = summary.request_count.saturating_add(sess.event_count);
}

// ---------------------------------------------------------------------------
// Cline Desktop SQLite + messages_path fallback + VS Code Cline JSON
// ---------------------------------------------------------------------------

struct ClineDesktopRow {
    session_id: String,
    timestamp_ms: Option<i64>,
    messages_path: Option<String>,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    cost_usd: f64,
}

fn read_cline_desktop_rows(db_path: &Path) -> Vec<ClineDesktopRow> {
    let Some(conn) = open_sqlite_readonly(db_path) else {
        return Vec::new();
    };

    let cols = sqlite_table_columns(&conn, "sessions");
    if cols.is_empty() || !cols.contains("session_id") {
        return Vec::new();
    }

    let select_col = |name: &str| -> &'static str {
        if cols.contains(name) {
            match name {
                "session_id" => "session_id",
                "started_at" => "started_at",
                "updated_at" => "updated_at",
                "messages_path" => "messages_path",
                "metadata_json" => "metadata_json",
                _ => "NULL",
            }
        } else {
            "NULL"
        }
    };

    let sql = format!(
        "SELECT {}, {}, {}, {}, {} FROM sessions",
        select_col("session_id"),
        select_col("started_at"),
        select_col("updated_at"),
        select_col("messages_path"),
        select_col("metadata_json"),
    );

    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };
    let Ok(mut rows) = stmt.query([]) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    while let Ok(Some(row)) = rows.next() {
        let session_id = row
            .get::<_, SqlValue>(0)
            .ok()
            .and_then(|v| sqlite_value_to_string(&v))
            .unwrap_or_default();
        let started_at = row
            .get::<_, SqlValue>(1)
            .ok()
            .and_then(|v| sqlite_value_to_timestamp_ms(&v));
        let updated_at = row
            .get::<_, SqlValue>(2)
            .ok()
            .and_then(|v| sqlite_value_to_timestamp_ms(&v));
        let messages_path = row
            .get::<_, SqlValue>(3)
            .ok()
            .and_then(|v| sqlite_value_to_string(&v));
        let metadata_json = row
            .get::<_, SqlValue>(4)
            .ok()
            .and_then(|v| sqlite_value_to_string(&v));

        let (input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_usd) =
            parse_cline_metadata_usage(metadata_json.as_deref());

        out.push(ClineDesktopRow {
            session_id,
            timestamp_ms: updated_at.or(started_at),
            messages_path,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            cost_usd,
        });
    }

    out
}

/// Extract ONLY per-row `usage` from Cline Desktop `metadata_json`.
/// Never reads `aggregateUsage` because subagent rows exist as separate rows in `sessions`.
fn parse_cline_metadata_usage(raw: Option<&str>) -> (u64, u64, u64, u64, f64) {
    let Some(s) = raw else {
        return (0, 0, 0, 0, 0.0);
    };
    let trimmed = s.strip_prefix('\u{feff}').unwrap_or(s).trim();
    if trimmed.is_empty() {
        return (0, 0, 0, 0, 0.0);
    }
    let Ok(JsonValue::Object(meta)) = serde_json::from_str::<JsonValue>(trimmed) else {
        return (0, 0, 0, 0, 0.0);
    };
    let Some(usage) = meta.get("usage").and_then(JsonValue::as_object) else {
        return (0, 0, 0, 0, 0.0);
    };

    let input = first_token_u64(usage, &["inputTokens", "input_tokens"]);
    let output = first_token_u64(usage, &["outputTokens", "output_tokens"]);
    let cache_read = first_token_u64(usage, &["cacheReadTokens", "cache_read_tokens"]);
    let cache_write = first_token_u64(usage, &["cacheWriteTokens", "cache_write_tokens"]);
    let cost = usage
        .get("totalCost")
        .or_else(|| usage.get("total_cost"))
        .or_else(|| usage.get("cost"))
        .and_then(json_non_negative_f64)
        .unwrap_or(0.0);

    (input, output, cache_read, cache_write, cost)
}

fn resolve_messages_path(raw: &str, db_parent: Option<&Path>) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = PathBuf::from(trimmed);
    if p.is_file() {
        return Some(p);
    }
    if p.is_relative() {
        if let Some(parent) = db_parent {
            let joined = parent.join(&p);
            if joined.is_file() {
                return Some(joined);
            }
        }
    }
    None
}

fn read_cached_cline_messages(
    path: &Path,
    cache: &mut AgentStatsCacheFile,
    active_keys: &mut HashSet<String>,
    dirty: &mut bool,
) -> Option<ClineMessageMetrics> {
    let meta = fs::metadata(path).ok()?;
    let mtime_ns = file_mtime_ns(&meta);
    let size = meta.len();
    let key = normalize_path_key(path);
    active_keys.insert(key.clone());

    if let Some(entry) = cache.cline_message_files.get(&key) {
        if entry.mtime_ns == mtime_ns && entry.size == size {
            return Some(entry.data.clone());
        }
    }

    let parsed = parse_cline_messages_file(path);
    cache.cline_message_files.insert(
        key,
        CachedEntry {
            mtime_ns,
            size,
            data: parsed.clone(),
        },
    );
    *dirty = true;
    Some(parsed)
}

fn parse_cline_messages_file(path: &Path) -> ClineMessageMetrics {
    let Ok(raw) = fs::read_to_string(path) else {
        return ClineMessageMetrics::default();
    };
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw).trim();
    if trimmed.is_empty() {
        return ClineMessageMetrics::default();
    }
    let Ok(val) = serde_json::from_str::<JsonValue>(trimmed) else {
        return ClineMessageMetrics::default();
    };

    let messages = match &val {
        JsonValue::Object(obj) => obj.get("messages").and_then(JsonValue::as_array),
        JsonValue::Array(arr) => Some(arr),
        _ => None,
    };
    let Some(messages) = messages else {
        return ClineMessageMetrics::default();
    };

    let mut out = ClineMessageMetrics::default();
    for msg in messages {
        let Some(msg_obj) = msg.as_object() else {
            continue;
        };
        if let Some(ts) = msg_obj
            .get("timestamp")
            .or_else(|| msg_obj.get("ts"))
            .and_then(parse_timestamp_value)
            .map(|dt| dt.timestamp_millis())
        {
            out.latest_timestamp_ms = Some(out.latest_timestamp_ms.map_or(ts, |prev| prev.max(ts)));
        }

        let Some(metrics) = msg_obj.get("metrics").and_then(JsonValue::as_object) else {
            continue;
        };

        let input = first_token_u64(metrics, &["inputTokens", "input_tokens"]);
        let output = first_token_u64(metrics, &["outputTokens", "output_tokens"]);
        let cache_read = first_token_u64(metrics, &["cacheReadTokens", "cache_read_tokens"]);
        let cache_write = first_token_u64(metrics, &["cacheWriteTokens", "cache_write_tokens"]);
        let cost = metrics
            .get("totalCost")
            .or_else(|| metrics.get("total_cost"))
            .or_else(|| metrics.get("cost"))
            .and_then(json_non_negative_f64)
            .unwrap_or(0.0);

        if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 && cost <= 0.0 {
            continue;
        }

        out.input_tokens = out.input_tokens.saturating_add(input);
        out.output_tokens = out.output_tokens.saturating_add(output);
        out.cache_read_tokens = out.cache_read_tokens.saturating_add(cache_read);
        out.cache_write_tokens = out.cache_write_tokens.saturating_add(cache_write);
        out.cost_usd += cost;
        out.message_count = out.message_count.saturating_add(1);
    }

    out
}

fn discover_cline_vscode_files(tasks_root: &Path) -> Vec<(String, PathBuf)> {
    if !tasks_root.is_dir() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(tasks_root) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let ui_messages = dir.join("ui_messages.json");
        if ui_messages.is_file() {
            let task_id = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            found.push((task_id, ui_messages));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    found
}

fn parse_cline_vscode_file(path: &Path, task_id: &str) -> Vec<ClineVsCodeRequest> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw).trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Ok(JsonValue::Array(items)) = serde_json::from_str::<JsonValue>(trimmed) else {
        return Vec::new();
    };

    let task_id_ts = task_id
        .trim()
        .parse::<f64>()
        .ok()
        .and_then(normalize_epoch_f64_to_ms);

    let mut out = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if obj.get("say").and_then(JsonValue::as_str) != Some("api_req_started") {
            continue;
        }

        let text_obj = match obj.get("text") {
            Some(JsonValue::String(s)) => serde_json::from_str::<JsonValue>(s.trim())
                .ok()
                .and_then(|v| match v {
                    JsonValue::Object(m) => Some(m),
                    _ => None,
                }),
            Some(JsonValue::Object(m)) => Some(m.clone()),
            _ => None,
        };
        let Some(text_obj) = text_obj else {
            continue;
        };

        let input_tokens = first_token_u64(&text_obj, &["tokensIn", "inputTokens"]);
        let output_tokens = first_token_u64(&text_obj, &["tokensOut", "outputTokens"]);
        let cache_read_tokens = first_token_u64(&text_obj, &["cacheReads", "cacheReadTokens"]);
        let cache_write_tokens = first_token_u64(&text_obj, &["cacheWrites", "cacheWriteTokens"]);
        let cost_usd = text_obj
            .get("cost")
            .or_else(|| text_obj.get("totalCost"))
            .and_then(json_non_negative_f64)
            .unwrap_or(0.0);

        if input_tokens == 0
            && output_tokens == 0
            && cache_read_tokens == 0
            && cache_write_tokens == 0
            && cost_usd <= 0.0
        {
            continue;
        }

        let timestamp_ms = obj
            .get("ts")
            .or_else(|| obj.get("timestamp"))
            .and_then(parse_timestamp_value)
            .map(|dt| dt.timestamp_millis())
            .or(task_id_ts);

        out.push(ClineVsCodeRequest {
            timestamp_ms,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            cost_usd,
        });
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn accumulate_cline_unit(
    summary: &mut AgentUsageSummary,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    cost: f64,
    session_inc: u64,
    request_inc: u64,
) {
    let total = input
        .saturating_add(output)
        .saturating_add(cache_read)
        .saturating_add(cache_write);
    summary.input_tokens = summary.input_tokens.saturating_add(input);
    summary.output_tokens = summary.output_tokens.saturating_add(output);
    summary.cache_read_tokens = summary.cache_read_tokens.saturating_add(cache_read);
    summary.cache_write_tokens = summary.cache_write_tokens.saturating_add(cache_write);
    summary.total_tokens = summary.total_tokens.saturating_add(total);
    if cost > 0.0 {
        summary.cost_usd += cost;
        summary.has_cost = true;
    }
    summary.session_count = summary.session_count.saturating_add(session_inc);
    summary.request_count = summary.request_count.saturating_add(request_inc);
}

#[allow(clippy::too_many_arguments)]
fn accumulate_opencode(
    summary: &mut AgentUsageSummary,
    input: u64,
    output: u64,
    reasoning: u64,
    cache_read: u64,
    cache_write: u64,
    total: u64,
    cost: f64,
) {
    summary.input_tokens = summary.input_tokens.saturating_add(input);
    summary.output_tokens = summary.output_tokens.saturating_add(output);
    summary.reasoning_tokens = summary.reasoning_tokens.saturating_add(reasoning);
    summary.cache_read_tokens = summary.cache_read_tokens.saturating_add(cache_read);
    summary.cache_write_tokens = summary.cache_write_tokens.saturating_add(cache_write);
    summary.total_tokens = summary.total_tokens.saturating_add(total);
    if cost > 0.0 {
        summary.cost_usd += cost;
        summary.has_cost = true;
    }
    summary.session_count = summary.session_count.saturating_add(1);
}

// ---------------------------------------------------------------------------
// Shared SQLite, filesystem, cache, and value helpers
// ---------------------------------------------------------------------------

fn open_sqlite_readonly(path: &Path) -> Option<Connection> {
    if !path.is_file() {
        return None;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags).ok()?;
    let _ = conn.busy_timeout(SQLITE_BUSY_TIMEOUT);
    Some(conn)
}

fn sqlite_table_columns(conn: &Connection, table: &str) -> HashSet<String> {
    let pragma = format!("PRAGMA table_info(\"{table}\")");
    let Ok(mut stmt) = conn.prepare(&pragma) else {
        return HashSet::new();
    };
    let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
        return HashSet::new();
    };
    rows.filter_map(Result::ok)
        .map(|name| name.to_ascii_lowercase())
        .collect()
}

fn sqlite_value_to_string(val: &SqlValue) -> Option<String> {
    let s = match val {
        SqlValue::Text(s) => s.trim().to_string(),
        SqlValue::Integer(i) => i.to_string(),
        SqlValue::Real(f) if f.is_finite() => f.to_string(),
        _ => return None,
    };
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn sqlite_value_to_u64(val: &SqlValue) -> Option<u64> {
    match val {
        SqlValue::Integer(i) => (*i >= 0).then_some(*i as u64),
        SqlValue::Real(f) if f.is_finite() && *f >= 0.0 => Some(f.trunc() as u64),
        SqlValue::Text(s) => {
            let t = s.trim();
            if let Ok(u) = t.parse::<u64>() {
                Some(u)
            } else if let Ok(f) = t.parse::<f64>() {
                (f.is_finite() && f >= 0.0).then_some(f.trunc() as u64)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn sqlite_value_to_f64(val: &SqlValue) -> Option<f64> {
    match val {
        SqlValue::Real(f) if f.is_finite() && *f >= 0.0 => Some(*f),
        SqlValue::Integer(i) if *i >= 0 => Some(*i as f64),
        SqlValue::Text(s) => {
            let f = s.trim().parse::<f64>().ok()?;
            (f.is_finite() && f >= 0.0).then_some(f)
        }
        _ => None,
    }
}

fn normalize_epoch_f64_to_ms(val: f64) -> Option<i64> {
    if !val.is_finite() || val <= 0.0 {
        return None;
    }
    let ms = if val >= 1e15 {
        val / 1000.0
    } else if val >= 1e12 {
        val
    } else {
        val * 1000.0
    };
    if ms.is_finite() && ms >= 0.0 && ms <= i64::MAX as f64 {
        Some(ms.trunc() as i64)
    } else {
        None
    }
}

fn sqlite_value_to_timestamp_ms(val: &SqlValue) -> Option<i64> {
    match val {
        SqlValue::Integer(i) => normalize_epoch_f64_to_ms(*i as f64),
        SqlValue::Real(f) => normalize_epoch_f64_to_ms(*f),
        SqlValue::Text(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Ok(num) = trimmed.parse::<f64>() {
                normalize_epoch_f64_to_ms(num)
            } else {
                parse_timestamp_str(trimmed).map(|dt| dt.timestamp_millis())
            }
        }
        _ => None,
    }
}

fn json_non_negative_f64(val: &JsonValue) -> Option<f64> {
    match val {
        JsonValue::Number(num) => num.as_f64().filter(|f| f.is_finite() && *f >= 0.0),
        JsonValue::String(s) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite() && *f >= 0.0),
        _ => None,
    }
}

fn opt_trimmed_str(val: Option<&JsonValue>) -> Option<String> {
    let s = match val? {
        JsonValue::String(s) => s.trim().to_string(),
        JsonValue::Number(n) => n.to_string(),
        _ => return None,
    };
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn in_range_ms(ts_ms: Option<i64>, cutoff_ms: Option<i64>) -> bool {
    match cutoff_ms {
        None => true,
        Some(cutoff) => ts_ms.is_some_and(|ts| ts >= cutoff),
    }
}

fn discover_jsonl_files(root: &Path) -> Vec<PathBuf> {
    if !root.is_dir() {
        return Vec::new();
    }
    let mut files = Vec::new();
    for entry in WalkDir::new(root).into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let is_jsonl = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("jsonl"))
            .unwrap_or(false);
        if is_jsonl {
            files.push(path.to_path_buf());
        }
    }
    files.sort();
    files
}

fn normalize_path_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        if let Some(s) = resolved.to_str() {
            if let Some(stripped) = s.strip_prefix(r"\\?\") {
                return stripped.to_string();
            }
        }
    }
    resolved.to_string_lossy().into_owned()
}

fn file_mtime_ns(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

fn load_cache(cache_file: &Path) -> AgentStatsCacheFile {
    if !cache_file.is_file() {
        return AgentStatsCacheFile::default();
    }
    let Ok(raw) = fs::read_to_string(cache_file) else {
        return AgentStatsCacheFile::default();
    };
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    match serde_json::from_str::<AgentStatsCacheFile>(trimmed) {
        Ok(cache) if cache.version == AGENT_CACHE_SCHEMA_VERSION => cache,
        _ => AgentStatsCacheFile::default(),
    }
}

fn save_cache(cache_file: &Path, cache: &AgentStatsCacheFile) {
    let Some(parent) = cache_file.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(serialized) = serde_json::to_string(cache) else {
        return;
    };

    let seq = AGENT_CACHE_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = cache_file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("agent-stats-cache.json");
    let tmp_path = parent.join(format!("{file_name}.{}.{seq}.tmp", std::process::id()));
    if fs::write(&tmp_path, serialized).is_ok() {
        if fs::rename(&tmp_path, cache_file).is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
    } else {
        let _ = fs::remove_file(&tmp_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;
    use std::thread;
    use tempfile::TempDir;

    fn ts_ms(iso: &str) -> i64 {
        parse_timestamp_str(iso).unwrap().timestamp_millis()
    }

    #[test]
    fn claude_code_dedups_streaming_request_id_filters_range_and_uses_cache() {
        let tmp = TempDir::new().unwrap();
        let paths = AgentStatsPaths::empty_in(tmp.path());
        let project_dir = paths.claude_projects_root.join("project-alpha");
        fs::create_dir_all(&project_dir).unwrap();

        let session_file = project_dir.join("sess-1.jsonl");
        let content = concat!(
            // 3 streaming rows for the SAME requestId -> must keep only highest output_tokens (300)
            r#"{"sessionId":"sess-1","requestId":"req-stream-1","timestamp":"2026-12-25T10:00:00Z","message":{"id":"msg-1","usage":{"input_tokens":500,"output_tokens":20,"cache_read_input_tokens":4000,"cache_creation_input_tokens":500}}}"#,
            "\n",
            r#"{"sessionId":"sess-1","requestId":"req-stream-1","timestamp":"2026-12-25T10:00:01Z","message":{"id":"msg-1","usage":{"input_tokens":500,"output_tokens":140,"cache_read_input_tokens":4000,"cache_creation_input_tokens":500}}}"#,
            "\n",
            r#"{"sessionId":"sess-1","requestId":"req-stream-1","timestamp":"2026-12-25T10:00:02Z","message":{"id":"msg-1","usage":{"input_tokens":500,"output_tokens":300,"cache_read_input_tokens":4000,"cache_creation_input_tokens":500}}}"#,
            "\n",
            // Older record (>7d ago) using message.id fallback (no requestId) + top-level usage
            r#"{"sessionId":"sess-2","timestamp":"2026-12-10T10:00:00Z","message":{"id":"msg-old"},"usage":{"input_tokens":1000,"output_tokens":200,"cache_read_input_tokens":2000,"cache_creation_input_tokens":0}}"#,
            "\n",
            "corrupt line\n",
        );
        fs::write(&session_file, content).unwrap();

        let collector = AgentStatsCollector::new(paths.clone());
        let cutoff_7d = Some(ts_ms("2026-12-26T12:00:00Z") - ChronoDuration::days(7).num_milliseconds());

        let res = collector.collect_claude_code(cutoff_7d);
        // 7d: only req-stream-1 counted ONCE: input=500, out=300, cread=4000, cwrite=500, total=5300
        assert_eq!(res.in_range.input_tokens, 500);
        assert_eq!(res.in_range.output_tokens, 300);
        assert_eq!(res.in_range.cache_read_tokens, 4000);
        assert_eq!(res.in_range.cache_write_tokens, 500);
        assert_eq!(res.in_range.total_tokens, 5300);
        assert_eq!(res.in_range.session_count, 1);
        assert_eq!(res.in_range.request_count, 1);

        // all: includes msg-old (+3200 => 8500 total, 2 sessions, 2 requests)
        assert_eq!(res.all.input_tokens, 1500);
        assert_eq!(res.all.output_tokens, 500);
        assert_eq!(res.all.cache_read_tokens, 6000);
        assert_eq!(res.all.cache_write_tokens, 500);
        assert_eq!(res.all.total_tokens, 8500);
        assert_eq!(res.all.session_count, 2);
        assert_eq!(res.all.request_count, 2);

        // Cache hit verification on cold reload: mutate cache on disk without touching JSONL mtime/size
        assert!(paths.cache_file.is_file());
        let mut disk_cache: AgentStatsCacheFile =
            serde_json::from_str(&fs::read_to_string(&paths.cache_file).unwrap()).unwrap();
        let file_key = normalize_path_key(&session_file);
        disk_cache
            .claude_files
            .get_mut(&file_key)
            .unwrap()
            .data[0]
            .output_tokens = 999;
        fs::write(
            &paths.cache_file,
            serde_json::to_string(&disk_cache).unwrap(),
        )
        .unwrap();

        let reloaded = AgentStatsCollector::new(paths.clone());
        let res_cached = reloaded.collect_claude_code(cutoff_7d);
        assert_eq!(res_cached.in_range.output_tokens, 999);

        // Modifying JSONL invalidates cache entry and re-parses from disk
        thread::sleep(Duration::from_millis(20));
        fs::write(
            &session_file,
            r#"{"sessionId":"sess-1","requestId":"req-stream-1","timestamp":"2026-12-25T10:00:02Z","message":{"id":"msg-1","usage":{"input_tokens":500,"output_tokens":450,"cache_read_input_tokens":4000,"cache_creation_input_tokens":500}}}"#,
        )
        .unwrap();
        let res_refreshed = reloaded.collect_claude_code(cutoff_7d);
        assert_eq!(res_refreshed.in_range.output_tokens, 450);
    }

    #[test]
    fn codex_cli_takes_latest_cumulative_total_without_double_counting_cached_input() {
        let tmp = TempDir::new().unwrap();
        let paths = AgentStatsPaths::empty_in(tmp.path());
        let day_dir = paths.codex_sessions_root.join("2026").join("12").join("25");
        fs::create_dir_all(&day_dir).unwrap();

        // Session 1: 3 ascending cumulative total_token_usage snapshots -> MUST take only the final snapshot (NOT sum)
        let s1 = day_dir.join("rollout-1.jsonl");
        fs::write(
            &s1,
            concat!(
                r#"{"timestamp":"2026-12-25T09:00:00Z","type":"session_meta","payload":{"id":"codex-s1"}}"#,
                "\n",
                r#"{"timestamp":"2026-12-25T09:01:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":2000,"cached_input_tokens":500,"output_tokens":300,"reasoning_output_tokens":100},"last_token_usage":{"input_tokens":2000,"cached_input_tokens":500,"output_tokens":300}}}}"#,
                "\n",
                r#"{"timestamp":"2026-12-25T09:02:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":5000,"cached_input_tokens":2000,"output_tokens":700,"reasoning_output_tokens":250},"last_token_usage":{"input_tokens":3000,"cached_input_tokens":1500,"output_tokens":400}}}}"#,
                "\n",
                r#"{"timestamp":"2026-12-25T09:03:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":9000,"cached_input_tokens":4000,"output_tokens":1200,"reasoning_output_tokens":400},"last_token_usage":{"input_tokens":4000,"cached_input_tokens":2000,"output_tokens":500}}}}"#,
                "\n",
                // null info rate-limit line must be ignored
                r#"{"timestamp":"2026-12-25T09:04:00Z","type":"event_msg","payload":{"type":"token_count","info":null}}"#,
                "\n",
            ),
        )
        .unwrap();

        // Session 2: NO total_token_usage -> must sum last_token_usage deltas (top-level type="token_count")
        let s2 = day_dir.join("rollout-2.jsonl");
        fs::write(
            &s2,
            concat!(
                r#"{"timestamp":"2026-12-25T10:00:00Z","type":"token_count","info":{"last_token_usage":{"input_tokens":1000,"cached_input_tokens":200,"output_tokens":100}}}"#,
                "\n",
                r#"{"timestamp":"2026-12-25T10:01:00Z","type":"token_count","info":{"last_token_usage":{"input_tokens":2000,"cached_input_tokens":800,"output_tokens":300}}}"#,
                "\n",
            ),
        )
        .unwrap();

        let collector = AgentStatsCollector::new(paths);
        let res = collector.collect_codex_cli(None);

        // Session 1: uncached=5000, cached=4000, output=1200, reasoning=400, total=10200 (9000+1200)
        // Session 2: uncached=2000, cached=1000, output=400, reasoning=0, total=3400 (3000+400)
        // Combined: uncached=7000, cached=5000, output=1600, reasoning=400, total=13600
        assert_eq!(res.all.input_tokens, 7000);
        assert_eq!(res.all.cache_read_tokens, 5000);
        assert_eq!(res.all.output_tokens, 1600);
        assert_eq!(res.all.reasoning_tokens, 400);
        assert_eq!(res.all.total_tokens, 13600);
        assert_eq!(res.all.session_count, 2);
        assert_eq!(res.all.request_count, 5);
    }

    #[test]
    fn cline_combines_desktop_sqlite_without_aggregate_double_count_messages_fallback_and_vscode_json()
    {
        let tmp = TempDir::new().unwrap();
        let paths = AgentStatsPaths::empty_in(tmp.path());
        fs::create_dir_all(paths.cline_sessions_db.parent().unwrap()).unwrap();

        // Fallback messages JSON file for a DB row whose metadata_json has zero/missing usage
        let fallback_messages = tmp.path().join("sess-fallback-messages.json");
        fs::write(
            &fallback_messages,
            r#"{
              "messages": [
                {"role":"assistant","timestamp":"2026-12-25T11:00:00Z","metrics":{"inputTokens":600,"outputTokens":200,"cacheReadTokens":1000,"cacheWriteTokens":100,"totalCost":0.05}},
                {"role":"assistant","timestamp":"2026-12-25T11:01:00Z","metrics":{"inputTokens":400,"outputTokens":100,"cacheReadTokens":500,"cacheWriteTokens":50,"totalCost":0.03}}
              ]
            }"#,
        )
        .unwrap();

        // Create synthetic Cline Desktop sessions.db with parent + subagent + fallback row
        {
            let conn = Connection::open(&paths.cline_sessions_db).unwrap();
            conn.execute_batch(
                "CREATE TABLE sessions (
                    session_id TEXT PRIMARY KEY,
                    is_subagent INTEGER DEFAULT 0,
                    started_at TEXT,
                    updated_at TEXT,
                    messages_path TEXT,
                    metadata_json TEXT
                );",
            )
            .unwrap();

            // Parent row: aggregateUsage is huge (includes subagent), usage is ONLY parent's own usage
            let parent_meta = r#"{
                "usage": {"inputTokens": 1000, "outputTokens": 300, "cacheReadTokens": 4000, "cacheWriteTokens": 200, "totalCost": "0.10"},
                "aggregateUsage": {"inputTokens": 50000, "outputTokens": 50000, "cacheReadTokens": 50000, "cacheWriteTokens": 50000, "totalCost": "99.99"}
            }"#;
            conn.execute(
                "INSERT INTO sessions (session_id, is_subagent, started_at, updated_at, messages_path, metadata_json) VALUES (?1, 0, ?2, ?3, '', ?4)",
                rusqlite::params!["parent-1", "2026-12-25T09:00:00Z", "2026-12-25T10:00:00Z", parent_meta],
            )
            .unwrap();

            // Subagent row: stored separately with is_subagent = 1
            let sub_meta = r#"{
                "usage": {"inputTokens": 500, "outputTokens": 150, "cacheReadTokens": 2000, "cacheWriteTokens": 100, "totalCost": 0.04}
            }"#;
            conn.execute(
                "INSERT INTO sessions (session_id, is_subagent, started_at, updated_at, messages_path, metadata_json) VALUES (?1, 1, ?2, ?3, '', ?4)",
                rusqlite::params!["sub-1", "2026-12-25T09:30:00Z", "2026-12-25T09:45:00Z", sub_meta],
            )
            .unwrap();

            // Fallback row: usage has all 0 tokens -> must read messages_path with incremental cache
            let zero_meta = r#"{"usage": {"inputTokens": 0, "outputTokens": 0, "cacheReadTokens": 0, "cacheWriteTokens": 0}}"#;
            conn.execute(
                "INSERT INTO sessions (session_id, is_subagent, started_at, updated_at, messages_path, metadata_json) VALUES (?1, 0, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    "fallback-1",
                    "2026-12-25T11:00:00Z",
                    "2026-12-25T11:05:00Z",
                    fallback_messages.to_string_lossy().as_ref(),
                    zero_meta
                ],
            )
            .unwrap();
        }

        // VS Code Cline: 1 distinct task (counted) + 1 duplicate task_id matching Desktop "parent-1" (deduped)
        let vscode_task_new = paths.cline_vscode_tasks_root.join("task-vscode-1");
        let vscode_task_dup = paths.cline_vscode_tasks_root.join("parent-1");
        fs::create_dir_all(&vscode_task_new).unwrap();
        fs::create_dir_all(&vscode_task_dup).unwrap();

        let ts_recent = ts_ms("2026-12-25T12:00:00Z");
        fs::write(
            vscode_task_new.join("ui_messages.json"),
            format!(
                r#"[
                  {{"ts":{ts_recent},"say":"text","text":"hello"}},
                  {{"ts":{ts_recent},"say":"api_req_started","text":"{{\"tokensIn\":800,\"tokensOut\":250,\"cacheReads\":3000,\"cacheWrites\":150,\"cost\":0.06}}"}}
                ]"#
            ),
        )
        .unwrap();
        fs::write(
            vscode_task_dup.join("ui_messages.json"),
            format!(
                r#"[
                  {{"ts":{ts_recent},"say":"api_req_started","text":"{{\"tokensIn\":99999,\"tokensOut\":99999,\"cacheReads\":99999,\"cacheWrites\":99999,\"cost\":50.0}}"}}
                ]"#
            ),
        )
        .unwrap();

        let collector = AgentStatsCollector::new(paths.clone());
        let res = collector.collect_cline(None);

        // Expected totals:
        // parent-1:   in=1000, out=300, read=4000, write=200, cost=0.10
        // sub-1:      in=500,  out=150, read=2000, write=100, cost=0.04
        // fallback-1: in=1000, out=300, read=1500, write=150, cost=0.08 (2 messages)
        // vscode-1:   in=800,  out=250, read=3000, write=150, cost=0.06
        // parent-1 dup in vscode: skipped!
        assert_eq!(res.all.input_tokens, 3300);
        assert_eq!(res.all.output_tokens, 1000);
        assert_eq!(res.all.cache_read_tokens, 10500);
        assert_eq!(res.all.cache_write_tokens, 600);
        assert_eq!(res.all.total_tokens, 15400);
        assert!((res.all.cost_usd - 0.28).abs() < 1e-9);
        assert!(res.all.has_cost);
        assert_eq!(res.all.session_count, 4);
        assert_eq!(res.all.request_count, 5);
        assert!(paths.cache_file.is_file());
    }

    #[test]
    fn opencode_sqlite_normalizes_seconds_and_millis_epochs_and_filters_range() {
        let tmp = TempDir::new().unwrap();
        let paths = AgentStatsPaths::empty_in(tmp.path());
        fs::create_dir_all(paths.opencode_db.parent().unwrap()).unwrap();

        let recent_secs = ts_ms("2026-12-25T10:00:00Z") / 1000;
        let recent_millis = ts_ms("2026-12-24T10:00:00Z");
        let old_secs = ts_ms("2026-11-15T10:00:00Z") / 1000;

        {
            let conn = Connection::open(&paths.opencode_db).unwrap();
            conn.execute_batch(
                "CREATE TABLE session_v2 (
                    id TEXT PRIMARY KEY,
                    cost REAL,
                    tokens_input INTEGER,
                    tokens_output INTEGER,
                    tokens_reasoning INTEGER,
                    tokens_cache_read INTEGER,
                    tokens_cache_write INTEGER,
                    time_created INTEGER,
                    time_updated INTEGER
                );",
            )
            .unwrap();

            // Row 1: seconds epoch (within 7d)
            conn.execute(
                "INSERT INTO session_v2 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                rusqlite::params!["oc-1", 0.15_f64, 1000, 400, 200, 3000, 500, recent_secs, recent_secs],
            )
            .unwrap();

            // Row 2: milliseconds epoch (within 7d)
            conn.execute(
                "INSERT INTO session_v2 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                rusqlite::params!["oc-2", 0.25_f64, 2000, 600, 300, 5000, 1000, recent_millis, recent_millis],
            )
            .unwrap();

            // Row 3: seconds epoch (older than 7d)
            conn.execute(
                "INSERT INTO session_v2 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                rusqlite::params!["oc-old", 1.10_f64, 4000, 1000, 500, 6000, 500, old_secs, old_secs],
            )
            .unwrap();
        }

        let collector = AgentStatsCollector::new(paths);
        let cutoff_7d =
            Some(ts_ms("2026-12-26T12:00:00Z") - ChronoDuration::days(7).num_milliseconds());
        let res = collector.collect_opencode(cutoff_7d);

        // 7d: oc-1 (5100, $0.15) + oc-2 (8900, $0.25) = 14000, $0.40
        assert_eq!(res.in_range.input_tokens, 3000);
        assert_eq!(res.in_range.output_tokens, 1000);
        assert_eq!(res.in_range.reasoning_tokens, 500);
        assert_eq!(res.in_range.cache_read_tokens, 8000);
        assert_eq!(res.in_range.cache_write_tokens, 1500);
        assert_eq!(res.in_range.total_tokens, 14000);
        assert!((res.in_range.cost_usd - 0.40).abs() < 1e-9);
        assert_eq!(res.in_range.session_count, 2);

        // all: includes oc-old (+12000, +$1.10 => 26000, $1.50)
        assert_eq!(res.all.total_tokens, 26000);
        assert!((res.all.cost_usd - 1.50).abs() < 1e-9);
        assert_eq!(res.all.session_count, 3);
    }

    #[test]
    fn sqlite_missing_tables_and_corrupt_files_skip_silently_without_writing() {
        let tmp = TempDir::new().unwrap();
        let paths = AgentStatsPaths::empty_in(tmp.path());
        fs::create_dir_all(paths.cline_sessions_db.parent().unwrap()).unwrap();
        fs::create_dir_all(paths.opencode_db.parent().unwrap()).unwrap();

        // Corrupt Cline DB (not a SQLite file)
        fs::write(&paths.cline_sessions_db, b"not a sqlite database").unwrap();

        // Valid SQLite DB for OpenCode, but missing session_v2 table
        {
            let conn = Connection::open(&paths.opencode_db).unwrap();
            conn.execute_batch("CREATE TABLE unrelated (id TEXT);")
                .unwrap();
        }

        let collector = AgentStatsCollector::new(paths);
        assert!(!collector.collect_cline(None).all.has_activity());
        assert!(!collector.collect_opencode(None).all.has_activity());
        assert!(collector.collect_cards(None).is_empty());
    }
}
