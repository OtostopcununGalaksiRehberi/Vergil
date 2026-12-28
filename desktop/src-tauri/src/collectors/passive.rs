//! 3-layer passive activity detection for non-Ralph and idle projects:
//! - Layer 1: `.vergil/state.json` explicit state/PID/agent/task metadata.
//! - Layer 2: `sysinfo` CLI agent process matching against project root (excluding IDEs).
//! - Layer 3: Bounded file modification scan (`max_depth(4)`, 300s window) -> `ACTIVE` / `IDLE`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use chrono::{DateTime, Duration, Local};
use serde_json::{Map as JsonMap, Value as JsonValue};
use walkdir::WalkDir;

use super::projects::{
    check_pid_alive, epoch_secs_to_local_dt, first_truthy_json, format_iso_seconds,
    is_within_root, json_value_to_string, parse_timestamp_value, read_json_safe, ProcessInspector,
};

pub const ACTIVE_WINDOW_SECONDS: i64 = 300;
pub const ACTIVE_SCAN_MAX_DEPTH: usize = 4;
const FUTURE_CLOCK_SKEW_SECONDS: i64 = 5;

const TARGET_CLI_AGENTS: &[&str] = &[
    "agy",
    "claude",
    "codex",
    "aider",
    "opencode",
    "goose",
    "gemini",
];

const EXCLUDED_IDE_EXECUTABLES: &[&str] = &["antigravity", "code", "cursor", "code-insiders"];

const EXCLUDED_GEMINI_DESKTOP_EXECUTABLES: &[&str] = &[
    "geminiapplauncher",
    "geminiconnector",
    "geminicrashpadhandler",
];

const MAX_PARENT_TRAVERSAL_DEPTH: usize = 3;

const WRAPPER_EXECUTABLES: &[&str] = &["cmd", "node", "python", "python3", "py", "npx"];

const EXTRA_IGNORE_DIRS: &[&str] = &[
    "target",
    "build",
    "dist",
    ".gradle",
    ".idea",
    ".vscode",
    ".verify",
    ".vergil",
    "__pycache__",
];

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessEntry {
    pub pid: u32,
    pub parent_pid: Option<u32>,
    pub name: String,
    pub exe: Option<PathBuf>,
    pub cmd: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub start_time_secs: f64,
    pub is_zombie: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ProcessSnapshot {
    pub processes: Vec<ProcessEntry>,
}

impl ProcessSnapshot {
    /// Capture a single `sysinfo` snapshot of all running OS processes.
    pub fn capture() -> Self {
        let mut sys = sysinfo::System::new();
        sys.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::All,
            true,
            sysinfo::ProcessRefreshKind::nothing()
                .with_cmd(sysinfo::UpdateKind::OnlyIfNotSet)
                .with_cwd(sysinfo::UpdateKind::OnlyIfNotSet)
                .with_exe(sysinfo::UpdateKind::OnlyIfNotSet),
        );

        let mut processes = Vec::with_capacity(sys.processes().len());
        for (pid, proc) in sys.processes() {
            let is_zombie = matches!(
                proc.status(),
                sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead
            );
            processes.push(ProcessEntry {
                pid: pid.as_u32(),
                parent_pid: proc.parent().map(|p| p.as_u32()),
                name: proc.name().to_string_lossy().into_owned(),
                exe: proc.exe().map(Path::to_path_buf),
                cmd: proc
                    .cmd()
                    .iter()
                    .map(|s| s.to_string_lossy().into_owned())
                    .collect(),
                cwd: proc.cwd().map(Path::to_path_buf),
                start_time_secs: proc.start_time() as f64,
                is_zombie,
            });
        }

        Self { processes }
    }
}

pub type ProcessSnapshotFn = Arc<dyn Fn() -> ProcessSnapshot + Send + Sync>;

pub fn default_process_snapshot() -> ProcessSnapshot {
    ProcessSnapshot::capture()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectionLayer {
    StateJson,
    Process,
    FileActivity,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassiveDetection {
    pub state: &'static str,
    pub layer: DetectionLayer,
    pub detected_agent: Option<String>,
    pub pid: Option<u32>,
    pub pid_alive: bool,
    pub pid_started_at: Option<String>,
    pub active_story: Option<String>,
    pub last_activity_at: Option<DateTime<Local>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentProcessMatch {
    pub agent: &'static str,
    pub pid: u32,
    pub start_time_secs: f64,
    pub pid_started_at: Option<String>,
}

/// Read `.vergil/state.json` safely (UTF-8 BOM-safe, path-bounded, invalid JSON ignored).
pub fn read_vergil_state_json(project_dir: &Path) -> Option<JsonMap<String, JsonValue>> {
    let state_path = project_dir.join(".vergil").join("state.json");
    if !state_path.is_file() || !is_within_root(&state_path, project_dir) {
        return None;
    }
    let map = read_json_safe(&state_path);
    if map.is_empty() {
        None
    } else {
        Some(map)
    }
}

fn parse_vergil_state_label(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "RUNNING" => Some("RUNNING"),
        "STOPPING" => Some("STOPPING"),
        "QUOTA_WAIT" => Some("QUOTA_WAIT"),
        "BLOCKED" => Some("BLOCKED"),
        "ACTIVE" => Some("ACTIVE"),
        "IDLE" => Some("IDLE"),
        _ => None,
    }
}

fn strip_quotes(raw: &str) -> &str {
    raw.trim().trim_matches('"').trim_matches('\'')
}

fn normalize_verbatim_path_str(raw: &str) -> String {
    let cleaned = strip_quotes(raw);
    if let Some(rest) = cleaned
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| cleaned.strip_prefix(r"\\?\unc\"))
    {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = cleaned.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    cleaned.to_string()
}

fn normalize_verbatim_path(path: &Path) -> PathBuf {
    PathBuf::from(normalize_verbatim_path_str(&path.to_string_lossy()))
}

fn is_excluded_gemini_desktop_stem(stem: &str) -> bool {
    EXCLUDED_GEMINI_DESKTOP_EXECUTABLES.contains(&stem)
}

fn path_has_google_gemini_desktop(raw: &str) -> bool {
    let cleaned = normalize_verbatim_path_str(raw);
    let segments: Vec<&str> = cleaned
        .split(['/', '\\'])
        .filter(|seg| !seg.is_empty())
        .collect();
    segments
        .windows(2)
        .any(|w| w[0].eq_ignore_ascii_case("google") && w[1].eq_ignore_ascii_case("gemini"))
}

fn has_electron_chromium_flags(cmd: &[String]) -> bool {
    cmd.iter().skip(1).any(|arg| {
        let low = strip_quotes(arg).to_ascii_lowercase();
        low.starts_with("--type=")
            || low.starts_with("--user-data-dir=")
            || low.starts_with("--app-user-model-id=")
    })
}

fn is_excluded_gemini_desktop_process(
    proc: &ProcessEntry,
    name_stem: &str,
    exe_stem: Option<&str>,
    cmd0_stem: Option<&str>,
) -> bool {
    if is_excluded_gemini_desktop_stem(name_stem)
        || exe_stem.is_some_and(is_excluded_gemini_desktop_stem)
        || cmd0_stem.is_some_and(is_excluded_gemini_desktop_stem)
    {
        return true;
    }

    if proc
        .exe
        .as_ref()
        .is_some_and(|p| path_has_google_gemini_desktop(&p.to_string_lossy()))
        || proc
            .cmd
            .first()
            .is_some_and(|s| path_has_google_gemini_desktop(s))
    {
        return true;
    }

    has_electron_chromium_flags(&proc.cmd)
}

fn file_name_segment(raw: &str) -> &str {
    let cleaned = strip_quotes(raw);
    cleaned
        .rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or("")
}

fn normalize_exe_stem(raw: &str) -> String {
    let lower = file_name_segment(raw).to_ascii_lowercase();
    for ext in [".exe", ".cmd", ".bat"] {
        if let Some(stem) = lower.strip_suffix(ext) {
            return stem.to_string();
        }
    }
    lower
}

fn normalize_script_stem(raw: &str) -> String {
    let lower = file_name_segment(raw).to_ascii_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".js", ".mjs", ".cjs", ".py"] {
        if let Some(stem) = lower.strip_suffix(ext) {
            return stem.to_string();
        }
    }
    lower
}

fn match_target_agent(stem: &str) -> Option<&'static str> {
    TARGET_CLI_AGENTS.iter().copied().find(|&agent| agent == stem)
}

fn is_excluded_ide_stem(stem: &str) -> bool {
    EXCLUDED_IDE_EXECUTABLES.contains(&stem)
}

fn is_wrapper_stem(stem: &str) -> bool {
    WRAPPER_EXECUTABLES.contains(&stem)
}

fn path_has_excluded_ide_segment(raw: &str) -> bool {
    let cleaned = strip_quotes(raw);
    for seg in cleaned.split(['/', '\\']) {
        let low = seg.to_ascii_lowercase();
        if matches!(
            low.as_str(),
            "antigravity" | "cursor" | "microsoft vs code" | "vscode" | "code.app" | "cursor.app"
        ) {
            return true;
        }
    }
    false
}

fn match_node_entrypoint_agent(arg: &str) -> Option<&'static str> {
    if path_has_excluded_ide_segment(arg) || path_has_google_gemini_desktop(arg) {
        return None;
    }

    let script_stem = normalize_script_stem(arg);
    if is_excluded_ide_stem(&script_stem) {
        return None;
    }
    if let Some(agent) = match_target_agent(&script_stem) {
        return Some(agent);
    }

    // Handle npm package entrypoints like `.../claude-code/cli.js`, `.../gemini-cli/dist/index.js`,
    // `.../@openai/codex/bin/codex.js`, `.../opencode/bin/opencode`
    let cleaned = strip_quotes(arg);
    for seg in cleaned.split(['/', '\\']) {
        let low = seg.to_ascii_lowercase();
        if let Some(agent) = match_target_agent(&low) {
            return Some(agent);
        }
        match low.as_str() {
            "claude-code" | "@anthropic-ai" => {
                if cleaned.to_ascii_lowercase().contains("claude") {
                    return Some("claude");
                }
            }
            "gemini-cli" => return Some("gemini"),
            "codex-cli" => return Some("codex"),
            "opencode-ai" => return Some("opencode"),
            _ => {}
        }
    }
    None
}

fn inspect_wrapper_args(wrapper: &str, args: &[String]) -> Option<&'static str> {
    match wrapper {
        "cmd" => {
            let mut idx = 0usize;
            while idx < args.len() {
                let tok = strip_quotes(&args[idx]);
                if tok.is_empty() || tok.starts_with('/') {
                    idx += 1;
                    continue;
                }
                let stem = normalize_exe_stem(tok);
                if is_excluded_ide_stem(&stem)
                    || is_excluded_gemini_desktop_stem(&stem)
                    || path_has_google_gemini_desktop(tok)
                {
                    return None;
                }
                if let Some(agent) = match_target_agent(&stem) {
                    return Some(agent);
                }
                if is_wrapper_stem(&stem) {
                    return inspect_wrapper_args(&stem, &args[idx + 1..]);
                }
                return None;
            }
            None
        }
        "python" | "python3" | "py" => {
            let mut idx = 0usize;
            while idx < args.len() {
                let tok = strip_quotes(&args[idx]);
                if tok == "-m" {
                    let module = args.get(idx + 1).map(|s| strip_quotes(s))?;
                    let top_mod = module.split('.').next().unwrap_or("").to_ascii_lowercase();
                    return match_target_agent(&top_mod);
                }
                if tok == "-c" || tok.is_empty() {
                    return None;
                }
                if tok.starts_with('-') {
                    idx += 1;
                    continue;
                }
                let stem = normalize_script_stem(tok);
                if is_excluded_ide_stem(&stem) {
                    return None;
                }
                return match_target_agent(&stem);
            }
            None
        }
        "node" | "npx" => {
            let mut idx = 0usize;
            while idx < args.len() {
                let tok = strip_quotes(&args[idx]);
                if tok == "-e" || tok == "--eval" || tok == "-p" || tok == "--print" {
                    return None;
                }
                if tok.is_empty() || tok.starts_with('-') {
                    idx += 1;
                    continue;
                }
                return match_node_entrypoint_agent(tok);
            }
            None
        }
        _ => None,
    }
}

/// Identify whether `proc` is one of the supported CLI agents.
/// Strictly excludes IDE binaries (`Antigravity.exe`, `Code.exe`, `Cursor.exe`, and variants).
pub fn identify_cli_agent(proc: &ProcessEntry) -> Option<&'static str> {
    if proc.is_zombie {
        return None;
    }

    let name_stem = normalize_exe_stem(&proc.name);
    let exe_stem = proc
        .exe
        .as_ref()
        .map(|p| normalize_exe_stem(&p.to_string_lossy()));
    let cmd0_stem = proc.cmd.first().map(|s| normalize_exe_stem(s));

    // Strict IDE and Google Gemini desktop app exclusion before any agent matching.
    if is_excluded_ide_stem(&name_stem)
        || exe_stem.as_deref().is_some_and(is_excluded_ide_stem)
        || cmd0_stem.as_deref().is_some_and(is_excluded_ide_stem)
        || is_excluded_gemini_desktop_process(
            proc,
            &name_stem,
            exe_stem.as_deref(),
            cmd0_stem.as_deref(),
        )
    {
        return None;
    }

    if let Some(agent) = match_target_agent(&name_stem) {
        return Some(agent);
    }
    if let Some(agent) = exe_stem.as_deref().and_then(match_target_agent) {
        return Some(agent);
    }
    if let Some(agent) = cmd0_stem.as_deref().and_then(match_target_agent) {
        return Some(agent);
    }

    let wrapper = [
        Some(name_stem.as_str()),
        exe_stem.as_deref(),
        cmd0_stem.as_deref(),
    ]
    .into_iter()
    .flatten()
    .find(|stem| is_wrapper_stem(stem));

    if let Some(wrapper_name) = wrapper {
        if proc.cmd.len() > 1 {
            return inspect_wrapper_args(wrapper_name, &proc.cmd[1..]);
        }
    }

    None
}

fn candidate_path_within_project(raw: &str, project_dir: &Path) -> bool {
    let cleaned = normalize_verbatim_path_str(raw);
    if cleaned.is_empty() {
        return false;
    }
    let path = Path::new(&cleaned);
    path.is_absolute() && is_within_root(path, project_dir)
}

fn extract_quoted_substrings(arg: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = arg.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let quote = bytes[i];
        if quote == b'\'' || quote == b'"' {
            let start = i + 1;
            if let Some(rel_end) = arg[start..].find(quote as char) {
                let end = start + rel_end;
                if end > start {
                    out.push(&arg[start..end]);
                }
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn cmd_arg_targets_project(arg: &str, project_dir: &Path) -> bool {
    if candidate_path_within_project(arg, project_dir) {
        return true;
    }
    if let Some((_, value)) = arg.split_once('=') {
        if candidate_path_within_project(value, project_dir) {
            return true;
        }
    }

    for quoted in extract_quoted_substrings(arg) {
        if candidate_path_within_project(quoted, project_dir) {
            return true;
        }
    }

    for tok in arg.split_whitespace() {
        let trimmed = tok.trim_end_matches([';', ',', ')', ']']);
        if candidate_path_within_project(trimmed, project_dir) {
            return true;
        }
        if let Some((_, value)) = trimmed.split_once('=') {
            if candidate_path_within_project(value, project_dir) {
                return true;
            }
        }
    }

    false
}

fn direct_process_targets_project(proc: &ProcessEntry, project_dir: &Path) -> bool {
    if let Some(cwd) = &proc.cwd {
        let norm_cwd = normalize_verbatim_path(cwd);
        if norm_cwd.is_absolute() && is_within_root(&norm_cwd, project_dir) {
            return true;
        }
    }

    for arg in proc.cmd.iter().skip(1) {
        if cmd_arg_targets_project(arg, project_dir) {
            return true;
        }
    }

    false
}

fn process_targets_project(
    proc: &ProcessEntry,
    by_pid: &HashMap<u32, &ProcessEntry>,
    project_dir: &Path,
) -> bool {
    let norm_project_dir = normalize_verbatim_path(project_dir);
    if direct_process_targets_project(proc, &norm_project_dir) {
        return true;
    }

    let mut visited = HashSet::with_capacity(MAX_PARENT_TRAVERSAL_DEPTH + 1);
    visited.insert(proc.pid);

    let mut next_parent_pid = proc.parent_pid;
    for _ in 0..MAX_PARENT_TRAVERSAL_DEPTH {
        let Some(ppid) = next_parent_pid else {
            break;
        };
        if ppid == 0 || !visited.insert(ppid) {
            break;
        }
        let Some(parent) = by_pid.get(&ppid) else {
            break;
        };
        if direct_process_targets_project(parent, &norm_project_dir) {
            return true;
        }
        next_parent_pid = parent.parent_pid;
    }

    false
}

/// Find the best matching live CLI agent process targeting `project_dir` from a snapshot.
pub fn find_matching_agent(
    snapshot: &ProcessSnapshot,
    project_dir: &Path,
) -> Option<AgentProcessMatch> {
    find_matching_agent_filtered(snapshot, project_dir, None)
}

/// Find the best matching live CLI agent process with a specific `target_agent` name
/// (e.g. `"claude"`, `"agy"`, `"codex"`) targeting `project_dir`.
pub(crate) fn find_matching_agent_by_name(
    snapshot: &ProcessSnapshot,
    project_dir: &Path,
    target_agent: &str,
) -> Option<AgentProcessMatch> {
    find_matching_agent_filtered(snapshot, project_dir, Some(target_agent))
}

fn find_matching_agent_filtered(
    snapshot: &ProcessSnapshot,
    project_dir: &Path,
    only_agent: Option<&str>,
) -> Option<AgentProcessMatch> {
    let by_pid: HashMap<u32, &ProcessEntry> = snapshot
        .processes
        .iter()
        .map(|proc| (proc.pid, proc))
        .collect();
    let mut matches: Vec<AgentProcessMatch> = Vec::new();

    for proc in &snapshot.processes {
        let Some(agent) = identify_cli_agent(proc) else {
            continue;
        };
        if let Some(expected) = only_agent {
            if !agent.eq_ignore_ascii_case(expected) {
                continue;
            }
        }
        if !process_targets_project(proc, &by_pid, project_dir) {
            continue;
        }
        let pid_started_at = (proc.start_time_secs > 0.0)
            .then(|| epoch_secs_to_local_dt(proc.start_time_secs).map(format_iso_seconds))
            .flatten();

        matches.push(AgentProcessMatch {
            agent,
            pid: proc.pid,
            start_time_secs: proc.start_time_secs,
            pid_started_at,
        });
    }

    // Deterministic tie-break: most recently started process first, then lowest PID.
    matches.sort_by(|a, b| {
        b.start_time_secs
            .total_cmp(&a.start_time_secs)
            .then_with(|| a.pid.cmp(&b.pid))
    });

    matches.into_iter().next()
}

fn build_layer3_ignore_set(config_ignore_dirs: &[String]) -> HashSet<String> {
    let mut set = HashSet::with_capacity(config_ignore_dirs.len() + EXTRA_IGNORE_DIRS.len());
    for dir in config_ignore_dirs {
        set.insert(dir.to_ascii_lowercase());
    }
    for dir in EXTRA_IGNORE_DIRS {
        set.insert((*dir).to_string());
    }
    set
}

fn system_time_to_local_dt(st: std::time::SystemTime) -> Option<DateTime<Local>> {
    let dur = st.duration_since(UNIX_EPOCH).ok()?;
    let secs = i64::try_from(dur.as_secs()).ok()?;
    DateTime::from_timestamp(secs, dur.subsec_nanos()).map(|dt| dt.with_timezone(&Local))
}

/// Layer 3: Scan real files under `project_dir` up to `max_depth(4)` for edits within `ACTIVE_WINDOW_SECONDS`.
pub fn detect_recent_file_activity(
    project_dir: &Path,
    now_dt: DateTime<Local>,
    config_ignore_dirs: &[String],
) -> Option<DateTime<Local>> {
    if !project_dir.is_dir() {
        return None;
    }

    let ignore_set = build_layer3_ignore_set(config_ignore_dirs);
    let min_age = Duration::seconds(-FUTURE_CLOCK_SKEW_SECONDS);
    let max_age = Duration::seconds(ACTIVE_WINDOW_SECONDS);

    let walker = WalkDir::new(project_dir)
        .max_depth(ACTIVE_SCAN_MAX_DEPTH)
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name_lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
            !ignore_set.contains(&name_lower)
        });

    let mut newest_recent: Option<DateTime<Local>> = None;

    for entry in walker.flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let Some(mtime_dt) = system_time_to_local_dt(modified) else {
            continue;
        };

        let age = now_dt.signed_duration_since(mtime_dt);
        if age >= min_age && age <= max_age {
            newest_recent = match newest_recent {
                Some(prev) if prev >= mtime_dt => Some(prev),
                _ => Some(mtime_dt),
            };
        }
    }

    newest_recent
}

/// Run the 3-layer passive detector in strict priority order:
/// Layer 1 (`.vergil/state.json`) > Layer 2 (`sysinfo` CLI agent) > Layer 3 (file mtime) > `IDLE`.
pub fn detect_passive(
    project_dir: &Path,
    snapshot: &ProcessSnapshot,
    process_inspector: &ProcessInspector,
    now_dt: DateTime<Local>,
    config_ignore_dirs: &[String],
) -> PassiveDetection {
    let mut state_json_activity: Option<DateTime<Local>> = None;
    let mut state_json_story: Option<String> = None;
    let mut state_json_pid: Option<u32> = None;
    let mut state_json_pid_started_at: Option<String> = None;

    // Layer 1: `.vergil/state.json`
    if let Some(state_map) = read_vergil_state_json(project_dir) {
        let explicit_state = first_truthy_json(&state_map, &["state", "status"])
            .map(json_value_to_string)
            .and_then(|s| parse_vergil_state_label(&s));

        state_json_story = first_truthy_json(&state_map, &["active_story", "active_task", "task"])
            .map(json_value_to_string)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let state_json_agent = first_truthy_json(&state_map, &["agent"])
            .map(json_value_to_string)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        state_json_activity = [
            parse_timestamp_value(state_map.get("last_activity_at")),
            parse_timestamp_value(state_map.get("updated_at")),
        ]
        .into_iter()
        .flatten()
        .max();

        let recorded_pid = state_map.get("pid");
        let recorded_start = first_truthy_json(
            &state_map,
            &["pid_started_at", "pid_create_time", "started_at", "create_time"],
        );
        let (pid, pid_alive, pid_started_at) =
            check_pid_alive(recorded_pid, recorded_start, process_inspector);
        state_json_pid = pid;
        state_json_pid_started_at = pid_started_at.clone();

        let resolved_l1_state: Option<&'static str> = if pid.is_some() {
            if pid_alive {
                match explicit_state {
                    Some("STOPPING") => Some("STOPPING"),
                    Some("QUOTA_WAIT") => Some("QUOTA_WAIT"),
                    Some("BLOCKED") => Some("BLOCKED"),
                    _ => Some("RUNNING"),
                }
            } else {
                match explicit_state {
                    Some("BLOCKED") => Some("BLOCKED"),
                    Some("QUOTA_WAIT") => Some("QUOTA_WAIT"),
                    Some("ACTIVE") => Some("ACTIVE"),
                    _ => None,
                }
            }
        } else {
            match explicit_state {
                Some("IDLE") | None => None,
                Some(non_idle) => Some(non_idle),
            }
        };

        if let Some(state) = resolved_l1_state {
            return PassiveDetection {
                state,
                layer: DetectionLayer::StateJson,
                detected_agent: state_json_agent,
                pid,
                pid_alive,
                pid_started_at,
                active_story: state_json_story,
                last_activity_at: state_json_activity,
            };
        }
    }

    // Layer 2: `sysinfo` CLI agent process match
    if let Some(matched) = find_matching_agent(snapshot, project_dir) {
        return PassiveDetection {
            state: "RUNNING",
            layer: DetectionLayer::Process,
            detected_agent: Some(matched.agent.to_string()),
            pid: Some(matched.pid),
            pid_alive: true,
            pid_started_at: matched.pid_started_at,
            active_story: state_json_story,
            last_activity_at: state_json_activity,
        };
    }

    // Layer 3: File activity within ACTIVE_WINDOW_SECONDS
    if let Some(recent_mtime) = detect_recent_file_activity(project_dir, now_dt, config_ignore_dirs)
    {
        let merged_activity = [state_json_activity, Some(recent_mtime)]
            .into_iter()
            .flatten()
            .max();
        return PassiveDetection {
            state: "ACTIVE",
            layer: DetectionLayer::FileActivity,
            detected_agent: None,
            pid: state_json_pid,
            pid_alive: false,
            pid_started_at: state_json_pid_started_at,
            active_story: state_json_story,
            last_activity_at: merged_activity,
        };
    }

    PassiveDetection {
        state: "IDLE",
        layer: DetectionLayer::None,
        detected_agent: None,
        pid: state_json_pid,
        pid_alive: false,
        pid_started_at: state_json_pid_started_at,
        active_story: state_json_story,
        last_activity_at: state_json_activity,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    use crate::collectors::projects::ProcessProbe;

    fn noop_inspector() -> ProcessInspector {
        Arc::new(|_| None)
    }

    fn default_ignore_dirs() -> Vec<String> {
        vec![
            ".git".to_string(),
            "node_modules".to_string(),
            ".venv".to_string(),
            "_archive".to_string(),
        ]
    }

    fn proc_entry(
        pid: u32,
        name: &str,
        exe: Option<&str>,
        cmd: &[&str],
        cwd: Option<&Path>,
        start_time_secs: f64,
    ) -> ProcessEntry {
        ProcessEntry {
            pid,
            parent_pid: None,
            name: name.to_string(),
            exe: exe.map(PathBuf::from),
            cmd: cmd.iter().map(|s| (*s).to_string()).collect(),
            cwd: cwd.map(Path::to_path_buf),
            start_time_secs,
            is_zombie: false,
        }
    }

    #[test]
    fn ide_processes_are_strictly_excluded_from_layer2() {
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path().join("my-app");
        fs::create_dir_all(&proj).unwrap();

        let snapshot = ProcessSnapshot {
            processes: vec![
                proc_entry(
                    1001,
                    "Antigravity.exe",
                    Some(r"C:\Program Files\Antigravity\Antigravity.exe"),
                    &["Antigravity.exe", &proj.to_string_lossy()],
                    Some(&proj),
                    1_798_300_000.0,
                ),
                proc_entry(
                    1002,
                    "Code.exe",
                    Some(r"C:\Users\dev\AppData\Local\Programs\Microsoft VS Code\Code.exe"),
                    &["Code.exe", "claude", &proj.to_string_lossy()],
                    Some(&proj),
                    1_798_300_100.0,
                ),
                proc_entry(
                    1003,
                    "Cursor.exe",
                    Some(r"C:\Users\dev\AppData\Local\Programs\Cursor\Cursor.exe"),
                    &["Cursor.exe", &proj.to_string_lossy()],
                    Some(&proj),
                    1_798_300_200.0,
                ),
                proc_entry(
                    1004,
                    "antigravity",
                    None,
                    &["antigravity", &proj.to_string_lossy()],
                    Some(&proj),
                    1_798_300_300.0,
                ),
                proc_entry(
                    1005,
                    "code",
                    None,
                    &["code", &proj.to_string_lossy()],
                    Some(&proj),
                    1_798_300_400.0,
                ),
                proc_entry(
                    1006,
                    "cursor",
                    None,
                    &["cursor", &proj.to_string_lossy()],
                    Some(&proj),
                    1_798_300_500.0,
                ),
            ],
        };

        assert!(find_matching_agent(&snapshot, &proj).is_none());

        let result = detect_passive(
            &proj,
            &snapshot,
            &noop_inspector(),
            Local::now(),
            &default_ignore_dirs(),
        );
        assert_eq!(result.state, "IDLE");
        assert!(result.detected_agent.is_none());
        assert!(!result.pid_alive);
    }

    #[test]
    fn cli_agents_match_by_project_cwd_and_wrappers() {
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path().join("vergil-app");
        let subdir = proj.join("src");
        let other = tmp.path().join("other-app");
        fs::create_dir_all(&subdir).unwrap();
        fs::create_dir_all(&other).unwrap();

        for (agent_name, proc_name, cmd) in [
            ("claude", "claude.exe", vec!["claude.exe"]),
            ("agy", "agy.cmd", vec!["agy.cmd", "chat"]),
            ("opencode", "opencode", vec!["opencode"]),
            (
                "claude",
                "node.exe",
                vec![
                    "node.exe",
                    r"C:\Users\dev\AppData\Roaming\npm\node_modules\@anthropic-ai\claude-code\cli.js",
                ],
            ),
            (
                "aider",
                "python.exe",
                vec!["python.exe", "-m", "aider", "--yes"],
            ),
            (
                "gemini",
                "cmd.exe",
                vec!["cmd.exe", "/c", "gemini.cmd", "--prompt", "hi"],
            ),
        ] {
            let snapshot = ProcessSnapshot {
                processes: vec![proc_entry(
                    4242,
                    proc_name,
                    None,
                    &cmd,
                    Some(&subdir),
                    1_798_300_000.0,
                )],
            };
            let res = detect_passive(
                &proj,
                &snapshot,
                &noop_inspector(),
                Local::now(),
                &default_ignore_dirs(),
            );
            assert_eq!(res.state, "RUNNING", "failed for {proc_name}");
            assert_eq!(res.layer, DetectionLayer::Process);
            assert_eq!(res.detected_agent.as_deref(), Some(agent_name));
            assert_eq!(res.pid, Some(4242));
            assert!(res.pid_alive);
            assert!(res.pid_started_at.is_some());

            // Must NOT match an unrelated project directory.
            assert!(find_matching_agent(&snapshot, &other).is_none());
        }
    }

    #[test]
    fn layer3_ignores_git_and_target_noise_and_detects_real_source_edits() {
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path().join("rust-app");
        fs::create_dir_all(proj.join(".git")).unwrap();
        fs::create_dir_all(proj.join("target").join("debug")).unwrap();
        fs::create_dir_all(proj.join(".verify").join("ralph")).unwrap();
        fs::create_dir_all(proj.join(".vergil")).unwrap();

        // Fresh files inside ignored directories must NOT trigger ACTIVE.
        fs::write(proj.join(".git").join("index"), "git-noise").unwrap();
        fs::write(proj.join("target").join("debug").join("app.bin"), "build-noise").unwrap();
        fs::write(
            proj.join(".verify").join("ralph").join("latest.json"),
            "{}",
        )
        .unwrap();
        fs::write(proj.join(".vergil").join("scratch.tmp"), "meta").unwrap();

        let empty_snap = ProcessSnapshot::default();
        let now = Local::now();
        let idle = detect_passive(
            &proj,
            &empty_snap,
            &noop_inspector(),
            now,
            &default_ignore_dirs(),
        );
        assert_eq!(idle.state, "IDLE");
        assert_eq!(idle.layer, DetectionLayer::None);

        // Fresh real source file triggers ACTIVE within 300s window.
        fs::create_dir_all(proj.join("src")).unwrap();
        let src_file = proj.join("src").join("main.rs");
        fs::write(&src_file, "fn main() {}\n").unwrap();

        let file_mtime = system_time_to_local_dt(fs::metadata(&src_file).unwrap().modified().unwrap())
            .unwrap();

        let active = detect_passive(
            &proj,
            &empty_snap,
            &noop_inspector(),
            file_mtime + Duration::seconds(120),
            &default_ignore_dirs(),
        );
        assert_eq!(active.state, "ACTIVE");
        assert_eq!(active.layer, DetectionLayer::FileActivity);
        assert!(active.last_activity_at.is_some());

        // Outside the 300s window -> falls back to IDLE.
        let stale = detect_passive(
            &proj,
            &empty_snap,
            &noop_inspector(),
            file_mtime + Duration::seconds(ACTIVE_WINDOW_SECONDS + 10),
            &default_ignore_dirs(),
        );
        assert_eq!(stale.state, "IDLE");
        assert_eq!(stale.layer, DetectionLayer::None);
    }

    #[test]
    fn priority_order_layer1_over_layer2_over_layer3_over_idle() {
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path().join("priority-app");
        fs::create_dir_all(proj.join("src")).unwrap();
        fs::create_dir_all(proj.join(".vergil")).unwrap();

        // Layer 3 stimulus: fresh source file.
        let src_file = proj.join("src").join("lib.rs");
        fs::write(&src_file, "pub fn ok() {}\n").unwrap();
        let file_mtime = system_time_to_local_dt(fs::metadata(&src_file).unwrap().modified().unwrap())
            .unwrap();

        // Layer 2 stimulus: live claude process in project cwd.
        let snap_with_agent = ProcessSnapshot {
            processes: vec![proc_entry(
                9001,
                "claude.exe",
                None,
                &["claude.exe"],
                Some(&proj),
                1_798_300_000.0,
            )],
        };

        // Layer 1 stimulus: `.vergil/state.json` with BOM and BLOCKED state.
        let bom_json = "\u{feff}{\"state\":\"BLOCKED\",\"agent\":\"codex\",\"active_task\":\"Wait review\",\"updated_at\":\"2026-12-26T21:05:00+03:00\"}";
        fs::write(proj.join(".vergil").join("state.json"), bom_json).unwrap();

        let l1 = detect_passive(
            &proj,
            &snap_with_agent,
            &noop_inspector(),
            file_mtime + Duration::seconds(10),
            &default_ignore_dirs(),
        );
        assert_eq!(l1.state, "BLOCKED");
        assert_eq!(l1.layer, DetectionLayer::StateJson);
        assert_eq!(l1.detected_agent.as_deref(), Some("codex"));
        assert_eq!(l1.active_story.as_deref(), Some("Wait review"));

        // Layer 1 with live PID -> RUNNING from Layer 1 wins over Layer 2.
        let start_ts = 1_798_305_000.0;
        let inspector: ProcessInspector = Arc::new(move |pid| {
            if pid == 7777 {
                Some(ProcessProbe {
                    running: true,
                    is_zombie: false,
                    create_time_secs: start_ts,
                })
            } else {
                None
            }
        });
        fs::write(
            proj.join(".vergil").join("state.json"),
            format!(
                r#"{{"status":"RUNNING","pid":7777,"pid_started_at":{start_ts},"agent":"goose","task":"Story 2.1"}}"#
            ),
        )
        .unwrap();
        let l1_pid = detect_passive(
            &proj,
            &snap_with_agent,
            &inspector,
            file_mtime + Duration::seconds(10),
            &default_ignore_dirs(),
        );
        assert_eq!(l1_pid.state, "RUNNING");
        assert_eq!(l1_pid.layer, DetectionLayer::StateJson);
        assert_eq!(l1_pid.pid, Some(7777));
        assert!(l1_pid.pid_alive);
        assert_eq!(l1_pid.detected_agent.as_deref(), Some("goose"));

        // Corrupt `.vergil/state.json` is silently ignored -> Layer 2 wins over Layer 3.
        fs::write(proj.join(".vergil").join("state.json"), "{broken json").unwrap();
        let l2 = detect_passive(
            &proj,
            &snap_with_agent,
            &noop_inspector(),
            file_mtime + Duration::seconds(10),
            &default_ignore_dirs(),
        );
        assert_eq!(l2.state, "RUNNING");
        assert_eq!(l2.layer, DetectionLayer::Process);
        assert_eq!(l2.detected_agent.as_deref(), Some("claude"));
        assert_eq!(l2.pid, Some(9001));

        // Without Layer 1 and Layer 2 -> Layer 3 wins.
        let l3 = detect_passive(
            &proj,
            &ProcessSnapshot::default(),
            &noop_inspector(),
            file_mtime + Duration::seconds(10),
            &default_ignore_dirs(),
        );
        assert_eq!(l3.state, "ACTIVE");
        assert_eq!(l3.layer, DetectionLayer::FileActivity);

        // When Layer 3 is outside window -> IDLE.
        let idle = detect_passive(
            &proj,
            &ProcessSnapshot::default(),
            &noop_inspector(),
            file_mtime + Duration::seconds(500),
            &default_ignore_dirs(),
        );
        assert_eq!(idle.state, "IDLE");
        assert_eq!(idle.layer, DetectionLayer::None);
    }

    #[test]
    fn parent_powershell_set_location_matches_child_agy_up_to_three_levels() {
        let tmp = TempDir::new().unwrap();
        let demo_app = tmp.path().join("demo-app");
        let other = tmp.path().join("Other");
        fs::create_dir_all(&demo_app).unwrap();
        fs::create_dir_all(&other).unwrap();

        let demo_app_str = demo_app.to_string_lossy().into_owned();
        let ps_cmd_str = format!("Set-Location -literalPath '{demo_app_str}'");

        // Case 1: Direct parent powershell.exe with single -command string containing quoted path.
        let mut child_agy = proc_entry(
            2002,
            "agy.exe",
            Some(r"C:\Users\dev\AppData\Local\Programs\agy\agy.exe"),
            &["agy.exe", "run"],
            None,
            1_798_301_000.0,
        );
        child_agy.parent_pid = Some(2001);

        let parent_ps = proc_entry(
            2001,
            "powershell.exe",
            Some(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
            &["powershell.exe", "-noexit", "-command", &ps_cmd_str],
            Some(&other),
            1_798_300_500.0,
        );

        let snap = ProcessSnapshot {
            processes: vec![parent_ps, child_agy],
        };
        let matched = find_matching_agent(&snap, &demo_app).expect("child agy should match via parent ps");
        assert_eq!(matched.agent, "agy");
        assert_eq!(matched.pid, 2002);

        // Case 2: 3-level ancestor chain (great-grandparent matches), while 4-level does not.
        let mut agy_deep = proc_entry(3004, "agy.exe", None, &["agy.exe"], None, 1_798_302_000.0);
        agy_deep.parent_pid = Some(3003);
        let mut mid2 = proc_entry(3003, "cmd.exe", None, &["cmd.exe"], None, 1_798_301_900.0);
        mid2.parent_pid = Some(3002);
        let mut mid1 = proc_entry(3002, "conhost.exe", None, &["conhost.exe"], None, 1_798_301_800.0);
        mid1.parent_pid = Some(3001);
        let ancestor3 = proc_entry(
            3001,
            "powershell.exe",
            None,
            &["powershell.exe", "-noexit", "-command", "Set-Location", "-literalPath", &demo_app_str],
            None,
            1_798_301_700.0,
        );

        let snap_depth3 = ProcessSnapshot {
            processes: vec![ancestor3.clone(), mid1.clone(), mid2.clone(), agy_deep],
        };
        assert_eq!(
            find_matching_agent(&snap_depth3, &demo_app).map(|m| m.pid),
            Some(3004)
        );

        // Depth 4 exceeds MAX_PARENT_TRAVERSAL_DEPTH (3) -> must not match.
        let mut agy_too_deep = proc_entry(3005, "agy.exe", None, &["agy.exe"], None, 1_798_302_100.0);
        agy_too_deep.parent_pid = Some(3004);
        let mut mid3 = proc_entry(3004, "node.exe", None, &["node.exe"], None, 1_798_302_000.0);
        mid3.parent_pid = Some(3003);
        let snap_depth4 = ProcessSnapshot {
            processes: vec![ancestor3, mid1, mid2, mid3, agy_too_deep],
        };
        assert!(find_matching_agent(&snap_depth4, &demo_app).is_none());
    }

    #[test]
    fn windows_verbatim_cwd_and_unc_prefix_match_project_dir() {
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path().join("demo-app");
        let sub = proj.join("src");
        fs::create_dir_all(&sub).unwrap();

        let sub_str = sub.to_string_lossy();
        let verbatim_cwd = PathBuf::from(format!(r"\\?\{sub_str}"));

        let snap = ProcessSnapshot {
            processes: vec![proc_entry(
                4444,
                "agy.exe",
                None,
                &["agy.exe"],
                Some(&verbatim_cwd),
                1_798_303_000.0,
            )],
        };

        let matched = find_matching_agent(&snap, &proj).expect("verbatim cwd should match");
        assert_eq!(matched.agent, "agy");
        assert_eq!(matched.pid, 4444);

        assert_eq!(
            normalize_verbatim_path_str(r"\\?\C:\Users\dev\Projects\demo-app"),
            r"C:\Users\dev\Projects\demo-app"
        );
        assert_eq!(
            normalize_verbatim_path_str(r"\\?\UNC\server\share\demo-app"),
            r"\\server\share\demo-app"
        );
    }

    #[test]
    fn gemini_desktop_app_and_electron_processes_are_excluded_while_cli_matches() {
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path().join("gemini-app");
        fs::create_dir_all(&proj).unwrap();

        let desktop_snapshot = ProcessSnapshot {
            processes: vec![
                proc_entry(
                    5001,
                    "Gemini.exe",
                    Some(r"C:\Users\dev\AppData\Local\Google\Gemini\Gemini.exe"),
                    &["Gemini.exe"],
                    Some(&proj),
                    1_798_304_000.0,
                ),
                proc_entry(
                    5002,
                    "Gemini.exe",
                    Some("/opt/Google/Gemini/Gemini.exe"),
                    &["Gemini.exe", "--type=renderer", "--user-data-dir=C:\\tmp"],
                    Some(&proj),
                    1_798_304_100.0,
                ),
                proc_entry(
                    5003,
                    "Gemini.exe",
                    None,
                    &["Gemini.exe", "--app-user-model-id=Google.Gemini.Desktop"],
                    Some(&proj),
                    1_798_304_200.0,
                ),
                proc_entry(
                    5004,
                    "Gemini.exe",
                    None,
                    &["Gemini.exe", "--user-data-dir=C:\\Users\\dev\\AppData\\Local\\Gemini"],
                    Some(&proj),
                    1_798_304_300.0,
                ),
                proc_entry(
                    5005,
                    "GeminiAppLauncher.exe",
                    Some(r"C:\Users\dev\AppData\Local\Google\Gemini\GeminiAppLauncher.exe"),
                    &["GeminiAppLauncher.exe"],
                    Some(&proj),
                    1_798_304_400.0,
                ),
                proc_entry(
                    5006,
                    "GeminiConnector.exe",
                    None,
                    &["GeminiConnector.exe"],
                    Some(&proj),
                    1_798_304_500.0,
                ),
                proc_entry(
                    5007,
                    "GeminiCrashpadHandler.exe",
                    None,
                    &["GeminiCrashpadHandler.exe"],
                    Some(&proj),
                    1_798_304_600.0,
                ),
            ],
        };

        assert!(find_matching_agent(&desktop_snapshot, &proj).is_none());

        // Real Gemini CLI via node (`@google/gemini-cli`) and `gemini.cmd` must still match.
        let node_cli_snap = ProcessSnapshot {
            processes: vec![proc_entry(
                5101,
                "node.exe",
                Some(r"C:\Program Files\nodejs\node.exe"),
                &[
                    "node.exe",
                    r"C:\Users\dev\AppData\Roaming\npm\node_modules\@google\gemini-cli\dist\index.js",
                ],
                Some(&proj),
                1_798_305_000.0,
            )],
        };
        let node_match = find_matching_agent(&node_cli_snap, &proj).expect("node gemini-cli matches");
        assert_eq!(node_match.agent, "gemini");
        assert_eq!(node_match.pid, 5101);

        let direct_cli_snap = ProcessSnapshot {
            processes: vec![proc_entry(
                5102,
                "gemini.cmd",
                None,
                &["gemini.cmd", "--prompt", "status"],
                Some(&proj),
                1_798_305_100.0,
            )],
        };
        let direct_match = find_matching_agent(&direct_cli_snap, &proj).expect("gemini.cmd matches");
        assert_eq!(direct_match.agent, "gemini");
        assert_eq!(direct_match.pid, 5102);
    }
}
