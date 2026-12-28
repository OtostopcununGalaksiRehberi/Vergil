//! Tailscale CLI detection, status inspection, and Funnel management for Vergil Desktop.
//!
//! All external `tailscale` commands execute without a visible console window on Windows
//! (`CREATE_NO_WINDOW`) and enforce bounded timeouts. Process discovery and command
//! execution are injectable for deterministic unit testing.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::config::{is_safe_port, SAFE_PORT_MAX, SAFE_PORT_MIN};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const STATUS_TIMEOUT: Duration = Duration::from_secs(8);
const FUNNEL_ENABLE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CAPTURE_BYTES: usize = 256 * 1024;

/// Captured result of running an external `tailscale` CLI invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

/// Snapshot of local Tailscale installation, authentication, Serve, and Funnel state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TailscaleStatus {
    pub installed: bool,
    pub executable_path: Option<String>,
    pub logged_in: bool,
    pub backend_state: Option<String>,
    pub dns_name: Option<String>,
    pub dns_url: Option<String>,
    pub funnel_active: bool,
    pub funnel_url: Option<String>,
    pub serve_active: bool,
    pub serve_url: Option<String>,
    pub exposure_mode: String,
    pub active_target_port: Option<u16>,
    pub action_url: Option<String>,
    pub detail: Option<String>,
}

/// Result of attempting to enable or disable Tailscale Serve/Funnel in the background.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TailscaleFunnelResult {
    pub ok: bool,
    pub installed: bool,
    pub funnel_url: Option<String>,
    pub action_url: Option<String>,
    pub needs_browser_approval: bool,
    #[serde(default)]
    pub mode: Option<String>,
    pub message: String,
}

fn ts_net_url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"https://[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.ts\.net(?::\d{1,5})?")
            .expect("valid ts.net URL regex")
    })
}

fn login_action_url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"https://login\.tailscale\.com/[^\s"'<>)\]]+"#)
            .expect("valid login.tailscale.com URL regex")
    })
}

/// Locate the `tailscale` CLI binary by checking `PATH` first and then standard Windows paths.
pub fn find_tailscale_executable() -> Option<PathBuf> {
    let path_env = std::env::var_os("PATH");
    let program_files = std::env::var_os("ProgramFiles");
    let program_files_x86 = std::env::var_os("ProgramFiles(x86)");
    find_tailscale_executable_with(
        path_env.as_deref(),
        program_files.as_deref(),
        program_files_x86.as_deref(),
        |p| p.is_file(),
    )
}

/// Testable binary lookup accepting explicit environment values and an existence predicate.
pub fn find_tailscale_executable_with<P>(
    path_env: Option<&OsStr>,
    program_files: Option<&OsStr>,
    program_files_x86: Option<&OsStr>,
    mut is_file: P,
) -> Option<PathBuf>
where
    P: FnMut(&Path) -> bool,
{
    let exe_names: &[&str] = if cfg!(windows) {
        &["tailscale.exe", "tailscale"]
    } else {
        &["tailscale"]
    };

    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            for name in exe_names {
                let candidate = dir.join(name);
                if is_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    let mut fallback_candidates: Vec<PathBuf> = Vec::new();
    if let Some(pf) = program_files {
        if !pf.is_empty() {
            fallback_candidates.push(PathBuf::from(pf).join("Tailscale").join("tailscale.exe"));
        }
    }
    if let Some(pf86) = program_files_x86 {
        if !pf86.is_empty() {
            fallback_candidates.push(PathBuf::from(pf86).join("Tailscale").join("tailscale.exe"));
        }
    }

    #[cfg(windows)]
    {
        fallback_candidates.push(PathBuf::from(r"C:\Program Files\Tailscale\tailscale.exe"));
        fallback_candidates.push(PathBuf::from(
            r"C:\Program Files (x86)\Tailscale\tailscale.exe",
        ));
    }

    fallback_candidates
        .into_iter()
        .find(|candidate| is_file(candidate))
}

fn read_capped<R: Read>(mut reader: R) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while buf.len() < MAX_CAPTURE_BYTES {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let remaining = MAX_CAPTURE_BYTES - buf.len();
                buf.extend_from_slice(&chunk[..n.min(remaining)]);
            }
            Err(_) => break,
        }
    }
    buf
}

/// Execute a `tailscale` subprocess with `CREATE_NO_WINDOW` (on Windows) and a strict timeout.
pub fn run_tailscale_command(
    exe: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<CommandOutput, String> {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|err| format!("Tailscale komutu başlatılamadı: {err}"))?;

    let stdout_handle = child.stdout.take().map(|pipe| {
        thread::spawn(move || read_capped(pipe))
    });
    let stderr_handle = child.stderr.take().map(|pipe| {
        thread::spawn(move || read_capped(pipe))
    });

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Tailscale komut durumu okunamadı: {err}"));
            }
        }
    };

    let stdout_bytes = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr_bytes = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    Ok(CommandOutput {
        success: status.is_some_and(|s| s.success()),
        exit_code: status.and_then(|s| s.code()),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        timed_out,
    })
}

/// Extract a clean `https://login.tailscale.com/...` URL from command text.
pub fn extract_action_url(text: &str) -> Option<String> {
    let mat = login_action_url_regex().find(text)?;
    let cleaned = mat
        .as_str()
        .trim_end_matches(['.', ',', ';', ':', ')', ']', '"', '\'']);
    if cleaned.starts_with("https://login.tailscale.com/") {
        Some(cleaned.to_string())
    } else {
        None
    }
}

/// Extract an active `https://<host>.ts.net[:port]` Funnel URL from `tailscale funnel` output.
pub fn extract_funnel_url(text: &str) -> Option<String> {
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("(tailnet only)") {
            continue;
        }
        if let Some(mat) = ts_net_url_regex().find(line) {
            return Some(mat.as_str().trim_end_matches('/').to_string());
        }
    }
    None
}

fn extract_any_ts_net_url(text: &str) -> Option<String> {
    ts_net_url_regex()
        .find(text)
        .map(|mat| mat.as_str().trim_end_matches('/').to_string())
}

fn extract_port_from_proxy_url(proxy: &str) -> Option<u16> {
    let trimmed = proxy.trim();
    let without_scheme = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .unwrap_or(trimmed);
    let authority = without_scheme.split('/').next().unwrap_or("");
    let (_, port_str) = authority.rsplit_once(':')?;
    let port = port_str.parse::<u16>().ok()?;
    if port == 0 {
        None
    } else {
        Some(port)
    }
}

struct ParsedServeStatus {
    serve_active: bool,
    serve_url: Option<String>,
    funnel_active: bool,
    funnel_url: Option<String>,
    exposure_mode: String,
    active_target_port: Option<u16>,
}

fn parse_serve_status_json(raw: &str) -> Option<ParsedServeStatus> {
    let val: JsonValue = serde_json::from_str(raw).ok()?;
    let root = val.as_object()?;
    let allow_funnel_map = root.get("AllowFunnel").and_then(JsonValue::as_object);

    if let Some(web_map) = root.get("Web").and_then(JsonValue::as_object) {
        for (host_port, host_cfg) in web_map {
            let Some(host_raw) = host_port.strip_suffix(":443") else {
                continue;
            };
            let host = host_raw.trim().trim_end_matches('.');
            if host.is_empty() {
                continue;
            }
            let handlers = host_cfg.get("Handlers").and_then(JsonValue::as_object);
            let Some(handlers_map) = handlers.filter(|h| !h.is_empty()) else {
                continue;
            };

            let active_target_port = handlers_map
                .get("/")
                .and_then(|root_handler| root_handler.get("Proxy"))
                .and_then(JsonValue::as_str)
                .and_then(extract_port_from_proxy_url)
                .or_else(|| {
                    handlers_map
                        .values()
                        .filter_map(|entry| entry.get("Proxy").and_then(JsonValue::as_str))
                        .find_map(extract_port_from_proxy_url)
                });

            let url = format!("https://{host}");
            let is_funnel = allow_funnel_map
                .and_then(|af| af.get(host_port))
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);

            if is_funnel {
                return Some(ParsedServeStatus {
                    serve_active: false,
                    serve_url: None,
                    funnel_active: true,
                    funnel_url: Some(url),
                    exposure_mode: "funnel".to_string(),
                    active_target_port,
                });
            }

            return Some(ParsedServeStatus {
                serve_active: true,
                serve_url: Some(url),
                funnel_active: false,
                funnel_url: None,
                exposure_mode: "serve".to_string(),
                active_target_port,
            });
        }
    }

    Some(ParsedServeStatus {
        serve_active: false,
        serve_url: None,
        funnel_active: false,
        funnel_url: None,
        exposure_mode: "off".to_string(),
        active_target_port: None,
    })
}

fn parse_status_json(raw: &str) -> (bool, Option<String>, Option<String>, Option<String>, Option<String>) {
    let Ok(val) = serde_json::from_str::<JsonValue>(raw) else {
        return (false, None, None, None, extract_action_url(raw));
    };

    let backend_state = val
        .get("BackendState")
        .and_then(JsonValue::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let dns_name = val
        .get("Self")
        .and_then(|s| s.get("DNSName"))
        .and_then(JsonValue::as_str)
        .map(|s| s.trim().trim_end_matches('.').to_string())
        .filter(|s| !s.is_empty());

    let dns_url = dns_name.as_ref().map(|d| format!("https://{d}"));

    let auth_url = val
        .get("AuthURL")
        .and_then(JsonValue::as_str)
        .and_then(extract_action_url);

    let logged_in = matches!(backend_state.as_deref(), Some("Running"));

    (logged_in, backend_state, dns_name, dns_url, auth_url)
}

/// Inspect local Tailscale CLI availability, login state, MagicDNS URL, and Funnel status.
pub fn check_tailscale_status() -> TailscaleStatus {
    check_tailscale_status_with(find_tailscale_executable, run_tailscale_command)
}

/// Injectable variant of [`check_tailscale_status`] for unit tests.
pub fn check_tailscale_status_with<F, R>(find_exe: F, run_cmd: R) -> TailscaleStatus
where
    F: Fn() -> Option<PathBuf>,
    R: Fn(&Path, &[&str], Duration) -> Result<CommandOutput, String>,
{
    let Some(exe) = find_exe() else {
        return TailscaleStatus {
            installed: false,
            executable_path: None,
            logged_in: false,
            backend_state: None,
            dns_name: None,
            dns_url: None,
            funnel_active: false,
            funnel_url: None,
            serve_active: false,
            serve_url: None,
            exposure_mode: "off".to_string(),
            active_target_port: None,
            action_url: None,
            detail: Some(
                "Tailscale CLI bulunamadı. Lütfen Tailscale kurup giriş yapın.".to_string(),
            ),
        };
    };

    let exe_str = exe.to_string_lossy().into_owned();

    let (logged_in, backend_state, dns_name, dns_url, mut action_url, mut detail) =
        match run_cmd(&exe, &["status", "--json"], STATUS_TIMEOUT) {
            Ok(out) => {
                let (li, bs, dn, du, json_auth_url) = parse_status_json(&out.stdout);
                let fallback_action = json_auth_url
                    .or_else(|| extract_action_url(&out.stdout))
                    .or_else(|| extract_action_url(&out.stderr));
                let msg = if out.timed_out {
                    Some("Tailscale durum sorgusu zaman aşımına uğradı.".to_string())
                } else if !li {
                    let stderr_trimmed = out.stderr.trim();
                    if !stderr_trimmed.is_empty() {
                        Some(stderr_trimmed.to_string())
                    } else if let Some(ref st) = bs {
                        Some(format!("Tailscale durumu: {st}"))
                    } else {
                        Some("Tailscale oturumu aktif değil.".to_string())
                    }
                } else {
                    None
                };
                (li, bs, dn, du, fallback_action, msg)
            }
            Err(err) => (false, None, None, None, None, Some(err)),
        };

    let mut funnel_active = false;
    let mut funnel_url = None;
    let mut serve_active = false;
    let mut serve_url = None;
    let mut exposure_mode = "off".to_string();
    let mut active_target_port = None;
    let mut parsed_from_json = false;

    if let Ok(out) = run_cmd(&exe, &["serve", "status", "--json"], STATUS_TIMEOUT) {
        if action_url.is_none() {
            action_url =
                extract_action_url(&out.stdout).or_else(|| extract_action_url(&out.stderr));
        }
        if detail.is_none() && out.timed_out {
            detail = Some("Tailscale Serve durum sorgusu zaman aşımına uğradı.".to_string());
        }
        if out.success {
            if let Some(parsed) = parse_serve_status_json(&out.stdout) {
                serve_active = parsed.serve_active;
                serve_url = parsed.serve_url;
                funnel_active = parsed.funnel_active;
                funnel_url = parsed.funnel_url;
                exposure_mode = parsed.exposure_mode;
                active_target_port = parsed.active_target_port;
                parsed_from_json = true;
            }
        }
    }

    if !parsed_from_json {
        if let Ok(out) = run_cmd(&exe, &["funnel", "status"], STATUS_TIMEOUT) {
            funnel_url =
                extract_funnel_url(&out.stdout).or_else(|| extract_funnel_url(&out.stderr));
            if action_url.is_none() {
                action_url =
                    extract_action_url(&out.stdout).or_else(|| extract_action_url(&out.stderr));
            }
            if detail.is_none() && out.timed_out {
                detail = Some("Tailscale Funnel durum sorgusu zaman aşımına uğradı.".to_string());
            }
        }
        funnel_active = funnel_url.is_some();
        if funnel_active {
            exposure_mode = "funnel".to_string();
        }
    }

    TailscaleStatus {
        installed: true,
        executable_path: Some(exe_str),
        logged_in,
        backend_state,
        dns_name,
        dns_url,
        funnel_active,
        funnel_url,
        serve_active,
        serve_url,
        exposure_mode,
        active_target_port,
        action_url,
        detail,
    }
}

/// Enable private Tailscale Serve in the background for the given local HTTP port.
pub fn enable_tailscale_serve(port: u16) -> TailscaleFunnelResult {
    enable_tailscale_serve_with(port, find_tailscale_executable, run_tailscale_command)
}

/// Injectable variant of [`enable_tailscale_serve`] for unit tests.
pub fn enable_tailscale_serve_with<F, R>(
    port: u16,
    find_exe: F,
    run_cmd: R,
) -> TailscaleFunnelResult
where
    F: Fn() -> Option<PathBuf>,
    R: Fn(&Path, &[&str], Duration) -> Result<CommandOutput, String>,
{
    if !is_safe_port(port) {
        return TailscaleFunnelResult {
            ok: false,
            installed: false,
            funnel_url: None,
            action_url: None,
            needs_browser_approval: false,
            mode: None,
            message: format!(
                "Geçersiz port numarası ({SAFE_PORT_MIN}-{SAFE_PORT_MAX} arası olmalı)."
            ),
        };
    }

    let Some(exe) = find_exe() else {
        return TailscaleFunnelResult {
            ok: false,
            installed: false,
            funnel_url: None,
            action_url: None,
            needs_browser_approval: false,
            mode: None,
            message: "Tailscale CLI bulunamadı. Lütfen Tailscale kurup tekrar deneyin.".to_string(),
        };
    };

    // Best-effort close any open Funnel rule before enabling private Tailscale Serve.
    let _ = run_cmd(&exe, &["funnel", "--https=443", "off"], STATUS_TIMEOUT);

    let port_str = port.to_string();
    let args = ["serve", "--bg", port_str.as_str()];

    let output = match run_cmd(&exe, &args, FUNNEL_ENABLE_TIMEOUT) {
        Ok(out) => out,
        Err(err) => {
            return TailscaleFunnelResult {
                ok: false,
                installed: true,
                funnel_url: None,
                action_url: None,
                needs_browser_approval: false,
                mode: None,
                message: err,
            };
        }
    };

    let action_url =
        extract_action_url(&output.stdout).or_else(|| extract_action_url(&output.stderr));

    if let Some(ref approval_url) = action_url {
        return TailscaleFunnelResult {
            ok: false,
            installed: true,
            funnel_url: extract_any_ts_net_url(&output.stdout)
                .or_else(|| extract_any_ts_net_url(&output.stderr)),
            action_url: Some(approval_url.clone()),
            needs_browser_approval: true,
            mode: Some("serve".to_string()),
            message: "Tailscale Serve etkinleştirmek için tarayıcıda onay gerekiyor.".to_string(),
        };
    }

    if output.success {
        let mut serve_url = None;
        if let Ok(status_out) = run_cmd(&exe, &["serve", "status", "--json"], STATUS_TIMEOUT) {
            if status_out.success {
                if let Some(parsed) = parse_serve_status_json(&status_out.stdout) {
                    serve_url = parsed.serve_url.or(parsed.funnel_url);
                }
            }
        }
        if serve_url.is_none() {
            serve_url = extract_any_ts_net_url(&output.stdout)
                .or_else(|| extract_any_ts_net_url(&output.stderr));
        }

        let message = match &serve_url {
            Some(url) => format!("Tailscale Serve (özel ağ) aktif: {url}"),
            None => format!("Tailscale Serve (özel ağ) {port} portu için etkinleştirildi."),
        };
        return TailscaleFunnelResult {
            ok: true,
            installed: true,
            funnel_url: serve_url,
            action_url: None,
            needs_browser_approval: false,
            mode: Some("serve".to_string()),
            message,
        };
    }

    let message = if output.timed_out {
        "Tailscale Serve komutu zaman aşımına uğradı. Tailscale oturumunu kontrol edin."
            .to_string()
    } else if !output.stderr.trim().is_empty() {
        output.stderr.trim().to_string()
    } else if !output.stdout.trim().is_empty() {
        output.stdout.trim().to_string()
    } else {
        "Tailscale Serve etkinleştirilemedi.".to_string()
    };

    TailscaleFunnelResult {
        ok: false,
        installed: true,
        funnel_url: None,
        action_url: None,
        needs_browser_approval: false,
        mode: None,
        message,
    }
}

/// Enable Tailscale Funnel in the background for the given local HTTP port.
pub fn enable_tailscale_funnel(port: u16) -> TailscaleFunnelResult {
    enable_tailscale_funnel_with(port, find_tailscale_executable, run_tailscale_command)
}

/// Injectable variant of [`enable_tailscale_funnel`] for unit tests.
pub fn enable_tailscale_funnel_with<F, R>(
    port: u16,
    find_exe: F,
    run_cmd: R,
) -> TailscaleFunnelResult
where
    F: Fn() -> Option<PathBuf>,
    R: Fn(&Path, &[&str], Duration) -> Result<CommandOutput, String>,
{
    if !is_safe_port(port) {
        return TailscaleFunnelResult {
            ok: false,
            installed: false,
            funnel_url: None,
            action_url: None,
            needs_browser_approval: false,
            mode: None,
            message: format!(
                "Geçersiz port numarası ({SAFE_PORT_MIN}-{SAFE_PORT_MAX} arası olmalı)."
            ),
        };
    }

    let Some(exe) = find_exe() else {
        return TailscaleFunnelResult {
            ok: false,
            installed: false,
            funnel_url: None,
            action_url: None,
            needs_browser_approval: false,
            mode: None,
            message: "Tailscale CLI bulunamadı. Lütfen Tailscale kurup tekrar deneyin.".to_string(),
        };
    };

    let port_str = port.to_string();
    let args = ["funnel", "--bg", port_str.as_str()];

    let output = match run_cmd(&exe, &args, FUNNEL_ENABLE_TIMEOUT) {
        Ok(out) => out,
        Err(err) => {
            return TailscaleFunnelResult {
                ok: false,
                installed: true,
                funnel_url: None,
                action_url: None,
                needs_browser_approval: false,
                mode: None,
                message: err,
            };
        }
    };

    let action_url =
        extract_action_url(&output.stdout).or_else(|| extract_action_url(&output.stderr));
    let mut funnel_url =
        extract_funnel_url(&output.stdout).or_else(|| extract_funnel_url(&output.stderr));

    if let Some(ref approval_url) = action_url {
        return TailscaleFunnelResult {
            ok: false,
            installed: true,
            funnel_url,
            action_url: Some(approval_url.clone()),
            needs_browser_approval: true,
            mode: Some("funnel".to_string()),
            message: "Tailscale Funnel etkinleştirmek için tarayıcıda onay gerekiyor.".to_string(),
        };
    }

    if output.success && funnel_url.is_none() {
        if let Ok(status_out) = run_cmd(&exe, &["funnel", "status"], STATUS_TIMEOUT) {
            funnel_url = extract_funnel_url(&status_out.stdout)
                .or_else(|| extract_funnel_url(&status_out.stderr));
        }
    }

    if output.success {
        let message = match &funnel_url {
            Some(url) => format!("Tailscale Funnel aktif: {url}"),
            None => format!("Tailscale Funnel {port} portu için etkinleştirildi."),
        };
        return TailscaleFunnelResult {
            ok: true,
            installed: true,
            funnel_url,
            action_url: None,
            needs_browser_approval: false,
            mode: Some("funnel".to_string()),
            message,
        };
    }

    let message = if output.timed_out {
        "Tailscale Funnel komutu zaman aşımına uğradı. Tailscale girişini ve Funnel iznini kontrol edin."
            .to_string()
    } else if !output.stderr.trim().is_empty() {
        output.stderr.trim().to_string()
    } else if !output.stdout.trim().is_empty() {
        output.stdout.trim().to_string()
    } else {
        "Tailscale Funnel etkinleştirilemedi.".to_string()
    };

    TailscaleFunnelResult {
        ok: false,
        installed: true,
        funnel_url,
        action_url: None,
        needs_browser_approval: false,
        mode: None,
        message,
    }
}

/// Disable both Tailscale Funnel and Tailscale Serve rules on HTTPS port 443.
pub fn disable_tailscale_exposure() -> TailscaleFunnelResult {
    disable_tailscale_exposure_with(find_tailscale_executable, run_tailscale_command)
}

/// Injectable variant of [`disable_tailscale_exposure`] for unit tests.
pub fn disable_tailscale_exposure_with<F, R>(find_exe: F, run_cmd: R) -> TailscaleFunnelResult
where
    F: Fn() -> Option<PathBuf>,
    R: Fn(&Path, &[&str], Duration) -> Result<CommandOutput, String>,
{
    let Some(exe) = find_exe() else {
        return TailscaleFunnelResult {
            ok: false,
            installed: false,
            funnel_url: None,
            action_url: None,
            needs_browser_approval: false,
            mode: None,
            message: "Tailscale CLI bulunamadı. Lütfen Tailscale kurup tekrar deneyin.".to_string(),
        };
    };

    let funnel_res = run_cmd(&exe, &["funnel", "--https=443", "off"], STATUS_TIMEOUT);
    let serve_res = run_cmd(&exe, &["serve", "--https=443", "off"], STATUS_TIMEOUT);

    let mut any_ok = false;
    let mut timed_out = false;
    let mut last_error: Option<String> = None;

    for res in [&funnel_res, &serve_res] {
        match res {
            Ok(out) => {
                if out.timed_out {
                    timed_out = true;
                } else if out.success {
                    any_ok = true;
                } else if !out.stderr.trim().is_empty() {
                    last_error = Some(out.stderr.trim().to_string());
                } else if !out.stdout.trim().is_empty() {
                    last_error = Some(out.stdout.trim().to_string());
                }
            }
            Err(err) => {
                last_error = Some(err.clone());
            }
        }
    }

    if !timed_out && any_ok {
        return TailscaleFunnelResult {
            ok: true,
            installed: true,
            funnel_url: None,
            action_url: None,
            needs_browser_approval: false,
            mode: Some("off".to_string()),
            message: "Tailscale Serve ve Funnel yönlendirmeleri kapatıldı.".to_string(),
        };
    }

    let message = if timed_out {
        "Tailscale kapatma komutu zaman aşımına uğradı.".to_string()
    } else {
        last_error.unwrap_or_else(|| "Tailscale yönlendirmeleri kapatılamadı.".to_string())
    };

    TailscaleFunnelResult {
        ok: false,
        installed: true,
        funnel_url: None,
        action_url: None,
        needs_browser_approval: false,
        mode: None,
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn ok_output(stdout: &str, stderr: &str) -> CommandOutput {
        CommandOutput {
            success: true,
            exit_code: Some(0),
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
            timed_out: false,
        }
    }

    fn err_output(stdout: &str, stderr: &str) -> CommandOutput {
        CommandOutput {
            success: false,
            exit_code: Some(1),
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
            timed_out: false,
        }
    }

    #[test]
    fn status_json_extracts_dns_name_and_funnel_url() {
        let status_json = r#"{
            "BackendState": "Running",
            "Self": {
                "DNSName": "dev-host.tail9b2c1.ts.net."
            }
        }"#;
        let funnel_out = "https://dev-host.tail9b2c1.ts.net (Funnel on)\n|-- / proxy http://127.0.0.1:8787\n";

        let status = check_tailscale_status_with(
            || Some(PathBuf::from(r"C:\Program Files\Tailscale\tailscale.exe")),
            |_exe, args, _timeout| match args {
                ["status", "--json"] => Ok(ok_output(status_json, "")),
                // Simulate older CLI returning non-JSON so fallback to `funnel status` triggers
                ["serve", "status", "--json"] => Ok(err_output("", "flag not supported")),
                ["funnel", "status"] => Ok(ok_output(funnel_out, "")),
                other => panic!("unexpected args: {other:?}"),
            },
        );

        assert!(status.installed);
        assert!(status.logged_in);
        assert_eq!(status.backend_state.as_deref(), Some("Running"));
        assert_eq!(status.dns_name.as_deref(), Some("dev-host.tail9b2c1.ts.net"));
        assert_eq!(
            status.dns_url.as_deref(),
            Some("https://dev-host.tail9b2c1.ts.net")
        );
        assert!(status.funnel_active);
        assert!(!status.serve_active);
        assert_eq!(status.exposure_mode, "funnel");
        assert_eq!(
            status.funnel_url.as_deref(),
            Some("https://dev-host.tail9b2c1.ts.net")
        );
        assert_eq!(status.action_url, None);
    }

    #[test]
    fn serve_status_json_parses_serve_funnel_off_and_active_target_port() {
        let base_status = r#"{
            "BackendState": "Running",
            "Self": { "DNSName": "workstation.tail123.ts.net." }
        }"#;

        // 1. Private Serve mode
        let serve_json = r#"{
            "Web": {
                "workstation.tail123.ts.net:443": {
                    "Handlers": {
                        "/": { "Proxy": "http://127.0.0.1:8787" }
                    }
                }
            }
        }"#;
        let st_serve = check_tailscale_status_with(
            || Some(PathBuf::from("/usr/bin/tailscale")),
            |_exe, args, _timeout| match args {
                ["status", "--json"] => Ok(ok_output(base_status, "")),
                ["serve", "status", "--json"] => Ok(ok_output(serve_json, "")),
                other => panic!("unexpected args: {other:?}"),
            },
        );
        assert_eq!(st_serve.exposure_mode, "serve");
        assert!(st_serve.serve_active);
        assert!(!st_serve.funnel_active);
        assert_eq!(
            st_serve.serve_url.as_deref(),
            Some("https://workstation.tail123.ts.net")
        );
        assert_eq!(st_serve.funnel_url, None);
        assert_eq!(st_serve.active_target_port, Some(8787));

        // 2. Public Funnel mode
        let funnel_json = r#"{
            "Web": {
                "workstation.tail123.ts.net:443": {
                    "Handlers": {
                        "/": { "Proxy": "http://127.0.0.1:9091" }
                    }
                }
            },
            "AllowFunnel": {
                "workstation.tail123.ts.net:443": true
            }
        }"#;
        let st_funnel = check_tailscale_status_with(
            || Some(PathBuf::from("/usr/bin/tailscale")),
            |_exe, args, _timeout| match args {
                ["status", "--json"] => Ok(ok_output(base_status, "")),
                ["serve", "status", "--json"] => Ok(ok_output(funnel_json, "")),
                other => panic!("unexpected args: {other:?}"),
            },
        );
        assert_eq!(st_funnel.exposure_mode, "funnel");
        assert!(st_funnel.funnel_active);
        assert!(!st_funnel.serve_active);
        assert_eq!(
            st_funnel.funnel_url.as_deref(),
            Some("https://workstation.tail123.ts.net")
        );
        assert_eq!(st_funnel.serve_url, None);
        assert_eq!(st_funnel.active_target_port, Some(9091));

        // 3. Off mode (empty JSON object)
        let st_off = check_tailscale_status_with(
            || Some(PathBuf::from("/usr/bin/tailscale")),
            |_exe, args, _timeout| match args {
                ["status", "--json"] => Ok(ok_output(base_status, "")),
                ["serve", "status", "--json"] => Ok(ok_output("{}", "")),
                other => panic!("unexpected args: {other:?}"),
            },
        );
        assert_eq!(st_off.exposure_mode, "off");
        assert!(!st_off.serve_active);
        assert!(!st_off.funnel_active);
        assert_eq!(st_off.serve_url, None);
        assert_eq!(st_off.funnel_url, None);
        assert_eq!(st_off.active_target_port, None);
    }

    #[test]
    fn enable_serve_disables_funnel_first_and_verifies_url_and_port_bounds() {
        use std::cell::RefCell;

        // Unsafe ports rejected before invoking Tailscale
        for bad_port in [0u16, 80, 1023, 49152, 50000, 65535] {
            let serve_res = enable_tailscale_serve_with(
                bad_port,
                || Some(PathBuf::from("tailscale")),
                |_exe, _args, _timeout| panic!("must not invoke CLI for unsafe port {bad_port}"),
            );
            assert!(!serve_res.ok, "serve must reject port {bad_port}");

            let funnel_res = enable_tailscale_funnel_with(
                bad_port,
                || Some(PathBuf::from("tailscale")),
                |_exe, _args, _timeout| panic!("must not invoke CLI for unsafe port {bad_port}"),
            );
            assert!(!funnel_res.ok, "funnel must reject port {bad_port}");
        }

        let calls: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
        let res = enable_tailscale_serve_with(
            8787,
            || Some(PathBuf::from("tailscale")),
            |_exe, args, _timeout| {
                calls
                    .borrow_mut()
                    .push(args.iter().map(|s| (*s).to_string()).collect());
                match args {
                    ["funnel", "--https=443", "off"] => Ok(ok_output("", "")),
                    ["serve", "--bg", "8787"] => Ok(ok_output("Available within your tailnet", "")),
                    ["serve", "status", "--json"] => Ok(ok_output(
                        r#"{"Web":{"devbox.tail42.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:8787"}}}}}"#,
                        "",
                    )),
                    other => panic!("unexpected args: {other:?}"),
                }
            },
        );

        assert!(res.ok);
        assert_eq!(res.mode.as_deref(), Some("serve"));
        assert_eq!(
            res.funnel_url.as_deref(),
            Some("https://devbox.tail42.ts.net")
        );
        let recorded = calls.borrow();
        assert_eq!(
            *recorded,
            vec![
                vec!["funnel", "--https=443", "off"],
                vec!["serve", "--bg", "8787"],
                vec!["serve", "status", "--json"],
            ]
        );
    }

    #[test]
    fn disable_tailscale_exposure_turns_off_both_funnel_and_serve() {
        use std::cell::RefCell;

        let calls: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
        let res = disable_tailscale_exposure_with(
            || Some(PathBuf::from("tailscale")),
            |_exe, args, _timeout| {
                calls
                    .borrow_mut()
                    .push(args.iter().map(|s| (*s).to_string()).collect());
                Ok(ok_output("", ""))
            },
        );

        assert!(res.ok);
        assert!(res.installed);
        assert_eq!(res.mode.as_deref(), Some("off"));
        assert_eq!(res.funnel_url, None);
        assert_eq!(
            *calls.borrow(),
            vec![
                vec!["funnel", "--https=443", "off"],
                vec!["serve", "--https=443", "off"],
            ]
        );
    }

    #[test]
    fn funnel_status_captures_custom_port_and_ignores_tailnet_only() {
        let output = "https://pc.tail1.ts.net (tailnet only)\nhttps://pc.tail1.ts.net:8443 (Funnel on)\n";
        assert_eq!(
            extract_funnel_url(output).as_deref(),
            Some("https://pc.tail1.ts.net:8443")
        );

        let only_tailnet = "https://pc.tail1.ts.net (tailnet only)\n|-- / proxy http://127.0.0.1:8787\n";
        assert_eq!(extract_funnel_url(only_tailnet), None);
    }

    #[test]
    fn captures_login_action_url_during_status_and_funnel_enable() {
        let status_json = r#"{
            "BackendState": "NeedsLogin",
            "AuthURL": "https://login.tailscale.com/a/1234567890abcdef"
        }"#;
        let status = check_tailscale_status_with(
            || Some(PathBuf::from("/usr/bin/tailscale")),
            |_exe, args, _timeout| match args {
                ["status", "--json"] => Ok(ok_output(status_json, "")),
                ["serve", "status", "--json"] => Ok(err_output("", "not logged in")),
                ["funnel", "status"] => Ok(err_output("", "not logged in")),
                other => panic!("unexpected args: {other:?}"),
            },
        );
        assert!(status.installed);
        assert!(!status.logged_in);
        assert_eq!(
            status.action_url.as_deref(),
            Some("https://login.tailscale.com/a/1234567890abcdef")
        );

        let funnel_res = enable_tailscale_funnel_with(
            8787,
            || Some(PathBuf::from("/usr/bin/tailscale")),
            |_exe, args, _timeout| {
                assert_eq!(args, ["funnel", "--bg", "8787"]);
                Ok(CommandOutput {
                    success: false,
                    exit_code: None,
                    stdout: String::new(),
                    stderr: "Funnel is not enabled on your tailnet.\nTo enable, visit:\n\n         https://login.tailscale.com/f/funnel?node=n123ABC.\n".to_string(),
                    timed_out: true,
                })
            },
        );
        assert!(!funnel_res.ok);
        assert!(funnel_res.installed);
        assert!(funnel_res.needs_browser_approval);
        assert_eq!(
            funnel_res.action_url.as_deref(),
            Some("https://login.tailscale.com/f/funnel?node=n123ABC")
        );
    }

    #[test]
    fn enable_funnel_succeeds_and_returns_funnel_url() {
        let funnel_res = enable_tailscale_funnel_with(
            8787,
            || Some(PathBuf::from("tailscale.exe")),
            |_exe, args, _timeout| match args {
                ["funnel", "--bg", "8787"] => Ok(ok_output(
                    "Available on the internet:\n\nhttps://devbox.tail42.ts.net/\n|-- proxy http://127.0.0.1:8787\n",
                    "",
                )),
                other => panic!("unexpected args: {other:?}"),
            },
        );

        assert!(funnel_res.ok);
        assert!(funnel_res.installed);
        assert!(!funnel_res.needs_browser_approval);
        assert_eq!(
            funnel_res.funnel_url.as_deref(),
            Some("https://devbox.tail42.ts.net")
        );
        assert_eq!(funnel_res.action_url, None);
    }

    #[test]
    fn missing_binary_returns_safe_not_installed_results() {
        let status = check_tailscale_status_with(
            || None,
            |_exe, _args, _timeout| panic!("runner must not be called when binary is missing"),
        );
        assert!(!status.installed);
        assert!(!status.logged_in);
        assert!(!status.funnel_active);
        assert!(status.executable_path.is_none());
        assert!(status.detail.is_some());

        let funnel = enable_tailscale_funnel_with(
            8787,
            || None,
            |_exe, _args, _timeout| panic!("runner must not be called when binary is missing"),
        );
        assert!(!funnel.ok);
        assert!(!funnel.installed);
        assert!(!funnel.needs_browser_approval);
        assert!(funnel.funnel_url.is_none());
        assert!(funnel.action_url.is_none());
    }

    #[test]
    fn find_executable_prefers_path_then_program_files_fallback() {
        let pf = OsString::from(r"D:\Apps");
        let expected_fallback = PathBuf::from(r"D:\Apps").join("Tailscale").join("tailscale.exe");

        let found_fallback = find_tailscale_executable_with(
            Some(OsStr::new("")),
            Some(&pf),
            None,
            |p| p == expected_fallback,
        );
        assert_eq!(found_fallback, Some(expected_fallback));

        let custom_bin = PathBuf::from(r"D:\CustomBin");
        let path_env = std::env::join_paths([&custom_bin]).expect("join_paths");
        let expected_path_hit = if cfg!(windows) {
            custom_bin.join("tailscale.exe")
        } else {
            custom_bin.join("tailscale")
        };

        let found_path = find_tailscale_executable_with(
            Some(&path_env),
            Some(&pf),
            None,
            |p| p == expected_path_hit,
        );
        assert_eq!(found_path, Some(expected_path_hit));
    }
}
