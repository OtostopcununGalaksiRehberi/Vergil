//! Windows startup (Run registry key) management for Vergil Desktop.
//!
//! Uses `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` under value name `"Vergil"`.
//! On non-Windows targets, operations compile cleanly as safe no-ops returning `false`.

use std::path::Path;

use thiserror::Error;

pub const RUN_REGISTRY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE_NAME: &str = "Vergil";

#[derive(Debug, Error)]
pub enum AutostartError {
    #[error("Invalid executable path for autostart: {0}")]
    InvalidExecutablePath(String),

    #[error("Windows registry I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Format an executable path as a quoted Windows `Run` registry command value.
///
/// Strips any Windows verbatim prefix (`\\?\`) and rejects empty paths or paths
/// containing quotes or control characters.
pub fn format_run_command(exe_path: &Path) -> Result<String, AutostartError> {
    let raw = exe_path
        .to_str()
        .ok_or_else(|| AutostartError::InvalidExecutablePath("non-UTF-8 path".to_string()))?;

    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(raw).trim();
    if stripped.is_empty() {
        return Err(AutostartError::InvalidExecutablePath(
            "executable path must not be empty".to_string(),
        ));
    }

    if stripped
        .chars()
        .any(|c| matches!(c, '"' | '\0' | '\r' | '\n'))
    {
        return Err(AutostartError::InvalidExecutablePath(
            "executable path contains disallowed characters".to_string(),
        ));
    }

    Ok(format!("\"{stripped}\""))
}

/// Extract the executable path from a Windows `Run` registry command string.
pub fn parse_run_command(raw_value: &str) -> Option<String> {
    let trimmed = raw_value.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(after_open) = trimmed.strip_prefix('"') {
        let close_idx = after_open.find('"')?;
        let inner = after_open[..close_idx].trim();
        if inner.is_empty() {
            return None;
        }
        return Some(inner.to_string());
    }

    let token = trimmed.split_whitespace().next()?;
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

/// Validate whether a raw registry value represents a non-empty `Run` command.
pub fn is_valid_run_command(raw_value: &str) -> bool {
    parse_run_command(raw_value).is_some()
}

/// Check whether Vergil is currently configured to launch at Windows sign-in.
pub fn is_enabled() -> Result<bool, AutostartError> {
    #[cfg(windows)]
    {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let run_key = match hkcu.open_subkey_with_flags(RUN_REGISTRY_PATH, KEY_READ) {
            Ok(key) => key,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(AutostartError::Io(err)),
        };

        match run_key.get_value::<String, _>(RUN_VALUE_NAME) {
            Ok(value) => Ok(is_valid_run_command(&value)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(AutostartError::Io(err)),
        }
    }

    #[cfg(not(windows))]
    {
        Ok(false)
    }
}

/// Enable Vergil autostart by writing the quoted current executable path to the Windows Run key.
pub fn enable() -> Result<(), AutostartError> {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;

        let exe_path = std::env::current_exe()?;
        let command = format_run_command(&exe_path)?;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (run_key, _) = hkcu.create_subkey(RUN_REGISTRY_PATH)?;
        run_key.set_value(RUN_VALUE_NAME, &command)?;
        Ok(())
    }

    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// Disable Vergil autostart by removing the `"Vergil"` value from the Windows Run key.
pub fn disable() -> Result<(), AutostartError> {
    #[cfg(windows)]
    {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let run_key = match hkcu.open_subkey_with_flags(RUN_REGISTRY_PATH, KEY_SET_VALUE) {
            Ok(key) => key,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(AutostartError::Io(err)),
        };

        match run_key.delete_value(RUN_VALUE_NAME) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(AutostartError::Io(err)),
        }
    }

    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// Enable or disable autostart and return the requested target state on success.
pub fn set_enabled(enabled: bool) -> Result<bool, AutostartError> {
    if enabled {
        enable()?;
    } else {
        disable()?;
    }
    Ok(enabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn format_run_command_quotes_paths_with_spaces() {
        let path = PathBuf::from(r"C:\Program Files\Vergil\vergil.exe");
        let cmd = format_run_command(&path).expect("format command");
        assert_eq!(cmd, r#""C:\Program Files\Vergil\vergil.exe""#);
        assert!(is_valid_run_command(&cmd));
        assert_eq!(
            parse_run_command(&cmd).as_deref(),
            Some(r"C:\Program Files\Vergil\vergil.exe")
        );
    }

    #[test]
    fn format_run_command_strips_windows_verbatim_prefix() {
        let path = PathBuf::from(r"\\?\C:\Users\Alice\AppData\Local\Vergil\vergil.exe");
        let cmd = format_run_command(&path).expect("format verbatim path");
        assert_eq!(cmd, r#""C:\Users\Alice\AppData\Local\Vergil\vergil.exe""#);
    }

    #[test]
    fn format_run_command_rejects_empty_and_unsafe_characters() {
        assert!(format_run_command(Path::new("")).is_err());
        assert!(format_run_command(Path::new("   ")).is_err());
        assert!(format_run_command(Path::new(r#"C:\bad"path\vergil.exe"#)).is_err());
        assert!(format_run_command(Path::new("C:\\bad\npath\\vergil.exe")).is_err());
        assert!(format_run_command(Path::new("C:\\bad\0path\\vergil.exe")).is_err());
    }

    #[test]
    fn parse_and_validate_run_command_variants() {
        assert_eq!(
            parse_run_command(r#""C:\Program Files\Vergil\vergil.exe" --minimized"#).as_deref(),
            Some(r"C:\Program Files\Vergil\vergil.exe")
        );
        assert_eq!(
            parse_run_command(r"C:\Vergil\vergil.exe").as_deref(),
            Some(r"C:\Vergil\vergil.exe")
        );
        assert!(!is_valid_run_command(""));
        assert!(!is_valid_run_command("   "));
        assert!(!is_valid_run_command(r#""""#));
        assert!(!is_valid_run_command(r#""   ""#));
        assert!(!is_valid_run_command(r#""unclosed\vergil.exe"#));
    }
}
