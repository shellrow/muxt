use std::{
    collections::VecDeque,
    fs::{self, OpenOptions},
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    sync::{
        Once, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use regex::Regex;
use serde::Serialize;

const MAX_EVENT_BYTES: usize = 4096;
const MAX_MEMORY_EVENTS: usize = 200;
const MAX_DIAGNOSTIC_TAIL_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticLevel {
    Debug,
    Info,
    Warning,
    Error,
}

#[derive(Serialize)]
struct DiagnosticRecord<'a> {
    timestamp_ms: u128,
    level: DiagnosticLevel,
    category: &'a str,
    message: &'a str,
}

pub struct DiagnosticLogger {
    path: PathBuf,
    max_bytes: u64,
    max_files: usize,
    debug_enabled: bool,
    recent: VecDeque<String>,
}

impl DiagnosticLogger {
    pub fn new(
        directory: &Path,
        max_bytes: u64,
        max_files: usize,
        debug_enabled: bool,
    ) -> anyhow::Result<Self> {
        fs::create_dir_all(directory)?;
        Ok(Self {
            path: directory.join("muxt.log"),
            max_bytes: max_bytes.max(64 * 1024),
            max_files: max_files.clamp(1, 10),
            debug_enabled,
            recent: VecDeque::with_capacity(MAX_MEMORY_EVENTS),
        })
    }

    pub fn log(
        &mut self,
        level: DiagnosticLevel,
        category: &str,
        message: &str,
    ) -> anyhow::Result<()> {
        if level == DiagnosticLevel::Debug && !self.debug_enabled {
            return Ok(());
        }
        let category = bounded_text(&redact_secrets(category), 64);
        let message = bounded_text(&redact_secrets(message), MAX_EVENT_BYTES);
        let record = DiagnosticRecord {
            timestamp_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
            level,
            category: &category,
            message: &message,
        };
        let mut line = serde_json::to_string(&record)?;
        line.push('\n');
        self.rotate_if_needed(line.len() as u64)?;
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut file = options.open(&self.path)?;
        anyhow::ensure!(file.metadata()?.is_file(), "invalid diagnostic log path");
        file.write_all(line.as_bytes())?;
        file.flush()?;
        if self.recent.len() == MAX_MEMORY_EVENTS {
            self.recent.pop_front();
        }
        self.recent.push_back(line.trim_end().to_string());
        Ok(())
    }

    pub fn redacted_tail(&self) -> anyhow::Result<String> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut file = match options.open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
            Err(error) => return Err(error.into()),
        };
        anyhow::ensure!(file.metadata()?.is_file(), "invalid diagnostic log path");
        let length = file.metadata()?.len();
        if length > MAX_DIAGNOSTIC_TAIL_BYTES {
            use std::io::{Seek as _, SeekFrom};
            file.seek(SeekFrom::Start(length - MAX_DIAGNOSTIC_TAIL_BYTES))?;
        }
        let mut bytes = Vec::new();
        file.take(MAX_DIAGNOSTIC_TAIL_BYTES)
            .read_to_end(&mut bytes)?;
        let mut tail = String::from_utf8_lossy(&bytes).into_owned();
        if length > MAX_DIAGNOSTIC_TAIL_BYTES
            && let Some(first_newline) = tail.find('\n')
        {
            tail.drain(..=first_newline);
        }
        Ok(redact_secrets(&tail))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn rotate_if_needed(&self, incoming: u64) -> anyhow::Result<()> {
        let current = fs::metadata(&self.path).map_or(0, |metadata| metadata.len());
        if current.saturating_add(incoming) <= self.max_bytes {
            return Ok(());
        }
        let oldest = rotated_path(&self.path, self.max_files);
        if oldest.exists() {
            fs::remove_file(&oldest)?;
        }
        for index in (1..self.max_files).rev() {
            let source = rotated_path(&self.path, index);
            if source.exists() {
                fs::rename(source, rotated_path(&self.path, index + 1))?;
            }
        }
        if self.path.exists() {
            fs::rename(&self.path, rotated_path(&self.path, 1))?;
        }
        Ok(())
    }
}

fn rotated_path(path: &Path, index: usize) -> PathBuf {
    path.with_extension(format!("log.{index}"))
}

fn bounded_text(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let mut end = max_bytes;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

fn redact_secrets(value: &str) -> String {
    static KEY_VALUE: OnceLock<Option<Regex>> = OnceLock::new();
    static AUTHORIZATION: OnceLock<Option<Regex>> = OnceLock::new();
    static URI_CREDENTIALS: OnceLock<Option<Regex>> = OnceLock::new();
    static PRIVATE_KEY: OnceLock<Option<Regex>> = OnceLock::new();
    let key_value = KEY_VALUE.get_or_init(|| {
        Regex::new(
            r#"(?i)\b(password|passwd|(?:access[_-]|refresh[_-]|id[_-])?token|authorization|api[_-]?key|(?:client[_-])?secret)(["']?\s*[:=]\s*)("(?:\\.|[^"\\\r\n])*(?:"|$)|'(?:\\.|[^'\\\r\n])*(?:'|$)|[^\s,;]+)"#,
        )
        .ok()
    });
    let uri_credentials = URI_CREDENTIALS
        .get_or_init(|| Regex::new(r"(?i)([a-z][a-z0-9+.-]*://[^\s:/@]*:)[^\s@]+(@)").ok());
    let private_key = PRIVATE_KEY.get_or_init(|| {
        Regex::new(
            r"(?s)-----BEGIN [^-\r\n]*PRIVATE KEY-----.*?(?:-----END [^-\r\n]*PRIVATE KEY-----|$)",
        )
        .ok()
    });
    let authorization = AUTHORIZATION.get_or_init(|| {
        Regex::new(r#"(?i)(\bauthorization["']?\s*[:=]\s*["']?(?:Bearer|Basic)\s+)[^\s"',;]+"#).ok()
    });
    let value = authorization.as_ref().map_or_else(
        || value.to_string(),
        |pattern| pattern.replace_all(value, "$1[REDACTED]").into_owned(),
    );
    let value = key_value.as_ref().map_or_else(
        || value.to_string(),
        |pattern| pattern.replace_all(&value, "$1$2[REDACTED]").into_owned(),
    );
    let value = if let Some(pattern) = uri_credentials.as_ref() {
        pattern.replace_all(&value, "$1[REDACTED]$2").into_owned()
    } else {
        value
    };
    if let Some(pattern) = private_key.as_ref() {
        pattern
            .replace_all(&value, "[REDACTED PRIVATE KEY]")
            .into_owned()
    } else {
        value
    }
}

pub(crate) fn install_crash_reporter(directory: PathBuf, enabled: bool) -> anyhow::Result<()> {
    static ENABLED: AtomicBool = AtomicBool::new(false);
    static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();
    static INSTALL: Once = Once::new();
    ENABLED.store(enabled, Ordering::Release);
    if !enabled {
        return Ok(());
    }
    fs::create_dir_all(&directory)?;
    let _ = DIRECTORY.set(directory);
    INSTALL.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |information| {
            if ENABLED.load(Ordering::Acquire)
                && let Some(directory) = DIRECTORY.get()
            {
                let timestamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis();
                let location = information.location().map_or_else(
                    || "unknown".to_string(),
                    |location| {
                        let file = Path::new(location.file())
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("unknown");
                        format!("{file}:{}:{}", location.line(), location.column())
                    },
                );
                let _ = write_crash_report(directory, timestamp, &location);
                prune_crash_reports(directory, 5);
            }
            previous(information);
        }));
    });
    Ok(())
}

fn write_crash_report(
    directory: &Path,
    timestamp: u128,
    location: &str,
) -> anyhow::Result<PathBuf> {
    fs::create_dir_all(directory)?;
    let record = serde_json::json!({
        "timestamp_ms": timestamp,
        "version": env!("CARGO_PKG_VERSION"),
        "platform": std::env::consts::OS,
        "architecture": std::env::consts::ARCH,
        "location": bounded_text(location, 512),
        "note": "Panic payload and terminal content are intentionally excluded"
    });
    let path = directory.join(format!("crash-{timestamp}.json"));
    let bytes = serde_json::to_vec_pretty(&record)?;
    fs::File::create_new(&path)?.write_all(&bytes)?;
    Ok(path)
}

fn prune_crash_reports(directory: &Path, retained: usize) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut reports = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("crash-"))
        })
        .collect::<Vec<_>>();
    reports.sort();
    let remove_count = reports.len().saturating_sub(retained);
    for path in reports.into_iter().take(remove_count) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn temporary_directory(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("muxt-{name}-{}-{nonce}", std::process::id()))
    }

    #[cfg(unix)]
    #[test]
    fn diagnostic_log_rejects_symlinks_for_reads_and_writes() {
        let directory = tempfile::tempdir().expect("fixture");
        let mut logger = DiagnosticLogger::new(directory.path(), 65536, 2, false).expect("logger");
        let target = directory.path().join("other");
        fs::write(&target, "original").expect("fixture file");
        std::os::unix::fs::symlink(&target, logger.path()).expect("link");
        assert!(logger.redacted_tail().is_err());
        assert!(
            logger
                .log(DiagnosticLevel::Info, "test", "message")
                .is_err()
        );
        assert_eq!(fs::read_to_string(target).expect("read"), "original");
    }

    #[test]
    fn logger_redacts_bearer_json_and_truncated_private_keys() {
        let directory = tempfile::tempdir().unwrap();
        let mut logger = DiagnosticLogger::new(directory.path(), 65536, 2, false).unwrap();
        for message in [
            "Authorization: Bearer bearer-secret".to_string(),
            r#"{"access_token":"abc\"quoted-tail", "client_secret":"client-value"}"#.to_string(),
            "https://:no-user-password@example.test".to_string(),
            r#"{"password": "two word secret", "token":"json-secret"}"#.to_string(),
            format!(
                "-----BEGIN OPENSSH PRIVATE KEY-----\n{}",
                "private-material".repeat(500)
            ),
        ] {
            logger
                .log(DiagnosticLevel::Error, "test", &message)
                .unwrap();
        }
        let stored = fs::read_to_string(logger.path()).unwrap();
        for secret in [
            "bearer-secret",
            "quoted-tail",
            "client-value",
            "no-user-password",
            "two word secret",
            "json-secret",
            "private-material",
        ] {
            assert!(!stored.contains(secret), "leaked {secret}");
        }
    }

    #[test]
    fn logger_redacts_uri_credentials_before_truncation() {
        let directory = tempfile::tempdir().expect("fixture");
        let mut logger = DiagnosticLogger::new(directory.path(), 65536, 2, false).expect("logger");
        let message = format!("https://user:{}@example.test/", "sensitive".repeat(600));
        logger
            .log(DiagnosticLevel::Error, "test", &message)
            .expect("log");
        let stored = fs::read_to_string(logger.path()).expect("read log");
        assert!(!stored.contains("sensitive"));
        assert!(stored.contains("[REDACTED]"));
    }

    #[test]
    fn diagnostic_tail_handles_a_window_starting_inside_utf8() {
        let directory = tempfile::tempdir().unwrap();
        let logger = DiagnosticLogger::new(directory.path(), 65536, 2, false).unwrap();
        fs::write(
            logger.path(),
            format!("{}\nlast event\n", "界".repeat(30000)),
        )
        .unwrap();
        assert_eq!(logger.redacted_tail().unwrap(), "last event\n");
    }

    #[test]
    fn logger_redacts_secrets_and_respects_debug_opt_in() {
        let directory = temporary_directory("diagnostic-redaction");
        let mut logger =
            DiagnosticLogger::new(&directory, 64 * 1024, 2, false).expect("logger is created");
        logger
            .log(DiagnosticLevel::Debug, "test", "token=debug-secret")
            .expect("disabled debug event is ignored");
        logger
            .log(
                DiagnosticLevel::Error,
                "ssh",
                "password=hunter2 https://user:pass@example.test token: abc123",
            )
            .expect("error is logged");
        let tail = logger.redacted_tail().expect("tail is readable");
        assert!(!tail.contains("hunter2"));
        assert!(!tail.contains("pass@example"));
        assert!(!tail.contains("abc123"));
        assert!(!tail.contains("debug-secret"));
        assert!(tail.contains("[REDACTED]"));
        fs::remove_dir_all(directory).expect("temporary directory is removed");
    }

    #[test]
    fn logger_rotates_into_a_bounded_file_set() {
        let directory = temporary_directory("diagnostic-rotation");
        let mut logger =
            DiagnosticLogger::new(&directory, 64 * 1024, 2, true).expect("logger is created");
        for index in 0..80 {
            logger
                .log(
                    DiagnosticLevel::Info,
                    "rotation",
                    &format!("{index}: {}", "x".repeat(2048)),
                )
                .expect("event is logged");
        }
        assert!(logger.path().exists());
        assert!(rotated_path(logger.path(), 1).exists());
        assert!(rotated_path(logger.path(), 2).exists());
        assert!(!rotated_path(logger.path(), 3).exists());
        fs::remove_dir_all(directory).expect("temporary directory is removed");
    }

    #[test]
    fn crash_report_excludes_payloads_and_prunes_old_records() {
        let directory = temporary_directory("crash-report");
        for timestamp in 1..=7 {
            write_crash_report(&directory, timestamp, "main.rs:10:4")
                .expect("crash metadata should be written");
        }
        prune_crash_reports(&directory, 5);
        let mut reports = fs::read_dir(&directory)
            .expect("crash report directory should be readable")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        reports.sort();
        assert_eq!(reports.len(), 5);
        assert!(!directory.join("crash-1.json").exists());
        let report = fs::read_to_string(directory.join("crash-7.json"))
            .expect("latest crash report should be readable");
        assert!(report.contains("main.rs:10:4"));
        assert!(report.contains("Panic payload and terminal content are intentionally excluded"));
        assert!(!report.contains("password"));
        fs::remove_dir_all(directory).expect("temporary directory is removed");
    }
}
