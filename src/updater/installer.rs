use std::collections::hash_map::RandomState;
use std::fs::{self, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

use crate::updater::runner::{UPDATER_EXE_NAME, UPDATER_OLD_EXE_NAME};
use crate::updater::zip_extract::validate_zip_archive;

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Resolves the exact installation directory and executable filename of the currently running app.
/// Extraction is strictly confined to this directory (never the current working directory).
pub fn resolve_current_install_target() -> Result<(PathBuf, String)> {
    let exe_path = std::env::current_exe().context("failed to determine current executable path")?;
    let exe_path = fs::canonicalize(&exe_path).unwrap_or(exe_path);
    let exe_path = strip_windows_verbatim_prefix(exe_path);

    let install_dir = exe_path
        .parent()
        .filter(|dir| dir.is_dir())
        .map(Path::to_path_buf)
        .context("could not determine executable installation directory")?;

    let exe_name = exe_path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map(ToOwned::to_owned)
        .context("could not determine executable filename")?;

    Ok((install_dir, exe_name))
}

/// Strips Windows extended-length verbatim path prefixes (`\\?\` / `\\?\UNC\`) for clean display
/// and Win32 API path comparisons.
pub fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(raw) = path.to_str()
            && let Some(stripped) = raw.strip_prefix(r"\\?\")
        {
            if let Some(unc) = stripped.strip_prefix("UNC\\") {
                return PathBuf::from(format!(r"\\{unc}"));
            }
            return PathBuf::from(stripped);
        }
    }
    path
}

/// Verifies the app's installation directory is writable before starting an update.
pub fn verify_dir_writable(dir: &Path) -> Result<()> {
    if !dir.is_dir() {
        bail!("installation directory '{}' does not exist", dir.display());
    }
    let counter = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
    let probe = dir.join(format!(
        ".oxidepad_update_write_test_{}_{}",
        std::process::id(),
        counter
    ));
    let created = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .with_context(|| {
            format!(
                "cannot write to installation folder '{}'; try running as administrator or updating manually",
                dir.display()
            )
        })?;
    drop(created);
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// Creates a unique, non-predictable temporary staging folder under the system temp directory
/// using `fs::create_dir` (refusing pre-existing junctions/symlinks).
pub fn create_staging_dir() -> Result<PathBuf> {
    let temp_root = std::env::temp_dir();
    let pid = std::process::id();

    for _ in 0..32 {
        let epoch_nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let counter = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u32(pid);
        hasher.write_u128(epoch_nanos);
        hasher.write_u64(counter);
        let nonce = hasher.finish();

        let dir = temp_root.join(format!("oxidepad-update-{pid}-{nonce:016x}"));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed to create staging folder '{}'", dir.display())
                });
            }
        }
    }

    bail!("failed to allocate unique temporary staging directory")
}

/// Checks whether a single ZIP entry path is safe to extract strictly inside the target directory.
pub fn is_safe_archive_entry_path(raw_name: &str) -> bool {
    if raw_name.is_empty()
        || raw_name.contains('\0')
        || raw_name.starts_with('/')
        || raw_name.starts_with('\\')
        || raw_name.contains(':')
    {
        return false;
    }

    let normalized = raw_name.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() {
        return false;
    }

    for segment in trimmed.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.ends_with('.')
            || segment.ends_with(' ')
            || segment
                .chars()
                .any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
            || is_windows_reserved_device_name(segment)
        {
            return false;
        }
    }
    true
}

fn is_windows_reserved_device_name(segment: &str) -> bool {
    let base = segment.split('.').next().unwrap_or(segment);
    matches!(
        base.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Validates a downloaded ZIP archive's structure and Central Directory:
/// - Confirms ZIP local header and End of Central Directory signatures.
/// - Blocks Zip Slip (`..`, absolute paths, drive prefixes, NUL bytes, symlinks).
/// - Enforces entry count and cumulative uncompressed size limits (zip-bomb protection).
/// - Ensures the archive actually contains `expected_exe_name` at root or inside one wrapper folder.
pub fn validate_update_zip(zip_path: &Path, expected_exe_name: &str) -> Result<()> {
    validate_zip_archive(zip_path, expected_exe_name)
}

/// Spawns `oxidepadupdater.exe` located beside the running `oxidepad.exe` to perform SHA-256
/// manifest comparison, download, main-app shutdown, backup, extraction, SHA-256 verification,
/// rollback, cleanup, and relaunch.
pub fn launch_external_updater(
    current_version: &str,
    release_notes_dest: Option<&Path>,
) -> Result<Child> {
    launch_external_updater_with_options(current_version, release_notes_dest, false)
}

/// Spawns `oxidepadupdater.exe` with an optional `--force-replace` recovery flag.
pub fn launch_external_updater_with_options(
    current_version: &str,
    release_notes_dest: Option<&Path>,
    force_replace: bool,
) -> Result<Child> {
    let (install_dir, exe_name) = resolve_current_install_target()?;
    verify_dir_writable(&install_dir)?;

    let updater_exe = install_dir.join(UPDATER_EXE_NAME);
    if !updater_exe.is_file() {
        bail!(
            "{} was not found in '{}'. Please download the latest release manually.",
            UPDATER_EXE_NAME,
            install_dir.display()
        );
    }

    let mut cmd = Command::new(&updater_exe);
    cmd.current_dir(&install_dir)
        .arg("--install-dir")
        .arg(&install_dir)
        .arg("--current-version")
        .arg(current_version)
        .arg("--exe-name")
        .arg(&exe_name)
        .arg("--parent-pid")
        .arg(std::process::id().to_string());

    if let Some(dest) = release_notes_dest {
        cmd.arg("--release-notes-dest").arg(dest);
    }
    if force_replace {
        cmd.arg("--force-replace");
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }

    cmd.spawn().with_context(|| {
        format!(
            "failed to start updater executable '{}'",
            updater_exe.display()
        )
    })
}

/// Removes any leftover `oxidepadupdater.exe.old`, legacy `updateoxidepad.exe.old`,
/// or displaced main executable backup files from a previous self-update.
pub fn cleanup_old_updater_binary() {
    if let Ok((install_dir, exe_name)) = resolve_current_install_target() {
        let exe_bak = format!("{exe_name}.bak");
        let exe_old = format!("{exe_name}.old");
        for stale_name in [
            UPDATER_OLD_EXE_NAME,
            "updateoxidepad.exe.old",
            exe_bak.as_str(),
            exe_old.as_str(),
        ] {
            let old_file = install_dir.join(stale_name);
            if old_file.is_file() {
                let _ = fs::remove_file(old_file);
            }
        }
    }
}
