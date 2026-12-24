use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

const ZIP_LOCAL_FILE_HEADER_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
const ZIP_CENTRAL_DIR_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const ZIP_EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const MAX_ZIP_ENTRIES: usize = 2_000;
const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_EOCD_SEARCH_WINDOW: usize = 65_557;

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Parameterized Windows PowerShell helper script that waits for OxidePad instances in the
/// same install folder to close, safely extracts the archive strictly into that install folder,
/// swaps `oxidepad.exe` with rollback protection, and relaunches the updated app.
pub const WINDOWS_UPDATE_SCRIPT: &str = r#"param(
    [Parameter(Mandatory)]
    [int]$CurrentPid,

    [Parameter(Mandatory)]
    [string]$ZipPath,

    [Parameter(Mandatory)]
    [string]$InstallDir,

    [Parameter(Mandatory)]
    [string]$ExeName,

    [string]$StagingDir = "",

    [string]$ReleaseNotesSource = "",

    [string]$ReleaseNotesDest = "",

    [switch]$SkipRelaunch
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

function Normalize-FullPath {
    param([Parameter(Mandatory)][string]$PathValue)
    return [System.IO.Path]::GetFullPath($PathValue).TrimEnd('\', '/')
}

function Assert-PathInsideDirectory {
    param(
        [Parameter(Mandatory)][string]$CandidatePath,
        [Parameter(Mandatory)][string]$RootDirWithSep
    )
    $resolved = [System.IO.Path]::GetFullPath($CandidatePath)
    if (-not $resolved.StartsWith($RootDirWithSep, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to write outside target directory: '$resolved'"
    }
    return $resolved
}

function Get-RunningInstancesInInstallDir {
    param(
        [Parameter(Mandatory)][string]$TargetExeNormalized,
        [Parameter(Mandatory)][string]$ExeFileName
    )

    $matchingPids = New-Object System.Collections.Generic.List[int]
    $escapedName = $ExeFileName.Replace("'", "''")

    try {
        $cimProcs = Get-CimInstance -ClassName Win32_Process -Filter "Name = '$escapedName'" -ErrorAction Stop
        foreach ($proc in $cimProcs) {
            if ($proc.ProcessId -eq $PID) { continue }
            if ([string]::IsNullOrWhiteSpace($proc.ExecutablePath)) { continue }
            if ((Normalize-FullPath $proc.ExecutablePath).Equals($TargetExeNormalized, [System.StringComparison]::OrdinalIgnoreCase)) {
                $matchingPids.Add([int]$proc.ProcessId)
            }
        }
        return ,$matchingPids.ToArray()
    }
    catch {
        # Fallback if WMI/CIM is unavailable.
        $baseName = [System.IO.Path]::GetFileNameWithoutExtension($ExeFileName)
        foreach ($proc in (Get-Process -Name $baseName -ErrorAction SilentlyContinue)) {
            if ($proc.Id -eq $PID) { continue }
            try {
                $exePath = $proc.MainModule.FileName
                if (-not [string]::IsNullOrWhiteSpace($exePath) -and
                    (Normalize-FullPath $exePath).Equals($TargetExeNormalized, [System.StringComparison]::OrdinalIgnoreCase)) {
                    $matchingPids.Add([int]$proc.Id)
                }
            }
            catch {}
        }
        return ,$matchingPids.ToArray()
    }
}

function Close-RunningInstances {
    param(
        [Parameter(Mandatory)][int]$OriginPid,
        [Parameter(Mandatory)][string]$TargetExeNormalized,
        [Parameter(Mandatory)][string]$ExeFileName
    )

    # 1. Wait for the triggering OxidePad instance to finish saving and exit.
    if ($OriginPid -gt 0 -and $OriginPid -ne $PID) {
        $deadline = (Get-Date).AddSeconds(15)
        while ((Get-Date) -lt $deadline) {
            if (-not (Get-Process -Id $OriginPid -ErrorAction SilentlyContinue)) { break }
            Start-Sleep -Milliseconds 200
        }
        if (Get-Process -Id $OriginPid -ErrorAction SilentlyContinue) {
            Stop-Process -Id $OriginPid -Force -ErrorAction SilentlyContinue
            Start-Sleep -Milliseconds 300
        }
    }

    # 2. Gracefully ask any other OxidePad instances running from the SAME folder to close
    #    so their on-close autosave handlers run before file replacement.
    $otherPids = Get-RunningInstancesInInstallDir -TargetExeNormalized $TargetExeNormalized -ExeFileName $ExeFileName
    foreach ($procId in $otherPids) {
        try {
            $p = Get-Process -Id $procId -ErrorAction Stop
            $null = $p.CloseMainWindow()
        }
        catch {}
    }

    if ($otherPids.Count -gt 0) {
        $graceDeadline = (Get-Date).AddSeconds(4)
        while ((Get-Date) -lt $graceDeadline) {
            $remaining = Get-RunningInstancesInInstallDir -TargetExeNormalized $TargetExeNormalized -ExeFileName $ExeFileName
            if ($remaining.Count -eq 0) { break }
            Start-Sleep -Milliseconds 200
        }

        # 3. Force-close any remaining instance still holding a lock on the executable.
        $remaining = Get-RunningInstancesInInstallDir -TargetExeNormalized $TargetExeNormalized -ExeFileName $ExeFileName
        foreach ($procId in $remaining) {
            Stop-Process -Id $procId -Force -ErrorAction SilentlyContinue
        }

        $forceDeadline = (Get-Date).AddSeconds(5)
        while ((Get-Date) -lt $forceDeadline) {
            $stillAlive = Get-RunningInstancesInInstallDir -TargetExeNormalized $TargetExeNormalized -ExeFileName $ExeFileName
            if ($stillAlive.Count -eq 0) { break }
            Start-Sleep -Milliseconds 200
        }
    }
}

function Invoke-WithRetry {
    param(
        [Parameter(Mandatory)][scriptblock]$Action,
        [int]$MaxAttempts = 15,
        [int]$DelayMs = 400
    )

    for ($attempt = 1; $attempt -le $MaxAttempts; $attempt++) {
        try {
            & $Action
            return
        }
        catch {
            if ($attempt -eq $MaxAttempts) { throw }
            Start-Sleep -Milliseconds $DelayMs
        }
    }
}

$resolvedInstallDir = Normalize-FullPath $InstallDir
$installDirWithSep = $resolvedInstallDir + [System.IO.Path]::DirectorySeparatorChar
$targetExe = Assert-PathInsideDirectory -CandidatePath (Join-Path -Path $resolvedInstallDir -ChildPath $ExeName) -RootDirWithSep $installDirWithSep
$stagingRoot = if ([string]::IsNullOrWhiteSpace($StagingDir)) { "" } else { Normalize-FullPath $StagingDir }
$extractDir = if (-not [string]::IsNullOrEmpty($stagingRoot)) {
    Join-Path -Path $stagingRoot -ChildPath "extracted"
}
else {
    Join-Path -Path ([System.IO.Path]::GetTempPath()) -ChildPath ("oxidepad-extract-" + [Guid]::NewGuid().ToString("N"))
}
$backupExe = "$targetExe.update_bak"

try {
    Close-RunningInstances -OriginPid $CurrentPid -TargetExeNormalized $targetExe -ExeFileName $ExeName

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    New-Item -ItemType Directory -Path $extractDir -Force | Out-Null
    $extractDirWithSep = (Normalize-FullPath $extractDir) + [System.IO.Path]::DirectorySeparatorChar

    $archive = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        foreach ($entry in $archive.Entries) {
            $rawName = $entry.FullName.Replace('/', '\')
            if ([string]::IsNullOrWhiteSpace($rawName)) { continue }
            if ($rawName.StartsWith('\') -or $rawName.Contains(':') -or $rawName.Contains("`0")) {
                throw "Unsafe archive entry path: '$($entry.FullName)'"
            }

            $segments = $rawName.TrimEnd('\').Split('\')
            foreach ($seg in $segments) {
                if ($seg -eq '..') {
                    throw "Archive entry attempts directory traversal: '$($entry.FullName)'"
                }
            }

            $destPath = Assert-PathInsideDirectory -CandidatePath (Join-Path -Path $extractDir -ChildPath $rawName) -RootDirWithSep $extractDirWithSep
            if ($rawName.EndsWith('\')) {
                New-Item -ItemType Directory -Path $destPath -Force | Out-Null
            }
            else {
                $parentDir = Split-Path -Parent $destPath
                if (-not [string]::IsNullOrEmpty($parentDir)) {
                    New-Item -ItemType Directory -Path $parentDir -Force | Out-Null
                }
                [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $destPath, $true)
            }
        }
    }
    finally {
        $archive.Dispose()
    }

    # Resolve content root (handles both flat archives and archives with a single top-level folder).
    $contentRoot = $null
    if (Test-Path -LiteralPath (Join-Path -Path $extractDir -ChildPath $ExeName) -PathType Leaf) {
        $contentRoot = $extractDir
    }
    else {
        $topFiles = @(Get-ChildItem -LiteralPath $extractDir -File)
        $topDirs = @(Get-ChildItem -LiteralPath $extractDir -Directory)
        if ($topFiles.Count -eq 0 -and $topDirs.Count -eq 1) {
            $nestedExe = Join-Path -Path $topDirs[0].FullName -ChildPath $ExeName
            if (Test-Path -LiteralPath $nestedExe -PathType Leaf) {
                $contentRoot = $topDirs[0].FullName
            }
        }
    }

    if ([string]::IsNullOrEmpty($contentRoot)) {
        throw "Extracted update archive does not contain '$ExeName'."
    }

    $contentRootWithSep = (Normalize-FullPath $contentRoot) + [System.IO.Path]::DirectorySeparatorChar

    # Back up the existing executable first so we can roll back if copying fails.
    $createdBackup = $false
    if (Test-Path -LiteralPath $targetExe -PathType Leaf) {
        if (Test-Path -LiteralPath $backupExe -PathType Leaf) {
            Remove-Item -LiteralPath $backupExe -Force -ErrorAction SilentlyContinue
        }
        Invoke-WithRetry -Action {
            Move-Item -LiteralPath $targetExe -Destination $backupExe -Force
        }
        $createdBackup = $true
    }

    try {
        $items = Get-ChildItem -LiteralPath $contentRoot -Recurse -Force
        foreach ($item in $items) {
            $itemFull = [System.IO.Path]::GetFullPath($item.FullName)
            if (-not $itemFull.StartsWith($contentRootWithSep, [System.StringComparison]::OrdinalIgnoreCase)) {
                throw "Unexpected extracted item outside staging directory: '$itemFull'"
            }
            $relative = $itemFull.Substring($contentRootWithSep.Length)
            $destFinal = Assert-PathInsideDirectory -CandidatePath (Join-Path -Path $resolvedInstallDir -ChildPath $relative) -RootDirWithSep $installDirWithSep

            if ($item.PSIsContainer) {
                if (-not (Test-Path -LiteralPath $destFinal -PathType Container)) {
                    New-Item -ItemType Directory -Path $destFinal -Force | Out-Null
                }
            }
            else {
                $destParent = Split-Path -Parent $destFinal
                if (-not (Test-Path -LiteralPath $destParent -PathType Container)) {
                    New-Item -ItemType Directory -Path $destParent -Force | Out-Null
                }
                Invoke-WithRetry -Action {
                    Copy-Item -LiteralPath $itemFull -Destination $destFinal -Force
                }
            }
        }

        if ($createdBackup -and (Test-Path -LiteralPath $backupExe -PathType Leaf)) {
            Remove-Item -LiteralPath $backupExe -Force -ErrorAction SilentlyContinue
        }
    }
    catch {
        if ($createdBackup -and (Test-Path -LiteralPath $backupExe -PathType Leaf)) {
            try {
                Move-Item -LiteralPath $backupExe -Destination $targetExe -Force
            }
            catch {}
        }
        throw
    }

    if (-not [string]::IsNullOrWhiteSpace($ReleaseNotesSource) -and
        -not [string]::IsNullOrWhiteSpace($ReleaseNotesDest) -and
        (Test-Path -LiteralPath $ReleaseNotesSource -PathType Leaf)) {
        try {
            $notesParent = Split-Path -Parent $ReleaseNotesDest
            if (-not [string]::IsNullOrEmpty($notesParent) -and -not (Test-Path -LiteralPath $notesParent -PathType Container)) {
                New-Item -ItemType Directory -Path $notesParent -Force | Out-Null
            }
            Copy-Item -LiteralPath $ReleaseNotesSource -Destination $ReleaseNotesDest -Force
        }
        catch {}
    }

    if (-not $SkipRelaunch -and (Test-Path -LiteralPath $targetExe -PathType Leaf)) {
        Start-Process -FilePath $targetExe -WorkingDirectory $resolvedInstallDir
    }
}
catch {
    try {
        $errorLog = Join-Path -Path ([System.IO.Path]::GetTempPath()) -ChildPath "oxidepad-update-error.log"
        $stamp = (Get-Date).ToString("o")
        Add-Content -LiteralPath $errorLog -Value "[$stamp] $($_.Exception.Message)"
    }
    catch {}
    throw
}
finally {
    if (-not [string]::IsNullOrEmpty($stagingRoot) -and (Test-Path -LiteralPath $stagingRoot -PathType Container)) {
        Remove-Item -LiteralPath $stagingRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
    elseif (-not [string]::IsNullOrEmpty($extractDir) -and (Test-Path -LiteralPath $extractDir -PathType Container)) {
        Remove-Item -LiteralPath $extractDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
"#;

/// A downloaded and validated update archive ready to be applied after OxidePad exits.
#[derive(Debug)]
pub struct PreparedUpdate {
    staging_dir: PathBuf,
    zip_path: PathBuf,
    install_dir: PathBuf,
    exe_name: String,
    release_notes_path: Option<PathBuf>,
    launched: bool,
}

impl PreparedUpdate {
    pub fn new(
        staging_dir: PathBuf,
        zip_path: PathBuf,
        install_dir: PathBuf,
        exe_name: String,
        release_notes_path: Option<PathBuf>,
    ) -> Self {
        Self {
            staging_dir,
            zip_path,
            install_dir,
            exe_name,
            release_notes_path,
            launched: false,
        }
    }

    pub fn install_dir(&self) -> &Path {
        &self.install_dir
    }

    /// Launches the detached updater helper that waits for this process to quit, closes any other
    /// running instances in the same folder, extracts the zip into `install_dir`, copies any
    /// staged release notes to `release_notes_dest` on success, and relaunches.
    pub fn launch_installer(mut self, release_notes_dest: Option<&Path>) -> Result<()> {
        #[cfg(target_os = "windows")]
        {
            launch_windows_update_helper(
                &self.staging_dir,
                &self.zip_path,
                &self.install_dir,
                &self.exe_name,
                self.release_notes_path.as_deref(),
                release_notes_dest,
            )?;
            self.launched = true;
            Ok(())
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (
                &self.staging_dir,
                &self.zip_path,
                &self.install_dir,
                &self.exe_name,
                &self.release_notes_path,
                release_notes_dest,
            );
            bail!("automatic self-update extraction is currently supported on Windows only")
        }
    }
}

impl Drop for PreparedUpdate {
    fn drop(&mut self) {
        if !self.launched {
            let _ = fs::remove_dir_all(&self.staging_dir);
        }
    }
}

/// Resolves the exact installation directory and executable filename of the currently running app.
/// Extraction is strictly confined to this directory (never the current working directory).
pub fn resolve_current_install_target() -> Result<(PathBuf, String)> {
    let exe_path = std::env::current_exe().context("failed to determine current executable path")?;
    let exe_path = fs::canonicalize(&exe_path).unwrap_or(exe_path);
    // Strip Windows extended-length prefix (`\\?\`) so PowerShell and Start-Process receive
    // a clean standard path.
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

fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(raw) = path.to_str()
            && let Some(stripped) = raw.strip_prefix(r"\\?\")
        {
            // Keep UNC paths (`\\?\UNC\server\share` -> `\\server\share`).
            if let Some(unc) = stripped.strip_prefix("UNC\\") {
                return PathBuf::from(format!(r"\\{unc}"));
            }
            return PathBuf::from(stripped);
        }
    }
    path
}

/// Verifies the app's installation directory is writable before downloading an update archive.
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

/// Creates a unique temporary staging folder under the system temp directory for the downloaded zip.
pub fn create_staging_dir() -> Result<PathBuf> {
    let epoch_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let counter = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "oxidepad-update-{}-{}-{}",
        std::process::id(),
        epoch_ms,
        counter
    ));
    fs::create_dir_all(&dir)
        .with_context(|| format!("failed to create staging folder '{}'", dir.display()))?;
    Ok(dir)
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
        if segment.is_empty() || segment == "." || segment == ".." {
            return false;
        }
    }
    true
}

/// Validates a downloaded ZIP archive's structure and Central Directory before closing OxidePad:
/// - Confirms ZIP local header and End of Central Directory signatures.
/// - Blocks Zip Slip (`..`, absolute paths, drive prefixes, NUL bytes).
/// - Enforces entry count and cumulative uncompressed size limits (zip-bomb protection).
/// - Ensures the archive actually contains `expected_exe_name` at root or inside one wrapper folder.
pub fn validate_update_zip(zip_path: &Path, expected_exe_name: &str) -> Result<()> {
    let mut file = File::open(zip_path)
        .with_context(|| format!("failed to open archive '{}'", zip_path.display()))?;
    let file_len = file.metadata()?.len();
    if file_len < 22 {
        bail!("downloaded file is too small to be a valid ZIP archive");
    }

    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)?;
    if magic != ZIP_LOCAL_FILE_HEADER_SIG {
        bail!("downloaded file is not a valid ZIP archive");
    }

    let search_len = (file_len as usize).min(MAX_EOCD_SEARCH_WINDOW);
    file.seek(SeekFrom::Start(file_len - search_len as u64))?;
    let mut tail = vec![0u8; search_len];
    file.read_exact(&mut tail)?;

    // Scan backwards for the End of Central Directory (EOCD) record.
    let eocd_pos = (0..=tail.len().saturating_sub(22))
        .rev()
        .find(|&pos| {
            if tail[pos..pos + 4] != ZIP_EOCD_SIG {
                return false;
            }
            let comment_len = u16::from_le_bytes([tail[pos + 20], tail[pos + 21]]) as usize;
            pos + 22 + comment_len == tail.len()
        })
        .context("ZIP archive is missing a valid End of Central Directory record")?;

    let entry_count = u16::from_le_bytes([tail[eocd_pos + 10], tail[eocd_pos + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        tail[eocd_pos + 12],
        tail[eocd_pos + 13],
        tail[eocd_pos + 14],
        tail[eocd_pos + 15],
    ]) as u64;
    let cd_offset = u32::from_le_bytes([
        tail[eocd_pos + 16],
        tail[eocd_pos + 17],
        tail[eocd_pos + 18],
        tail[eocd_pos + 19],
    ]) as u64;

    if entry_count == 0 {
        bail!("ZIP archive contains no files");
    }
    if entry_count > MAX_ZIP_ENTRIES {
        bail!("ZIP archive exceeds maximum allowed entry count ({MAX_ZIP_ENTRIES})");
    }
    if cd_offset.saturating_add(cd_size) > file_len {
        bail!("ZIP Central Directory points past end of file");
    }

    file.seek(SeekFrom::Start(cd_offset))?;
    let mut cd_bytes = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd_bytes)?;

    let mut cursor = 0usize;
    let mut total_uncompressed: u64 = 0;
    let mut has_root_exe = false;
    let mut top_level_dirs: HashSet<String> = HashSet::new();
    let mut has_root_files = false;
    let mut nested_exe_parents: HashSet<String> = HashSet::new();

    for _ in 0..entry_count {
        if cursor + 46 > cd_bytes.len() {
            bail!("truncated ZIP Central Directory header");
        }
        if cd_bytes[cursor..cursor + 4] != ZIP_CENTRAL_DIR_SIG {
            bail!("corrupted ZIP Central Directory signature");
        }

        let uncompressed_size = u32::from_le_bytes([
            cd_bytes[cursor + 24],
            cd_bytes[cursor + 25],
            cd_bytes[cursor + 26],
            cd_bytes[cursor + 27],
        ]) as u64;
        let name_len = u16::from_le_bytes([cd_bytes[cursor + 28], cd_bytes[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd_bytes[cursor + 30], cd_bytes[cursor + 31]]) as usize;
        let comment_len =
            u16::from_le_bytes([cd_bytes[cursor + 32], cd_bytes[cursor + 33]]) as usize;

        let name_start = cursor + 46;
        let name_end = name_start + name_len;
        let next_cursor = name_end + extra_len + comment_len;
        if next_cursor > cd_bytes.len() {
            bail!("truncated ZIP Central Directory entry metadata");
        }

        let name = std::str::from_utf8(&cd_bytes[name_start..name_end])
            .context("ZIP entry filename is not valid UTF-8")?;

        if !is_safe_archive_entry_path(name) {
            bail!("ZIP archive contains unsafe entry path '{name}'");
        }

        total_uncompressed = total_uncompressed.saturating_add(uncompressed_size);
        if total_uncompressed > MAX_ZIP_UNCOMPRESSED_BYTES {
            bail!("ZIP archive uncompressed size exceeds safety limit");
        }

        let normalized = name.replace('\\', "/");
        let is_dir = normalized.ends_with('/');
        let trimmed = normalized.trim_end_matches('/');
        let segments: Vec<&str> = trimmed.split('/').collect();

        if segments.len() == 1 {
            if is_dir {
                top_level_dirs.insert(segments[0].to_ascii_lowercase());
            } else {
                has_root_files = true;
                if segments[0].eq_ignore_ascii_case(expected_exe_name) {
                    has_root_exe = true;
                }
            }
        } else {
            top_level_dirs.insert(segments[0].to_ascii_lowercase());
            if !is_dir
                && segments.len() == 2
                && segments[1].eq_ignore_ascii_case(expected_exe_name)
            {
                nested_exe_parents.insert(segments[0].to_ascii_lowercase());
            }
        }

        cursor = next_cursor;
    }

    let has_single_wrapper_exe =
        !has_root_files && top_level_dirs.len() == 1 && nested_exe_parents.len() == 1;

    if !has_root_exe && !has_single_wrapper_exe {
        bail!("update archive does not contain '{expected_exe_name}'");
    }

    Ok(())
}

#[cfg(target_os = "windows")]
fn resolve_system_powershell_exe() -> PathBuf {
    if let Ok(system_root) = std::env::var("SystemRoot") {
        let candidate = PathBuf::from(system_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from("powershell.exe")
}

#[cfg(target_os = "windows")]
fn launch_windows_update_helper(
    staging_dir: &Path,
    zip_path: &Path,
    install_dir: &Path,
    exe_name: &str,
    release_notes_source: Option<&Path>,
    release_notes_dest: Option<&Path>,
) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    // Use `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` instead of `DETACHED_PROCESS`:
    // Windows PowerShell 5.1's ConsoleHost silently exits with code 0 without running `-File`
    // when `DETACHED_PROCESS` removes its console completely.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    let script_path = staging_dir.join("apply_update.ps1");
    fs::write(&script_path, WINDOWS_UPDATE_SCRIPT)
        .with_context(|| format!("failed to write update helper '{}'", script_path.display()))?;

    let ps_exe = resolve_system_powershell_exe();
    let mut cmd = Command::new(ps_exe);
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-WindowStyle",
        "Hidden",
        "-File",
    ])
    .arg(&script_path)
    .arg("-CurrentPid")
    .arg(std::process::id().to_string())
    .arg("-ZipPath")
    .arg(zip_path)
    .arg("-InstallDir")
    .arg(install_dir)
    .arg("-ExeName")
    .arg(exe_name)
    .arg("-StagingDir")
    .arg(staging_dir);

    if let (Some(src), Some(dest)) = (release_notes_source, release_notes_dest) {
        cmd.arg("-ReleaseNotesSource")
            .arg(src)
            .arg("-ReleaseNotesDest")
            .arg(dest);
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .context("failed to start Windows update helper process")?;

    Ok(())
}
