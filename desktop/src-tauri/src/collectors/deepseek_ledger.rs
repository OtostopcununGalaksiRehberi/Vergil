//! Generic, configurable DeepSeek JSONL usage ledger discovery and parser.
//!
//! Discovers DeepSeek usage ledger files from:
//! 1. `config.deepseek.usage_ledger_file` (primary ledger file)
//! 2. `<watch_root>/<project>/.vergil/usage-ledger.jsonl` (standard Vergil project convention)
//! 3. `config.deepseek.usage_ledger_paths` (user-configured files or directories up to depth 3)

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local};
use serde_json::{Map as JsonMap, Value as JsonValue};
use walkdir::WalkDir;

use crate::collectors::{first_token_u64, first_truthy_value, parse_timestamp_value};
use crate::config::VergilConfig;

pub const TIMESTAMP_KEYS: &[&str] = &["timestamp_utc", "timestamp", "created_at", "at", "ts"];
pub const MISS_TOKEN_KEYS: &[&str] = &[
    "cache_miss_tokens",
    "prompt_cache_miss_tokens",
    "input_tokens",
];
pub const HIT_TOKEN_KEYS: &[&str] = &[
    "cache_hit_tokens",
    "prompt_cache_hit_tokens",
    "cache_read_tokens",
];
pub const OUTPUT_TOKEN_KEYS: &[&str] = &["output_tokens", "completion_tokens"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredLedgerFile {
    pub path: PathBuf,
    pub from_directory_scan: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeepSeekLedgerRecord {
    pub timestamp: Option<DateTime<Local>>,
    pub model: Option<String>,
    pub miss_tokens: u64,
    pub hit_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}

impl DeepSeekLedgerRecord {
    pub fn total_tokens(&self) -> u64 {
        self.miss_tokens
            .saturating_add(self.hit_tokens)
            .saturating_add(self.output_tokens)
    }

    pub fn has_cost(&self) -> bool {
        self.cost_usd.is_some()
    }
}

fn is_ignored_dir(name: &str, ignore_dirs: &[String]) -> bool {
    ignore_dirs.iter().any(|ignored| {
        #[cfg(windows)]
        {
            ignored.eq_ignore_ascii_case(name)
        }
        #[cfg(not(windows))]
        {
            ignored == name
        }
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

fn dedup_key(normalized: &Path) -> String {
    let s = normalized.to_string_lossy();
    #[cfg(windows)]
    {
        s.replace('\\', "/").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        s.into_owned()
    }
}

fn insert_discovered(
    seen: &mut BTreeMap<String, DiscoveredLedgerFile>,
    path: &Path,
    from_directory_scan: bool,
) {
    let normalized = normalize_path_key(path);
    let key = dedup_key(&normalized);
    if let Some(existing) = seen.get_mut(&key) {
        // Explicit / direct file references always take precedence over directory scan flags.
        existing.from_directory_scan &= from_directory_scan;
    } else {
        seen.insert(
            key,
            DiscoveredLedgerFile {
                path: normalized,
                from_directory_scan,
            },
        );
    }
}

/// Discover all DeepSeek ledger sources along with whether each came from a directory scan.
pub fn discover_deepseek_ledger_sources(config: &VergilConfig) -> Vec<DiscoveredLedgerFile> {
    let mut seen: BTreeMap<String, DiscoveredLedgerFile> = BTreeMap::new();

    // 1. Primary configured usage ledger file.
    if config.deepseek.usage_ledger_file.is_file() {
        insert_discovered(&mut seen, &config.deepseek.usage_ledger_file, false);
    }

    // 2. Standard Vergil project convention: `<watch_root>/<project>/.vergil/usage-ledger.jsonl`.
    for root in &config.watch_roots {
        if !root.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let project_dir = entry.path();
            if !project_dir.is_dir() {
                continue;
            }
            let dir_name = entry.file_name().to_string_lossy().into_owned();
            if is_ignored_dir(&dir_name, &config.ignore_dirs) {
                continue;
            }
            let candidate = project_dir.join(".vergil").join("usage-ledger.jsonl");
            if candidate.is_file() {
                insert_discovered(&mut seen, &candidate, false);
            }
        }
    }

    // 3. User-configured extra paths (single files or directories scanned up to depth 3).
    for extra in &config.deepseek.usage_ledger_paths {
        if extra.is_file() {
            insert_discovered(&mut seen, extra, false);
        } else if extra.is_dir() {
            let walker = WalkDir::new(extra).max_depth(3).into_iter().filter_entry(|e| {
                if e.depth() > 0 && e.file_type().is_dir() {
                    let name = e.file_name().to_string_lossy();
                    !is_ignored_dir(&name, &config.ignore_dirs)
                } else {
                    true
                }
            });
            for entry in walker.filter_map(Result::ok) {
                if !entry.file_type().is_file() {
                    continue;
                }
                let is_jsonl = entry
                    .path()
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"));
                if is_jsonl {
                    insert_discovered(&mut seen, entry.path(), true);
                }
            }
        }
    }

    let mut result: Vec<DiscoveredLedgerFile> = seen.into_values().collect();
    result.sort_by(|a, b| a.path.cmp(&b.path));
    result
}

/// Discover all deduplicated, deterministically sorted DeepSeek JSONL usage ledger files.
pub fn discover_deepseek_ledger_files(config: &VergilConfig) -> Vec<PathBuf> {
    discover_deepseek_ledger_sources(config)
        .into_iter()
        .map(|src| src.path)
        .collect()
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

fn parse_cost_value(val: &JsonValue) -> Option<f64> {
    match val {
        JsonValue::Number(n) => n.as_f64().filter(|f| f.is_finite()).map(|f| f.max(0.0)),
        JsonValue::String(s) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite())
            .map(|f| f.max(0.0)),
        _ => None,
    }
}

fn parse_record_timestamp(obj: &JsonMap<String, JsonValue>) -> Option<DateTime<Local>> {
    if let Some(ts_val) = first_truthy_value(obj, TIMESTAMP_KEYS) {
        if let Some(dt) = parse_timestamp_value(ts_val) {
            return Some(dt);
        }
    }
    for key in TIMESTAMP_KEYS {
        if let Some(val) = obj.get(*key) {
            if let Some(dt) = parse_timestamp_value(val) {
                return Some(dt);
            }
        }
    }
    None
}

fn has_any_token_key(map: &JsonMap<String, JsonValue>) -> bool {
    MISS_TOKEN_KEYS
        .iter()
        .chain(HIT_TOKEN_KEYS.iter())
        .chain(OUTPUT_TOKEN_KEYS.iter())
        .any(|k| map.get(*k).is_some_and(|v| !v.is_null()))
}

/// Parse a single JSON object into a [`DeepSeekLedgerRecord`], applying cached-row and
/// optional directory-scan noise filters.
pub fn parse_ledger_object(
    obj: &JsonMap<String, JsonValue>,
    from_directory_scan: bool,
) -> Option<DeepSeekLedgerRecord> {
    let token_map = if has_any_token_key(obj) {
        obj
    } else if let Some(JsonValue::Object(usage)) = obj.get("usage") {
        usage
    } else {
        obj
    };

    let miss_tokens = first_token_u64(token_map, MISS_TOKEN_KEYS);
    let hit_tokens = first_token_u64(token_map, HIT_TOKEN_KEYS);
    let output_tokens = first_token_u64(token_map, OUTPUT_TOKEN_KEYS);
    let total_tokens = miss_tokens
        .saturating_add(hit_tokens)
        .saturating_add(output_tokens);

    let is_cached = obj
        .get("cached")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    if is_cached && total_tokens == 0 {
        return None;
    }

    let model = opt_trimmed_string(obj.get("model"));

    if from_directory_scan {
        if total_tokens == 0 {
            return None;
        }
        if let Some(ref model_name) = model {
            if !model_name.to_ascii_lowercase().contains("deepseek") {
                return None;
            }
        }
    }

    let timestamp = parse_record_timestamp(obj);
    let cost_usd = obj
        .get("cost_usd")
        .and_then(parse_cost_value)
        .or_else(|| obj.get("cost").and_then(parse_cost_value));

    Some(DeepSeekLedgerRecord {
        timestamp,
        model,
        miss_tokens,
        hit_tokens,
        output_tokens,
        cost_usd,
    })
}

/// Read and parse all valid DeepSeek usage ledger records from a JSONL file.
pub fn read_ledger_file(path: &Path, from_directory_scan: bool) -> Vec<DeepSeekLedgerRecord> {
    if !path.is_file() {
        return Vec::new();
    }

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
            Err(_) => break,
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

        if let Some(record) = parse_ledger_object(&obj, from_directory_scan) {
            records.push(record);
        }
    }

    records
}

fn summarize_today_sources(sources: &[DiscoveredLedgerFile], today_str: &str) -> (i64, u64) {
    let mut hit_sum: u64 = 0;
    let mut miss_sum: u64 = 0;
    let mut out_sum: u64 = 0;

    for source in sources {
        for rec in read_ledger_file(&source.path, source.from_directory_scan) {
            let Some(dt) = rec.timestamp else {
                continue;
            };
            if dt.format("%Y-%m-%d").to_string() != today_str {
                continue;
            }
            hit_sum = hit_sum.saturating_add(rec.hit_tokens);
            miss_sum = miss_sum.saturating_add(rec.miss_tokens);
            out_sum = out_sum.saturating_add(rec.output_tokens);
        }
    }

    let denom = hit_sum.saturating_add(miss_sum);
    let hit_pct = if denom > 0 {
        ((hit_sum as f64 / denom as f64) * 100.0).round() as i64
    } else {
        0
    };
    let total_tokens = hit_sum.saturating_add(miss_sum).saturating_add(out_sum);
    (hit_pct, total_tokens)
}

/// Summarize today's `(hit_pct, total_tokens)` from a single ledger file.
pub fn summarize_today_file(ledger_file: &Path, today_str: &str) -> (i64, u64) {
    if !ledger_file.is_file() {
        return (0, 0);
    }
    let single = [DiscoveredLedgerFile {
        path: ledger_file.to_path_buf(),
        from_directory_scan: false,
    }];
    summarize_today_sources(&single, today_str)
}

/// Summarize today's `(hit_pct, total_tokens)` across all discovered ledger files in `config`.
pub fn summarize_today_for_config(config: &VergilConfig, today_str: &str) -> (i64, u64) {
    let sources = discover_deepseek_ledger_sources(config);
    summarize_today_sources(&sources, today_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn discover_deduplicates_primary_project_convention_and_configured_paths() {
        let tmp = TempDir::new().expect("tempdir");

        // Primary ledger file
        let primary = tmp.path().join("home-vergil").join("usage-ledger.jsonl");
        fs::create_dir_all(primary.parent().unwrap()).unwrap();
        fs::write(&primary, "").unwrap();

        // Watch root with 1st-level project `.vergil/usage-ledger.jsonl` and an ignored dir
        let watch_root = tmp.path().join("workspace");
        let proj_ledger = watch_root
            .join("project-alpha")
            .join(".vergil")
            .join("usage-ledger.jsonl");
        fs::create_dir_all(proj_ledger.parent().unwrap()).unwrap();
        fs::write(&proj_ledger, "").unwrap();

        // 2nd-level nested project under watch_root must NOT be picked up by 1st-level convention
        let nested_proj_ledger = watch_root
            .join("project-alpha")
            .join("subproj")
            .join(".vergil")
            .join("usage-ledger.jsonl");
        fs::create_dir_all(nested_proj_ledger.parent().unwrap()).unwrap();
        fs::write(&nested_proj_ledger, "").unwrap();

        // Ignored dir under watch_root must be skipped
        let ignored_proj_ledger = watch_root
            .join("_archive")
            .join(".vergil")
            .join("usage-ledger.jsonl");
        fs::create_dir_all(ignored_proj_ledger.parent().unwrap()).unwrap();
        fs::write(&ignored_proj_ledger, "").unwrap();

        // User-configured extra directory (max_depth = 3)
        let extra_dir = tmp.path().join("extra-logs");
        let depth1_file = extra_dir.join("d1.jsonl");
        let depth2_file = extra_dir.join("sub1").join("d2.jsonl");
        let depth3_file = extra_dir.join("sub1").join("sub2").join("d3.jsonl");
        let depth4_file = extra_dir
            .join("sub1")
            .join("sub2")
            .join("sub3")
            .join("d4.jsonl");
        let ignored_extra = extra_dir.join("node_modules").join("ignored.jsonl");
        let non_jsonl = extra_dir.join("notes.txt");

        for f in [
            &depth1_file,
            &depth2_file,
            &depth3_file,
            &depth4_file,
            &ignored_extra,
            &non_jsonl,
        ] {
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, "").unwrap();
        }

        // User-configured single file + duplicate reference to primary and depth1_file
        let standalone_file = tmp.path().join("standalone.jsonl");
        fs::write(&standalone_file, "").unwrap();

        let mut cfg = VergilConfig {
            watch_roots: vec![watch_root],
            ..Default::default()
        };
        cfg.deepseek.usage_ledger_file = primary.clone();
        cfg.deepseek.usage_ledger_paths = vec![
            standalone_file.clone(),
            extra_dir.clone(),
            primary.clone(),     // duplicate of primary
            depth1_file.clone(), // direct file reference duplicating directory scan hit
            proj_ledger.clone(), // duplicate of project convention
        ];

        let sources = discover_deepseek_ledger_sources(&cfg);
        let paths = discover_deepseek_ledger_files(&cfg);
        assert_eq!(sources.len(), 6);
        assert_eq!(paths.len(), 6);

        let norm = |p: &Path| normalize_path_key(p);
        assert!(paths.contains(&norm(&primary)));
        assert!(paths.contains(&norm(&proj_ledger)));
        assert!(paths.contains(&norm(&standalone_file)));
        assert!(paths.contains(&norm(&depth1_file)));
        assert!(paths.contains(&norm(&depth2_file)));
        assert!(paths.contains(&norm(&depth3_file)));

        assert!(!paths.contains(&norm(&nested_proj_ledger)));
        assert!(!paths.contains(&norm(&ignored_proj_ledger)));
        assert!(!paths.contains(&norm(&depth4_file)));
        assert!(!paths.contains(&norm(&ignored_extra)));
        assert!(!paths.contains(&norm(&non_jsonl)));

        // Direct file reference must override directory-scan flag when duplicated.
        let d1_src = sources
            .iter()
            .find(|s| s.path == norm(&depth1_file))
            .expect("depth1_file present");
        assert!(!d1_src.from_directory_scan);

        let d2_src = sources
            .iter()
            .find(|s| s.path == norm(&depth2_file))
            .expect("depth2_file present");
        assert!(d2_src.from_directory_scan);

        // Deterministic sort order
        let mut sorted = paths.clone();
        sorted.sort();
        assert_eq!(paths, sorted);
    }

    #[test]
    fn directory_scan_filters_non_deepseek_models_and_zero_token_noise() {
        let tmp = TempDir::new().expect("tempdir");
        let file = tmp.path().join("mixed.jsonl");

        let content = concat!(
            "\u{feff}",
            // Valid DeepSeek record with timestamp_utc and cost_usd
            r#"{"timestamp_utc":"2026-12-26T10:00:00Z","model":"deepseek-chat","prompt_cache_miss_tokens":1000,"prompt_cache_hit_tokens":3000,"completion_tokens":500,"cost_usd":0.12}"#,
            "\n",
            // Valid DeepSeek record inside nested OpenAI-style `usage` object without cost
            r#"{"timestamp_utc":"2026-12-26T11:00:00Z","model":"DeepSeek-Reasoner","usage":{"prompt_cache_miss_tokens":200,"prompt_cache_hit_tokens":800,"completion_tokens":100}}"#,
            "\n",
            // Non-DeepSeek model record (skipped in directory scan, kept in direct file)
            r#"{"timestamp_utc":"2026-12-26T11:30:00Z","model":"gpt-4o","input_tokens":5000,"output_tokens":1000,"cost_usd":0.50}"#,
            "\n",
            // No model field with tokens > 0 (kept in both)
            r#"{"ts":1798282800,"cache_miss_tokens":300,"cache_hit_tokens":700,"output_tokens":50}"#,
            "\n",
            // Cached zero-token entry (skipped in both)
            r#"{"timestamp_utc":"2026-12-26T12:00:00Z","model":"deepseek-chat","cached":true,"cache_miss_tokens":0,"cache_hit_tokens":0,"output_tokens":0}"#,
            "\n",
            // Unrelated JSON log line without token fields (skipped in directory scan)
            r#"{"timestamp_utc":"2026-12-26T12:05:00Z","event":"heartbeat","ok":true}"#,
            "\n",
            "{broken json\n",
        );
        fs::write(&file, content).unwrap();

        // Directory scan mode: keeps only deepseek + modelless token rows (3 records)
        let dir_records = read_ledger_file(&file, true);
        assert_eq!(dir_records.len(), 3);
        assert_eq!(dir_records[0].model.as_deref(), Some("deepseek-chat"));
        assert!(dir_records[0].has_cost());
        assert_eq!(dir_records[0].total_tokens(), 4_500);
        assert_eq!(dir_records[1].model.as_deref(), Some("DeepSeek-Reasoner"));
        assert!(!dir_records[1].has_cost());
        assert_eq!(dir_records[1].total_tokens(), 1_100);
        assert_eq!(dir_records[2].model, None);
        assert!(!dir_records[2].has_cost());
        assert_eq!(dir_records[2].total_tokens(), 1_050);

        // Direct file mode: no model restriction, skips cached zero-token & corrupt JSON
        let direct_records = read_ledger_file(&file, false);
        assert_eq!(direct_records.len(), 5);
        assert!(direct_records
            .iter()
            .any(|r| r.model.as_deref() == Some("gpt-4o")));
    }
}
