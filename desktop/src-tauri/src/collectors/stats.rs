//! Local usage stats collectors for Antigravity transcripts and DeepSeek ledger.
//!
//! Mirrors `server/vergil_server/collectors/stats.py` and `docs/api-v1.md`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use chrono::{DateTime, Duration as ChronoDuration, Local, SecondsFormat};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use thiserror::Error;
use walkdir::WalkDir;

use crate::collectors::agent_stats::{AgentStatsCollector, AgentStatsPaths};
use crate::collectors::deepseek_ledger;
use crate::collectors::quotas::format_compact_tokens;
use crate::config::VergilConfig;

pub const CACHE_SCHEMA_VERSION: u32 = 1;
pub const VALID_RANGES: &[&str] = &["7d", "30d", "all"];
pub const STATS_NOTE: &str = "Bu PC üzerindeki yerel kayıtlar";

static CACHE_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub type NowFn = Arc<dyn Fn() -> DateTime<Local> + Send + Sync>;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum StatsError {
    #[error("range must be one of: 7d, 30d, all")]
    InvalidRange,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StatsRow {
    pub label: String,
    pub value: String,
    pub emphasis: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StatsCard {
    pub id: String,
    pub title: String,
    pub badge: String,
    pub stale: bool,
    pub rows: Vec<StatsRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StatsResponse {
    pub generated_at: String,
    pub range: String,
    pub note: String,
    pub cards: Vec<StatsCard>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AntigravityMetrics {
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub total: u64,
    pub read_write: f64,
    pub hit_pct: f64,
    pub read_per_output: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct TranscriptRecord {
    session_id: String,
    response_id: Option<String>,
    step_index: Option<i64>,
    created_at: Option<String>,
    model: Option<String>,
    input_tokens: u64,
    cache_read_tokens: u64,
    output_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedFileEntry {
    mtime_ns: u64,
    size: u64,
    records: Vec<TranscriptRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StatsCacheFile {
    version: u32,
    files: HashMap<String, CachedFileEntry>,
}

impl Default for StatsCacheFile {
    fn default() -> Self {
        Self {
            version: CACHE_SCHEMA_VERSION,
            files: HashMap::new(),
        }
    }
}

#[derive(Debug, Hash, PartialEq, Eq)]
enum DedupKey {
    ResponseId(String),
    Fallback {
        session_id: String,
        step_index: Option<i64>,
        created_at: Option<String>,
        input_tokens: u64,
        cache_read_tokens: u64,
        output_tokens: u64,
    },
}

/// Zero-division-safe token metrics for Antigravity transcripts.
pub fn compute_antigravity_metrics(
    input_tokens: u64,
    cache_read_tokens: u64,
    output_tokens: u64,
) -> AntigravityMetrics {
    let read_write = if input_tokens > 0 {
        cache_read_tokens as f64 / input_tokens as f64
    } else {
        0.0
    };
    let read_total = cache_read_tokens.saturating_add(input_tokens);
    let hit_pct = if read_total > 0 {
        (cache_read_tokens as f64 / read_total as f64) * 100.0
    } else {
        0.0
    };
    let total = read_total.saturating_add(output_tokens);
    let read_per_output = if output_tokens > 0 {
        read_total as f64 / output_tokens as f64
    } else {
        0.0
    };
    AntigravityMetrics {
        input_tokens,
        cache_read_tokens,
        output_tokens,
        total,
        read_write,
        hit_pct,
        read_per_output,
    }
}

fn has_chunks_segment(path: &Path) -> bool {
    path.components().any(|comp| match comp {
        Component::Normal(name) => name.to_string_lossy().eq_ignore_ascii_case("chunks"),
        _ => false,
    })
}

fn normalize_path_key(path: &Path) -> PathBuf {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        if let Some(s) = resolved.to_str() {
            if let Some(stripped) = s.strip_prefix(r"\\?\") {
                return PathBuf::from(stripped);
            }
        }
    }
    resolved
}

fn derive_session_id(transcript_path: &Path) -> String {
    let Some(parent) = transcript_path.parent() else {
        return String::new();
    };
    let parent_name = parent
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if parent_name.eq_ignore_ascii_case("logs") {
        if let Some(grandparent) = parent.parent() {
            let gp_name = grandparent
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if gp_name.eq_ignore_ascii_case(".system_generated") {
                return grandparent
                    .parent()
                    .and_then(Path::file_name)
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
            }
            return gp_name;
        }
    }
    parent_name
}

/// Discover `transcript_full.jsonl` (falling back to `transcript.jsonl` per directory),
/// skipping `chunks` directories and `*.db` files.
pub fn discover_transcript_files(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut selected: Vec<PathBuf> = Vec::new();
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();

    for root in roots {
        if !root.is_dir() || has_chunks_segment(root) {
            continue;
        }

        let walker = WalkDir::new(root).into_iter().filter_entry(|entry| {
            if entry.file_type().is_dir() {
                !entry.file_name().to_string_lossy().eq_ignore_ascii_case("chunks")
            } else {
                true
            }
        });

        for entry in walker.filter_map(Result::ok) {
            if !entry.file_type().is_dir() {
                continue;
            }
            let dir_path = entry.path();
            if has_chunks_segment(dir_path) {
                continue;
            }
            let resolved_dir = normalize_path_key(dir_path);
            if seen_dirs.contains(&resolved_dir) {
                continue;
            }

            let full = resolved_dir.join("transcript_full.jsonl");
            let compact = resolved_dir.join("transcript.jsonl");
            if full.is_file() {
                seen_dirs.insert(resolved_dir);
                selected.push(full);
            } else if compact.is_file() {
                seen_dirs.insert(resolved_dir);
                selected.push(compact);
            }
        }
    }

    selected.sort();
    selected
}

fn safe_u64(val: Option<&JsonValue>) -> u64 {
    let Some(v) = val else {
        return 0;
    };
    match v {
        JsonValue::Number(num) => {
            if let Some(u) = num.as_u64() {
                u
            } else if let Some(i) = num.as_i64() {
                i.max(0) as u64
            } else if let Some(f) = num.as_f64().filter(|f| f.is_finite()) {
                f.max(0.0).trunc() as u64
            } else {
                0
            }
        }
        JsonValue::String(s) => s.trim().parse::<i64>().ok().unwrap_or(0).max(0) as u64,
        _ => 0,
    }
}

fn opt_trimmed_string(val: Option<&JsonValue>) -> Option<String> {
    let v = val?;
    let s = match v {
        JsonValue::String(s) => s.trim().to_string(),
        JsonValue::Number(n) => n.to_string(),
        JsonValue::Bool(b) => {
            if !*b {
                return None;
            }
            "true".to_string()
        }
        _ => return None,
    };
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn parse_transcript_file(path: &Path, session_id: &str) -> Vec<TranscriptRecord> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut reader = BufReader::new(file);
    let mut raw_line = Vec::new();
    let mut first_line = true;
    let mut records = Vec::new();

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
        let stripped = s.trim();
        if stripped.is_empty() {
            continue;
        }

        let Ok(JsonValue::Object(obj)) = serde_json::from_str::<JsonValue>(stripped) else {
            continue;
        };

        let input_tokens = safe_u64(obj.get("input_tokens"));
        let cache_read_tokens = safe_u64(obj.get("cache_read_tokens"));
        let output_tokens = safe_u64(obj.get("output_tokens"));
        if input_tokens == 0 && cache_read_tokens == 0 && output_tokens == 0 {
            continue;
        }

        let response_id = opt_trimmed_string(obj.get("response_id"));
        let model = opt_trimmed_string(obj.get("model"));
        let created_at = opt_trimmed_string(obj.get("created_at"));
        let step_index = match obj.get("step_index") {
            Some(JsonValue::Number(n)) => n.as_i64(),
            _ => None,
        };

        records.push(TranscriptRecord {
            session_id: session_id.to_string(),
            response_id,
            step_index,
            created_at,
            model,
            input_tokens,
            cache_read_tokens,
            output_tokens,
        });
    }

    records
}

fn load_incremental_cache(cache_file: &Path) -> StatsCacheFile {
    if !cache_file.is_file() {
        return StatsCacheFile::default();
    }
    let Ok(raw) = fs::read_to_string(cache_file) else {
        return StatsCacheFile::default();
    };
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    match serde_json::from_str::<StatsCacheFile>(trimmed) {
        Ok(cache) if cache.version == CACHE_SCHEMA_VERSION => cache,
        _ => StatsCacheFile::default(),
    }
}

fn save_incremental_cache(cache_file: &Path, cache: &StatsCacheFile) {
    let Some(parent) = cache_file.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(serialized) = serde_json::to_string(cache) else {
        return;
    };

    let seq = CACHE_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = cache_file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("stats-cache.json");
    let tmp_path = parent.join(format!("{file_name}.{}.{seq}.tmp", std::process::id()));
    if fs::write(&tmp_path, serialized).is_ok() {
        if fs::rename(&tmp_path, cache_file).is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
    } else {
        let _ = fs::remove_file(&tmp_path);
    }
}

fn file_mtime_ns(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

fn range_cutoff(range_str: &str, now_dt: DateTime<Local>) -> Option<DateTime<Local>> {
    match range_str {
        "7d" => Some(now_dt - ChronoDuration::days(7)),
        "30d" => Some(now_dt - ChronoDuration::days(30)),
        _ => None,
    }
}

fn in_range_str(created_at: Option<&str>, cutoff: Option<DateTime<Local>>) -> bool {
    let Some(cutoff_dt) = cutoff else {
        return true;
    };
    let Some(raw) = created_at else {
        return false;
    };
    crate::collectors::parse_timestamp_str(raw)
        .map(|dt| dt >= cutoff_dt)
        .unwrap_or(false)
}

#[derive(Default)]
struct OrderedCounter {
    entries: Vec<(String, u64)>,
    indices: HashMap<String, usize>,
}

impl OrderedCounter {
    fn add(&mut self, key: String, delta: u64) {
        if let Some(&idx) = self.indices.get(&key) {
            self.entries[idx].1 = self.entries[idx].1.saturating_add(delta);
        } else {
            let idx = self.entries.len();
            self.entries.push((key.clone(), delta));
            self.indices.insert(key, idx);
        }
    }

    fn most_common_one(&self) -> String {
        let mut best: Option<(&str, u64)> = None;
        for (model, count) in &self.entries {
            if best.is_none_or(|(_, best_c)| *count > best_c) {
                best = Some((model.as_str(), *count));
            }
        }
        best.map(|(m, _)| m.to_string())
            .unwrap_or_else(|| "-".to_string())
    }
}

/// Collects local Antigravity, DeepSeek, and multi-agent token statistics with incremental caching.
pub struct StatsCollector {
    config: Arc<VergilConfig>,
    now_fn: NowFn,
    cache: Mutex<Option<StatsCacheFile>>,
    agent_collector: AgentStatsCollector,
}

impl StatsCollector {
    pub fn new(config: Arc<VergilConfig>, now_fn: NowFn) -> Self {
        Self::with_agent_paths(config, now_fn, AgentStatsPaths::default_system())
    }

    pub fn with_agent_paths(
        config: Arc<VergilConfig>,
        now_fn: NowFn,
        agent_paths: AgentStatsPaths,
    ) -> Self {
        Self {
            config,
            now_fn,
            cache: Mutex::new(None),
            agent_collector: AgentStatsCollector::new(agent_paths),
        }
    }

    pub fn collect_antigravity_card(&self, range_str: &str) -> StatsCard {
        let cache_file = &self.config.antigravity_stats.cache_file;
        let all_records: Vec<TranscriptRecord>;

        {
            let mut cache_guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            let cache = cache_guard.get_or_insert_with(|| load_incremental_cache(cache_file));
            let mut cache_dirty = false;

            let discovered = discover_transcript_files(&self.config.antigravity_stats.roots);
            let mut active_keys: HashSet<String> = HashSet::new();
            let mut collected: Vec<TranscriptRecord> = Vec::new();

            for file_path in discovered {
                let is_db = file_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("db"))
                    .unwrap_or(false);
                if is_db || has_chunks_segment(&file_path) {
                    continue;
                }
                let Ok(meta) = fs::metadata(&file_path) else {
                    continue;
                };
                let mtime_ns = file_mtime_ns(&meta);
                let size = meta.len();

                let path_key = normalize_path_key(&file_path).to_string_lossy().into_owned();
                active_keys.insert(path_key.clone());

                let records = match cache.files.get(&path_key) {
                    Some(entry) if entry.mtime_ns == mtime_ns && entry.size == size => {
                        entry.records.clone()
                    }
                    _ => {
                        let session_id = derive_session_id(&file_path);
                        let parsed = parse_transcript_file(&file_path, &session_id);
                        cache.files.insert(
                            path_key,
                            CachedFileEntry {
                                mtime_ns,
                                size,
                                records: parsed.clone(),
                            },
                        );
                        cache_dirty = true;
                        parsed
                    }
                };

                collected.extend(records);
            }

            let before_len = cache.files.len();
            cache.files.retain(|k, _| active_keys.contains(k));
            if cache.files.len() != before_len {
                cache_dirty = true;
            }

            if cache_dirty {
                save_incremental_cache(cache_file, cache);
            }

            all_records = collected;
        }

        // Deduplicate all records first, then filter by range
        let cutoff = range_cutoff(range_str, (self.now_fn)());
        let mut seen_keys: HashSet<DedupKey> = HashSet::new();
        let mut sessions: HashSet<String> = HashSet::new();
        let mut model_tokens = OrderedCounter::default();

        let mut input_sum: u64 = 0;
        let mut cache_read_sum: u64 = 0;
        let mut output_sum: u64 = 0;

        for rec in all_records {
            let key = match &rec.response_id {
                Some(rid) if !rid.is_empty() => DedupKey::ResponseId(rid.clone()),
                _ => DedupKey::Fallback {
                    session_id: rec.session_id.clone(),
                    step_index: rec.step_index,
                    created_at: rec.created_at.clone(),
                    input_tokens: rec.input_tokens,
                    cache_read_tokens: rec.cache_read_tokens,
                    output_tokens: rec.output_tokens,
                },
            };

            if !seen_keys.insert(key) {
                continue;
            }

            if !in_range_str(rec.created_at.as_deref(), cutoff) {
                continue;
            }

            input_sum = input_sum.saturating_add(rec.input_tokens);
            cache_read_sum = cache_read_sum.saturating_add(rec.cache_read_tokens);
            output_sum = output_sum.saturating_add(rec.output_tokens);

            if !rec.session_id.is_empty() {
                sessions.insert(rec.session_id);
            }
            if let Some(model) = rec.model {
                if !model.is_empty() {
                    let total_rec = rec
                        .input_tokens
                        .saturating_add(rec.cache_read_tokens)
                        .saturating_add(rec.output_tokens);
                    model_tokens.add(model, total_rec);
                }
            }
        }

        let metrics = compute_antigravity_metrics(input_sum, cache_read_sum, output_sum);
        let fav_model = model_tokens.most_common_one();
        let hit_pct_int = metrics.hit_pct.round() as i64;

        StatsCard {
            id: "antigravity".to_string(),
            title: "ANTIGRAVITY".to_string(),
            badge: format!("{} oturum • Hit %{}", sessions.len(), hit_pct_int),
            stale: false,
            rows: vec![
                StatsRow {
                    label: "Favori Model".to_string(),
                    value: fav_model,
                    emphasis: false,
                },
                StatsRow {
                    label: "Girdi (Uncached)".to_string(),
                    value: format_compact_tokens(input_sum as i64),
                    emphasis: false,
                },
                StatsRow {
                    label: "Cache Read".to_string(),
                    value: format_compact_tokens(cache_read_sum as i64),
                    emphasis: false,
                },
                StatsRow {
                    label: "Çıktı (Output)".to_string(),
                    value: format_compact_tokens(output_sum as i64),
                    emphasis: false,
                },
                StatsRow {
                    label: "Read / Write".to_string(),
                    value: format!("{:.1}x", metrics.read_write),
                    emphasis: false,
                },
                StatsRow {
                    label: "1M Çıktı / Okuma".to_string(),
                    value: format!("{:.1}x", metrics.read_per_output),
                    emphasis: false,
                },
                StatsRow {
                    label: "Toplam".to_string(),
                    value: format_compact_tokens(metrics.total as i64),
                    emphasis: true,
                },
            ],
        }
    }

    pub fn collect_deepseek_card(&self, range_str: &str) -> StatsCard {
        let cutoff = range_cutoff(range_str, (self.now_fn)());
        let sources = deepseek_ledger::discover_deepseek_ledger_sources(&self.config);

        let mut miss_sum: u64 = 0;
        let mut hit_sum: u64 = 0;
        let mut output_sum: u64 = 0;
        let mut cost_sum: f64 = 0.0;
        let mut has_cost = false;
        let mut call_count: u64 = 0;
        let mut model_tokens = OrderedCounter::default();

        for source in sources {
            for rec in deepseek_ledger::read_ledger_file(&source.path, source.from_directory_scan) {
                let in_range = match cutoff {
                    None => true,
                    Some(cutoff_dt) => rec.timestamp.is_some_and(|dt| dt >= cutoff_dt),
                };
                if !in_range {
                    continue;
                }

                let rec_total = rec.total_tokens();
                miss_sum = miss_sum.saturating_add(rec.miss_tokens);
                hit_sum = hit_sum.saturating_add(rec.hit_tokens);
                output_sum = output_sum.saturating_add(rec.output_tokens);
                if let Some(cost) = rec.cost_usd {
                    cost_sum += cost;
                    has_cost = true;
                }
                call_count = call_count.saturating_add(1);

                if let Some(model) = rec.model {
                    model_tokens.add(model, rec_total);
                }
            }
        }

        let total = miss_sum.saturating_add(hit_sum).saturating_add(output_sum);
        if call_count == 0 || total == 0 {
            return StatsCard {
                id: "deepseek_api".to_string(),
                title: "DEEPSEEK API".to_string(),
                badge: "Yerel kayıt yok".to_string(),
                stale: false,
                rows: vec![
                    StatsRow {
                        label: "Durum".to_string(),
                        value: "Yerel token kaydı bulunamadı".to_string(),
                        emphasis: false,
                    },
                    StatsRow {
                        label: "Dosya".to_string(),
                        value: "~/.vergil/usage-ledger.jsonl".to_string(),
                        emphasis: false,
                    },
                ],
            };
        }

        let denom = hit_sum.saturating_add(miss_sum);
        let hit_pct_int = if denom > 0 {
            ((hit_sum as f64 / denom as f64) * 100.0).round() as i64
        } else {
            0
        };
        let fav_model = model_tokens.most_common_one();
        let badge = if has_cost {
            format!("${cost_sum:.2} • Hit %{hit_pct_int}")
        } else {
            format!("{call_count} çağrı • Hit %{hit_pct_int}")
        };

        StatsCard {
            id: "deepseek_api".to_string(),
            title: "DEEPSEEK API".to_string(),
            badge,
            stale: false,
            rows: vec![
                StatsRow {
                    label: "Favori Model".to_string(),
                    value: fav_model,
                    emphasis: false,
                },
                StatsRow {
                    label: "Girdi (Miss)".to_string(),
                    value: format_compact_tokens(miss_sum as i64),
                    emphasis: false,
                },
                StatsRow {
                    label: "Cache Hit".to_string(),
                    value: format_compact_tokens(hit_sum as i64),
                    emphasis: false,
                },
                StatsRow {
                    label: "Çıktı (Output)".to_string(),
                    value: format_compact_tokens(output_sum as i64),
                    emphasis: false,
                },
                StatsRow {
                    label: "Toplam".to_string(),
                    value: format_compact_tokens(total as i64),
                    emphasis: true,
                },
            ],
        }
    }

    pub fn collect_stats(&self, range_str: &str) -> Result<StatsResponse, StatsError> {
        if !VALID_RANGES.contains(&range_str) {
            return Err(StatsError::InvalidRange);
        }

        let now_dt = (self.now_fn)();
        let cutoff = range_cutoff(range_str, now_dt);

        let mut cards = Vec::new();
        if self.config.modules.antigravity_stats {
            cards.push(self.collect_antigravity_card(range_str));
        }
        if self.config.modules.deepseek_balance {
            cards.push(self.collect_deepseek_card(range_str));
        }
        cards.extend(self.agent_collector.collect_cards(cutoff));

        Ok(StatsResponse {
            generated_at: now_dt.to_rfc3339_opts(SecondsFormat::Secs, false),
            range: range_str.to_string(),
            note: STATS_NOTE.to_string(),
            cards,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;
    use tempfile::TempDir;

    fn fixed_now(iso: &str) -> DateTime<Local> {
        crate::collectors::parse_timestamp_str(iso).unwrap()
    }

    #[test]
    fn compute_antigravity_metrics_is_zero_division_safe() {
        let zero = compute_antigravity_metrics(0, 0, 0);
        assert_eq!(zero.total, 0);
        assert_eq!(zero.read_write, 0.0);
        assert_eq!(zero.hit_pct, 0.0);
        assert_eq!(zero.read_per_output, 0.0);

        let m = compute_antigravity_metrics(1_000, 3_000, 500);
        assert_eq!(m.total, 4_500);
        assert!((m.read_write - 3.0).abs() < 1e-9);
        assert!((m.hit_pct - 75.0).abs() < 1e-9);
        assert!((m.read_per_output - 8.0).abs() < 1e-9);
    }

    #[test]
    fn discover_skips_chunks_and_db_and_prefers_full_transcript() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("brain");

        // Session A: both full and compact exist -> prefer full
        let s_a = root.join("sess-a").join(".system_generated").join("logs");
        fs::create_dir_all(&s_a).unwrap();
        fs::write(s_a.join("transcript_full.jsonl"), "").unwrap();
        fs::write(s_a.join("transcript.jsonl"), "").unwrap();
        fs::write(s_a.join("state.db"), "sqlite").unwrap();

        // Session A chunks subdir -> MUST be skipped
        let s_a_chunks = s_a.join("chunks");
        fs::create_dir_all(&s_a_chunks).unwrap();
        fs::write(s_a_chunks.join("transcript_full.jsonl"), "").unwrap();

        // Session B: only compact transcript exists -> fallback to transcript.jsonl
        let s_b = root.join("sess-b").join("logs");
        fs::create_dir_all(&s_b).unwrap();
        fs::write(s_b.join("transcript.jsonl"), "").unwrap();

        // Session C: only *.db -> skipped
        let s_c = root.join("sess-c");
        fs::create_dir_all(&s_c).unwrap();
        fs::write(s_c.join("history.db"), "sqlite").unwrap();

        let files = discover_transcript_files(&[root]);
        assert_eq!(files.len(), 2);
        assert_eq!(
            files[0].file_name().and_then(|n| n.to_str()),
            Some("transcript_full.jsonl")
        );
        assert_eq!(derive_session_id(&files[0]), "sess-a");
        assert_eq!(
            files[1].file_name().and_then(|n| n.to_str()),
            Some("transcript.jsonl")
        );
        assert_eq!(derive_session_id(&files[1]), "sess-b");
    }

    #[test]
    fn dedup_response_id_and_fallback_tuple_plus_range_filter() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("brain");
        let s1 = root.join("sess-1").join(".system_generated").join("logs");
        let s2 = root.join("sess-2").join(".system_generated").join("logs");
        fs::create_dir_all(&s1).unwrap();
        fs::create_dir_all(&s2).unwrap();

        // Same response_id across two files -> counted once
        // Fallback record duplicated inside same file -> counted once
        // Older records at 10d and 40d ago -> filtered by 7d/30d
        let f1 = concat!(
            "\u{feff}",
            r#"{"response_id":"rid-1","step_index":1,"created_at":"2026-12-25T10:00:00+03:00","model":"gemini-4-neon-high","input_tokens":1000,"cache_read_tokens":3000,"output_tokens":500}"#,
            "\n",
            r#"{"step_index":2,"created_at":"2026-12-24T10:00:00+03:00","model":"model-b","input_tokens":2000,"cache_read_tokens":2000,"output_tokens":500}"#,
            "\n",
            r#"{"step_index":2,"created_at":"2026-12-24T10:00:00+03:00","model":"model-b","input_tokens":2000,"cache_read_tokens":2000,"output_tokens":500}"#,
            "\n",
            r#"{"response_id":"rid-10d","created_at":"2026-12-16T10:00:00+03:00","model":"model-c","input_tokens":500,"cache_read_tokens":1500,"output_tokens":100}"#,
            "\n",
            r#"{"response_id":"rid-40d","created_at":"2026-11-10T10:00:00+03:00","model":"model-d","input_tokens":10000,"cache_read_tokens":0,"output_tokens":1000}"#,
            "\n",
            r#"{"response_id":"rid-zero","created_at":"2026-12-25T10:00:00+03:00","input_tokens":0,"cache_read_tokens":0,"output_tokens":0}"#,
            "\n",
            "corrupt line\n",
        );
        let f2 = r#"{"response_id":"rid-1","step_index":9,"created_at":"2026-12-25T10:00:00+03:00","model":"other","input_tokens":9999,"cache_read_tokens":9999,"output_tokens":9999}"#;

        fs::write(s1.join("transcript_full.jsonl"), f1).unwrap();
        fs::write(s2.join("transcript_full.jsonl"), f2).unwrap();

        let ledger = tmp.path().join("usage-ledger.jsonl");
        fs::write(
            &ledger,
            concat!(
                r#"{"timestamp":"2026-12-25T12:00:00+03:00","model":"deepseek-chat","cache_miss_tokens":1000,"cache_hit_tokens":3000,"output_tokens":500,"cost_usd":0.25}"#,
                "\n",
                r#"{"timestamp":"2026-12-10T12:00:00+03:00","model":"deepseek-reasoner","input_tokens":5000,"cache_read_tokens":5000,"completion_tokens":1000,"cost":1.00}"#,
                "\n",
            ),
        )
        .unwrap();

        let mut cfg = VergilConfig::default();
        cfg.antigravity_stats.roots = vec![root];
        cfg.antigravity_stats.cache_file = tmp.path().join("stats-cache.json");
        cfg.deepseek.usage_ledger_file = ledger;

        let now = fixed_now("2026-12-26T21:10:00+03:00");
        let collector = StatsCollector::with_agent_paths(
            Arc::new(cfg),
            Arc::new(move || now),
            AgentStatsPaths::empty_in(tmp.path()),
        );

        // Invalid range
        assert_eq!(collector.collect_stats("90d"), Err(StatsError::InvalidRange));

        // 7d: rid-1 (4500) + fallback step 2 (4500) => input=3000, cread=5000, out=1000, total=9000
        // Tie on model tokens (4500 vs 4500) keeps first-seen: "gemini-4-neon-high"
        let r7 = collector.collect_stats("7d").unwrap();
        assert_eq!(r7.range, "7d");
        assert_eq!(r7.note, "Bu PC üzerindeki yerel kayıtlar");
        assert_eq!(r7.cards.len(), 2);

        let ag7 = &r7.cards[0];
        assert_eq!(ag7.id, "antigravity");
        assert_eq!(ag7.title, "ANTIGRAVITY");
        assert_eq!(ag7.rows.len(), 7);
        assert_eq!(ag7.badge, "1 oturum • Hit %63"); // 5000 / 8000 = 62.5% -> 63
        assert_eq!(ag7.rows[0].label, "Favori Model");
        assert_eq!(ag7.rows[0].value, "gemini-4-neon-high");
        assert_eq!(ag7.rows[1].label, "Girdi (Uncached)");
        assert_eq!(ag7.rows[1].value, "3.0K");
        assert_eq!(ag7.rows[2].label, "Cache Read");
        assert_eq!(ag7.rows[2].value, "5.0K");
        assert_eq!(ag7.rows[3].label, "Çıktı (Output)");
        assert_eq!(ag7.rows[3].value, "1.0K");
        assert_eq!(ag7.rows[4].label, "Read / Write");
        assert_eq!(ag7.rows[4].value, "1.7x");
        assert_eq!(ag7.rows[5].label, "1M Çıktı / Okuma");
        assert_eq!(ag7.rows[5].value, "8.0x");
        assert_eq!(ag7.rows[6].label, "Toplam");
        assert_eq!(ag7.rows[6].value, "9.0K");
        assert!(ag7.rows[6].emphasis);

        let ds7 = &r7.cards[1];
        assert_eq!(ds7.id, "deepseek_api");
        assert_eq!(ds7.title, "DEEPSEEK API");
        assert_eq!(ds7.badge, "$0.25 • Hit %75");
        assert_eq!(ds7.rows.len(), 5);
        assert_eq!(ds7.rows[0].label, "Favori Model");
        assert_eq!(ds7.rows[0].value, "deepseek-chat");
        assert_eq!(ds7.rows[1].label, "Girdi (Miss)");
        assert_eq!(ds7.rows[1].value, "1.0K");
        assert_eq!(ds7.rows[2].label, "Cache Hit");
        assert_eq!(ds7.rows[2].value, "3.0K");
        assert_eq!(ds7.rows[3].label, "Çıktı (Output)");
        assert_eq!(ds7.rows[3].value, "500");
        assert_eq!(ds7.rows[4].label, "Toplam");
        assert_eq!(ds7.rows[4].value, "4.5K");
        assert!(ds7.rows[4].emphasis);

        // 30d includes rid-10d (+2100) and second DS entry ($1.25 total)
        let r30 = collector.collect_stats("30d").unwrap();
        assert_eq!(r30.cards[0].rows[6].value, "11.1K");
        assert_eq!(r30.cards[1].badge, "$1.25 • Hit %57");
        assert_eq!(r30.cards[1].rows[0].value, "deepseek-reasoner");

        // all includes rid-40d (+11000 => 22.1K total) and favorite model switches to model-d
        let rall = collector.collect_stats("all").unwrap();
        assert_eq!(rall.cards[0].rows[6].value, "22.1K");
        assert_eq!(rall.cards[0].rows[0].value, "model-d");
    }

    #[test]
    fn incremental_cache_hit_refresh_and_prune() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("brain");
        let s1 = root.join("sess-1");
        let s2 = root.join("sess-2");
        fs::create_dir_all(&s1).unwrap();
        fs::create_dir_all(&s2).unwrap();

        let f1 = s1.join("transcript_full.jsonl");
        let f2 = s2.join("transcript_full.jsonl");
        fs::write(
            &f1,
            r#"{"response_id":"r1","created_at":"2026-12-25T10:00:00+03:00","model":"m1","input_tokens":1000,"cache_read_tokens":0,"output_tokens":0}"#,
        )
        .unwrap();
        fs::write(
            &f2,
            r#"{"response_id":"r2","created_at":"2026-12-25T10:00:00+03:00","model":"m2","input_tokens":2000,"cache_read_tokens":0,"output_tokens":0}"#,
        )
        .unwrap();

        let cache_file = tmp.path().join("stats-cache.json");
        let mut cfg = VergilConfig::default();
        cfg.antigravity_stats.roots = vec![root];
        cfg.antigravity_stats.cache_file = cache_file.clone();
        let cfg = Arc::new(cfg);

        let now = fixed_now("2026-12-26T21:10:00+03:00");
        let collector = StatsCollector::new(Arc::clone(&cfg), Arc::new(move || now));

        // 1. Cold run populates cache with version 1 and 2 files
        let c1 = collector.collect_antigravity_card("all");
        assert_eq!(c1.rows[6].value, "3.0K");
        let mut cache: StatsCacheFile =
            serde_json::from_str(&fs::read_to_string(&cache_file).unwrap()).unwrap();
        assert_eq!(cache.version, CACHE_SCHEMA_VERSION);
        assert_eq!(cache.files.len(), 2);

        // 2. Mutate cached record for f1 while keeping mtime/size identical -> verifies disk cache hit on cold load
        let f1_key = normalize_path_key(&f1).to_string_lossy().into_owned();
        cache.files.get_mut(&f1_key).unwrap().records[0].input_tokens = 5000;
        fs::write(&cache_file, serde_json::to_string(&cache).unwrap()).unwrap();

        let reloaded_collector = StatsCollector::new(Arc::clone(&cfg), Arc::new(move || now));
        let c2 = reloaded_collector.collect_antigravity_card("all");
        assert_eq!(c2.rows[6].value, "7.0K"); // 5000 (cached) + 2000

        // 3. Modify f1 on disk (size & mtime change) -> forces re-parse of f1
        thread::sleep(Duration::from_millis(20));
        fs::write(
            &f1,
            r#"{"response_id":"r1","created_at":"2026-12-25T10:00:00+03:00","model":"m1","input_tokens":12345,"cache_read_tokens":0,"output_tokens":0}"#,
        )
        .unwrap();
        let c3 = reloaded_collector.collect_antigravity_card("all");
        assert_eq!(c3.rows[6].value, "14.3K"); // 12345 + 2000

        // 4. Delete f2 -> pruned from cache file
        fs::remove_file(&f2).unwrap();
        let c4 = reloaded_collector.collect_antigravity_card("all");
        assert_eq!(c4.rows[6].value, "12.3K");

        let pruned_cache: StatsCacheFile =
            serde_json::from_str(&fs::read_to_string(&cache_file).unwrap()).unwrap();
        assert_eq!(pruned_cache.files.len(), 1);
        assert!(pruned_cache.files.contains_key(&f1_key));
    }

    #[test]
    fn deepseek_card_zero_miss_does_not_double_count_input_tokens() {
        let tmp = TempDir::new().unwrap();
        let ledger = tmp.path().join("usage-ledger.jsonl");
        fs::write(
            &ledger,
            concat!(
                r#"{"timestamp":"2026-12-25T12:00:00+03:00","model":"deepseek-chat","cache_hit_tokens":50000,"cache_miss_tokens":0,"input_tokens":50000,"output_tokens":5000,"cost_usd":0.05}"#,
                "\n",
            ),
        )
        .unwrap();

        let mut cfg = VergilConfig::default();
        cfg.deepseek.usage_ledger_file = ledger;

        let now = fixed_now("2026-12-26T21:10:00+03:00");
        let collector = StatsCollector::with_agent_paths(
            Arc::new(cfg),
            Arc::new(move || now),
            AgentStatsPaths::empty_in(tmp.path()),
        );

        let card = collector.collect_deepseek_card("7d");
        assert_eq!(card.badge, "$0.05 • Hit %100");
        assert_eq!(card.rows[0].value, "deepseek-chat");
        assert_eq!(card.rows[1].value, "0"); // Girdi (Miss)
        assert_eq!(card.rows[2].value, "50.0K"); // Cache Hit
        assert_eq!(card.rows[3].value, "5.0K"); // Çıktı (Output)
        assert_eq!(card.rows[4].value, "55.0K"); // Toplam
    }

    #[test]
    fn in_memory_cache_reused_on_subsequent_calls_same_collector() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("brain");
        let s1 = root.join("sess-1");
        fs::create_dir_all(&s1).unwrap();

        let f1 = s1.join("transcript_full.jsonl");
        fs::write(
            &f1,
            r#"{"response_id":"r1","created_at":"2026-12-25T10:00:00+03:00","model":"m1","input_tokens":1000,"cache_read_tokens":2000,"output_tokens":0}"#,
        )
        .unwrap();

        let cache_file = tmp.path().join("stats-cache.json");
        let mut cfg = VergilConfig::default();
        cfg.antigravity_stats.roots = vec![root];
        cfg.antigravity_stats.cache_file = cache_file.clone();

        let now = fixed_now("2026-12-26T21:10:00+03:00");
        let collector = StatsCollector::with_agent_paths(
            Arc::new(cfg),
            Arc::new(move || now),
            AgentStatsPaths::empty_in(tmp.path()),
        );

        // 1. First call populates in-memory cache and writes cache file to disk.
        let c1 = collector.collect_antigravity_card("all");
        assert_eq!(c1.rows[6].value, "3.0K");
        assert!(cache_file.is_file());

        // 2. Mutate cache file on disk; second call on the SAME collector must use
        //    its in-memory cache rather than re-parsing disk, and must not rewrite disk.
        let mut disk_cache: StatsCacheFile =
            serde_json::from_str(&fs::read_to_string(&cache_file).unwrap()).unwrap();
        let f1_key = normalize_path_key(&f1).to_string_lossy().into_owned();
        disk_cache.files.get_mut(&f1_key).unwrap().records[0].input_tokens = 9000;
        let mutated_json = serde_json::to_string(&disk_cache).unwrap();
        fs::write(&cache_file, &mutated_json).unwrap();

        let c2 = collector.collect_antigravity_card("all");
        assert_eq!(c2.rows[6].value, "3.0K");
        assert_eq!(fs::read_to_string(&cache_file).unwrap(), mutated_json);

        // 3. Removing cache file on disk also leaves it absent when nothing is dirty.
        fs::remove_file(&cache_file).unwrap();
        let c3 = collector.collect_antigravity_card("all");
        assert_eq!(c3.rows[6].value, "3.0K");
        assert!(!cache_file.exists());

        // 4. Updating f1 marks cache dirty and writes cache file atomically to disk.
        thread::sleep(Duration::from_millis(20));
        fs::write(
            &f1,
            r#"{"response_id":"r1","created_at":"2026-12-25T10:00:00+03:00","model":"m1","input_tokens":4000,"cache_read_tokens":2000,"output_tokens":0}"#,
        )
        .unwrap();
        let c4 = collector.collect_antigravity_card("all");
        assert_eq!(c4.rows[6].value, "6.0K");
        assert!(cache_file.is_file());
    }

    #[test]
    fn deepseek_card_shows_informative_empty_state_when_ledger_missing_or_out_of_range() {
        let tmp = TempDir::new().unwrap();
        let ledger = tmp.path().join("usage-ledger.jsonl");

        let mut cfg = VergilConfig::default();
        cfg.deepseek.usage_ledger_file = ledger.clone();

        let now = fixed_now("2026-12-26T21:10:00+03:00");
        let collector = StatsCollector::with_agent_paths(
            Arc::new(cfg),
            Arc::new(move || now),
            AgentStatsPaths::empty_in(tmp.path()),
        );

        // 1. Missing ledger file -> "Yerel kayıt yok" instead of "$0.00 • Hit %0"
        let missing_card = collector.collect_deepseek_card("all");
        assert_eq!(missing_card.id, "deepseek_api");
        assert_eq!(missing_card.badge, "Yerel kayıt yok");
        assert_eq!(missing_card.rows.len(), 2);
        assert_eq!(missing_card.rows[0].label, "Durum");
        assert_eq!(missing_card.rows[0].value, "Yerel token kaydı bulunamadı");
        assert_eq!(missing_card.rows[1].label, "Dosya");
        assert_eq!(missing_card.rows[1].value, "~/.vergil/usage-ledger.jsonl");

        // 2. Ledger exists but only has entries outside 7d range -> 7d shows empty state, all shows 5 rows.
        fs::write(
            &ledger,
            concat!(
                r#"{"timestamp":"2026-12-01T12:00:00+03:00","model":"deepseek-chat","cache_miss_tokens":1000,"cache_hit_tokens":3000,"output_tokens":500,"cost_usd":0.12}"#,
                "\n",
            ),
        )
        .unwrap();

        let empty_7d = collector.collect_deepseek_card("7d");
        assert_eq!(empty_7d.badge, "Yerel kayıt yok");
        assert_eq!(empty_7d.rows.len(), 2);

        let populated_all = collector.collect_deepseek_card("all");
        assert_eq!(populated_all.badge, "$0.12 • Hit %75");
        assert_eq!(populated_all.rows.len(), 5);
        assert_eq!(populated_all.rows[0].value, "deepseek-chat");
        assert_eq!(populated_all.rows[4].value, "4.5K");
    }

    #[test]
    fn deepseek_card_badges_without_and_with_cost_across_timestamp_utc_and_extra_paths() {
        let tmp = TempDir::new().unwrap();
        let watch_root = tmp.path().join("workspace");
        let project_ledger = watch_root
            .join("demo-service")
            .join(".vergil")
            .join("usage-ledger.jsonl");
        fs::create_dir_all(project_ledger.parent().unwrap()).unwrap();

        // Records WITHOUT cost_usd/cost using `timestamp_utc` (Z format)
        fs::write(
            &project_ledger,
            concat!(
                r#"{"timestamp_utc":"2026-12-25T10:00:00Z","model":"deepseek-chat","prompt_cache_miss_tokens":1000,"prompt_cache_hit_tokens":3000,"completion_tokens":500}"#,
                "\n",
                r#"{"timestamp_utc":"2026-12-24T10:00:00Z","model":"deepseek-chat","cached":true,"cache_miss_tokens":0,"cache_hit_tokens":0,"output_tokens":0}"#,
                "\n",
            ),
        )
        .unwrap();

        let extra_dir = tmp.path().join("extra-logs");
        fs::create_dir_all(&extra_dir).unwrap();
        let extra_file = extra_dir.join("run.jsonl");
        fs::write(
            &extra_file,
            concat!(
                r#"{"timestamp_utc":"2026-12-26T08:00:00Z","model":"deepseek-reasoner","cache_miss_tokens":1000,"cache_hit_tokens":3000,"output_tokens":1000}"#,
                "\n",
                // Non-deepseek model in directory scan must be ignored
                r#"{"timestamp_utc":"2026-12-26T09:00:00Z","model":"claude-sonnet","input_tokens":50000,"output_tokens":10000,"cost_usd":9.99}"#,
                "\n",
                // Older than 7d (outside 7d, inside 30d)
                r#"{"timestamp_utc":"2026-12-10T08:00:00Z","model":"deepseek-chat","cache_miss_tokens":500,"cache_hit_tokens":500,"output_tokens":200,"cost_usd":0.42}"#,
                "\n",
            ),
        )
        .unwrap();

        let mut cfg = VergilConfig {
            watch_roots: vec![watch_root],
            ..Default::default()
        };
        cfg.deepseek.usage_ledger_file = tmp.path().join("nonexistent-primary.jsonl");
        cfg.deepseek.usage_ledger_paths = vec![extra_dir];

        let now = fixed_now("2026-12-26T21:10:00Z");
        let collector = StatsCollector::new(Arc::new(cfg), Arc::new(move || now));

        // 7d: 2 calls without cost -> badge uses "{N} çağrı • Hit %{X}", never "$0.00"
        // miss = 2000, hit = 6000 (75%), output = 1500, total = 9.5K; favorite = deepseek-reasoner (5000 vs 4500)
        let card_7d = collector.collect_deepseek_card("7d");
        assert_eq!(card_7d.badge, "2 çağrı • Hit %75");
        assert_eq!(card_7d.rows.len(), 5);
        assert_eq!(card_7d.rows[0].value, "deepseek-reasoner");
        assert_eq!(card_7d.rows[1].value, "2.0K");
        assert_eq!(card_7d.rows[2].value, "6.0K");
        assert_eq!(card_7d.rows[3].value, "1.5K");
        assert_eq!(card_7d.rows[4].value, "9.5K");

        // 30d: includes the 2026-12-10 record with cost_usd: 0.42 -> badge switches to "$0.42 • Hit %72"
        // miss = 2500, hit = 6500 (6500/9000 = 72.2% -> 72), output = 1700, total = 10.7K
        let card_30d = collector.collect_deepseek_card("30d");
        assert_eq!(card_30d.badge, "$0.42 • Hit %72");
        assert_eq!(card_30d.rows[0].value, "deepseek-chat"); // 4500 + 1200 = 5700 > 5000
        assert_eq!(card_30d.rows[4].value, "10.7K");
    }

    #[test]
    fn visibility_rule_hides_empty_agents_and_shows_zero_range_when_all_has_data() {
        let tmp = TempDir::new().unwrap();
        let mut cfg = VergilConfig::default();
        cfg.antigravity_stats.roots = vec![tmp.path().join("empty-brain")];
        cfg.antigravity_stats.cache_file = tmp.path().join("stats-cache.json");
        cfg.deepseek.usage_ledger_file = tmp.path().join("empty-ledger.jsonl");

        let paths = AgentStatsPaths::empty_in(tmp.path());
        let now = fixed_now("2026-12-26T12:00:00Z");

        // 1. No agent has data -> only Antigravity + DeepSeek cards appear
        let empty_collector = StatsCollector::with_agent_paths(
            Arc::new(cfg.clone()),
            Arc::new(move || now),
            paths.clone(),
        );
        let empty_resp = empty_collector.collect_stats("all").unwrap();
        let empty_ids: Vec<&str> = empty_resp.cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(empty_ids, vec!["antigravity", "deepseek_api"]);

        // 2. Populate Claude Code (recent), Codex CLI (only old >30d ago), and Cline (recent with cost).
        //    Leave OpenCode empty -> OpenCode MUST stay hidden.
        let claude_dir = paths.claude_projects_root.join("project-demo");
        fs::create_dir_all(&claude_dir).unwrap();
        fs::write(
            claude_dir.join("sess-1.jsonl"),
            r#"{"sessionId":"sess-1","requestId":"req-1","timestamp":"2026-12-25T10:00:00Z","message":{"usage":{"input_tokens":1000,"output_tokens":500,"cache_read_input_tokens":3000,"cache_creation_input_tokens":500}}}"#,
        )
        .unwrap();

        let codex_dir = paths.codex_sessions_root.join("2026").join("11").join("01");
        fs::create_dir_all(&codex_dir).unwrap();
        fs::write(
            codex_dir.join("rollout-old.jsonl"),
            r#"{"timestamp":"2026-11-01T10:00:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":4000,"cached_input_tokens":2000,"output_tokens":800,"reasoning_output_tokens":300}}}}"#,
        )
        .unwrap();

        let cline_task = paths.cline_vscode_tasks_root.join("task-1");
        fs::create_dir_all(&cline_task).unwrap();
        let ts_recent = fixed_now("2026-12-25T10:00:00Z").timestamp_millis();
        fs::write(
            cline_task.join("ui_messages.json"),
            format!(
                r#"[{{"ts":{ts_recent},"say":"api_req_started","text":"{{\"tokensIn\":1000,\"tokensOut\":500,\"cacheReads\":3000,\"cacheWrites\":500,\"cost\":0.42}}"}}]"#
            ),
        )
        .unwrap();

        let collector = StatsCollector::with_agent_paths(
            Arc::new(cfg),
            Arc::new(move || now),
            paths,
        );

        // 7d: claude_code, codex (zeroed because "all" has data!), cline visible; opencode hidden
        let resp_7d = collector.collect_stats("7d").unwrap();
        let ids_7d: Vec<&str> = resp_7d.cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids_7d,
            vec!["antigravity", "deepseek_api", "claude_code", "codex", "cline"]
        );

        // Verify Claude Code card formatting
        let claude_card = resp_7d.cards.iter().find(|c| c.id == "claude_code").unwrap();
        assert_eq!(claude_card.title, "CLAUDE CODE");
        assert!(claude_card.rows.iter().all(|r| r.label != "Maliyet"));
        let claude_total = claude_card
            .rows
            .iter()
            .find(|r| r.label == "Toplam Token")
            .unwrap();
        assert!(claude_total.emphasis);
        assert_eq!(claude_total.value, "5.0K");

        // Verify Codex 7d zero-state card (exists because "all" has activity)
        let codex_7d = resp_7d.cards.iter().find(|c| c.id == "codex").unwrap();
        assert_eq!(codex_7d.badge, "0 oturum • Hit %0");
        assert_eq!(
            codex_7d
                .rows
                .iter()
                .find(|r| r.label == "Toplam Token")
                .unwrap()
                .value,
            "0"
        );
        assert_eq!(
            codex_7d
                .rows
                .iter()
                .find(|r| r.label == "Girdi / Çıktı")
                .unwrap()
                .value,
            "0 / 0"
        );

        // Verify Codex "all" card displays reasoning and non-zero totals
        let resp_all = collector.collect_stats("all").unwrap();
        let codex_all = resp_all.cards.iter().find(|c| c.id == "codex").unwrap();
        assert_eq!(
            codex_all
                .rows
                .iter()
                .find(|r| r.label == "Reasoning")
                .unwrap()
                .value,
            "300"
        );
        assert_eq!(
            codex_all
                .rows
                .iter()
                .find(|r| r.label == "Toplam Token")
                .unwrap()
                .value,
            "4.8K"
        );

        // Verify Cline card displays Maliyet when cost > 0
        let cline_card = resp_7d.cards.iter().find(|c| c.id == "cline").unwrap();
        assert_eq!(
            cline_card
                .rows
                .iter()
                .find(|r| r.label == "Maliyet")
                .unwrap()
                .value,
            "$0.42"
        );
    }

    #[test]
    fn all_four_agents_render_in_canonical_order_after_antigravity_and_deepseek() {
        let tmp = TempDir::new().unwrap();
        let mut cfg = VergilConfig::default();
        cfg.antigravity_stats.roots = vec![tmp.path().join("empty-brain")];
        cfg.antigravity_stats.cache_file = tmp.path().join("stats-cache.json");
        cfg.deepseek.usage_ledger_file = tmp.path().join("empty-ledger.jsonl");

        let paths = AgentStatsPaths::empty_in(tmp.path());
        let now = fixed_now("2026-12-26T12:00:00Z");
        let ts_recent = fixed_now("2026-12-25T10:00:00Z").timestamp_millis();

        // 1. Claude Code
        let claude_dir = paths.claude_projects_root.join("p1");
        fs::create_dir_all(&claude_dir).unwrap();
        fs::write(
            claude_dir.join("s1.jsonl"),
            r#"{"sessionId":"s1","requestId":"r1","timestamp":"2026-12-25T10:00:00Z","message":{"usage":{"input_tokens":500,"output_tokens":200,"cache_read_input_tokens":1500,"cache_creation_input_tokens":0}}}"#,
        )
        .unwrap();

        // 2. Codex CLI
        let codex_dir = paths.codex_sessions_root.join("2026").join("12").join("25");
        fs::create_dir_all(&codex_dir).unwrap();
        fs::write(
            codex_dir.join("rollout-1.jsonl"),
            r#"{"timestamp":"2026-12-25T10:00:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":2000,"cached_input_tokens":1000,"output_tokens":500}}}}"#,
        )
        .unwrap();

        // 3. Cline
        let cline_task = paths.cline_vscode_tasks_root.join("t1");
        fs::create_dir_all(&cline_task).unwrap();
        fs::write(
            cline_task.join("ui_messages.json"),
            format!(
                r#"[{{"ts":{ts_recent},"say":"api_req_started","text":"{{\"tokensIn\":400,\"tokensOut\":100,\"cacheReads\":800,\"cacheWrites\":100,\"cost\":0.12}}"}}]"#
            ),
        )
        .unwrap();

        // 4. OpenCode
        fs::create_dir_all(paths.opencode_db.parent().unwrap()).unwrap();
        {
            let conn = rusqlite::Connection::open(&paths.opencode_db).unwrap();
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
            conn.execute(
                "INSERT INTO session_v2 VALUES ('oc-1', 0.35, 1000, 300, 200, 2000, 500, ?1, ?1)",
                rusqlite::params![ts_recent],
            )
            .unwrap();
        }

        let collector = StatsCollector::with_agent_paths(
            Arc::new(cfg),
            Arc::new(move || now),
            paths,
        );
        let resp = collector.collect_stats("7d").unwrap();
        let ids: Vec<&str> = resp.cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "antigravity",
                "deepseek_api",
                "claude_code",
                "codex",
                "cline",
                "opencode"
            ]
        );

        let oc_card = resp.cards.iter().find(|c| c.id == "opencode").unwrap();
        assert_eq!(oc_card.title, "OPENCODE");
        assert_eq!(
            oc_card
                .rows
                .iter()
                .find(|r| r.label == "Toplam Token")
                .unwrap()
                .value,
            "4.0K"
        );
        assert_eq!(
            oc_card
                .rows
                .iter()
                .find(|r| r.label == "Maliyet")
                .unwrap()
                .value,
            "$0.35"
        );
        assert_eq!(
            oc_card
                .rows
                .iter()
                .find(|r| r.label == "Oturum")
                .unwrap()
                .value,
            "1"
        );
    }
}
