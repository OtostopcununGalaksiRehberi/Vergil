//! Lightweight, thread-safe file logger writing to `~/.vergil/server.log`.
//!
//! Includes single-backup size rotation (`server.log` -> `server.log.1`) when
//! the log file exceeds 2 MiB. Sensitive values such as bearer tokens or API
//! keys must never be passed to these logging helpers.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use chrono::{Local, SecondsFormat};

use crate::config::expand_path;

/// Maximum active log file size before rotating to `.log.1` (2 MiB).
pub const DEFAULT_MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

static GLOBAL_LOGGER: OnceLock<FileLogger> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

/// Default Vergil desktop server log path (`~/.vergil/server.log`).
pub fn default_log_path() -> PathBuf {
    expand_path("~/.vergil/server.log")
}

/// Return the single-backup rotated path for `path` (e.g. `server.log` -> `server.log.1`).
pub fn rotated_log_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".1");
    PathBuf::from(os)
}

fn sanitize_message(message: &str) -> String {
    message
        .replace("\r\n", " ")
        .replace(['\r', '\n'], " ")
        .trim_end()
        .to_string()
}

/// Thread-safe append-only file logger with single-backup size rotation.
pub struct FileLogger {
    path: PathBuf,
    max_bytes: u64,
    lock: Mutex<()>,
}

impl FileLogger {
    /// Create a logger writing to a custom file path with a custom rotation threshold.
    pub fn new(path: PathBuf, max_bytes: u64) -> Self {
        Self {
            path,
            max_bytes,
            lock: Mutex::new(()),
        }
    }

    /// Create a logger targeting `~/.vergil/server.log` with the 2 MiB rotation threshold.
    pub fn with_default_path() -> Self {
        Self::new(default_log_path(), DEFAULT_MAX_LOG_BYTES)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Ensure the parent directory and log file exist without modifying existing content.
    pub fn ensure_file(&self) -> io::Result<PathBuf> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_parent_dir()?;
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        Ok(self.path.clone())
    }

    /// Append a timestamped log line with the given level.
    pub fn log(&self, level: LogLevel, message: &str) -> io::Result<()> {
        let timestamp = Local::now().to_rfc3339_opts(SecondsFormat::Secs, false);
        let sanitized = sanitize_message(message);
        let line = format!("{timestamp} [{}] {sanitized}\n", level.as_str());

        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_parent_dir()?;
        self.rotate_if_needed(line.len() as u64)?;

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())?;
        file.flush()
    }

    pub fn info(&self, message: &str) -> io::Result<()> {
        self.log(LogLevel::Info, message)
    }

    pub fn warn(&self, message: &str) -> io::Result<()> {
        self.log(LogLevel::Warn, message)
    }

    pub fn error(&self, message: &str) -> io::Result<()> {
        self.log(LogLevel::Error, message)
    }

    fn ensure_parent_dir(&self) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        Ok(())
    }

    fn rotate_if_needed(&self, incoming_bytes: u64) -> io::Result<()> {
        if self.max_bytes == 0 {
            return Ok(());
        }

        let current_len = match fs::metadata(&self.path) {
            Ok(meta) => meta.len(),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };

        if current_len > self.max_bytes
            || (current_len > 0 && current_len.saturating_add(incoming_bytes) > self.max_bytes)
        {
            let backup_path = rotated_log_path(&self.path);
            if let Err(err) = fs::remove_file(&backup_path) {
                if err.kind() != io::ErrorKind::NotFound {
                    return Err(err);
                }
            }
            fs::rename(&self.path, &backup_path)?;
        }

        Ok(())
    }
}

fn global_logger() -> &'static FileLogger {
    GLOBAL_LOGGER.get_or_init(FileLogger::with_default_path)
}

/// Ensure `~/.vergil/server.log` exists on disk and return its path.
pub fn ensure_log_file() -> io::Result<PathBuf> {
    global_logger().ensure_file()
}

/// Write an `INFO` entry to `~/.vergil/server.log`.
pub fn info(message: impl AsRef<str>) {
    let _ = global_logger().info(message.as_ref());
}

/// Write a `WARN` entry to `~/.vergil/server.log`.
pub fn warn(message: impl AsRef<str>) {
    let _ = global_logger().warn(message.as_ref());
}

/// Write an `ERROR` entry to `~/.vergil/server.log`.
pub fn error(message: impl AsRef<str>) {
    let _ = global_logger().error(message.as_ref());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    use tempfile::TempDir;

    #[test]
    fn creates_parent_directories_and_writes_rfc3339_lines() {
        let dir = TempDir::new().expect("tempdir");
        let log_path = dir.path().join("nested").join(".vergil").join("server.log");
        let logger = FileLogger::new(log_path.clone(), DEFAULT_MAX_LOG_BYTES);

        logger.info("Server listening on 127.0.0.1:8787").expect("info");
        logger.warn("Config warning\nwith newline").expect("warn");
        logger.error("Shutdown error").expect("error");

        let content = fs::read_to_string(&log_path).expect("read log");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 3);

        for (line, expected_tag) in lines.iter().zip(["[INFO]", "[WARN]", "[ERROR]"]) {
            let (ts, rest) = line.split_once(' ').expect("timestamp space");
            chrono::DateTime::parse_from_rfc3339(ts).expect("valid RFC3339 timestamp");
            assert!(rest.starts_with(expected_tag), "unexpected line: {line}");
        }

        assert!(lines[0].contains("Server listening on 127.0.0.1:8787"));
        assert!(lines[1].contains("Config warning with newline"));
        assert!(lines[2].contains("Shutdown error"));
    }

    #[test]
    fn rotates_log_file_to_dot_1_when_exceeding_max_bytes() {
        let dir = TempDir::new().expect("tempdir");
        let log_path = dir.path().join("server.log");
        let backup_path = rotated_log_path(&log_path);
        assert_eq!(backup_path, dir.path().join("server.log.1"));

        // Small threshold so each ~55-byte entry triggers rotation after 2 entries.
        let logger = FileLogger::new(log_path.clone(), 120);

        logger.info("first entry payload").expect("first");
        logger.info("second entry payload").expect("second");
        assert!(!backup_path.exists(), "should not rotate before exceeding limit");

        logger.info("third entry triggers rotation").expect("third");
        assert!(backup_path.exists(), "backup .log.1 should exist after rotation");

        let rotated_content = fs::read_to_string(&backup_path).expect("read backup");
        let active_content = fs::read_to_string(&log_path).expect("read active");
        assert!(rotated_content.contains("first entry payload"));
        assert!(rotated_content.contains("second entry payload"));
        assert!(active_content.contains("third entry triggers rotation"));
        assert!(!active_content.contains("first entry payload"));

        // Trigger a second rotation to confirm overwriting existing .log.1 works on Windows.
        logger.info("fourth entry payload").expect("fourth");
        logger.info("fifth entry triggers second rotation").expect("fifth");

        let rotated_content_2 = fs::read_to_string(&backup_path).expect("read second backup");
        let active_content_2 = fs::read_to_string(&log_path).expect("read second active");
        assert!(rotated_content_2.contains("third entry triggers rotation"));
        assert!(!rotated_content_2.contains("first entry payload"));
        assert!(active_content_2.contains("fifth entry triggers second rotation"));
    }

    #[test]
    fn thread_safe_concurrent_writes() {
        let dir = TempDir::new().expect("tempdir");
        let log_path = dir.path().join("concurrent.log");
        let logger = Arc::new(FileLogger::new(log_path.clone(), DEFAULT_MAX_LOG_BYTES));

        let mut handles = Vec::new();
        for tid in 0..8 {
            let logger_ref = Arc::clone(&logger);
            handles.push(thread::spawn(move || {
                for seq in 0..20 {
                    logger_ref
                        .info(&format!("thread={tid} seq={seq}"))
                        .expect("concurrent write");
                }
            }));
        }

        for handle in handles {
            handle.join().expect("thread join");
        }

        let content = fs::read_to_string(&log_path).expect("read concurrent log");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 160);
        for line in lines {
            assert!(line.contains("[INFO] thread="), "corrupted line: {line}");
        }
    }
}
