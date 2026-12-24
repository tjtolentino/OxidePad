use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::storage::current_local_timestamp;
use crate::updater::checksum::{
    GITHUB_CHECKSUM_FILE_URL, parse_sha256_manifest, verify_file_sha256,
};
use crate::updater::http;
use crate::updater::installer::{
    create_staging_dir, strip_windows_verbatim_prefix, verify_dir_writable,
};
use crate::updater::version::{
    LATEST_RELEASE_API_URL, UpdateCheckOutcome, evaluate_release_update, format_release_notes_tab,
    normalize_display_version, parse_version,
};
use crate::updater::zip_extract::extract_update_zip;

pub const UPDATER_EXE_NAME: &str = "UpdateOxidePad.exe";
pub const UPDATER_LOG_FILE_NAME: &str = "UpdateOxidePad.log";
pub const UPDATER_OLD_EXE_NAME: &str = "UpdateOxidePad.exe.old";
pub const DEFAULT_MAIN_EXE_NAME: &str = "oxidepad.exe";

/// Configuration passed into the standalone `UpdateOxidePad` workflow.
#[derive(Debug, Clone)]
pub struct UpdateConfig {
    pub install_dir: PathBuf,
    pub current_version: String,
    pub exe_name: String,
    pub parent_pid: Option<u32>,
    pub release_notes_dest: Option<PathBuf>,
    pub skip_relaunch: bool,
    pub release_api_url: String,
    pub checksum_url: String,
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
            release_api_url: LATEST_RELEASE_API_URL.to_owned(),
            checksum_url: GITHUB_CHECKSUM_FILE_URL.to_owned(),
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

/// Append-only, immediately flushed logger that writes every update step to `UpdateOxidePad.log`.
pub struct UpdateLogger {
    path: PathBuf,
    file: Option<File>,
}

impl UpdateLogger {
    pub fn open(log_path: PathBuf) -> Self {
        if let Some(parent) = log_path.parent() {
            let _ = fs::create_dir_all(parent);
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

/// Runs the complete `UpdateOxidePad` workflow:
/// 1. Verify latest version on GitHub against `current_version`.
/// 2. Fetch and validate `oxidepad.exe.sha256` from GitHub.
/// 3. Download and safely extract the release `.zip` into a temporary staging folder.
/// 4. Terminate running `oxidepad.exe` instances in the same install folder.
/// 5. Back up the existing `oxidepad.exe` to `oxidepad.exe.bak`.
/// 6. Copy extracted files into `install_dir`.
/// 7. Verify the SHA-256 hash of the replaced `oxidepad.exe`; restore the backup on mismatch.
/// 8. Write release notes (if requested), clean up backup + staging files, and relaunch.
pub fn run_update_workflow(
    config: &UpdateConfig,
    source: &dyn UpdateSource,
) -> Result<UpdateRunOutcome> {
    let install_dir = strip_windows_verbatim_prefix(
        fs::canonicalize(&config.install_dir).unwrap_or_else(|_| config.install_dir.clone()),
    );
    let log_path = install_dir.join(UPDATER_LOG_FILE_NAME);
    let mut log = UpdateLogger::open(log_path);

    log.info("============================================================");
    log.info(&format!(
        "UpdateOxidePad started (current_version={}, install_dir='{}', target_exe='{}', parent_pid={:?})",
        config.current_version,
        install_dir.display(),
        config.exe_name,
        config.parent_pid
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
        "UpdateOxidePad/{}",
        normalize_display_version(&config.current_version)
    );

    // Step 1: Verify the latest release version from GitHub.
    log.info(&format!(
        "Step 1/8: Checking latest release metadata from {}",
        config.release_api_url
    ));
    let release_json = source
        .fetch_release_json(&config.release_api_url, &user_agent)
        .context("failed to fetch GitHub latest release metadata")?;

    let update_info = match evaluate_release_update(&release_json, &config.current_version)? {
        UpdateCheckOutcome::UpdateAvailable(info) => {
            log.info(&format!(
                "Version verified: update available v{} -> v{} (asset: '{}', tag: '{}')",
                info.current_version, info.latest_version, info.asset_name, info.tag_name
            ));
            info
        }
        UpdateCheckOutcome::UpToDate { latest_version } => {
            return Ok(UpdateRunOutcome::Skipped {
                reason: format!(
                    "already up to date (current v{}, latest v{})",
                    normalize_display_version(&config.current_version),
                    latest_version
                ),
            });
        }
        UpdateCheckOutcome::MissingReleaseAsset { latest_version, .. } => {
            bail!(
                "release v{latest_version} was found on GitHub, but no downloadable .zip asset is attached"
            );
        }
        UpdateCheckOutcome::Unavailable => {
            return Ok(UpdateRunOutcome::Skipped {
                reason: "no publishable release version was found on GitHub".to_owned(),
            });
        }
    };

    // Step 2: Fetch and parse `oxidepad.exe.sha256` before interrupting the running app.
    log.info(&format!(
        "Step 2/8: Fetching official SHA-256 checksum from {}",
        config.checksum_url
    ));
    let checksum_raw = source
        .fetch_checksum_text(&config.checksum_url, &user_agent)
        .context("failed to fetch oxidepad.exe.sha256 from GitHub")?;
    let expected_checksum =
        parse_sha256_manifest(&checksum_raw).context("failed to parse oxidepad.exe.sha256")?;

    if let Some(checksum_ver) = expected_checksum.version.as_deref() {
        let same_version =
            match (parse_version(checksum_ver), parse_version(&update_info.latest_version)) {
                (Some(a), Some(b)) => a == b,
                _ => checksum_ver.eq_ignore_ascii_case(&update_info.latest_version),
            };
        if !same_version {
            bail!(
                "version mismatch between GitHub release (v{}) and oxidepad.exe.sha256 (v{})",
                update_info.latest_version,
                checksum_ver
            );
        }
        log.info(&format!(
            "Checksum manifest verified for version v{checksum_ver} (expected SHA-256: {})",
            expected_checksum.sha256
        ));
    } else {
        log.info(&format!(
            "Checksum manifest loaded (expected SHA-256: {})",
            expected_checksum.sha256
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

    // Step 4: Terminate running main app instances in `install_dir`.
    let target_exe = install_dir.join(&config.exe_name);
    log.info(&format!(
        "Step 4/8: Closing any running instances of '{}'",
        target_exe.display()
    ));
    terminate_main_app_instances(&target_exe, config.parent_pid, log);

    // Step 5: Back up the existing executable.
    let backup_exe = install_dir.join(format!("{}.bak", config.exe_name));
    log.info(&format!(
        "Step 5/8: Backing up existing executable to '{}'",
        backup_exe.display()
    ));
    let had_backup = match backup_existing_executable(&target_exe, &backup_exe, log) {
        Ok(backed_up) => backed_up,
        Err(err) => {
            cleanup_staging_dir(&staging_dir, log);
            return Err(err);
        }
    };

    // Step 6: Copy extracted files into `install_dir`.
    log.info(&format!(
        "Step 6/8: Replacing files in '{}'",
        install_dir.display()
    ));
    if let Err(err) = install_extracted_files(
        &extracted.payload_root,
        &extracted.relative_files,
        install_dir,
        log,
    ) {
        log.error(&format!(
            "Failed while copying extracted files into install directory: {err:#}"
        ));
        if had_backup {
            restore_backup_executable(&backup_exe, &target_exe, log);
        }
        cleanup_staging_dir(&staging_dir, log);
        if !config.skip_relaunch && target_exe.is_file() {
            relaunch_main_app(&target_exe, install_dir, log);
        }
        return Err(err);
    }

    // Step 7: Verify SHA-256 hash of the newly installed `oxidepad.exe`.
    log.info(&format!(
        "Step 7/8: Verifying SHA-256 hash of '{}'",
        target_exe.display()
    ));
    let (hash_matches, actual_hash) = match verify_file_sha256(&target_exe, &expected_checksum.sha256)
    {
        Ok(res) => res,
        Err(err) => {
            log.error(&format!("Failed to hash replaced binary: {err:#}"));
            if had_backup {
                restore_backup_executable(&backup_exe, &target_exe, log);
            }
            cleanup_staging_dir(&staging_dir, log);
            if !config.skip_relaunch && target_exe.is_file() {
                relaunch_main_app(&target_exe, install_dir, log);
            }
            return Err(err);
        }
    };

    log.info(&format!(
        "SHA-256 comparison — expected: {}, actual: {}",
        expected_checksum.sha256, actual_hash
    ));

    if !hash_matches {
        log.error(
            "SHA-256 verification FAILED! The extracted executable does not match oxidepad.exe.sha256.",
        );
        if had_backup {
            restore_backup_executable(&backup_exe, &target_exe, log);
        } else {
            let _ = fs::remove_file(&target_exe);
        }
        cleanup_staging_dir(&staging_dir, log);
        if !config.skip_relaunch && target_exe.is_file() {
            relaunch_main_app(&target_exe, install_dir, log);
        }
        bail!(
            "SHA-256 mismatch for '{}' (expected {}, got {}); previous binary was restored",
            config.exe_name,
            expected_checksum.sha256,
            actual_hash
        );
    }
    log.info("SHA-256 verification PASSED.");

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

fn install_extracted_files(
    payload_root: &Path,
    relative_files: &[PathBuf],
    install_dir: &Path,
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

        // Handle self-updating `UpdateOxidePad.exe`: Windows allows renaming a running .exe
        // in place so the new version can be written to the original filename cleanly.
        let is_updater_self = rel_path.components().count() == 1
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
                }
                Err(err) => {
                    log.warn(&format!(
                        "Could not move existing {} aside ({err}); skipping self-replacement of updater binary.",
                        UPDATER_EXE_NAME
                    ));
                    continue;
                }
            }
        }

        fs::copy(&src_path, &dst_path).with_context(|| {
            format!(
                "failed to install '{}' -> '{}'",
                src_path.display(),
                dst_path.display()
            )
        })?;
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

    fn query_process_image_path(pid: u32) -> Option<String> {
        let handle = WinHandle::new(unsafe {
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
        })?;
        let mut buf = vec![0u16; 32_768];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(handle.as_raw(), 0, buf.as_mut_ptr(), &mut len)
        };
        if ok == 0 || len == 0 {
            return None;
        }
        let raw = String::from_utf16_lossy(&buf[..len as usize]);
        Some(normalize_win_path(Path::new(&raw)))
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
        unsafe { WaitForSingleObject(handle.as_raw(), 0) != 0 }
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
                OpenProcess(PROCESS_TERMINATE | SYNCHRONIZE, 0, pid)
            }) {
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
