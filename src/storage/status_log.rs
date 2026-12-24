use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::bail;

use crate::storage::{SessionStore, read_file_to_string_limited, write_file_atomic};

pub const MAX_STATUS_LOG_ENTRIES: usize = 100;
pub const STATUS_LOG_FILENAME: &str = "oxidepad.log";
const MAX_STATUS_LOG_READ_BYTES: u64 = 512 * 1024;

/// Persists the latest 100 timestamped status bar messages next to the executable.
#[derive(Debug, Clone)]
pub struct StatusLog {
    path: PathBuf,
}

impl StatusLog {
    /// Returns `<executable_dir>/oxidepad.log`, falling back to the app data directory
    /// only if the current executable path cannot be resolved.
    pub fn default_path() -> PathBuf {
        let dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .unwrap_or_else(SessionStore::default_app_dir);
        dir.join(STATUS_LOG_FILENAME)
    }

    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn with_default_path() -> Self {
        Self::new(Self::default_path())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Creates an empty log file if one does not exist yet, refusing symlinks.
    pub fn ensure_exists(&self) -> anyhow::Result<()> {
        match fs::symlink_metadata(&self.path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    bail!(
                        "refusing to use non-regular status log '{}'",
                        self.path.display()
                    );
                }
                Ok(())
            }
            Err(err) if err.kind() == ErrorKind::NotFound => write_file_atomic(&self.path, b""),
            Err(err) => Err(err.into()),
        }
    }

    /// Appends `message` prefixed with the current local timestamp and trims the file
    /// to retain only the latest `MAX_STATUS_LOG_ENTRIES` lines.
    pub fn record(&self, message: &str) -> anyhow::Result<()> {
        self.record_with_timestamp(message, &current_local_timestamp())
    }

    /// Appends `message` prefixed with an explicit `timestamp` and trims to the latest 100 lines.
    pub fn record_with_timestamp(&self, message: &str, timestamp: &str) -> anyhow::Result<()> {
        let cleaned = sanitize_log_message(message);
        if cleaned.is_empty() {
            return Ok(());
        }

        let mut entries = match fs::symlink_metadata(&self.path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    bail!(
                        "refusing to write status log symlink '{}'",
                        self.path.display()
                    );
                }
                read_file_to_string_limited(&self.path, MAX_STATUS_LOG_READ_BYTES)
                    .map(|raw| {
                        raw.lines()
                            .filter(|line| !line.trim().is_empty())
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default()
            }
            Err(err) if err.kind() == ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(err.into()),
        };

        entries.push(format!("[{timestamp}] {cleaned}"));
        if entries.len() > MAX_STATUS_LOG_ENTRIES {
            let excess = entries.len() - MAX_STATUS_LOG_ENTRIES;
            entries.drain(..excess);
        }

        let mut payload = entries.join("\n");
        payload.push('\n');
        write_file_atomic(&self.path, payload.as_bytes())
    }
}

/// Normalizes a status notice to a single clean line so every log entry maps 1:1 to a line.
fn sanitize_log_message(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        if ch.is_control() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = ch.is_whitespace();
        }
    }
    out.trim().to_owned()
}

/// Formats the current local wall-clock time as `YYYY-MM-DD HH:MM:SS`.
#[cfg(target_os = "windows")]
pub fn current_local_timestamp() -> String {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct SystemTimeWin {
        wYear: u16,
        wMonth: u16,
        wDayOfWeek: u16,
        wDay: u16,
        wHour: u16,
        wMinute: u16,
        wSecond: u16,
        wMilliseconds: u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTimeWin);
    }

    let mut st = SystemTimeWin {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    unsafe {
        GetLocalTime(&mut st);
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

#[cfg(not(target_os = "windows"))]
pub fn current_local_timestamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};

    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_unix_timestamp_utc(secs)
}

/// Converts a Unix timestamp in seconds into `YYYY-MM-DD HH:MM:SS` (UTC) without external crates.
pub fn format_unix_timestamp_utc(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let secs_of_day = unix_secs % 86_400;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm (proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if month <= 2 { 1 } else { 0 };

    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}
