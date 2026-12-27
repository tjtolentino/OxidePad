use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use anyhow::bail;

use crate::storage::os_fs::InstanceLock;
use crate::storage::{SessionStore, read_file_to_string_limited, write_file_atomic};

pub const MAX_STATUS_LOG_ENTRIES: usize = 100;
pub const STATUS_LOG_FILENAME: &str = "oxidepad.log";
const MAX_STATUS_LOG_READ_BYTES: u64 = 512 * 1024;
const STATUS_LOG_LOCK_TIMEOUT_MS: u64 = 500;

type AsyncLogSender = Arc<Mutex<Option<mpsc::Sender<(String, String)>>>>;

/// Persists the latest 100 timestamped status bar messages next to the executable (or in
/// the per-user app-data directory when the install folder is read-only).
#[derive(Debug, Clone)]
pub struct StatusLog {
    path: PathBuf,
    async_tx: AsyncLogSender,
}

impl StatusLog {
    /// Returns `<executable_dir>/oxidepad.log` when the executable directory is writable,
    /// falling back to the private per-user app data directory (e.g. under `Program Files`).
    pub fn default_path() -> PathBuf {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .filter(|dir| is_dir_writable(dir));
        exe_dir
            .unwrap_or_else(SessionStore::default_app_dir)
            .join(STATUS_LOG_FILENAME)
    }

    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            async_tx: Arc::new(Mutex::new(None)),
        }
    }

    pub fn with_default_path() -> Self {
        Self::new(Self::default_path())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Queues a timestamped status message onto a dedicated background writer thread so UI
    /// status updates never block the GPUI render thread with disk I/O or `FlushFileBuffers`.
    pub fn record_async(&self, message: &str) {
        let cleaned = sanitize_log_message(message);
        if cleaned.is_empty() {
            return;
        }
        let ts = current_local_timestamp();
        let Ok(mut guard) = self.async_tx.lock() else {
            return;
        };
        if guard.is_none() {
            let (tx, rx) = mpsc::channel::<(String, String)>();
            let writer_log = StatusLog::new(self.path.clone());
            let _ = std::thread::Builder::new()
                .name("oxidepad-status-log".to_owned())
                .spawn(move || {
                    while let Ok((msg, timestamp)) = rx.recv() {
                        let _ = writer_log.record_with_timestamp(&msg, &timestamp);
                    }
                });
            *guard = Some(tx);
        }
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send((cleaned, ts));
        }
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
    /// Uses a sibling OS lockfile so concurrent OxidePad instances never clobber log entries.
    pub fn record_with_timestamp(&self, message: &str, timestamp: &str) -> anyhow::Result<()> {
        let cleaned = sanitize_log_message(message);
        if cleaned.is_empty() {
            return Ok(());
        }
        let clean_ts = sanitize_log_message(timestamp);
        if clean_ts.is_empty() {
            return Ok(());
        }

        let lock_path = self.lock_path();
        let _guard = InstanceLock::acquire_with_timeout(
            &lock_path,
            Duration::from_millis(STATUS_LOG_LOCK_TIMEOUT_MS),
        )?;

        let mut entries = match fs::symlink_metadata(&self.path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    bail!(
                        "refusing to write status log symlink '{}'",
                        self.path.display()
                    );
                }
                let raw = read_file_to_string_limited(&self.path, MAX_STATUS_LOG_READ_BYTES)?;
                raw.lines()
                    .filter(|line| !line.trim().is_empty())
                    .map(str::to_owned)
                    .collect()
            }
            Err(err) if err.kind() == ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(err.into()),
        };

        entries.push(format!("[{clean_ts}] {cleaned}"));
        if entries.len() > MAX_STATUS_LOG_ENTRIES {
            let excess = entries.len() - MAX_STATUS_LOG_ENTRIES;
            entries.drain(..excess);
        }

        let mut payload = entries.join("\n");
        payload.push('\n');
        write_file_atomic(&self.path, payload.as_bytes())
    }

    fn lock_path(&self) -> PathBuf {
        let mut os = self.path.as_os_str().to_os_string();
        os.push(".lock");
        PathBuf::from(os)
    }
}

fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".oxidepad_log_probe_{}", std::process::id()));
    let created = OpenOptions::new().write(true).create_new(true).open(&probe);
    match created {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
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

/// Returns the current local calendar date formatted as `YYYY-MM-DD`.
pub fn current_local_date() -> String {
    current_local_timestamp().chars().take(10).collect()
}

/// Validates an ASCII `YYYY-MM-DD` calendar date, including Gregorian leap years.
pub fn is_valid_calendar_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let Ok(year) = value[0..4].parse::<u32>() else {
        return false;
    };
    let Ok(month) = value[5..7].parse::<u32>() else {
        return false;
    };
    let Ok(day) = value[8..10].parse::<u32>() else {
        return false;
    };
    if year < 1970 || !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let is_leap = (year.is_multiple_of(4) && !year.is_multiple_of(100))
                || year.is_multiple_of(400);
            if is_leap { 29 } else { 28 }
        }
        _ => return false,
    };
    day <= max_day
}

/// Returns `true` when the once-per-day startup update check has not yet succeeded on `today`.
///
/// Comparing `last != today` (instead of `today > last`) ensures a system clock rollback
/// recovers cleanly rather than blocking startup checks indefinitely.
pub fn should_run_startup_update_check(last_checked_date: Option<&str>, today: &str) -> bool {
    if !is_valid_calendar_date(today) {
        return true;
    }
    match last_checked_date.filter(|date| is_valid_calendar_date(date)) {
        Some(last) => last != today,
        None => true,
    }
}
