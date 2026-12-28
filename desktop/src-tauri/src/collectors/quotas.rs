//! Quota collectors for `agy usage` and DeepSeek API balance.
//!
//! Mirrors `server/vergil_server/collectors/quotas.py` and `docs/api-v1.md`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::collectors::deepseek_ledger;
use crate::collectors::parse_timestamp_str;
use crate::config::VergilConfig;

pub const DEEPSEEK_BALANCE_URL: &str = "https://api.deepseek.com/user/balance";

const AGY_TIMEOUT: Duration = Duration::from_secs(15);
const DEEPSEEK_TIMEOUT: Duration = Duration::from_secs(10);
const FAILURE_COOLDOWN_SECS: f64 = 30.0;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuotaBar {
    pub tag: String,
    pub percent: u8,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuotaItem {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub primary: Option<QuotaBar>,
    pub secondary: Option<QuotaBar>,
    pub value: Option<String>,
    pub subtext: Option<String>,
    pub severity: String,
    pub stale: bool,
    pub widget_text: String,
    pub show_in_widget: bool,
}

pub type ClockFn = Arc<dyn Fn() -> f64 + Send + Sync>;
pub type NowFn = Arc<dyn Fn() -> DateTime<Local> + Send + Sync>;
pub type AgyRunner = Arc<dyn Fn() -> Result<String, String> + Send + Sync>;
pub type DeepSeekFetcher = Arc<dyn Fn(&str) -> Result<f64, String> + Send + Sync>;
pub type SecretReader = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

fn agy_line_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(?P<group>.+?)\s+(?P<period>Weekly|Five Hour)\s+Limit Remaining\s+(?P<pct>\d+(?:\.\d+)?)%(?:\s+(?P<reset>\S+))?\s*$",
        )
        .expect("valid agy line regex")
    })
}

fn models_word_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\bmodels?\b").expect("valid models regex"))
}

fn slug_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[^a-z0-9]+").expect("valid slug regex"))
}

/// Format token counts cleanly (e.g. `636K`, `8.4M`, `41.5M`, `1.2B`).
pub fn format_compact_tokens(count: i64) -> String {
    let clamped = count.max(0);
    let c = clamped as f64;
    if clamped >= 1_000_000_000 {
        format!("{:.1}B", c / 1_000_000_000.0)
    } else if clamped >= 1_000_000 {
        format!("{:.1}M", c / 1_000_000.0)
    } else if clamped >= 100_000 {
        format!("{:.0}K", c / 1_000.0)
    } else if clamped >= 1_000 {
        format!("{:.1}K", c / 1_000.0)
    } else {
        clamped.to_string()
    }
}

fn collapse_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn normalize_agy_group(raw_group: &str) -> (String, String, String) {
    let cleaned = collapse_whitespace(raw_group);
    let low = cleaned.to_lowercase();

    if low.contains("gemini") {
        return (
            "agy_gemini".to_string(),
            "Gemini".to_string(),
            "Gem".to_string(),
        );
    }
    if low.contains("claude") && low.contains("gpt") {
        return (
            "agy_claude_gpt".to_string(),
            "Claude / GPT".to_string(),
            "Cld".to_string(),
        );
    }
    if low.contains("claude") {
        return (
            "agy_claude".to_string(),
            "Claude".to_string(),
            "Cld".to_string(),
        );
    }
    if low.contains("gpt") || low.contains("openai") {
        return (
            "agy_gpt".to_string(),
            "GPT".to_string(),
            "GPT".to_string(),
        );
    }

    let stripped = models_word_regex().replace_all(&cleaned, "");
    let label = {
        let t = stripped.trim();
        if t.is_empty() {
            cleaned.clone()
        } else {
            t.to_string()
        }
    };
    let label_lower = label.to_lowercase();
    let slug_raw = slug_regex().replace_all(&label_lower, "_");
    let slug = {
        let t = slug_raw.trim_matches('_');
        if t.is_empty() {
            "group".to_string()
        } else {
            t.to_string()
        }
    };
    let short: String = label.chars().take(3).collect();
    (format!("agy_{slug}"), label, short)
}

fn format_reset_hhmm(reset_raw: Option<&str>) -> String {
    let Some(raw) = reset_raw else {
        return String::new();
    };
    if raw.trim().is_empty() {
        return String::new();
    }
    parse_timestamp_str(raw)
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_default()
}

fn severity_from_percent(pct: u8) -> &'static str {
    if pct <= 15 {
        "danger"
    } else if pct <= 35 {
        "warn"
    } else {
        "ok"
    }
}

#[derive(Default)]
struct GroupPeriods {
    five_hour: Option<(u8, String)>,
    weekly: Option<(u8, String)>,
}

/// Parse stdout of `agy usage` into server-driven `dual_bar` quota items.
pub fn parse_agy_usage_output(stdout: &str) -> Vec<QuotaItem> {
    let re = agy_line_regex();
    let mut groups: Vec<(String, GroupPeriods)> = Vec::new();
    let mut group_indices: HashMap<String, usize> = HashMap::new();

    for line in stdout.lines() {
        let stripped = line.trim();
        if stripped.is_empty() {
            continue;
        }
        let Some(caps) = re.captures(stripped) else {
            continue;
        };

        let group_name = collapse_whitespace(&caps["group"]);
        let is_five_hour = caps["period"].eq_ignore_ascii_case("five hour");
        let pct_val = caps["pct"]
            .parse::<f64>()
            .unwrap_or(0.0)
            .round()
            .clamp(0.0, 100.0) as u8;
        let reset_str = caps
            .name("reset")
            .map(|m| m.as_str().trim().to_string())
            .unwrap_or_default();

        let idx = if let Some(&existing) = group_indices.get(&group_name) {
            existing
        } else {
            let new_idx = groups.len();
            groups.push((group_name.clone(), GroupPeriods::default()));
            group_indices.insert(group_name, new_idx);
            new_idx
        };

        if is_five_hour {
            groups[idx].1.five_hour = Some((pct_val, reset_str));
        } else {
            groups[idx].1.weekly = Some((pct_val, reset_str));
        }
    }

    let mut items = Vec::with_capacity(groups.len());
    let mut used_ids: HashSet<String> = HashSet::new();

    for (raw_group, periods) in groups {
        let (base_id, label, short) = normalize_agy_group(&raw_group);
        let mut item_id = base_id.clone();
        let mut suffix = 2usize;
        while used_ids.contains(&item_id) {
            item_id = format!("{base_id}_{suffix}");
            suffix += 1;
        }
        used_ids.insert(item_id.clone());

        let primary = periods.five_hour.map(|(pct, reset)| QuotaBar {
            tag: "5s".to_string(),
            percent: pct,
            note: format_reset_hhmm(Some(&reset)),
        });

        let secondary = periods.weekly.map(|(pct, _)| QuotaBar {
            tag: "Hf".to_string(),
            percent: pct,
            note: String::new(),
        });

        let min_pct = [
            primary.as_ref().map(|b| b.percent),
            secondary.as_ref().map(|b| b.percent),
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(100);
        let severity = severity_from_percent(min_pct).to_string();

        let mut parts: Vec<String> = Vec::new();
        if let Some(ref p) = primary {
            parts.push(format!("5s: {}%", p.percent));
        }
        if let Some(ref s) = secondary {
            parts.push(format!("Hf: {}%", s.percent));
        }
        let mut widget_text = format!("{short} {}", parts.join("  ")).trim().to_string();
        if let Some(ref p) = primary {
            if !p.note.is_empty() {
                widget_text = format!("{widget_text} | {}", p.note);
            }
        }

        items.push(QuotaItem {
            id: item_id,
            label,
            kind: "dual_bar".to_string(),
            primary,
            secondary,
            value: None,
            subtext: None,
            severity,
            stale: false,
            widget_text,
            show_in_widget: true,
        });
    }

    items
}

/// Read an API key from process env or Windows `HKCU\Environment` without logging its value.
pub fn read_secret_env(var_name: &str) -> Option<String> {
    if let Ok(val) = std::env::var(var_name) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }

    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        if let Ok(env_key) = hkcu.open_subkey("Environment") {
            if let Ok(val) = env_key.get_value::<String, _>(var_name) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }

    None
}

fn spawn_agy_command(program: &str) -> Result<std::process::Child, std::io::Error> {
    let mut cmd = Command::new(program);
    cmd.arg("usage")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    cmd.spawn()
}

fn terminate_child_process(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        let pid = child.id().to_string();
        let mut kill_cmd = Command::new("taskkill");
        kill_cmd
            .args(["/T", "/F", "/PID", &pid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);

        if let Ok(mut killer) = kill_cmd.spawn() {
            let kill_start = Instant::now();
            while kill_start.elapsed() < Duration::from_secs(1) {
                match killer.try_wait() {
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) => thread::sleep(Duration::from_millis(20)),
                }
            }
        }
    }

    let _ = child.kill();

    #[cfg(windows)]
    {
        let wait_start = Instant::now();
        while wait_start.elapsed() < Duration::from_millis(200) {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) => thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    #[cfg(not(windows))]
    {
        let _ = child.wait();
    }
}

pub fn run_agy_usage_default() -> Result<String, String> {
    let mut child = match spawn_agy_command("agy") {
        Ok(c) => c,
        Err(err) if cfg!(windows) && err.kind() == ErrorKind::NotFound => {
            spawn_agy_command("agy.cmd").map_err(|e| format!("Failed to spawn agy.cmd: {e}"))?
        }
        Err(err) => return Err(format!("Failed to spawn agy: {err}")),
    };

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
            Ok(Some(st)) => break st,
            Ok(None) => {
                if start.elapsed() >= AGY_TIMEOUT {
                    terminate_child_process(&mut child);
                    // Detach reader threads instead of unbounded `.join()` because
                    // lingering grandchild processes on Windows can keep pipes open.
                    drop(stdout_handle);
                    drop(stderr_handle);
                    return Err("agy usage timed out".to_string());
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(err) => {
                terminate_child_process(&mut child);
                drop(stdout_handle);
                drop(stderr_handle);
                return Err(format!("Failed waiting for agy usage: {err}"));
            }
        }
    };

    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    let _stderr_bytes = stderr_handle.join().unwrap_or_default();

    if !status.success() {
        return Err(format!(
            "agy usage exited with status {}",
            status.code().unwrap_or(-1)
        ));
    }

    Ok(String::from_utf8_lossy(&stdout_bytes).into_owned())
}

fn parse_deepseek_balance_payload(payload: &JsonValue) -> Result<f64, String> {
    let balance_infos = payload
        .get("balance_infos")
        .and_then(JsonValue::as_array)
        .filter(|arr| !arr.is_empty())
        .ok_or_else(|| "Missing balance_infos in DeepSeek balance response".to_string())?;

    let selected = balance_infos
        .iter()
        .find(|entry| {
            entry
                .get("currency")
                .and_then(JsonValue::as_str)
                .map(|c| c.eq_ignore_ascii_case("USD"))
                .unwrap_or(false)
        })
        .unwrap_or(&balance_infos[0]);

    let raw_balance = selected
        .get("total_balance")
        .ok_or_else(|| "Missing total_balance in DeepSeek balance response".to_string())?;

    let parsed = match raw_balance {
        JsonValue::String(s) => s
            .trim()
            .parse::<f64>()
            .map_err(|_| "Invalid total_balance string in DeepSeek balance response".to_string())?,
        JsonValue::Number(n) => n
            .as_f64()
            .ok_or_else(|| "Invalid total_balance number in DeepSeek balance response".to_string())?,
        _ => return Err("Unsupported total_balance type in DeepSeek balance response".to_string()),
    };

    if !parsed.is_finite() {
        return Err("Non-finite total_balance in DeepSeek balance response".to_string());
    }

    Ok(parsed)
}

fn deepseek_http_client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(DEEPSEEK_TIMEOUT)
                .build()
                .map_err(|e| format!("Failed to build HTTP client: {e}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn deepseek_http_handle() -> Result<tokio::runtime::Handle, String> {
    static HANDLE: OnceLock<Result<tokio::runtime::Handle, String>> = OnceLock::new();
    HANDLE
        .get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel(1);
            thread::Builder::new()
                .name("vergil-deepseek-http".to_string())
                .spawn(move || {
                    match tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        Ok(rt) => {
                            let _ = tx.send(Ok(rt.handle().clone()));
                            rt.block_on(std::future::pending::<()>());
                        }
                        Err(e) => {
                            let _ = tx.send(Err(format!(
                                "Failed to build DeepSeek HTTP runtime: {e}"
                            )));
                        }
                    }
                })
                .map_err(|e| format!("Failed to spawn DeepSeek HTTP thread: {e}"))?;

            rx.recv()
                .map_err(|_| "DeepSeek HTTP runtime thread terminated during startup".to_string())?
        })
        .clone()
}

async fn fetch_deepseek_balance_from_url(url: &str, api_key: String) -> Result<f64, String> {
    let client = deepseek_http_client()?;

    let resp = client
        .get(url)
        .bearer_auth(api_key)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| format!("DeepSeek balance request failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("DeepSeek balance returned HTTP {}", resp.status()));
    }

    let payload: JsonValue = resp
        .json()
        .await
        .map_err(|e| format!("Failed to parse DeepSeek balance JSON: {e}"))?;

    parse_deepseek_balance_payload(&payload)
}

fn run_deepseek_balance_sync(url: String, api_key: &str) -> Result<f64, String> {
    let handle = deepseek_http_handle()?;
    let key = api_key.to_string();
    let (tx, rx) = mpsc::sync_channel(1);
    handle.spawn(async move {
        let result = fetch_deepseek_balance_from_url(&url, key).await;
        let _ = tx.send(result);
    });
    rx.recv()
        .map_err(|_| "DeepSeek balance task terminated unexpectedly".to_string())?
}

pub fn fetch_deepseek_balance_default(api_key: &str) -> Result<f64, String> {
    run_deepseek_balance_sync(DEEPSEEK_BALANCE_URL.to_string(), api_key)
}

/// Read or initialize today's starting DeepSeek balance and return `start_balance_usd`.
pub fn update_daily_baseline(baseline_file: &Path, current_balance: f64, today_str: &str) -> f64 {
    if baseline_file.is_file() {
        if let Ok(raw) = fs::read_to_string(baseline_file) {
            let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
            if let Ok(JsonValue::Object(map)) = serde_json::from_str::<JsonValue>(trimmed) {
                let same_date = map
                    .get("date")
                    .and_then(JsonValue::as_str)
                    .map(|d| d == today_str)
                    .unwrap_or(false);
                let start_val = map
                    .get("start_balance_usd")
                    .and_then(JsonValue::as_f64)
                    .filter(|v| v.is_finite());
                if same_date {
                    if let Some(start) = start_val {
                        return start;
                    }
                }
            }
        }
    }

    if let Some(parent) = baseline_file.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let rounded = (current_balance * 1_000_000.0).round() / 1_000_000.0;
    let payload = serde_json::json!({
        "date": today_str,
        "start_balance_usd": rounded,
    });
    if let Ok(serialized) = serde_json::to_string_pretty(&payload) {
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let file_name = baseline_file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("deepseek-daily.json");
        let tmp_name = format!("{file_name}.{}.{seq}.tmp", std::process::id());
        let tmp_path = baseline_file
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(tmp_name);
        if fs::write(&tmp_path, serialized).is_ok() {
            if fs::rename(&tmp_path, baseline_file).is_err() {
                let _ = fs::remove_file(&tmp_path);
            }
        } else {
            let _ = fs::remove_file(&tmp_path);
        }
    }

    current_balance
}

fn format_daily_delta(delta: f64) -> String {
    if delta <= -0.005 {
        format!("Bugün -${:.2}", delta.abs())
    } else if delta >= 0.005 {
        format!("Bugün +${delta:.2}")
    } else {
        "Bugün $0.00".to_string()
    }
}

/// Return `(hit_pct, total_tokens)` for today's entries in `ledger_file`.
pub fn read_today_deepseek_ledger(ledger_file: &Path, today_str: &str) -> (i64, u64) {
    deepseek_ledger::summarize_today_file(ledger_file, today_str)
}

#[derive(Default)]
struct QuotaCaches {
    agy_items: Option<Vec<QuotaItem>>,
    agy_fetched_at: Option<f64>,
    agy_failed_at: Option<f64>,
    ds_item: Option<QuotaItem>,
    ds_fetched_at: Option<f64>,
    ds_failed_at: Option<f64>,
}

fn stale_agy_items(cached: Option<&Vec<QuotaItem>>) -> Vec<QuotaItem> {
    match cached {
        Some(items) => items
            .iter()
            .cloned()
            .map(|mut item| {
                item.stale = true;
                item
            })
            .collect(),
        None => Vec::new(),
    }
}

fn stale_ds_item(cached: Option<&QuotaItem>) -> Option<QuotaItem> {
    cached.map(|item| {
        let mut stale = item.clone();
        stale.stale = true;
        stale
    })
}

/// Collects and caches `agy usage` and DeepSeek API balance quotas.
pub struct QuotaCollector {
    config: Arc<VergilConfig>,
    clock: ClockFn,
    now_fn: NowFn,
    agy_runner: AgyRunner,
    deepseek_fetcher: DeepSeekFetcher,
    secret_reader: SecretReader,
    caches: Mutex<QuotaCaches>,
}

impl QuotaCollector {
    pub fn new(config: Arc<VergilConfig>, now_fn: NowFn) -> Self {
        let start = Instant::now();
        let clock: ClockFn = Arc::new(move || start.elapsed().as_secs_f64());
        Self::with_hooks(
            config,
            clock,
            now_fn,
            Arc::new(run_agy_usage_default),
            Arc::new(fetch_deepseek_balance_default),
            Arc::new(read_secret_env),
        )
    }

    pub fn with_hooks(
        config: Arc<VergilConfig>,
        clock: ClockFn,
        now_fn: NowFn,
        agy_runner: AgyRunner,
        deepseek_fetcher: DeepSeekFetcher,
        secret_reader: SecretReader,
    ) -> Self {
        Self {
            config,
            clock,
            now_fn,
            agy_runner,
            deepseek_fetcher,
            secret_reader,
            caches: Mutex::new(QuotaCaches::default()),
        }
    }

    pub fn collect_agy(&self) -> Vec<QuotaItem> {
        if !self.config.modules.agy_usage {
            return Vec::new();
        }

        let now = (self.clock)();
        let ttl = self.config.cache_ttl_seconds.agy_usage as f64;
        {
            let guard = self.caches.lock().unwrap_or_else(|e| e.into_inner());
            if let (Some(items), Some(fetched_at)) = (&guard.agy_items, guard.agy_fetched_at) {
                if (now - fetched_at) < ttl {
                    return items.clone();
                }
            }
            if let Some(failed_at) = guard.agy_failed_at {
                if (now - failed_at) < FAILURE_COOLDOWN_SECS {
                    return stale_agy_items(guard.agy_items.as_ref());
                }
            }
        }

        let parsed = (self.agy_runner)().ok().map(|out| parse_agy_usage_output(&out));
        let mut guard = self.caches.lock().unwrap_or_else(|e| e.into_inner());

        if let Some(items) = parsed {
            if !items.is_empty() {
                guard.agy_items = Some(items.clone());
                guard.agy_fetched_at = Some(now);
                guard.agy_failed_at = None;
                return items;
            }
        }

        guard.agy_failed_at = Some(now);
        stale_agy_items(guard.agy_items.as_ref())
    }

    pub fn collect_deepseek(&self) -> Option<QuotaItem> {
        if !self.config.modules.deepseek_balance {
            return None;
        }

        let now = (self.clock)();
        let ttl = self.config.cache_ttl_seconds.deepseek_balance as f64;
        {
            let guard = self.caches.lock().unwrap_or_else(|e| e.into_inner());
            if let (Some(item), Some(fetched_at)) = (&guard.ds_item, guard.ds_fetched_at) {
                if (now - fetched_at) < ttl {
                    return Some(item.clone());
                }
            }
            if let Some(failed_at) = guard.ds_failed_at {
                if (now - failed_at) < FAILURE_COOLDOWN_SECS {
                    return stale_ds_item(guard.ds_item.as_ref());
                }
            }
        }

        let api_key = (self.secret_reader)(&self.config.deepseek.api_key_env)?;
        let fetched = (self.deepseek_fetcher)(&api_key);

        let Ok(balance) = fetched else {
            let mut guard = self.caches.lock().unwrap_or_else(|e| e.into_inner());
            guard.ds_failed_at = Some(now);
            return stale_ds_item(guard.ds_item.as_ref());
        };

        let today_str = (self.now_fn)().format("%Y-%m-%d").to_string();
        let start_balance = update_daily_baseline(
            &self.config.deepseek.daily_baseline_file,
            balance,
            &today_str,
        );
        let delta = balance - start_balance;
        let delta_str = format_daily_delta(delta);
        let (hit_pct, total_tokens) =
            deepseek_ledger::summarize_today_for_config(&self.config, &today_str);

        let severity = if balance <= self.config.deepseek.danger_balance_usd {
            "danger"
        } else if balance <= self.config.deepseek.warn_balance_usd {
            "warn"
        } else {
            "ok"
        };

        let (subtext, widget_text) = if total_tokens > 0 {
            (
                Some(format!(
                    "Cache Hit %{hit_pct} • {} token",
                    format_compact_tokens(total_tokens as i64)
                )),
                format!("DS: ${balance:.2} • Hit %{hit_pct}"),
            )
        } else {
            let wt = if delta <= -0.005 {
                format!("DS: ${balance:.2} • -${:.2}", delta.abs())
            } else if delta >= 0.005 {
                format!("DS: ${balance:.2} • +${delta:.2}")
            } else {
                format!("DS: ${balance:.2}")
            };
            (Some("Yerel token kaydı yok".to_string()), wt)
        };

        let item = QuotaItem {
            id: "deepseek_api".to_string(),
            label: "DeepSeek".to_string(),
            kind: "metric".to_string(),
            primary: None,
            secondary: None,
            value: Some(format!("${balance:.2} • {delta_str}")),
            subtext,
            severity: severity.to_string(),
            stale: false,
            widget_text,
            show_in_widget: true,
        };

        let mut guard = self.caches.lock().unwrap_or_else(|e| e.into_inner());
        guard.ds_item = Some(item.clone());
        guard.ds_fetched_at = Some(now);
        guard.ds_failed_at = None;
        Some(item)
    }

    pub fn collect_all(&self) -> Vec<QuotaItem> {
        let (mut quotas, ds) = thread::scope(|scope| {
            let agy_handle = scope.spawn(|| self.collect_agy());
            let ds_result = self.collect_deepseek();
            let agy_result = agy_handle.join().unwrap_or_default();
            (agy_result, ds_result)
        });
        if let Some(ds_item) = ds {
            quotas.push(ds_item);
        }
        quotas
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use tempfile::TempDir;

    #[test]
    fn format_compact_tokens_boundaries() {
        assert_eq!(format_compact_tokens(-10), "0");
        assert_eq!(format_compact_tokens(0), "0");
        assert_eq!(format_compact_tokens(999), "999");
        assert_eq!(format_compact_tokens(1_000), "1.0K");
        assert_eq!(format_compact_tokens(1_500), "1.5K");
        assert_eq!(format_compact_tokens(99_999), "100.0K");
        assert_eq!(format_compact_tokens(100_000), "100K");
        assert_eq!(format_compact_tokens(636_000), "636K");
        assert_eq!(format_compact_tokens(1_000_000), "1.0M");
        assert_eq!(format_compact_tokens(8_400_000), "8.4M");
        assert_eq!(format_compact_tokens(1_000_000_000), "1.0B");
    }

    #[test]
    fn parse_agy_usage_output_groups_order_severity_and_widget_text() {
        let sample = r#"
Gemini Models Five Hour Limit Remaining 78.4% 2026-12-26T14:20:00
Gemini Models Weekly Limit Remaining 89% 2026-12-30T10:00:00
Claude and GPT models Five Hour Limit Remaining 34.6% 2026-12-26T18:05:00
Claude and GPT models Weekly Limit Remaining 60% 2026-12-30T10:00:00
Claude Pro Weekly Limit Remaining 15% 2026-12-30T10:00:00
OpenAI Reasoning Five Hour Limit Remaining 100%
Llama Models Five Hour Limit Remaining 50% 2026-12-26T22:15:00
Llama Pro Models Weekly Limit Remaining 40%
"#;

        let items = parse_agy_usage_output(sample);
        assert_eq!(items.len(), 6);

        // 1. Gemini (ok)
        let gem = &items[0];
        assert_eq!(gem.id, "agy_gemini");
        assert_eq!(gem.label, "Gemini");
        assert_eq!(gem.kind, "dual_bar");
        assert_eq!(gem.severity, "ok");
        assert!(!gem.stale);
        assert!(gem.show_in_widget);
        assert_eq!(gem.value, None);
        assert_eq!(gem.subtext, None);
        assert_eq!(
            gem.primary,
            Some(QuotaBar {
                tag: "5s".to_string(),
                percent: 78,
                note: "14:20".to_string(),
            })
        );
        assert_eq!(
            gem.secondary,
            Some(QuotaBar {
                tag: "Hf".to_string(),
                percent: 89,
                note: String::new(),
            })
        );
        assert_eq!(gem.widget_text, "Gem 5s: 78%  Hf: 89% | 14:20");

        // Verify null fields are explicitly serialized
        let gem_json = serde_json::to_value(gem).unwrap();
        assert!(gem_json.get("value").is_some_and(JsonValue::is_null));
        assert!(gem_json.get("subtext").is_some_and(JsonValue::is_null));

        // 2. Claude / GPT (warn: 35%)
        let cld_gpt = &items[1];
        assert_eq!(cld_gpt.id, "agy_claude_gpt");
        assert_eq!(cld_gpt.label, "Claude / GPT");
        assert_eq!(cld_gpt.severity, "warn");
        assert_eq!(cld_gpt.widget_text, "Cld 5s: 35%  Hf: 60% | 18:05");

        // 3. Claude (danger: 15%)
        let cld = &items[2];
        assert_eq!(cld.id, "agy_claude");
        assert_eq!(cld.label, "Claude");
        assert_eq!(cld.severity, "danger");
        assert_eq!(cld.primary, None);
        assert_eq!(cld.widget_text, "Cld Hf: 15%");

        // 4. GPT / OpenAI (ok, no reset note)
        let gpt = &items[3];
        assert_eq!(gpt.id, "agy_gpt");
        assert_eq!(gpt.label, "GPT");
        assert_eq!(gpt.severity, "ok");
        assert_eq!(gpt.widget_text, "GPT 5s: 100%");

        // 5. Custom fallback group stripping "Models"
        let llama = &items[4];
        assert_eq!(llama.id, "agy_llama");
        assert_eq!(llama.label, "Llama");
        assert_eq!(llama.widget_text, "Lla 5s: 50% | 22:15");

        // 6. Another custom group
        let llama_pro = &items[5];
        assert_eq!(llama_pro.id, "agy_llama_pro");
        assert_eq!(llama_pro.label, "Llama Pro");
    }

    #[test]
    fn parse_agy_usage_output_deduplicates_ids() {
        let dup = r#"
Alpha One Five Hour Limit Remaining 80%
Alpha One Models Weekly Limit Remaining 70%
Alpha One  Model Five Hour Limit Remaining 60%
"#;
        let items = parse_agy_usage_output(dup);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].id, "agy_alpha_one");
        assert_eq!(items[1].id, "agy_alpha_one_2");
        assert_eq!(items[2].id, "agy_alpha_one_3");
    }

    #[test]
    fn parse_deepseek_balance_payload_supports_string_and_number() {
        let str_payload = serde_json::json!({
            "balance_infos": [
                {"currency": "CNY", "total_balance": "10.00"},
                {"currency": "usd", "total_balance": "4.82"}
            ]
        });
        assert!((parse_deepseek_balance_payload(&str_payload).unwrap() - 4.82).abs() < 1e-9);

        let num_payload = serde_json::json!({
            "balance_infos": [
                {"currency": "EUR", "total_balance": 2.5}
            ]
        });
        assert!((parse_deepseek_balance_payload(&num_payload).unwrap() - 2.5).abs() < 1e-9);

        assert!(parse_deepseek_balance_payload(&serde_json::json!({"balance_infos": []})).is_err());
    }

    #[test]
    fn quota_collector_agy_ttl_cache_and_stale_fallbacks() {
        let mut cfg = VergilConfig::default();
        cfg.cache_ttl_seconds.agy_usage = 60;
        let cfg = Arc::new(cfg);

        let clock_val = Arc::new(Mutex::new(100.0_f64));
        let clock_ref = Arc::clone(&clock_val);
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);

        let mode = Arc::new(Mutex::new("ok"));
        let mode_ref = Arc::clone(&mode);

        let now_dt = chrono::DateTime::parse_from_rfc3339("2026-12-26T12:00:00+03:00")
            .unwrap()
            .with_timezone(&Local);

        let collector = QuotaCollector::with_hooks(
            cfg,
            Arc::new(move || *clock_ref.lock().unwrap()),
            Arc::new(move || now_dt),
            Arc::new(move || {
                calls_ref.fetch_add(1, Ordering::Relaxed);
                match *mode_ref.lock().unwrap() {
                    "ok" => Ok("Gemini Models Five Hour Limit Remaining 78% 2026-12-26T14:20:00\n"
                        .to_string()),
                    "empty" => Ok("no matching lines\n".to_string()),
                    _ => Err("boom".to_string()),
                }
            }),
            Arc::new(|_| Err("unused".to_string())),
            Arc::new(|_| None),
        );

        // First call fetches fresh data
        let first = collector.collect_agy();
        assert_eq!(first.len(), 1);
        assert!(!first[0].stale);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        // Within TTL: returns cached without re-running
        *clock_val.lock().unwrap() = 159.0;
        let cached = collector.collect_agy();
        assert_eq!(cached.len(), 1);
        assert!(!cached[0].stale);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        // After TTL, error returns stale cached data
        *clock_val.lock().unwrap() = 160.0;
        *mode.lock().unwrap() = "err";
        let stale_err = collector.collect_agy();
        assert_eq!(stale_err.len(), 1);
        assert!(stale_err[0].stale);
        assert_eq!(calls.load(Ordering::Relaxed), 2);

        // Empty output also falls back to stale cache
        *clock_val.lock().unwrap() = 230.0;
        *mode.lock().unwrap() = "empty";
        let stale_empty = collector.collect_agy();
        assert_eq!(stale_empty.len(), 1);
        assert!(stale_empty[0].stale);
        assert_eq!(calls.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn quota_collector_deepseek_baseline_ledger_delta_severity_and_cache() {
        let tmp = TempDir::new().unwrap();
        let baseline_path = tmp.path().join("deepseek-daily.json");
        let ledger_path = tmp.path().join("usage-ledger.jsonl");

        // Write BOM + today entry (fallback keys) + yesterday entry + corrupt line
        let ledger_content = concat!(
            "\u{feff}",
            r#"{"timestamp":"2026-12-26T09:00:00","cache_hit_tokens":300000,"cache_miss_tokens":100000,"output_tokens":50000}"#,
            "\n",
            r#"{"created_at":"2026-12-26T10:00:00","prompt_cache_hit_tokens":100000,"prompt_cache_miss_tokens":40000,"completion_tokens":46000}"#,
            "\n",
            r#"{"timestamp":"2026-12-25T23:59:00","cache_hit_tokens":999999,"input_tokens":1000,"output_tokens":1000}"#,
            "\n",
            "{corrupt json\n",
        );
        fs::write(&ledger_path, ledger_content).unwrap();

        let mut cfg = VergilConfig::default();
        cfg.modules.agy_usage = false;
        cfg.cache_ttl_seconds.deepseek_balance = 300;
        cfg.deepseek.daily_baseline_file = baseline_path.clone();
        cfg.deepseek.usage_ledger_file = ledger_path;
        cfg.deepseek.warn_balance_usd = 1.50;
        cfg.deepseek.danger_balance_usd = 0.50;
        let cfg = Arc::new(cfg);

        let clock_val = Arc::new(Mutex::new(0.0_f64));
        let clock_ref = Arc::clone(&clock_val);
        let day_str = Arc::new(Mutex::new("2026-12-26T12:00:00"));
        let day_ref = Arc::clone(&day_str);
        let balance_val = Arc::new(Mutex::new(Ok(4.96_f64)));
        let balance_ref = Arc::clone(&balance_val);
        let secret_val = Arc::new(Mutex::new(None::<String>));
        let secret_ref = Arc::clone(&secret_val);
        let fetch_calls = Arc::new(AtomicUsize::new(0));
        let fetch_calls_ref = Arc::clone(&fetch_calls);

        let collector = QuotaCollector::with_hooks(
            cfg,
            Arc::new(move || *clock_ref.lock().unwrap()),
            Arc::new(move || parse_timestamp_str(&day_ref.lock().unwrap()).unwrap()),
            Arc::new(|| Err("unused".to_string())),
            Arc::new(move |_| {
                fetch_calls_ref.fetch_add(1, Ordering::Relaxed);
                balance_ref.lock().unwrap().clone()
            }),
            Arc::new(move |_| secret_ref.lock().unwrap().clone()),
        );

        // Missing API key -> None
        assert!(collector.collect_deepseek().is_none());
        assert_eq!(fetch_calls.load(Ordering::Relaxed), 0);

        // First fetch creates baseline -> delta $0.00, hit = 400k / 540k = 74%, total = 636K
        *secret_val.lock().unwrap() = Some("sk-test".to_string());
        let first = collector.collect_deepseek().unwrap();
        assert_eq!(first.id, "deepseek_api");
        assert_eq!(first.kind, "metric");
        assert_eq!(first.value.as_deref(), Some("$4.96 • Bugün $0.00"));
        assert_eq!(first.subtext.as_deref(), Some("Cache Hit %74 • 636K token"));
        assert_eq!(first.widget_text, "DS: $4.96 • Hit %74");
        assert_eq!(first.severity, "ok");
        assert!(!first.stale);
        assert!(baseline_path.is_file());

        // Cached within TTL
        *clock_val.lock().unwrap() = 100.0;
        let _ = collector.collect_deepseek().unwrap();
        assert_eq!(fetch_calls.load(Ordering::Relaxed), 1);

        // Same day, balance dropped to 1.40 (warn) -> negative delta
        *clock_val.lock().unwrap() = 400.0;
        *balance_val.lock().unwrap() = Ok(1.40);
        let warn_item = collector.collect_deepseek().unwrap();
        assert_eq!(warn_item.value.as_deref(), Some("$1.40 • Bugün -$3.56"));
        assert_eq!(warn_item.severity, "warn");

        // Same day, balance rose above baseline (e.g., top-up) -> positive delta
        *clock_val.lock().unwrap() = 800.0;
        *balance_val.lock().unwrap() = Ok(5.10);
        let topup_item = collector.collect_deepseek().unwrap();
        assert_eq!(topup_item.value.as_deref(), Some("$5.10 • Bugün +$0.14"));
        assert_eq!(topup_item.severity, "ok");

        // Fetch error -> stale cache returned
        *clock_val.lock().unwrap() = 1200.0;
        *balance_val.lock().unwrap() = Err("network down".to_string());
        let stale_item = collector.collect_deepseek().unwrap();
        assert!(stale_item.stale);
        assert_eq!(stale_item.value.as_deref(), Some("$5.10 • Bugün +$0.14"));

        // Next day resets baseline and hits danger threshold
        *clock_val.lock().unwrap() = 1600.0;
        *day_str.lock().unwrap() = "2026-12-27T08:00:00";
        *balance_val.lock().unwrap() = Ok(0.45);
        let next_day = collector.collect_deepseek().unwrap();
        assert_eq!(next_day.value.as_deref(), Some("$0.45 • Bugün $0.00"));
        assert_eq!(next_day.subtext.as_deref(), Some("Yerel token kaydı yok"));
        assert_eq!(next_day.widget_text, "DS: $0.45");
        assert_eq!(next_day.severity, "danger");
        assert!(!next_day.stale);

        let saved_baseline: JsonValue =
            serde_json::from_str(&fs::read_to_string(&baseline_path).unwrap()).unwrap();
        assert_eq!(saved_baseline["date"], "2026-12-27");
        assert_eq!(saved_baseline["start_balance_usd"], 0.45);
    }

    #[test]
    fn read_today_deepseek_ledger_zero_miss_does_not_double_count_input_tokens() {
        let tmp = TempDir::new().unwrap();
        let ledger_path = tmp.path().join("usage-ledger.jsonl");

        fs::write(
            &ledger_path,
            concat!(
                r#"{"timestamp":"2026-12-26T10:00:00","cache_hit_tokens":50000,"cache_miss_tokens":0,"input_tokens":50000,"output_tokens":5000}"#,
                "\n",
            ),
        )
        .unwrap();

        let (hit_pct, total_tokens) = read_today_deepseek_ledger(&ledger_path, "2026-12-26");
        assert_eq!(hit_pct, 100);
        assert_eq!(total_tokens, 55_000);

        // When primary miss key is null, fallback to input_tokens still works.
        fs::write(
            &ledger_path,
            concat!(
                r#"{"timestamp":"2026-12-26T10:00:00","cache_hit_tokens":10000,"cache_miss_tokens":null,"input_tokens":10000,"output_tokens":1000}"#,
                "\n",
            ),
        )
        .unwrap();
        let (fallback_hit_pct, fallback_total) =
            read_today_deepseek_ledger(&ledger_path, "2026-12-26");
        assert_eq!(fallback_hit_pct, 50);
        assert_eq!(fallback_total, 21_000);
    }

    #[test]
    fn quota_collector_failure_cooldown_skips_retries_until_elapsed() {
        let tmp = TempDir::new().unwrap();
        let mut cfg = VergilConfig::default();
        cfg.cache_ttl_seconds.agy_usage = 60;
        cfg.cache_ttl_seconds.deepseek_balance = 60;
        cfg.deepseek.daily_baseline_file = tmp.path().join("deepseek-daily.json");
        cfg.deepseek.usage_ledger_file = tmp.path().join("usage-ledger.jsonl");
        let cfg = Arc::new(cfg);

        let clock_val = Arc::new(Mutex::new(100.0_f64));
        let clock_ref = Arc::clone(&clock_val);

        let agy_calls = Arc::new(AtomicUsize::new(0));
        let agy_calls_ref = Arc::clone(&agy_calls);
        let agy_result: Arc<Mutex<Result<String, String>>> =
            Arc::new(Mutex::new(Err("agy offline".to_string())));
        let agy_result_ref = Arc::clone(&agy_result);

        let ds_calls = Arc::new(AtomicUsize::new(0));
        let ds_calls_ref = Arc::clone(&ds_calls);
        let ds_result: Arc<Mutex<Result<f64, String>>> =
            Arc::new(Mutex::new(Err("ds offline".to_string())));
        let ds_result_ref = Arc::clone(&ds_result);

        let now_dt = parse_timestamp_str("2026-12-26T12:00:00").unwrap();

        let collector = QuotaCollector::with_hooks(
            cfg,
            Arc::new(move || *clock_ref.lock().unwrap()),
            Arc::new(move || now_dt),
            Arc::new(move || {
                agy_calls_ref.fetch_add(1, Ordering::Relaxed);
                agy_result_ref.lock().unwrap().clone()
            }),
            Arc::new(move |_| {
                ds_calls_ref.fetch_add(1, Ordering::Relaxed);
                ds_result_ref.lock().unwrap().clone()
            }),
            Arc::new(|_| Some("sk-test".to_string())),
        );

        // Initial failures with no prior cache -> empty / None, cooldown starts at t=100
        assert!(collector.collect_agy().is_empty());
        assert!(collector.collect_deepseek().is_none());
        assert_eq!(agy_calls.load(Ordering::Relaxed), 1);
        assert_eq!(ds_calls.load(Ordering::Relaxed), 1);

        // Within 30s cooldown window -> no external retries
        *clock_val.lock().unwrap() = 115.0;
        assert!(collector.collect_agy().is_empty());
        assert!(collector.collect_deepseek().is_none());
        assert_eq!(agy_calls.load(Ordering::Relaxed), 1);
        assert_eq!(ds_calls.load(Ordering::Relaxed), 1);

        *clock_val.lock().unwrap() = 129.9;
        assert!(collector.collect_agy().is_empty());
        assert!(collector.collect_deepseek().is_none());
        assert_eq!(agy_calls.load(Ordering::Relaxed), 1);
        assert_eq!(ds_calls.load(Ordering::Relaxed), 1);

        // Cooldown elapsed at t=130 -> retries succeed and clear cooldown
        *clock_val.lock().unwrap() = 130.0;
        *agy_result.lock().unwrap() =
            Ok("Gemini Models Five Hour Limit Remaining 80%\n".to_string());
        *ds_result.lock().unwrap() = Ok(4.25);

        let agy_ok = collector.collect_agy();
        let ds_ok = collector.collect_deepseek().unwrap();
        assert_eq!(agy_ok.len(), 1);
        assert!(!agy_ok[0].stale);
        assert!(!ds_ok.stale);
        assert_eq!(agy_calls.load(Ordering::Relaxed), 2);
        assert_eq!(ds_calls.load(Ordering::Relaxed), 2);

        // After TTL expires (t=200), empty AGY and failing DeepSeek return stale cache & start cooldown
        *clock_val.lock().unwrap() = 200.0;
        *agy_result.lock().unwrap() = Ok("unparseable\n".to_string());
        *ds_result.lock().unwrap() = Err("timeout".to_string());

        let agy_stale = collector.collect_agy();
        let ds_stale = collector.collect_deepseek().unwrap();
        assert!(agy_stale[0].stale);
        assert!(ds_stale.stale);
        assert_eq!(agy_calls.load(Ordering::Relaxed), 3);
        assert_eq!(ds_calls.load(Ordering::Relaxed), 3);

        // Still in cooldown at t=220 -> returns stale cache without retrying
        *clock_val.lock().unwrap() = 220.0;
        let agy_stale_2 = collector.collect_agy();
        let ds_stale_2 = collector.collect_deepseek().unwrap();
        assert!(agy_stale_2[0].stale);
        assert!(ds_stale_2.stale);
        assert_eq!(agy_calls.load(Ordering::Relaxed), 3);
        assert_eq!(ds_calls.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn quota_collector_collect_all_preserves_order_in_parallel() {
        use std::sync::Barrier;

        let tmp = TempDir::new().unwrap();
        let mut cfg = VergilConfig::default();
        cfg.deepseek.daily_baseline_file = tmp.path().join("deepseek-daily.json");
        cfg.deepseek.usage_ledger_file = tmp.path().join("usage-ledger.jsonl");
        let cfg = Arc::new(cfg);

        // A 2-party barrier guarantees both collectors execute concurrently.
        let barrier = Arc::new(Barrier::new(2));
        let b_agy = Arc::clone(&barrier);
        let b_ds = Arc::clone(&barrier);

        let now_dt = parse_timestamp_str("2026-12-26T12:00:00").unwrap();
        let collector = QuotaCollector::with_hooks(
            cfg,
            Arc::new(|| 10.0),
            Arc::new(move || now_dt),
            Arc::new(move || {
                b_agy.wait();
                // Finish AGY after DeepSeek to prove deterministic ordering.
                thread::sleep(Duration::from_millis(25));
                Ok(concat!(
                    "Gemini Models Five Hour Limit Remaining 75%\n",
                    "Claude Models Five Hour Limit Remaining 40%\n",
                )
                .to_string())
            }),
            Arc::new(move |_| {
                b_ds.wait();
                Ok(3.50)
            }),
            Arc::new(|_| Some("sk-test".to_string())),
        );

        let items = collector.collect_all();
        let ids: Vec<&str> = items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, vec!["agy_gemini", "agy_claude", "deepseek_api"]);
    }

    #[test]
    fn fetch_deepseek_balance_is_safe_from_sync_and_tokio_contexts() {
        use std::io::Write;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req_buf = [0u8; 1024];
                    let _ = stream.read(&mut req_buf);
                    let body = r#"{"balance_infos":[{"currency":"USD","total_balance":"7.25"}]}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            }
        });

        let url = format!("http://{addr}/user/balance");

        // 1. Plain synchronous thread
        let sync_val = run_deepseek_balance_sync(url.clone(), "sk-test").unwrap();
        assert!((sync_val - 7.25).abs() < 1e-9);

        // 2. Directly inside a single-threaded Tokio async task (same as #[tokio::test])
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let async_ctx_val =
            rt.block_on(async { run_deepseek_balance_sync(url, "sk-test").unwrap() });
        assert!((async_ctx_val - 7.25).abs() < 1e-9);

        server.join().unwrap();
    }

    #[test]
    fn deepseek_missing_or_empty_ledger_avoids_misleading_hit_zero() {
        let tmp = TempDir::new().unwrap();
        let baseline_path = tmp.path().join("deepseek-daily.json");
        let ledger_path = tmp.path().join("usage-ledger.jsonl"); // initially does not exist

        let mut cfg = VergilConfig::default();
        cfg.modules.agy_usage = false;
        cfg.cache_ttl_seconds.deepseek_balance = 60;
        cfg.deepseek.daily_baseline_file = baseline_path;
        cfg.deepseek.usage_ledger_file = ledger_path.clone();

        let clock_val = Arc::new(Mutex::new(0.0_f64));
        let clock_ref = Arc::clone(&clock_val);
        let balance_val = Arc::new(Mutex::new(1.83_f64));
        let balance_ref = Arc::clone(&balance_val);
        let now_dt = parse_timestamp_str("2026-12-26T12:00:00").unwrap();

        let collector = QuotaCollector::with_hooks(
            Arc::new(cfg),
            Arc::new(move || *clock_ref.lock().unwrap()),
            Arc::new(move || now_dt),
            Arc::new(|| Err("unused".to_string())),
            Arc::new(move |_| Ok(*balance_ref.lock().unwrap())),
            Arc::new(|_| Some("sk-test".to_string())),
        );

        // Missing ledger + $0.00 delta -> "Yerel token kaydı yok" and "DS: $1.83"
        let zero_delta = collector.collect_deepseek().unwrap();
        assert_eq!(zero_delta.subtext.as_deref(), Some("Yerel token kaydı yok"));
        assert_eq!(zero_delta.widget_text, "DS: $1.83");

        // Missing ledger + -$0.32 delta -> "DS: $1.51 • -$0.32"
        *clock_val.lock().unwrap() = 100.0;
        *balance_val.lock().unwrap() = 1.51;
        let neg_delta = collector.collect_deepseek().unwrap();
        assert_eq!(neg_delta.subtext.as_deref(), Some("Yerel token kaydı yok"));
        assert_eq!(neg_delta.widget_text, "DS: $1.51 • -$0.32");

        // Once today's ledger tokens exist -> existing Cache Hit format is preserved.
        fs::write(
            &ledger_path,
            concat!(
                r#"{"timestamp":"2026-12-26T11:00:00","cache_hit_tokens":75000,"cache_miss_tokens":25000,"output_tokens":5000}"#,
                "\n",
            ),
        )
        .unwrap();
        *clock_val.lock().unwrap() = 200.0;
        let with_ledger = collector.collect_deepseek().unwrap();
        assert_eq!(
            with_ledger.subtext.as_deref(),
            Some("Cache Hit %75 • 105K token")
        );
        assert_eq!(with_ledger.widget_text, "DS: $1.51 • Hit %75");
    }

    #[test]
    fn deepseek_quota_aggregates_timestamp_utc_across_discovered_ledgers() {
        let tmp = TempDir::new().unwrap();
        let baseline_path = tmp.path().join("deepseek-daily.json");
        let missing_primary = tmp.path().join("missing-primary.jsonl");

        // Local noon on 2026-12-26 converted to UTC string ending with Z.
        let local_now = parse_timestamp_str("2026-12-26T12:00:00").unwrap();
        let today_utc_z = local_now
            .with_timezone(&chrono::Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let today_str = local_now.format("%Y-%m-%d").to_string();

        // 1. Direct read_today_deepseek_ledger supports timestamp_utc + local date conversion
        let direct_file = tmp.path().join("extra-single.jsonl");
        let offset_ts = "2026-12-26T23:30:00-05:00";
        let offset_local_day = parse_timestamp_str(offset_ts)
            .unwrap()
            .format("%Y-%m-%d")
            .to_string();
        fs::write(
            &direct_file,
            format!(
                concat!(
                    r#"{{"timestamp_utc":"{today_utc_z}","model":"deepseek-chat","cache_hit_tokens":30000,"cache_miss_tokens":10000,"output_tokens":5000}}"#,
                    "\n",
                    r#"{{"timestamp_utc":"{today_utc_z}","cached":true,"cache_hit_tokens":0,"cache_miss_tokens":0,"output_tokens":0}}"#,
                    "\n",
                ),
                today_utc_z = today_utc_z
            ),
        )
        .unwrap();
        let (single_hit, single_total) = read_today_deepseek_ledger(&direct_file, &today_str);
        assert_eq!(single_hit, 75);
        assert_eq!(single_total, 45_000);

        // Verify explicit offset timestamp matches its converted local date
        let offset_file = tmp.path().join("offset-check.jsonl");
        fs::write(
            &offset_file,
            format!(
                r#"{{"timestamp_utc":"{offset_ts}","cache_hit_tokens":2000,"cache_miss_tokens":2000,"output_tokens":1000}}"#
            ),
        )
        .unwrap();
        let (offset_hit, offset_total) =
            read_today_deepseek_ledger(&offset_file, &offset_local_day);
        assert_eq!(offset_hit, 50);
        assert_eq!(offset_total, 5_000);

        // 2. Project `.vergil/usage-ledger.jsonl` under watch_roots + extra directory scan
        let watch_root = tmp.path().join("projects");
        let project_ledger = watch_root
            .join("sample-app")
            .join(".vergil")
            .join("usage-ledger.jsonl");
        fs::create_dir_all(project_ledger.parent().unwrap()).unwrap();
        fs::write(
            &project_ledger,
            format!(
                r#"{{"timestamp_utc":"{today_utc_z}","model":"deepseek-reasoner","prompt_cache_hit_tokens":50000,"prompt_cache_miss_tokens":10000,"completion_tokens":5000}}"#
            ),
        )
        .unwrap();

        let extra_dir = tmp.path().join("extra-dir");
        fs::create_dir_all(&extra_dir).unwrap();
        fs::write(
            extra_dir.join("logs.jsonl"),
            format!(
                concat!(
                    r#"{{"timestamp_utc":"{today_utc_z}","model":"gpt-4o","input_tokens":999999,"output_tokens":1000}}"#,
                    "\n",
                    r#"{{"timestamp_utc":"{today_utc_z}","model":"deepseek-chat","cache_hit_tokens":0,"cache_miss_tokens":0,"output_tokens":0}}"#,
                    "\n",
                ),
                today_utc_z = today_utc_z
            ),
        )
        .unwrap();

        let mut cfg = VergilConfig::default();
        cfg.modules.agy_usage = false;
        cfg.watch_roots = vec![watch_root];
        cfg.deepseek.daily_baseline_file = baseline_path;
        cfg.deepseek.usage_ledger_file = missing_primary;
        cfg.deepseek.usage_ledger_paths = vec![direct_file, extra_dir];

        let collector = QuotaCollector::with_hooks(
            Arc::new(cfg),
            Arc::new(|| 10.0),
            Arc::new(move || local_now),
            Arc::new(|| Err("unused".to_string())),
            Arc::new(|_| Ok(3.25)),
            Arc::new(|_| Some("sk-test".to_string())),
        );

        // Combined across direct_file (30k hit, 10k miss, 5k out) + project_ledger (50k hit, 10k miss, 5k out):
        // hit = 80k, miss = 20k => hit_pct = 80%, total = 110K (gpt-4o from extra_dir excluded!)
        let item = collector.collect_deepseek().unwrap();
        assert_eq!(
            item.subtext.as_deref(),
            Some("Cache Hit %80 • 110K token")
        );
        assert_eq!(item.widget_text, "DS: $3.25 • Hit %80");
    }
}
