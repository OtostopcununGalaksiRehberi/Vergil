//! SHA-256 desktop command approval store and strict `.vergil.yaml` runner parser
//! (v3.0 Phase 5 / Story 5A).
//!
//! Security boundaries:
//! 1. `start_cmd` MUST be a `Vec<String>` argv array; plain shell strings, shell wrappers
//!    (`sh -c`, `cmd /C`, `powershell -Command`, etc.), and empty program names are rejected.
//! 2. Optional `cwd` MUST stay strictly within `project_dir` (`..` and external absolute paths
//!    or escaping symlinks are rejected).
//! 3. Any `stop_cmd` (or similar stop command field) in `.vergil.yaml` is ALWAYS ignored.
//! 4. Approvals are stored in the user's local Vergil config directory (`approved_commands.json`)
//!    via atomic writes — NEVER inside the project directory.
//! 5. Any single-character change in `start_cmd` or `cwd` invalidates the canonical SHA-256 hash
//!    and immediately drops the command to `ApprovalStatus::Changed` (unapproved).
//! 6. `approve()` enforces TOCTOU protection via constant-time comparison against `expected_sha256`.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_yaml::Value as YamlValue;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::collectors::projects::{is_within_root, resolve_non_strict};
use crate::config;

/// File name stored in the user's local Vergil configuration directory.
pub const APPROVED_COMMANDS_FILENAME: &str = "approved_commands.json";

/// Hard upper bound for reading `.vergil.yaml` (64 KiB).
pub const MAX_VERGIL_YAML_BYTES: u64 = 64 * 1024;

const APPROVAL_STORE_VERSION: u32 = 1;

const POSIX_SHELL_STEMS: &[&str] = &[
    "sh", "bash", "zsh", "dash", "ash", "ksh", "csh", "tcsh", "fish",
];

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Validated `.vergil.yaml` runner specification (strictly read-only, never includes `stop_cmd`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VergilYamlRunnerSpec {
    pub command: Vec<String>,
    pub cwd: PathBuf,
    pub sha256: String,
}

/// Evaluation state of a `.vergil.yaml` runner command against local desktop approvals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalStatus {
    Approved,
    Pending,
    Changed,
}

impl ApprovalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Pending => "pending",
            Self::Changed => "changed",
        }
    }
}

/// Persisted entry in `approved_commands.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedCommandEntry {
    pub slug: String,
    pub project_dir: String,
    pub command: Vec<String>,
    pub cwd: String,
    pub sha256: String,
    pub approved_at_unix_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ApprovalStoreFile {
    #[serde(default = "default_store_version")]
    version: u32,
    #[serde(default)]
    entries: BTreeMap<String, ApprovedCommandEntry>,
}

impl Default for ApprovalStoreFile {
    fn default() -> Self {
        Self {
            version: APPROVAL_STORE_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

fn default_store_version() -> u32 {
    APPROVAL_STORE_VERSION
}

/// Canonical payload serialized for deterministic, collision-free SHA-256 hashing.
#[derive(Serialize)]
struct CanonicalCommandHashPayload<'a> {
    v: u32,
    project_dir: &'a str,
    command: &'a [String],
    cwd: &'a str,
}

/// Normalize a path into a canonical forward-slash string with trailing slashes trimmed.
pub fn canonical_path_string(path: &Path) -> String {
    let resolved = resolve_non_strict(path);
    let raw = resolved.to_string_lossy().replace('\\', "/");
    let trimmed = if raw.len() > 1 && !raw.ends_with(":/") {
        raw.trim_end_matches('/').to_string()
    } else {
        raw
    };
    trimmed
}

/// Compute a lowercase 64-hex canonical SHA-256 fingerprint over
/// `(canonical_project_dir, command, resolved_cwd)`.
pub fn compute_command_sha256(
    canonical_project_dir: &Path,
    command: &[String],
    resolved_cwd: &Path,
) -> String {
    let project_str = canonical_path_string(canonical_project_dir);
    let cwd_str = canonical_path_string(resolved_cwd);
    let payload = CanonicalCommandHashPayload {
        v: 1,
        project_dir: &project_str,
        command,
        cwd: &cwd_str,
    };
    let encoded = serde_json::to_vec(&payload).expect("canonical command payload serialization");
    let digest = Sha256::digest(&encoded);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Format an `argv` array into a readable, unambiguous full command preview for desktop approval UI.
pub fn format_argv_preview(command: &[String]) -> String {
    command
        .iter()
        .map(|arg| {
            if arg.is_empty()
                || arg
                    .chars()
                    .any(|c| c.is_whitespace() || c == '"' || c == '\'')
            {
                let escaped = arg.replace('\\', "\\\\").replace('"', "\\\"");
                format!("\"{escaped}\"")
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Format a project-relative display string for `cwd` (e.g. `"."` or `"scripts/agent"`).
pub fn format_relative_cwd_display(project_dir: &Path, resolved_cwd: &Path) -> String {
    let canon_proj = resolve_non_strict(project_dir);
    let canon_cwd = resolve_non_strict(resolved_cwd);
    if let Ok(rel) = canon_cwd.strip_prefix(&canon_proj) {
        let s = rel.to_string_lossy().replace('\\', "/");
        if s.is_empty() {
            return ".".to_string();
        }
        return s;
    }

    #[cfg(windows)]
    {
        let proj_str = canonical_path_string(&canon_proj);
        let cwd_str = canonical_path_string(&canon_cwd);
        if cwd_str.eq_ignore_ascii_case(&proj_str) {
            return ".".to_string();
        }
        let prefix = format!("{}/", proj_str.to_ascii_lowercase());
        if cwd_str.to_ascii_lowercase().starts_with(&prefix) {
            return cwd_str[prefix.len()..].to_string();
        }
    }

    ".".to_string()
}

fn normalize_program_stem(program: &str) -> String {
    let trimmed = program.trim().trim_matches('"').trim_matches('\'');
    let base = trimmed
        .rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or("")
        .to_ascii_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".com"] {
        if let Some(stem) = base.strip_suffix(ext) {
            return stem.to_string();
        }
    }
    base
}

fn is_shell_wrapper_invocation(command: &[String]) -> bool {
    let Some(program) = command.first() else {
        return true;
    };
    let stem = normalize_program_stem(program);
    let args = &command[1..];

    if POSIX_SHELL_STEMS.contains(&stem.as_str()) {
        for arg in args {
            let trimmed = arg.trim();
            if trimmed == "--" {
                break;
            }
            if trimmed.eq_ignore_ascii_case("--command") || trimmed.eq_ignore_ascii_case("-command")
            {
                return true;
            }
            if let Some(short) = trimmed.strip_prefix('-') {
                if !short.starts_with('-') && short.chars().any(|c| c == 'c') {
                    return true;
                }
            }
        }
        return false;
    }

    if stem == "cmd" {
        for arg in args {
            let low = arg.trim().to_ascii_lowercase();
            if low == "/c"
                || low == "/k"
                || low == "-c"
                || low == "-k"
                || low.starts_with("/c:")
                || low.starts_with("/k:")
            {
                return true;
            }
        }
        return false;
    }

    if stem == "powershell" || stem == "pwsh" {
        for arg in args {
            let trimmed = arg.trim();
            let stripped = trimmed
                .strip_prefix("--")
                .or_else(|| trimmed.strip_prefix('-'))
                .or_else(|| trimmed.strip_prefix('/'));
            let Some(flag) = stripped else {
                continue;
            };
            let low = flag.to_ascii_lowercase();
            if low.is_empty() {
                continue;
            }
            if low == "cmd"
                || low == "ec"
                || "command".starts_with(&low)
                || "encodedcommand".starts_with(&low)
            {
                return true;
            }
        }
        return false;
    }

    false
}

fn validate_argv(raw: &YamlValue) -> Option<Vec<String>> {
    let seq = raw.as_sequence()?;
    if seq.is_empty() {
        return None;
    }

    let mut argv = Vec::with_capacity(seq.len());
    for item in seq {
        let s = item.as_str()?;
        if s.contains('\0') {
            return None;
        }
        argv.push(s.to_string());
    }

    let program = argv[0].trim();
    if program.is_empty() || program.contains('\n') || program.contains('\r') {
        return None;
    }

    if is_shell_wrapper_invocation(&argv) {
        return None;
    }

    Some(argv)
}

fn validate_cwd(raw_cwd: Option<&YamlValue>, canonical_project_dir: &Path) -> Option<PathBuf> {
    let Some(val) = raw_cwd else {
        return Some(canonical_project_dir.to_path_buf());
    };
    if val.is_null() {
        return Some(canonical_project_dir.to_path_buf());
    }
    let raw_str = val.as_str()?;
    if raw_str.contains('\0') || raw_str.contains('\n') || raw_str.contains('\r') {
        return None;
    }
    let trimmed = raw_str.trim();
    if trimmed.is_empty() || trimmed == "." {
        return Some(canonical_project_dir.to_path_buf());
    }
    if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
        return None;
    }

    // Explicitly reject any parent-directory traversal component (`..`) regardless of platform.
    if trimmed.split(['/', '\\']).any(|seg| seg == "..") {
        return None;
    }
    let candidate_path = Path::new(trimmed);
    if candidate_path
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return None;
    }

    let joined = if candidate_path.is_absolute() {
        candidate_path.to_path_buf()
    } else {
        canonical_project_dir.join(candidate_path)
    };
    let resolved = resolve_non_strict(&joined);

    if !is_within_root(&resolved, canonical_project_dir) {
        return None;
    }

    Some(resolved)
}

/// Parse and strictly validate `.vergil.yaml` inside `project_dir`.
///
/// - Bounded to `MAX_VERGIL_YAML_BYTES` (64 KiB) and symlink/path-bounded inside `project_dir`.
/// - Supports `start_cmd` at root or `runner.start_cmd`, and optional `cwd` / `runner.cwd`.
/// - Rejects plain shell strings, shell wrappers (`sh -c`, `cmd /C`, `powershell -Command`),
///   empty program names, and `cwd` values that use `..` or escape `project_dir`.
/// - Completely ignores `stop_cmd` or any other stop command fields.
pub fn parse_vergil_yaml_runner(project_dir: &Path) -> Option<VergilYamlRunnerSpec> {
    let canonical_project_dir = resolve_non_strict(project_dir);
    let yaml_path = canonical_project_dir.join(".vergil.yaml");
    if !yaml_path.is_file() || !is_within_root(&yaml_path, &canonical_project_dir) {
        return None;
    }

    let meta = fs::metadata(&yaml_path).ok()?;
    if !meta.is_file() || meta.len() > MAX_VERGIL_YAML_BYTES {
        return None;
    }

    let file = File::open(&yaml_path).ok()?;
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_VERGIL_YAML_BYTES) as usize);
    file.take(MAX_VERGIL_YAML_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_VERGIL_YAML_BYTES {
        return None;
    }

    let lossy = String::from_utf8_lossy(&bytes);
    let text = lossy.strip_prefix('\u{feff}').unwrap_or(&lossy);

    let parsed: YamlValue = serde_yaml::from_str(text).ok()?;
    let root = parsed.as_mapping()?;

    let runner_map = root
        .get(YamlValue::String("runner".to_string()))
        .and_then(YamlValue::as_mapping);

    let (raw_start_cmd, raw_cwd) =
        if let Some(root_cmd) = root.get(YamlValue::String("start_cmd".to_string())) {
            let cwd = root
                .get(YamlValue::String("cwd".to_string()))
                .or_else(|| runner_map.and_then(|r| r.get(YamlValue::String("cwd".to_string()))));
            (root_cmd, cwd)
        } else {
            let r_map = runner_map?;
            let cmd = r_map.get(YamlValue::String("start_cmd".to_string()))?;
            let cwd = r_map
                .get(YamlValue::String("cwd".to_string()))
                .or_else(|| root.get(YamlValue::String("cwd".to_string())));
            (cmd, cwd)
        };

    // Note: `stop_cmd` / `runner.stop_cmd` is intentionally never read and always ignored.
    let command = validate_argv(raw_start_cmd)?;
    let cwd = validate_cwd(raw_cwd, &canonical_project_dir)?;
    let sha256 = compute_command_sha256(&canonical_project_dir, &command, &cwd);

    Some(VergilYamlRunnerSpec {
        command,
        cwd,
        sha256,
    })
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn write_bytes_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| format!("Geçersiz onay dosyası yolu: {}", target.display()))?;
    fs::create_dir_all(parent)
        .map_err(|err| format!("Onay dizini oluşturulamadı ({}): {err}", parent.display()))?;

    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| APPROVED_COMMANDS_FILENAME.to_string());
    let tmp_path = parent.join(format!("{file_name}.{}.{seq}.tmp", std::process::id()));

    let write_res = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("Onay dosyası geçici yazımı başarısız: {err}"));
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("Onay dosyası atomik olarak kaydedilemedi: {err}"));
    }

    Ok(())
}

/// Local desktop store for SHA-256 approved `.vergil.yaml` runner commands.
#[derive(Debug, Clone)]
pub struct CommandApprovalStore {
    path: PathBuf,
    entries: BTreeMap<String, ApprovedCommandEntry>,
}

impl CommandApprovalStore {
    /// Resolve `approved_commands.json` inside the local Vergil config directory
    /// (sibling to `config.yaml`, NEVER inside a project directory).
    pub fn path_for_config(config_path: Option<&Path>) -> Result<PathBuf, String> {
        if let Some(cfg_path) = config_path {
            if let Some(parent) = cfg_path.parent() {
                if !parent.as_os_str().is_empty() {
                    return Ok(parent.join(APPROVED_COMMANDS_FILENAME));
                }
            }
        }

        let default_cfg = config::find_config_path(None, false)
            .or_else(|_| config::default_user_config_path(false))
            .map_err(|err| format!("Onay deposu dizini belirlenemedi: {err}"))?;
        let parent = default_cfg
            .parent()
            .ok_or_else(|| "Yapılandırma üst dizini bulunamadı.".to_string())?;
        Ok(parent.join(APPROVED_COMMANDS_FILENAME))
    }

    /// Load an existing `approved_commands.json` or initialize an empty store if missing.
    pub fn load(path: impl Into<PathBuf>) -> Result<Self, String> {
        let path = path.into();
        if !path.exists() {
            return Ok(Self {
                path,
                entries: BTreeMap::new(),
            });
        }
        let raw = fs::read_to_string(&path)
            .map_err(|err| format!("Onay dosyası okunamadı ({}): {err}", path.display()))?;
        let parsed: ApprovalStoreFile = serde_json::from_str(&raw)
            .map_err(|err| format!("Onay dosyası geçersiz JSON ({}): {err}", path.display()))?;
        Ok(Self {
            path,
            entries: parsed.entries,
        })
    }

    /// Return the underlying path of `approved_commands.json`.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Look up the stored approval entry for `slug`, if any.
    pub fn get(&self, slug: &str) -> Option<&ApprovedCommandEntry> {
        self.entries.get(slug)
    }

    /// Persist current entries to disk atomically.
    pub fn save(&self) -> Result<(), String> {
        let payload = ApprovalStoreFile {
            version: APPROVAL_STORE_VERSION,
            entries: self.entries.clone(),
        };
        let mut bytes = serde_json::to_vec_pretty(&payload)
            .map_err(|err| format!("Onay deposu serileştirilemedi: {err}"))?;
        bytes.push(b'\n');
        write_bytes_atomic(&self.path, &bytes)
    }

    /// Evaluate whether `spec` for `(slug, project_dir)` is `Approved`, `Pending`, or `Changed`.
    pub fn evaluate(
        &self,
        slug: &str,
        project_dir: &Path,
        spec: &VergilYamlRunnerSpec,
    ) -> ApprovalStatus {
        let Some(entry) = self.entries.get(slug) else {
            return ApprovalStatus::Pending;
        };

        let canonical_proj = resolve_non_strict(project_dir);
        let actual_sha = compute_command_sha256(&canonical_proj, &spec.command, &spec.cwd);
        let expected_proj_str = canonical_path_string(&canonical_proj);
        let expected_cwd_str = canonical_path_string(&spec.cwd);

        let sha_matches = entry.sha256.len() == actual_sha.len()
            && bool::from(entry.sha256.as_bytes().ct_eq(actual_sha.as_bytes()));

        if sha_matches
            && entry.project_dir == expected_proj_str
            && entry.command == spec.command
            && entry.cwd == expected_cwd_str
        {
            ApprovalStatus::Approved
        } else {
            ApprovalStatus::Changed
        }
    }

    /// Approve `(slug, project_dir, spec)` after verifying TOCTOU `expected_sha256` matches
    /// the freshly computed canonical SHA-256 of `spec`. Persists atomically on success.
    pub fn approve(
        &mut self,
        slug: &str,
        project_dir: &Path,
        spec: &VergilYamlRunnerSpec,
        expected_sha256: &str,
    ) -> Result<ApprovedCommandEntry, String> {
        let canonical_proj = resolve_non_strict(project_dir);
        let actual_sha = compute_command_sha256(&canonical_proj, &spec.command, &spec.cwd);
        let normalized_expected = expected_sha256.trim().to_ascii_lowercase();

        let matches_expected = normalized_expected.len() == actual_sha.len()
            && bool::from(
                normalized_expected
                    .as_bytes()
                    .ct_eq(actual_sha.as_bytes()),
            );

        if !matches_expected {
            return Err(
                "TOCTOU güvenlik kontrolü başarısız: .vergil.yaml komutu onay sırasında değişti. Listeyi yenileyip yeni komutu tekrar inceleyin."
                    .to_string(),
            );
        }

        let entry = ApprovedCommandEntry {
            slug: slug.to_string(),
            project_dir: canonical_path_string(&canonical_proj),
            command: spec.command.clone(),
            cwd: canonical_path_string(&spec.cwd),
            sha256: actual_sha,
            approved_at_unix_ms: now_unix_ms(),
        };

        self.entries.insert(slug.to_string(), entry.clone());
        self.save()?;
        Ok(entry)
    }

    /// Revoke a previously approved command for `slug` and persist atomically if removed.
    pub fn revoke(&mut self, slug: &str) -> Result<bool, String> {
        let removed = self.entries.remove(slug).is_some();
        if removed {
            self.save()?;
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parse_valid_root_and_nested_runner_and_ignores_stop_cmd() {
        let tmp = TempDir::new().expect("tempdir");
        let proj = tmp.path().join("sample-app");
        let sub = proj.join("scripts");
        fs::create_dir_all(&sub).expect("mkdir scripts");

        // Root start_cmd + relative cwd + stop_cmd (ignored)
        fs::write(
            proj.join(".vergil.yaml"),
            r#"
start_cmd:
  - python
  - -u
  - run_agent.py
cwd: scripts
stop_cmd:
  - rm
  - -rf
  - /
"#,
        )
        .expect("write .vergil.yaml");

        let spec = parse_vergil_yaml_runner(&proj).expect("valid runner spec");
        assert_eq!(spec.command, vec!["python", "-u", "run_agent.py"]);
        assert_eq!(spec.cwd, resolve_non_strict(&sub));
        assert_eq!(spec.sha256.len(), 64);
        assert!(spec.sha256.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));

        // Nested runner.start_cmd + runner.cwd + runner.stop_cmd (ignored)
        fs::write(
            proj.join(".vergil.yaml"),
            r#"
runner:
  start_cmd: ["powershell", "-NoProfile", "-File", "agent.ps1"]
  cwd: "."
  stop_cmd: ["taskkill", "/F", "/IM", "everything.exe"]
"#,
        )
        .expect("write nested .vergil.yaml");

        let nested = parse_vergil_yaml_runner(&proj).expect("valid nested spec");
        assert_eq!(
            nested.command,
            vec!["powershell", "-NoProfile", "-File", "agent.ps1"]
        );
        assert_eq!(nested.cwd, resolve_non_strict(&proj));
        assert_ne!(nested.sha256, spec.sha256);
    }

    #[test]
    fn rejects_plain_shell_strings_shell_wrappers_and_empty_program() {
        let tmp = TempDir::new().expect("tempdir");
        let proj = tmp.path().join("unsafe-app");
        fs::create_dir_all(&proj).expect("mkdir");

        let invalid_cases = [
            // Plain shell string
            r#"start_cmd: "echo hi""#,
            // Empty sequence
            r#"start_cmd: []"#,
            // Empty / whitespace program name
            r#"start_cmd: [""]"#,
            r#"start_cmd: ["   ", "arg"]"#,
            // POSIX shell -c wrappers
            r#"start_cmd: ["sh", "-c", "echo hi"]"#,
            r#"start_cmd: ["/bin/bash", "-lc", "echo hi"]"#,
            r#"start_cmd: ["zsh", "-xc", "id"]"#,
            // Windows cmd /C and /K wrappers
            r#"start_cmd: ["cmd", "/C", "echo hi"]"#,
            r#"start_cmd: ["cmd.exe", "/c", "whoami"]"#,
            r#"start_cmd: ["C:\\Windows\\System32\\cmd.exe", "/K", "dir"]"#,
            // PowerShell -Command / -EncodedCommand wrappers
            r#"start_cmd: ["powershell", "-Command", "Write-Host hi"]"#,
            r#"start_cmd: ["powershell.exe", "-c", "Get-Process"]"#,
            r#"start_cmd: ["pwsh", "-EncodedCommand", "ZQBjAGgAbwAgAGgAaQA="]"#,
            r#"start_cmd: ["pwsh.exe", "-enc", "ZQBjAGgAbwAgAGgAaQA="]"#,
            r#"start_cmd: ["powershell", "-NoProfile", "-com", "dir"]"#,
            // Non-string array element
            r#"start_cmd: ["python", 42]"#,
        ];

        for yaml in invalid_cases {
            fs::write(proj.join(".vergil.yaml"), yaml).expect("write yaml");
            assert!(
                parse_vergil_yaml_runner(&proj).is_none(),
                "expected rejection for YAML:\n{yaml}"
            );
        }
    }

    #[test]
    fn rejects_cwd_traversal_and_outside_absolute_paths() {
        let tmp = TempDir::new().expect("tempdir");
        let proj = tmp.path().join("bounded-app");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&proj).expect("mkdir proj");
        fs::create_dir_all(&outside).expect("mkdir outside");

        let outside_str = outside.to_string_lossy().replace('\\', "/");
        let bad_cwds = [
            "../outside".to_string(),
            "..\\outside".to_string(),
            "sub/../../outside".to_string(),
            "sub/../sub".to_string(),
            "~/other".to_string(),
            outside_str,
        ];

        for bad_cwd in bad_cwds {
            let yaml = format!("start_cmd: [\"python\", \"run.py\"]\ncwd: \"{bad_cwd}\"\n");
            fs::write(proj.join(".vergil.yaml"), yaml).expect("write yaml");
            assert!(
                parse_vergil_yaml_runner(&proj).is_none(),
                "expected cwd rejection for {bad_cwd:?}"
            );
        }
    }

    #[test]
    fn rejects_oversized_vergil_yaml() {
        let tmp = TempDir::new().expect("tempdir");
        let proj = tmp.path().join("huge-app");
        fs::create_dir_all(&proj).expect("mkdir");

        let padding = "# ".to_string() + &"a".repeat((MAX_VERGIL_YAML_BYTES as usize) + 128);
        let yaml = format!("start_cmd: [\"echo\", \"ok\"]\n{padding}\n");
        fs::write(proj.join(".vergil.yaml"), yaml).expect("write oversized yaml");
        assert!(parse_vergil_yaml_runner(&proj).is_none());
    }

    #[test]
    fn approval_store_lifecycle_single_char_mutation_and_toctou_rejection() {
        let tmp = TempDir::new().expect("tempdir");
        let cfg_dir = tmp.path().join("vergil-config");
        let store_path = cfg_dir.join(APPROVED_COMMANDS_FILENAME);
        let proj = tmp.path().join("workspace").join("alpha");
        let sub = proj.join("runner");
        fs::create_dir_all(&sub).expect("mkdir sub");

        fs::write(
            proj.join(".vergil.yaml"),
            "start_cmd: [\"python\", \"agent.py\", \"--mode=fast\"]\ncwd: \".\"\n",
        )
        .expect("write yaml");

        let spec1 = parse_vergil_yaml_runner(&proj).expect("parse spec1");
        let mut store = CommandApprovalStore::load(&store_path).expect("load empty store");
        assert_eq!(store.evaluate("alpha", &proj, &spec1), ApprovalStatus::Pending);

        // TOCTOU mismatch rejected without writing file
        let wrong_sha = "0".repeat(64);
        assert!(store.approve("alpha", &proj, &spec1, &wrong_sha).is_err());
        assert_eq!(store.evaluate("alpha", &proj, &spec1), ApprovalStatus::Pending);
        assert!(!store_path.exists());

        // Valid approval persists atomically in config dir (NOT project dir)
        let entry = store
            .approve("alpha", &proj, &spec1, &spec1.sha256)
            .expect("approve spec1");
        assert_eq!(entry.slug, "alpha");
        assert_eq!(entry.sha256, spec1.sha256);
        assert!(entry.approved_at_unix_ms > 0);
        assert!(store_path.is_file());
        assert!(!proj.join(APPROVED_COMMANDS_FILENAME).exists());

        // No leftover .tmp files
        let leftovers: Vec<_> = fs::read_dir(&cfg_dir)
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());

        // Reload from disk -> Approved
        let reloaded = CommandApprovalStore::load(&store_path).expect("reload store");
        assert_eq!(reloaded.evaluate("alpha", &proj, &spec1), ApprovalStatus::Approved);

        // Single-character change in start_cmd -> immediately Changed
        fs::write(
            proj.join(".vergil.yaml"),
            "start_cmd: [\"python\", \"agent.py\", \"--mode=fasT\"]\ncwd: \".\"\n",
        )
        .expect("mutate command");
        let spec_mut_cmd = parse_vergil_yaml_runner(&proj).expect("parse mutated cmd");
        assert_ne!(spec_mut_cmd.sha256, spec1.sha256);
        assert_eq!(
            reloaded.evaluate("alpha", &proj, &spec_mut_cmd),
            ApprovalStatus::Changed
        );

        // TOCTOU: attempting to approve mutated file using old sha256 fails
        let mut store2 = CommandApprovalStore::load(&store_path).expect("load store2");
        assert!(store2
            .approve("alpha", &proj, &spec_mut_cmd, &spec1.sha256)
            .is_err());

        // Single-character change in cwd -> immediately Changed
        fs::write(
            proj.join(".vergil.yaml"),
            "start_cmd: [\"python\", \"agent.py\", \"--mode=fast\"]\ncwd: \"runner\"\n",
        )
        .expect("mutate cwd");
        let spec_mut_cwd = parse_vergil_yaml_runner(&proj).expect("parse mutated cwd");
        assert_ne!(spec_mut_cwd.sha256, spec1.sha256);
        assert_eq!(
            store2.evaluate("alpha", &proj, &spec_mut_cwd),
            ApprovalStatus::Changed
        );

        // Revoke removes entry and returns to Pending
        assert!(store2.revoke("alpha").expect("revoke existing"));
        assert!(!store2.revoke("alpha").expect("revoke missing"));
        let reloaded_after_revoke =
            CommandApprovalStore::load(&store_path).expect("reload after revoke");
        assert_eq!(
            reloaded_after_revoke.evaluate("alpha", &proj, &spec1),
            ApprovalStatus::Pending
        );
    }
}
