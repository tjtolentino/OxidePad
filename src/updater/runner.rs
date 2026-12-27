use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::storage::current_local_timestamp;
use crate::updater::checksum::{
    GITHUB_CHECKSUM_FILE_URL, GITHUB_UPDATER_CHECKSUM_FILE_URL, ManifestHashComparison,
    compute_file_sha256, hashes_match, parse_sha256_manifest, verify_file_sha256,
};
use crate::updater::http;
use crate::updater::installer::{
    create_staging_dir, resolve_current_install_target, strip_windows_verbatim_prefix,
    verify_dir_writable,
};
use crate::updater::version::{
    LATEST_RELEASE_API_URL, UpdateCheckOutcome, format_release_notes_tab,
    normalize_display_version, parse_version, resolve_latest_release,
};
use crate::updater::zip_extract::extract_update_zip;

pub const UPDATER_EXE_NAME: &str = "oxidepadupdater.exe";
pub const UPDATER_LOG_FILE_NAME: &str = "update.log";
pub const UPDATER_OLD_EXE_NAME: &str = "oxidepadupdater.exe.old";
pub const DEFAULT_MAIN_EXE_NAME: &str = "oxidepad.exe";
/// Maximum trailing bytes read from `update.log` for the live modal viewer.
pub const MAX_LIVE_LOG_TAIL_BYTES: u64 = 64 * 1024;
/// Maximum lines retained in the live update log viewer to keep UI rendering fast.
pub const MAX_LIVE_LOG_LINES: usize = 250;

/// Configuration passed into the standalone `oxidepadupdater` workflow.
#[derive(Debug, Clone)]
pub struct UpdateConfig {
    pub install_dir: PathBuf,
    pub current_version: String,
    pub exe_name: String,
    pub parent_pid: Option<u32>,
    pub release_notes_dest: Option<PathBuf>,
    pub skip_relaunch: bool,
    /// When `true`, downloads, extracts, and forcibly overwrites binaries even if hashes
    /// already match, are missing, or disagree with the remote SHA-256 manifest.
    pub force_replace: bool,
    pub release_api_url: String,
    pub checksum_url: String,
    pub updater_checksum_url: Option<String>,
}

impl UpdateConfig {
    pub fn new(install_dir: PathBuf, current_version: String) -> Self {
        Self {
            install_dir,
            current_version,
            exe_name: DEFAULT_MAIN_EXE_NAME.to_owned(),
            parent_pid: None,
            release_notes_dest: None,
            skip_relaunch: false,
            force_replace: false,
            release_api_url: LATEST_RELEASE_API_URL.to_owned(),
            checksum_url: GITHUB_CHECKSUM_FILE_URL.to_owned(),
            updater_checksum_url: Some(GITHUB_UPDATER_CHECKSUM_FILE_URL.to_owned()),
        }
    }
}

/// High-level result returned by [`run_update_workflow`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateRunOutcome {
    /// Update was downloaded, extracted, hash-verified, and cleaned up.
    Updated {
        from_version: String,
        to_version: String,
        verified_sha256: String,
    },
    /// Already up to date or no downloadable release available; no changes made.
    Skipped { reason: String },
}

/// Abstraction over remote GitHub downloads so tests can run the full updater offline.
pub trait UpdateSource {
    fn fetch_release_json(&self, url: &str, user_agent: &str) -> Result<Vec<u8>>;
    fn fetch_checksum_text(&self, url: &str, user_agent: &str) -> Result<String>;
    fn download_zip(&self, url: &str, user_agent: &str, dest_path: &Path) -> Result<u64>;
}

/// Production [`UpdateSource`] backed by trusted HTTPS GitHub requests.
#[derive(Debug, Default, Clone, Copy)]
pub struct GitHubUpdateSource;

impl UpdateSource for GitHubUpdateSource {
    fn fetch_release_json(&self, url: &str, user_agent: &str) -> Result<Vec<u8>> {
        http::fetch_github_json(url, user_agent)
    }

    fn fetch_checksum_text(&self, url: &str, user_agent: &str) -> Result<String> {
        http::fetch_github_text(url, user_agent)
    }

    fn download_zip(&self, url: &str, user_agent: &str, dest_path: &Path) -> Result<u64> {
        http::download_github_asset(url, user_agent, dest_path)
    }
}

/// Append-only, immediately flushed logger that writes every update step to `update.log`.
pub struct UpdateLogger {
    path: PathBuf,
    file: Option<File>,
}

/// Maximum `update.log` size (1 MiB) before rotating to `update.log.1`.
const MAX_UPDATER_LOG_BYTES: u64 = 1024 * 1024;

impl UpdateLogger {
    pub fn open(log_path: PathBuf) -> Self {
        if let Ok(meta) = fs::symlink_metadata(&log_path) {
            if meta.file_type().is_symlink() {
                return Self {
                    path: log_path,
                    file: None,
                };
            }
            if meta.is_file() && meta.len() >= MAX_UPDATER_LOG_BYTES {
                let mut rotated_os = log_path.as_os_str().to_os_string();
                rotated_os.push(".1");
                let rotated = PathBuf::from(rotated_os);
                let _ = fs::remove_file(&rotated);
                let _ = fs::rename(&log_path, &rotated);
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .ok();
        Self {
            path: log_path,
            file,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn info(&mut self, msg: &str) {
        self.write_line("INFO", msg);
    }

    pub fn warn(&mut self, msg: &str) {
        self.write_line("WARN", msg);
    }

    pub fn error(&mut self, msg: &str) {
        self.write_line("ERROR", msg);
    }

    fn write_line(&mut self, level: &str, msg: &str) {
        let timestamp = current_local_timestamp();
        let line = format!("[{timestamp}] [{level}] {msg}");
        if level == "ERROR" {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
        if let Some(file) = self.file.as_mut() {
            let _ = writeln!(file, "{line}");
            let _ = file.flush();
        }
    }
}

/// Resolves the path to `update.log` in the current OxidePad installation folder.
pub fn resolve_updater_log_path() -> Option<PathBuf> {
    let (install_dir, _) = resolve_current_install_target().ok()?;
    Some(install_dir.join(UPDATER_LOG_FILE_NAME))
}

/// Reads the trailing lines of `update.log` starting at `start_offset` (falling back
/// to byte `0` if the file rotated/shrank), refusing symlinks and bounding reads to
/// [`MAX_LIVE_LOG_TAIL_BYTES`] and [`MAX_LIVE_LOG_LINES`].
pub fn read_updater_log_tail(log_path: &Path, start_offset: u64) -> Vec<String> {
    let Ok(meta) = fs::symlink_metadata(log_path) else {
        return Vec::new();
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Vec::new();
    }
    let file_len = meta.len();
    if file_len == 0 {
        return Vec::new();
    }

    // If the updater rotated the log file since `start_offset` was recorded, read from the start.
    let effective_start = if file_len < start_offset {
        0
    } else {
        start_offset
    };
    let tail_floor = file_len.saturating_sub(MAX_LIVE_LOG_TAIL_BYTES);
    let seek_pos = effective_start.max(tail_floor);
    let skipped_mid_file = seek_pos > effective_start;

    let Ok(mut file) = File::open(log_path) else {
        return Vec::new();
    };
    if seek_pos > 0 && file.seek(SeekFrom::Start(seek_pos)).is_err() {
        return Vec::new();
    }

    let mut raw = Vec::new();
    if file
        .take(MAX_LIVE_LOG_TAIL_BYTES)
        .read_to_end(&mut raw)
        .is_err()
    {
        return Vec::new();
    }

    let text = String::from_utf8_lossy(&raw);
    let mut lines_iter = text.lines();
    if skipped_mid_file {
        // Drop the potentially cut-in-half first line when the 64 KiB tail window clipped mid-line.
        let _ = lines_iter.next();
    }

    let mut lines: Vec<String> = lines_iter
        .map(|line| {
            line.chars()
                .filter(|&c| !c.is_control() || c == '\t')
                .collect::<String>()
        })
        .collect();
    if lines.len() > MAX_LIVE_LOG_LINES {
        let excess = lines.len() - MAX_LIVE_LOG_LINES;
        lines.drain(..excess);
    }
    lines
}

/// Fetches the remote SHA-256 checksum manifest(s) and compares them against the locally
/// installed main executable (and `oxidepadupdater.exe`, if present in `install_dir`).
pub fn compare_local_hashes_against_manifest(
    install_dir: &Path,
    exe_name: &str,
    checksum_url: &str,
    updater_checksum_url: Option<&str>,
    user_agent: &str,
    source: &dyn UpdateSource,
    mut log: Option<&mut UpdateLogger>,
) -> Result<ManifestHashComparison> {
    let checksum_raw = source
        .fetch_checksum_text(checksum_url, user_agent)
        .context("failed to fetch oxidepad.exe.sha256 from GitHub")?;
    let expected_checksum =
        parse_sha256_manifest(&checksum_raw).context("failed to parse oxidepad.exe.sha256")?;

    let expected_exe_hash = expected_checksum
        .bare_or_named_hash_for(exe_name)
        .with_context(|| {
            format!(
                "oxidepad.exe.sha256 does not contain a SHA-256 entry for '{}'",
                exe_name
            )
        })?
        .to_owned();

    let target_exe = install_dir.join(exe_name);
    let local_exe_hash = if target_exe.is_file() {
        Some(compute_file_sha256(&target_exe)?)
    } else {
        None
    };

    let updater_exe = install_dir.join(UPDATER_EXE_NAME);
    let local_updater_hash = if !exe_name.eq_ignore_ascii_case(UPDATER_EXE_NAME)
        && updater_exe.is_file()
    {
        Some(compute_file_sha256(&updater_exe)?)
    } else {
        None
    };

    let mut expected_updater_hash = expected_checksum
        .hash_for(UPDATER_EXE_NAME)
        .map(ToOwned::to_owned);

    if expected_updater_hash.is_none()
        && local_updater_hash.is_some()
        && let Some(url) = updater_checksum_url
    {
        if let Some(logger) = &mut log {
            logger.info(&format!(
                "Fetching official updater SHA-256 checksum from {url}"
            ));
        }
        match source.fetch_checksum_text(url, user_agent) {
            Ok(raw) => match parse_sha256_manifest(&raw) {
                Ok(parsed) => {
                    expected_updater_hash = parsed
                        .bare_or_named_hash_for(UPDATER_EXE_NAME)
                        .map(ToOwned::to_owned);
                }
                Err(err) => {
                    if let Some(logger) = log {
                        logger.warn(&format!(
                            "Could not parse {UPDATER_EXE_NAME}.sha256 ({err}); comparing main executable hash only."
                        ));
                    }
                }
            },
            Err(err) => {
                if let Some(logger) = log {
                    logger.warn(&format!(
                        "Could not fetch {UPDATER_EXE_NAME}.sha256 ({err}); comparing main executable hash only."
                    ));
                }
            }
        }
    }

    Ok(ManifestHashComparison {
        expected_exe_hash,
        local_exe_hash,
        expected_updater_hash,
        local_updater_hash,
        manifest_version: expected_checksum.version,
    })
}

/// Runs the complete `oxidepadupdater` workflow:
/// 1. Fetch `oxidepad.exe.sha256` (and `oxidepadupdater.exe.sha256`) and compare against installed hashes.
/// 2. Fetch GitHub latest release metadata to locate the downloadable `.zip` package.
/// 3. Download and safely extract the release `.zip` into a temporary staging folder.
/// 4. Pre-verify SHA-256 hashes inside staging before touching the install folder.
/// 5. Terminate running `oxidepad.exe` instances in the same install folder.
/// 6. Back up existing files and copy extracted files into `install_dir`.
/// 7. Verify the SHA-256 hash of the replaced `oxidepad.exe`; restore backups on mismatch.
/// 8. Write release notes (if requested), clean up backup + staging files, and relaunch.
pub fn run_update_workflow(
    config: &UpdateConfig,
    source: &dyn UpdateSource,
) -> Result<UpdateRunOutcome> {
    if !config.install_dir.is_dir() {
        bail!(
            "installation directory '{}' does not exist",
            config.install_dir.display()
        );
    }
    let install_dir = strip_windows_verbatim_prefix(
        fs::canonicalize(&config.install_dir).unwrap_or_else(|_| config.install_dir.clone()),
    );
    let log_path = install_dir.join(UPDATER_LOG_FILE_NAME);
    let mut log = UpdateLogger::open(log_path);

    log.info("============================================================");
    log.info(&format!(
        "oxidepadupdater started (current_version={}, install_dir='{}', target_exe='{}', parent_pid={:?}, force_replace={})",
        config.current_version,
        install_dir.display(),
        config.exe_name,
        config.parent_pid,
        config.force_replace
    ));

    let result = execute_update_steps(&install_dir, config, source, &mut log);
    match &result {
        Ok(UpdateRunOutcome::Updated {
            from_version,
            to_version,
            verified_sha256,
        }) => {
            log.info(&format!(
                "Update completed successfully: v{from_version} -> v{to_version} (SHA-256: {verified_sha256})"
            ));
        }
        Ok(UpdateRunOutcome::Skipped { reason }) => {
            log.info(&format!("Update skipped: {reason}"));
        }
        Err(err) => {
            log.error(&format!("Update failed: {err:#}"));
        }
    }
    result
}

fn execute_update_steps(
    install_dir: &Path,
    config: &UpdateConfig,
    source: &dyn UpdateSource,
    log: &mut UpdateLogger,
) -> Result<UpdateRunOutcome> {
    let user_agent = format!(
        "OxidePadUpdater/{}",
        normalize_display_version(&config.current_version)
    );

    // Step 1: Fetch official SHA-256 manifest(s) and compare against installed binary hashes.
    if config.force_replace {
        log.warn(
            "FORCE REPLACE MODE ENABLED: SHA-256 manifest errors or mismatches will be logged as warnings instead of aborting.",
        );
    }
    log.info(&format!(
        "Step 1/8: Fetching official SHA-256 manifest from {} and comparing local hashes...",
        config.checksum_url
    ));
    let (expected_exe_hash, mut expected_updater_hash, manifest_version) =
        match compare_local_hashes_against_manifest(
            install_dir,
            &config.exe_name,
            &config.checksum_url,
            config.updater_checksum_url.as_deref(),
            &user_agent,
            source,
            Some(log),
        ) {
            Ok(comparison) => {
                log.info(&format!(
                    "{} SHA-256 — installed: {}, manifest: {}",
                    config.exe_name,
                    comparison.local_exe_hash.as_deref().unwrap_or("<missing>"),
                    comparison.expected_exe_hash
                ));
                if let (Some(local_upd), Some(expected_upd)) = (
                    comparison.local_updater_hash.as_deref(),
                    comparison.expected_updater_hash.as_deref(),
                ) {
                    log.info(&format!(
                        "{UPDATER_EXE_NAME} SHA-256 — installed: {local_upd}, manifest: {expected_upd}"
                    ));
                }

                if !comparison.update_needed() && !config.force_replace {
                    return Ok(UpdateRunOutcome::Skipped {
                        reason: format!(
                            "already up to date (installed binary hashes match manifest: {} = {})",
                            config.exe_name, comparison.expected_exe_hash
                        ),
                    });
                }
                if !comparison.update_needed() && config.force_replace {
                    log.warn(
                        "Installed binary hashes already match manifest, continuing anyway because --force-replace is enabled.",
                    );
                }

                (
                    Some(comparison.expected_exe_hash),
                    comparison.expected_updater_hash,
                    comparison.manifest_version,
                )
            }
            Err(err) if config.force_replace => {
                log.warn(&format!(
                    "Could not fetch or parse remote SHA-256 manifest ({err:#}); continuing without manifest because --force-replace is enabled."
                ));
                (None, None, None)
            }
            Err(err) => return Err(err),
        };

    // Step 2: Fetch latest release metadata from GitHub to locate the release archive.
    log.info(&format!(
        "Step 2/8: Fetching latest release package metadata from {}",
        config.release_api_url
    ));
    let release_json = source
        .fetch_release_json(&config.release_api_url, &user_agent)
        .context("failed to fetch GitHub latest release metadata")?;

    let update_info = match resolve_latest_release(
        &release_json,
        &config.current_version,
        manifest_version.as_deref(),
    )? {
        UpdateCheckOutcome::UpdateAvailable(info) => {
            log.info(&format!(
                "Release package resolved: v{} (asset: '{}', tag: '{}')",
                info.latest_version, info.asset_name, info.tag_name
            ));
            info
        }
        UpdateCheckOutcome::UpToDate { latest_version } => {
            return Ok(UpdateRunOutcome::Skipped {
                reason: format!("already up to date (latest v{latest_version})"),
            });
        }
        UpdateCheckOutcome::MissingReleaseAsset { latest_version, .. } => {
            bail!(
                "release v{latest_version} was found on GitHub, but no downloadable .zip asset is attached"
            );
        }
        UpdateCheckOutcome::Unavailable => {
            return Ok(UpdateRunOutcome::Skipped {
                reason: "no publishable release package was found on GitHub".to_owned(),
            });
        }
    };

    if let Some(checksum_ver) = manifest_version.as_deref() {
        let same_version =
            match (parse_version(checksum_ver), parse_version(&update_info.latest_version)) {
                (Some(a), Some(b)) => a == b,
                _ => checksum_ver.eq_ignore_ascii_case(&update_info.latest_version),
            };
        if !same_version {
            if config.force_replace {
                log.warn(&format!(
                    "Version mismatch between GitHub release (v{}) and oxidepad.exe.sha256 (v{}); continuing because --force-replace is enabled.",
                    update_info.latest_version, checksum_ver
                ));
            } else {
                bail!(
                    "version mismatch between GitHub release (v{}) and oxidepad.exe.sha256 (v{})",
                    update_info.latest_version,
                    checksum_ver
                );
            }
        } else if let Some(expected) = expected_exe_hash.as_deref() {
            log.info(&format!(
                "Checksum manifest verified for version v{checksum_ver} ({} SHA-256: {expected})",
                config.exe_name
            ));
        }
    } else if let Some(expected) = expected_exe_hash.as_deref() {
        log.info(&format!(
            "Checksum manifest loaded ({} SHA-256: {expected})",
            config.exe_name
        ));
    }

    // Verify target install folder is writable before downloading.
    verify_dir_writable(install_dir)?;

    // Step 3: Download the latest release ZIP and extract it to a temporary staging directory.
    let staging_dir = create_staging_dir()?;
    let zip_path = staging_dir.join("update.zip");
    let extract_dir = staging_dir.join("extracted");

    log.info(&format!(
        "Step 3/8: Downloading release package '{}' into '{}'",
        update_info.download_url,
        zip_path.display()
    ));
    let download_result = source
        .download_zip(&update_info.download_url, &user_agent, &zip_path)
        .context("failed to download release archive");
    let downloaded_bytes = match download_result {
        Ok(bytes) => bytes,
        Err(err) => {
            cleanup_staging_dir(&staging_dir, log);
            return Err(err);
        }
    };
    log.info(&format!(
        "Downloaded release archive ({downloaded_bytes} bytes). Extracting into staging folder..."
    ));

    let extracted = match extract_update_zip(&zip_path, &extract_dir, &config.exe_name) {
        Ok(archive) => {
            log.info(&format!(
                "Extracted {} file(s) cleanly into '{}'",
                archive.relative_files.len(),
                archive.payload_root.display()
            ));
            archive
        }
        Err(err) => {
            cleanup_staging_dir(&staging_dir, log);
            return Err(err).context("failed to validate or extract downloaded ZIP archive");
        }
    };

    // Step 4: Verify SHA-256 hashes inside staging BEFORE terminating OxidePad or mutating install_dir.
    let staged_exe = extracted.payload_root.join(&config.exe_name);
    log.info(&format!(
        "Step 4/8: Pre-verifying SHA-256 hash of staged '{}' before touching install folder...",
        staged_exe.display()
    ));
    if let Some(expected_exe) = expected_exe_hash.as_deref() {
        let (staged_exe_ok, staged_exe_hash) = match verify_file_sha256(&staged_exe, expected_exe) {
            Ok(res) => res,
            Err(err) => {
                cleanup_staging_dir(&staging_dir, log);
                return Err(err).context("failed to hash staged executable");
            }
        };
        log.info(&format!(
            "Staged {} SHA-256 — expected: {}, actual: {}",
            config.exe_name, expected_exe, staged_exe_hash
        ));
        if !staged_exe_ok {
            if config.force_replace {
                log.warn(&format!(
                    "SHA-256 mismatch for staged '{}' (expected {}, got {}); continuing because --force-replace is enabled.",
                    config.exe_name, expected_exe, staged_exe_hash
                ));
            } else {
                log.error(
                    "SHA-256 verification FAILED in staging! Aborting update without modifying the existing installation.",
                );
                cleanup_staging_dir(&staging_dir, log);
                bail!(
                    "SHA-256 mismatch for '{}' (expected {}, got {}); existing installation left untouched",
                    config.exe_name,
                    expected_exe,
                    staged_exe_hash
                );
            }
        }
    } else {
        let staged_exe_hash = match compute_file_sha256(&staged_exe) {
            Ok(hash) => hash,
            Err(err) => {
                cleanup_staging_dir(&staging_dir, log);
                return Err(err).context("failed to hash staged executable");
            }
        };
        log.warn(&format!(
            "No expected SHA-256 manifest for '{}'; staged binary SHA-256 is {}. Proceeding because --force-replace is enabled.",
            config.exe_name, staged_exe_hash
        ));
    }

    let mut files_to_install = extracted.relative_files.clone();
    let staged_updater = extracted.payload_root.join(UPDATER_EXE_NAME);
    if staged_updater.is_file() {
        if expected_updater_hash.is_none()
            && let Some(updater_checksum_url) = config.updater_checksum_url.as_deref()
        {
            log.info(&format!(
                "Fetching official updater SHA-256 checksum from {updater_checksum_url}"
            ));
            match source.fetch_checksum_text(updater_checksum_url, &user_agent) {
                Ok(raw) => match parse_sha256_manifest(&raw) {
                    Ok(parsed) => {
                        expected_updater_hash = parsed
                            .bare_or_named_hash_for(UPDATER_EXE_NAME)
                            .map(ToOwned::to_owned);
                    }
                    Err(err) => {
                        log.warn(&format!(
                            "Could not parse {UPDATER_EXE_NAME}.sha256 ({err})."
                        ));
                    }
                },
                Err(err) => {
                    log.warn(&format!(
                        "Could not fetch {UPDATER_EXE_NAME}.sha256 ({err})."
                    ));
                }
            }
        }
        if let Some(expected_upd) = expected_updater_hash.as_deref() {
            let (upd_ok, actual_upd) = match verify_file_sha256(&staged_updater, expected_upd) {
                Ok(res) => res,
                Err(err) => {
                    cleanup_staging_dir(&staging_dir, log);
                    return Err(err).context("failed to hash staged updater executable");
                }
            };
            log.info(&format!(
                "Staged {UPDATER_EXE_NAME} SHA-256 — expected: {expected_upd}, actual: {actual_upd}"
            ));
            if !upd_ok {
                if config.force_replace {
                    log.warn(&format!(
                        "SHA-256 mismatch for staged '{UPDATER_EXE_NAME}' (expected {expected_upd}, got {actual_upd}); continuing because --force-replace is enabled."
                    ));
                } else {
                    log.error(&format!(
                        "SHA-256 verification FAILED for staged {UPDATER_EXE_NAME}! Aborting update."
                    ));
                    cleanup_staging_dir(&staging_dir, log);
                    bail!(
                        "SHA-256 mismatch for '{UPDATER_EXE_NAME}' (expected {expected_upd}, got {actual_upd}); existing installation left untouched"
                    );
                }
            }
        } else if config.force_replace {
            let actual_upd = match compute_file_sha256(&staged_updater) {
                Ok(hash) => hash,
                Err(err) => {
                    cleanup_staging_dir(&staging_dir, log);
                    return Err(err).context("failed to hash staged updater executable");
                }
            };
            log.warn(&format!(
                "No SHA-256 checksum available for {UPDATER_EXE_NAME} (staged SHA-256: {actual_upd}); force-replacing anyway because --force-replace is enabled."
            ));
        } else {
            log.warn(&format!(
                "No SHA-256 checksum available for {UPDATER_EXE_NAME}; skipping unauthenticated updater binary replacement."
            ));
            files_to_install.retain(|rel| {
                !(rel.components().count() == 1
                    && rel
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case(UPDATER_EXE_NAME)))
            });
        }
    }
    if config.force_replace {
        log.warn("Pre-install staging check completed in FORCE REPLACE mode.");
    } else {
        log.info("Pre-install staging SHA-256 verification PASSED.");
    }

    // Step 5: Terminate running main app instances in `install_dir`.
    let target_exe = install_dir.join(&config.exe_name);
    log.info(&format!(
        "Step 5/8: Closing any running instances of '{}'",
        target_exe.display()
    ));
    terminate_main_app_instances(&target_exe, config.parent_pid, log);

    // Step 6: Back up the existing executable and replace files with a full rollback journal.
    let backup_exe = install_dir.join(format!("{}.bak", config.exe_name));
    let backup_dir = staging_dir.join("rollback_backups");
    log.info(&format!(
        "Step 6/8: Backing up existing executable to '{}' and installing extracted files...",
        backup_exe.display()
    ));
    let had_backup = match backup_existing_executable(&target_exe, &backup_exe, log) {
        Ok(backed_up) => backed_up,
        Err(err) => {
            cleanup_staging_dir(&staging_dir, log);
            return Err(err);
        }
    };

    let mut journal = RollbackJournal::new();
    if had_backup {
        journal.record_replaced(target_exe.clone(), backup_exe.clone());
    }

    if let Err(err) = install_extracted_files(
        &extracted.payload_root,
        &files_to_install,
        install_dir,
        &config.exe_name,
        &backup_dir,
        config.force_replace,
        &mut journal,
        log,
    ) {
        log.error(&format!(
            "Failed while copying extracted files into install directory: {err:#}"
        ));
        journal.rollback_all(log);
        cleanup_staging_dir(&staging_dir, log);
        if !config.skip_relaunch && target_exe.is_file() {
            relaunch_main_app(&target_exe, install_dir, log);
        }
        return Err(err);
    }

    // Step 7: Defense-in-depth post-install SHA-256 verification on the final installed executable.
    log.info(&format!(
        "Step 7/8: Verifying SHA-256 hash of installed '{}'",
        target_exe.display()
    ));
    let actual_hash = match compute_file_sha256(&target_exe) {
        Ok(hash) => hash,
        Err(err) => {
            log.error(&format!("Failed to hash replaced binary: {err:#}"));
            journal.rollback_all(log);
            cleanup_staging_dir(&staging_dir, log);
            if !config.skip_relaunch && target_exe.is_file() {
                relaunch_main_app(&target_exe, install_dir, log);
            }
            return Err(err);
        }
    };

    if let Some(expected_exe) = expected_exe_hash.as_deref() {
        let hash_matches = hashes_match(&actual_hash, expected_exe);
        log.info(&format!(
            "Installed SHA-256 comparison — expected: {}, actual: {}",
            expected_exe, actual_hash
        ));

        if !hash_matches {
            if config.force_replace {
                log.warn(&format!(
                    "Post-install SHA-256 differs from manifest (expected {}, actual {}); keeping replaced files because --force-replace is enabled.",
                    expected_exe, actual_hash
                ));
            } else {
                log.error(
                    "Post-install SHA-256 verification FAILED! Rolling back all modified files...",
                );
                journal.rollback_all(log);
                cleanup_staging_dir(&staging_dir, log);
                if !config.skip_relaunch && target_exe.is_file() {
                    relaunch_main_app(&target_exe, install_dir, log);
                }
                bail!(
                    "SHA-256 mismatch for '{}' after install (expected {}, got {}); previous files were restored",
                    config.exe_name,
                    expected_exe,
                    actual_hash
                );
            }
        } else {
            log.info("SHA-256 verification PASSED.");
        }
    } else {
        log.warn(&format!(
            "Installed '{}' SHA-256 is {} (manifest unavailable; force-replace completed).",
            config.exe_name, actual_hash
        ));
    }

    // Deliver formatted release notes so the relaunched app opens the "New Updates" tab.
    if let Some(notes_dest) = config.release_notes_dest.as_deref() {
        let formatted_notes = format_release_notes_tab(&update_info);
        if let Some(parent) = notes_dest.parent() {
            let _ = fs::create_dir_all(parent);
        }
        match fs::write(notes_dest, formatted_notes) {
            Ok(()) => log.info(&format!(
                "Saved release notes for next launch to '{}'",
                notes_dest.display()
            )),
            Err(err) => log.warn(&format!(
                "Could not write pending release notes to '{}': {err}",
                notes_dest.display()
            )),
        }
    }

    // Step 8: Cleanup backup and temporary staging files, then relaunch OxidePad.
    log.info("Step 8/8: Performing post-update cleanup...");
    if had_backup && backup_exe.exists() {
        match fs::remove_file(&backup_exe) {
            Ok(()) => log.info(&format!("Removed backup file '{}'", backup_exe.display())),
            Err(err) => log.warn(&format!(
                "Could not remove backup file '{}': {err}",
                backup_exe.display()
            )),
        }
    }
    cleanup_staging_dir(&staging_dir, log);
    cleanup_stale_old_updater(install_dir, log);

    if !config.skip_relaunch {
        relaunch_main_app(&target_exe, install_dir, log);
    } else {
        log.info("Skipping relaunch (--skip-relaunch was specified).");
    }

    Ok(UpdateRunOutcome::Updated {
        from_version: update_info.current_version,
        to_version: update_info.latest_version,
        verified_sha256: actual_hash,
    })
}

fn backup_existing_executable(
    target_exe: &Path,
    backup_exe: &Path,
    log: &mut UpdateLogger,
) -> Result<bool> {
    if !target_exe.exists() {
        log.warn(&format!(
            "No existing executable found at '{}'; skipping backup.",
            target_exe.display()
        ));
        return Ok(false);
    }

    if backup_exe.exists() {
        let _ = fs::remove_file(backup_exe);
    }

    // Retry briefly in case Windows or AV is still releasing handles right after process exit.
    let mut last_err = None;
    for attempt in 1..=15 {
        match fs::rename(target_exe, backup_exe) {
            Ok(()) => {
                log.info(&format!(
                    "Backed up '{}' -> '{}' (attempt {attempt})",
                    target_exe.display(),
                    backup_exe.display()
                ));
                return Ok(true);
            }
            Err(err) => {
                last_err = Some(err);
                thread::sleep(Duration::from_millis(200));
            }
        }
    }

    let err = last_err.expect("retry loop ran at least once");
    bail!(
        "failed to back up '{}' to '{}' (file may still be locked): {err}",
        target_exe.display(),
        backup_exe.display()
    );
}

fn restore_backup_executable(backup_exe: &Path, target_exe: &Path, log: &mut UpdateLogger) {
    if !backup_exe.exists() {
        log.error(&format!(
            "Cannot restore backup: '{}' does not exist.",
            backup_exe.display()
        ));
        return;
    }

    if target_exe.exists() {
        let _ = fs::remove_file(target_exe);
    }

    for attempt in 1..=10 {
        match fs::rename(backup_exe, target_exe) {
            Ok(()) => {
                log.info(&format!(
                    "Restored previous executable '{}' -> '{}' (attempt {attempt})",
                    backup_exe.display(),
                    target_exe.display()
                ));
                return;
            }
            Err(_) if attempt < 10 => {
                thread::sleep(Duration::from_millis(150));
            }
            Err(err) => {
                // Fallback to copy if rename fails for any reason.
                match fs::copy(backup_exe, target_exe) {
                    Ok(_) => {
                        let _ = fs::remove_file(backup_exe);
                        log.info(&format!(
                            "Restored previous executable via copy '{}' -> '{}'",
                            backup_exe.display(),
                            target_exe.display()
                        ));
                    }
                    Err(copy_err) => {
                        log.error(&format!(
                            "CRITICAL: failed to restore backup '{}' -> '{}': rename={err}, copy={copy_err}",
                            backup_exe.display(),
                            target_exe.display()
                        ));
                    }
                }
            }
        }
    }
}

enum RollbackEntry {
    Replaced { target: PathBuf, backup: PathBuf },
    Created { target: PathBuf },
}

/// Tracks every file overwritten or created during installation so a failure at any step
/// can atomically restore the entire installation folder to its pre-update state.
struct RollbackJournal {
    entries: Vec<RollbackEntry>,
}

impl RollbackJournal {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    fn record_replaced(&mut self, target: PathBuf, backup: PathBuf) {
        self.entries.push(RollbackEntry::Replaced { target, backup });
    }

    fn record_created(&mut self, target: PathBuf) {
        self.entries.push(RollbackEntry::Created { target });
    }

    fn rollback_all(&mut self, log: &mut UpdateLogger) {
        for entry in self.entries.drain(..).rev() {
            match entry {
                RollbackEntry::Replaced { target, backup } => {
                    restore_backup_executable(&backup, &target, log);
                }
                RollbackEntry::Created { target } => {
                    if target.exists() {
                        match fs::remove_file(&target) {
                            Ok(()) => log.info(&format!(
                                "Rollback removed newly created file '{}'",
                                target.display()
                            )),
                            Err(err) => log.warn(&format!(
                                "Rollback could not remove newly created file '{}': {err}",
                                target.display()
                            )),
                        }
                    }
                }
            }
        }
    }
}

fn copy_file_with_retries(src: &Path, dst: &Path) -> Result<()> {
    let mut last_err = None;
    for attempt in 1..=5 {
        match fs::copy(src, dst) {
            Ok(_) => return Ok(()),
            Err(err) => {
                last_err = Some(err);
                if attempt < 5 {
                    thread::sleep(Duration::from_millis(150));
                }
            }
        }
    }
    let err = last_err.expect("retry loop ran at least once");
    Err(err).with_context(|| {
        format!(
            "failed to install '{}' -> '{}'",
            src.display(),
            dst.display()
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn install_extracted_files(
    payload_root: &Path,
    relative_files: &[PathBuf],
    install_dir: &Path,
    main_exe_name: &str,
    backup_dir: &Path,
    force_replace: bool,
    journal: &mut RollbackJournal,
    log: &mut UpdateLogger,
) -> Result<()> {
    let canonical_install =
        strip_windows_verbatim_prefix(fs::canonicalize(install_dir).unwrap_or_else(|_| {
            install_dir.to_path_buf()
        }));

    for rel_path in relative_files {
        let src_path = payload_root.join(rel_path);
        let dst_path = canonical_install.join(rel_path);

        if !dst_path.starts_with(&canonical_install) {
            bail!(
                "refusing to write extracted file outside install directory: '{}'",
                dst_path.display()
            );
        }

        if let Some(parent) = dst_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let is_root_single = rel_path.components().count() == 1;
        let is_main_exe = is_root_single
            && rel_path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(main_exe_name));

        // Handle self-updating `oxidepadupdater.exe`: Windows allows renaming a running .exe
        // in place so the new version can be written to the original filename cleanly.
        let is_updater_self = is_root_single
            && rel_path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(UPDATER_EXE_NAME));

        if is_updater_self && dst_path.exists() {
            let old_updater_path = canonical_install.join(UPDATER_OLD_EXE_NAME);
            let _ = fs::remove_file(&old_updater_path);
            match fs::rename(&dst_path, &old_updater_path) {
                Ok(()) => {
                    log.info(&format!(
                        "Moved running updater aside: '{}' -> '{}'",
                        dst_path.display(),
                        old_updater_path.display()
                    ));
                    journal.record_replaced(dst_path.clone(), old_updater_path);
                }
                Err(err) => {
                    log.warn(&format!(
                        "Could not move existing {} aside ({err}); skipping self-replacement of updater binary.",
                        UPDATER_EXE_NAME
                    ));
                    continue;
                }
            }
        } else if !is_main_exe {
            if dst_path.exists() {
                let plugin_backup = backup_dir.join(rel_path);
                if let Some(parent) = plugin_backup.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(&dst_path, &plugin_backup).with_context(|| {
                    format!(
                        "failed to back up existing file '{}' before replacement",
                        dst_path.display()
                    )
                })?;
                journal.record_replaced(dst_path.clone(), plugin_backup);
            } else {
                journal.record_created(dst_path.clone());
            }
        } else if !dst_path.exists() {
            // Only record main exe as created if there wasn't already a backup entry for it.
            let already_backed_up = journal.entries.iter().any(|e| {
                matches!(e, RollbackEntry::Replaced { target, .. } if target == &dst_path)
            });
            if !already_backed_up {
                journal.record_created(dst_path.clone());
            }
        }

        if let Err(copy_err) = copy_file_with_retries(&src_path, &dst_path) {
            if force_replace && dst_path.exists() {
                let mut displaced_os = dst_path.as_os_str().to_os_string();
                displaced_os.push(".old");
                let displaced_path = PathBuf::from(displaced_os);
                let _ = fs::remove_file(&displaced_path);
                if fs::rename(&dst_path, &displaced_path).is_ok() {
                    log.warn(&format!(
                        "Moved locked target '{}' aside to '{}' for force replacement.",
                        dst_path.display(),
                        displaced_path.display()
                    ));
                    journal.record_replaced(dst_path.clone(), displaced_path);
                    copy_file_with_retries(&src_path, &dst_path)?;
                } else {
                    return Err(copy_err);
                }
            } else {
                return Err(copy_err);
            }
        }
        log.info(&format!("Installed '{}'", rel_path.display()));
    }

    Ok(())
}

fn cleanup_staging_dir(staging_dir: &Path, log: &mut UpdateLogger) {
    if !staging_dir.exists() {
        return;
    }
    match fs::remove_dir_all(staging_dir) {
        Ok(()) => log.info(&format!(
            "Removed temporary staging directory '{}'",
            staging_dir.display()
        )),
        Err(err) => log.warn(&format!(
            "Could not fully remove staging directory '{}': {err}",
            staging_dir.display()
        )),
    }
}

fn cleanup_stale_old_updater(install_dir: &Path, log: &mut UpdateLogger) {
    let old_path = install_dir.join(UPDATER_OLD_EXE_NAME);
    if !old_path.exists() {
        return;
    }
    if fs::remove_file(&old_path).is_ok() {
        log.info(&format!(
            "Removed stale updater backup '{}'",
            old_path.display()
        ));
    }
}

fn relaunch_main_app(target_exe: &Path, install_dir: &Path, log: &mut UpdateLogger) {
    log.info(&format!("Relaunching '{}'", target_exe.display()));
    let mut cmd = Command::new(target_exe);
    cmd.current_dir(install_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    match cmd.spawn() {
        Ok(child) => log.info(&format!(
            "Relaunched '{}' (PID {})",
            target_exe.display(),
            child.id()
        )),
        Err(err) => log.warn(&format!(
            "Failed to relaunch '{}': {err}",
            target_exe.display()
        )),
    }
}

#[cfg(target_os = "windows")]
fn terminate_main_app_instances(
    target_exe: &Path,
    parent_pid: Option<u32>,
    log: &mut UpdateLogger,
) {
    win32_proc::close_and_terminate_matching_instances(target_exe, parent_pid, log);
}

#[cfg(not(target_os = "windows"))]
fn terminate_main_app_instances(
    _target_exe: &Path,
    _parent_pid: Option<u32>,
    log: &mut UpdateLogger,
) {
    log.info("Skipping Windows process termination on non-Windows platform.");
}

#[cfg(target_os = "windows")]
mod win32_proc {
    use std::ffi::c_void;
    use std::path::Path;
    use std::thread;
    use std::time::{Duration, Instant};

    use super::UpdateLogger;
    use crate::updater::installer::strip_windows_verbatim_prefix;

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const PROCESS_TERMINATE: u32 = 0x0001;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WM_CLOSE: u32 = 0x0010;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    const MAX_PATH: usize = 260;
    const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;

    #[repr(C)]
    #[allow(non_snake_case)]
    struct ProcessEntry32W {
        dwSize: u32,
        cntUsage: u32,
        th32ProcessID: u32,
        th32DefaultHeapID: usize,
        th32ModuleID: u32,
        cntThreads: u32,
        th32ParentProcessID: u32,
        pcPriClassBase: i32,
        dwFlags: u32,
        szExeFile: [u16; MAX_PATH],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
        fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_process_id: u32,
        ) -> *mut c_void;
        fn QueryFullProcessImageNameW(
            h_process: *mut c_void,
            dw_flags: u32,
            lp_exe_name: *mut u16,
            lpdw_size: *mut u32,
        ) -> i32;
        fn TerminateProcess(h_process: *mut c_void, u_exit_code: u32) -> i32;
        fn WaitForSingleObject(h_handle: *mut c_void, dw_milliseconds: u32) -> u32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(
            lp_enum_func: unsafe extern "system" fn(*mut c_void, isize) -> i32,
            l_param: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(h_wnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
        fn PostMessageW(h_wnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> i32;
    }

    struct WinHandle(*mut c_void);

    impl WinHandle {
        fn new(raw: *mut c_void) -> Option<Self> {
            if raw.is_null() || raw == INVALID_HANDLE_VALUE {
                None
            } else {
                Some(Self(raw))
            }
        }

        fn as_raw(&self) -> *mut c_void {
            self.0
        }
    }

    impl Drop for WinHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    unsafe extern "system" fn enum_windows_close_cb(hwnd: *mut c_void, l_param: isize) -> i32 {
        let target_pids = unsafe { &*(l_param as *const Vec<u32>) };
        let mut window_pid: u32 = 0;
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, &mut window_pid);
        }
        if window_pid != 0 && target_pids.contains(&window_pid) {
            unsafe {
                let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
        }
        1
    }

    fn normalize_win_path(path: &Path) -> String {
        let stripped = strip_windows_verbatim_prefix(path.to_path_buf());
        stripped
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    }

    fn query_handle_image_path(handle: *mut c_void) -> Option<String> {
        // Use a 1 KiB stack buffer for typical paths and fall back to 32 KiB only for long paths.
        let mut stack_buf = [0u16; 512];
        let mut len = stack_buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(handle, 0, stack_buf.as_mut_ptr(), &mut len)
        };
        if ok != 0 && len > 0 && (len as usize) <= stack_buf.len() {
            let raw = String::from_utf16_lossy(&stack_buf[..len as usize]);
            return Some(normalize_win_path(Path::new(&raw)));
        }
        if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
            return None;
        }

        let mut heap_buf = vec![0u16; 32_768];
        let mut heap_len = heap_buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(handle, 0, heap_buf.as_mut_ptr(), &mut heap_len)
        };
        if ok == 0 || heap_len == 0 || (heap_len as usize) > heap_buf.len() {
            return None;
        }
        let raw = String::from_utf16_lossy(&heap_buf[..heap_len as usize]);
        Some(normalize_win_path(Path::new(&raw)))
    }

    fn query_process_image_path(pid: u32) -> Option<String> {
        let handle = WinHandle::new(unsafe {
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
        })?;
        query_handle_image_path(handle.as_raw())
    }

    fn find_matching_pids(target_exe_normalized: &str, exe_name_lower: &str) -> Vec<u32> {
        let my_pid = std::process::id();
        let Some(snapshot) = WinHandle::new(unsafe {
            CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
        }) else {
            return Vec::new();
        };

        let mut entry = ProcessEntry32W {
            dwSize: std::mem::size_of::<ProcessEntry32W>() as u32,
            cntUsage: 0,
            th32ProcessID: 0,
            th32DefaultHeapID: 0,
            th32ModuleID: 0,
            cntThreads: 0,
            th32ParentProcessID: 0,
            pcPriClassBase: 0,
            dwFlags: 0,
            szExeFile: [0; MAX_PATH],
        };

        let mut matched = Vec::new();
        let mut has_entry = unsafe { Process32FirstW(snapshot.as_raw(), &mut entry) } != 0;
        while has_entry {
            let pid = entry.th32ProcessID;
            if pid != 0 && pid != my_pid {
                let nul_pos = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..nul_pos]);
                if name.eq_ignore_ascii_case(exe_name_lower)
                    && let Some(full_path) = query_process_image_path(pid)
                    && full_path == target_exe_normalized
                {
                    matched.push(pid);
                }
            }
            has_entry = unsafe { Process32NextW(snapshot.as_raw(), &mut entry) } != 0;
        }
        matched
    }

    fn is_process_alive(pid: u32) -> bool {
        let Some(handle) = WinHandle::new(unsafe { OpenProcess(SYNCHRONIZE, 0, pid) }) else {
            return false;
        };
        unsafe { WaitForSingleObject(handle.as_raw(), 0) == WAIT_TIMEOUT }
    }

    pub(super) fn close_and_terminate_matching_instances(
        target_exe: &Path,
        parent_pid: Option<u32>,
        log: &mut UpdateLogger,
    ) {
        let target_norm = normalize_win_path(target_exe);
        let exe_name_lower = target_exe
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("oxidepad.exe")
            .to_ascii_lowercase();

        let mut pids = find_matching_pids(&target_norm, &exe_name_lower);
        if let Some(ppid) = parent_pid
            && ppid != 0
            && ppid != std::process::id()
            && !pids.contains(&ppid)
            && is_process_alive(ppid)
            && query_process_image_path(ppid).as_deref() == Some(target_norm.as_str())
        {
            pids.push(ppid);
        }

        if pids.is_empty() {
            log.info("No running instances of OxidePad found in target install directory.");
            return;
        }

        log.info(&format!(
            "Requesting graceful shutdown (WM_CLOSE) for PID(s): {:?}",
            pids
        ));
        unsafe {
            let _ = EnumWindows(enum_windows_close_cb, (&pids as *const Vec<u32>) as isize);
        }

        // Wait up to 6 seconds for graceful exit and autosave-on-close.
        let grace_deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < grace_deadline {
            let remaining = find_matching_pids(&target_norm, &exe_name_lower);
            if remaining.is_empty() {
                log.info("All running OxidePad instances exited gracefully.");
                return;
            }
            thread::sleep(Duration::from_millis(150));
        }

        // Force-terminate any remaining OxidePad instance still locking the executable.
        let remaining = find_matching_pids(&target_norm, &exe_name_lower);
        for pid in remaining {
            log.warn(&format!(
                "PID {pid} did not exit within grace period; terminating process..."
            ));
            if let Some(handle) = WinHandle::new(unsafe {
                OpenProcess(
                    PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE,
                    0,
                    pid,
                )
            }) {
                // Re-verify the opened process handle's image path right before termination
                // to guard against PID reuse races.
                if query_handle_image_path(handle.as_raw()).as_deref() != Some(target_norm.as_str())
                {
                    log.warn(&format!(
                        "Skipping termination of PID {pid}: executable path no longer matches target."
                    ));
                    continue;
                }
                let terminated = unsafe { TerminateProcess(handle.as_raw(), 1) };
                if terminated != 0 {
                    unsafe {
                        let _ = WaitForSingleObject(handle.as_raw(), 5_000);
                    }
                    log.info(&format!("Terminated PID {pid}."));
                } else {
                    let err = std::io::Error::last_os_error();
                    log.warn(&format!("Failed to terminate PID {pid}: {err}"));
                }
            }
        }
    }
}
