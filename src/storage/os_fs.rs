use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

/// Holds an OS-level exclusive lock on a lockfile. Because the lock is bound to the open
/// file handle, the OS kernel releases it automatically on normal exit, crash, or power loss.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    /// Attempts to acquire an exclusive, non-blocking OS lock on `lock_path`.
    /// Returns `Ok(Some(lock))` if acquired, or `Ok(None)` if another live handle holds it.
    pub fn try_acquire(lock_path: &Path) -> io::Result<Option<Self>> {
        if let Some(parent) = lock_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;

        if try_lock_file_exclusive(&file)? {
            Ok(Some(Self { _file: file }))
        } else {
            Ok(None)
        }
    }

    /// Retries acquiring an exclusive lock on `lock_path` until `timeout` elapses.
    pub fn acquire_with_timeout(lock_path: &Path, timeout: Duration) -> io::Result<Option<Self>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(lock) = Self::try_acquire(lock_path)? {
                return Ok(Some(lock));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Opens `path` for reading without following symlinks or Windows reparse points (TOCTOU-safe),
/// verifying on the opened handle that it refers to a regular file.
pub fn open_regular_file_no_follow(path: &Path) -> Result<File> {
    #[cfg(windows)]
    {
        win32_fs::open_regular_file_no_follow_win(path)
    }
    #[cfg(unix)]
    {
        unix_fs::open_regular_file_no_follow_unix(path)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let meta = fs::symlink_metadata(path)
            .with_context(|| format!("cannot inspect '{}'", path.display()))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            bail!("'{}' is not a regular file", path.display());
        }
        File::open(path).with_context(|| format!("failed opening '{}'", path.display()))
    }
}

/// Returns the current Windows user's SID string (e.g. `S-1-5-21-...`) for user-only ACLs.
#[cfg(windows)]
pub(crate) fn current_user_sid_string() -> Result<String> {
    win32_fs::current_user_sid_string()
}

/// Returns `true` when the current Windows process runs inside an AppContainer or Restricted
/// Token sandbox (where explicit non-AppContainer DACLs would block the process itself).
#[cfg(windows)]
pub(crate) fn is_process_token_restricted_or_appcontainer() -> bool {
    win32_fs::is_process_token_restricted_or_appcontainer()
}

/// Restricts `dir` permissions so only the current user (and SYSTEM on Windows) has access.
pub fn restrict_dir_permissions(dir: &Path) {
    #[cfg(windows)]
    {
        let _ = win32_fs::restrict_path_to_current_user_win(dir);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = dir;
    }
}

/// Restricts a private file's permissions so only the current user (and SYSTEM on Windows)
/// can read or modify it.
pub fn restrict_file_permissions(path: &Path) {
    #[cfg(windows)]
    {
        let _ = win32_fs::restrict_path_to_current_user_win(path);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = path;
    }
}

/// Atomically replaces `target` with `tmp_path`, preserving existing metadata/ACLs on Windows
/// via `ReplaceFileW` when updating an existing regular file and retrying transient sharing locks.
/// Refuses to overwrite symlinks/reparse points and never falls back to destructive truncation.
pub fn atomic_replace_file(tmp_path: &Path, target: &Path) -> Result<()> {
    // Reject overwriting a pre-existing symlink or reparse point.
    match fs::symlink_metadata(target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || is_reparse_point_metadata(&meta) {
                bail!(
                    "refusing atomic overwrite of symlink or reparse point '{}'",
                    target.display()
                );
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed inspecting target '{}' before atomic replace",
                    target.display()
                )
            });
        }
    }

    #[cfg(windows)]
    {
        win32_fs::atomic_replace_file_win(tmp_path, target)
    }
    #[cfg(not(windows))]
    {
        fs::rename(tmp_path, target).with_context(|| {
            format!(
                "failed renaming '{}' to '{}'",
                tmp_path.display(),
                target.display()
            )
        })?;
        // Best-effort parent directory sync for rename durability on POSIX filesystems.
        if let Some(parent) = target.parent()
            && !parent.as_os_str().is_empty()
            && let Ok(dir_file) = File::open(parent)
        {
            let _ = dir_file.sync_all();
        }
        Ok(())
    }
}

fn is_reparse_point_metadata(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn try_lock_file_exclusive(file: &File) -> io::Result<bool> {
    #[cfg(windows)]
    {
        win32_fs::try_lock_file_exclusive_win(file)
    }
    #[cfg(unix)]
    {
        unix_fs::try_lock_file_exclusive_unix(file)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = file;
        Ok(true)
    }
}

#[cfg(windows)]
mod win32_fs {
    use std::ffi::c_void;
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::ptr;
    use std::time::Duration;

    use anyhow::{Context, Result, bail};

    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
    const ERROR_UNABLE_TO_MOVE_REPLACEMENT: i32 = 1176;
    const ERROR_UNABLE_TO_MOVE_REPLACEMENT_2: i32 = 1177;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x0000_0008;
    const REPLACEFILE_IGNORE_MERGE_ERRORS: u32 = 0x0000_0002;
    const REPLACEFILE_IGNORE_ACL_ERRORS: u32 = 0x0000_0004;
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER_INFO_CLASS: u32 = 1;
    const TOKEN_IS_APP_CONTAINER_INFO_CLASS: u32 = 29;
    const SDDL_REVISION_1: u32 = 1;
    const SE_FILE_OBJECT: u32 = 1;
    const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
    const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: *mut c_void,
    }

    #[repr(C)]
    #[allow(non_snake_case)]
    struct FileTime {
        dwLowDateTime: u32,
        dwHighDateTime: u32,
    }

    #[repr(C)]
    #[allow(non_snake_case)]
    struct ByHandleFileInformation {
        dwFileAttributes: u32,
        ftCreationTime: FileTime,
        ftLastAccessTime: FileTime,
        ftLastWriteTime: FileTime,
        dwVolumeSerialNumber: u32,
        nFileSizeHigh: u32,
        nFileSizeLow: u32,
        nNumberOfLinks: u32,
        nFileIndexHigh: u32,
        nFileIndexLow: u32,
    }

    #[repr(C)]
    #[allow(non_snake_case)]
    struct SidAndAttributes {
        Sid: *mut c_void,
        Attributes: u32,
    }

    #[repr(C)]
    #[allow(non_snake_case)]
    struct TokenUser {
        User: SidAndAttributes,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LockFileEx(
            h_file: *mut c_void,
            dw_flags: u32,
            dw_reserved: u32,
            n_number_of_bytes_to_lock_low: u32,
            n_number_of_bytes_to_lock_high: u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn GetFileInformationByHandle(
            h_file: *mut c_void,
            lp_file_information: *mut ByHandleFileInformation,
        ) -> i32;
        fn ReplaceFileW(
            lp_replaced_file_name: *const u16,
            lp_replacement_file_name: *const u16,
            lp_backup_file_name: *const u16,
            dw_replace_flags: u32,
            lp_exclude: *mut c_void,
            lp_reserved: *mut c_void,
        ) -> i32;
        fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(
            process_handle: *mut c_void,
            desired_access: u32,
            token_handle: *mut *mut c_void,
        ) -> i32;
        fn GetTokenInformation(
            token_handle: *mut c_void,
            token_information_class: u32,
            token_information: *mut c_void,
            token_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
        fn IsTokenRestricted(token_handle: *mut c_void) -> i32;
        fn ConvertSidToStringSidW(sid: *mut c_void, string_sid: *mut *mut u16) -> i32;
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_security_descriptor: *const u16,
            string_sd_revision: u32,
            security_descriptor: *mut *mut c_void,
            security_descriptor_size: *mut u32,
        ) -> i32;
        fn GetSecurityDescriptorDacl(
            p_security_descriptor: *mut c_void,
            lpb_dacl_present: *mut i32,
            p_dacl: *mut *mut c_void,
            lpb_dacl_defaulted: *mut i32,
        ) -> i32;
        fn SetNamedSecurityInfoW(
            p_object_name: *mut u16,
            object_type: u32,
            security_info: u32,
            psid_owner: *mut c_void,
            psid_group: *mut c_void,
            p_dacl: *mut c_void,
            p_sacl: *mut c_void,
        ) -> u32;
    }

    struct LocalAllocGuard(*mut c_void);
    impl Drop for LocalAllocGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = LocalFree(self.0);
                }
            }
        }
    }

    struct HandleGuard(*mut c_void);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    fn path_to_wide_nul(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn str_to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn try_lock_file_exclusive_win(file: &File) -> io::Result<bool> {
        let mut overlapped = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            h_event: ptr::null_mut(),
        };
        let ok = unsafe {
            LockFileEx(
                file.as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                u32::MAX,
                u32::MAX,
                &mut overlapped,
            )
        };
        if ok != 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        if matches!(
            err.raw_os_error(),
            Some(ERROR_LOCK_VIOLATION) | Some(ERROR_SHARING_VIOLATION)
        ) {
            return Ok(false);
        }
        Err(err)
    }

    pub(super) fn open_regular_file_no_follow_win(path: &Path) -> Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .with_context(|| format!("failed opening '{}'", path.display()))?;

        let mut info = ByHandleFileInformation {
            dwFileAttributes: 0,
            ftCreationTime: FileTime {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            ftLastAccessTime: FileTime {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            ftLastWriteTime: FileTime {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            dwVolumeSerialNumber: 0,
            nFileSizeHigh: 0,
            nFileSizeLow: 0,
            nNumberOfLinks: 0,
            nFileIndexHigh: 0,
            nFileIndexLow: 0,
        };
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
        if ok == 0 {
            return Err(io::Error::last_os_error())
                .with_context(|| format!("failed inspecting handle for '{}'", path.display()));
        }
        if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            bail!(
                "refusing to read symlink or reparse point '{}'",
                path.display()
            );
        }
        if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0 {
            bail!("'{}' is not a regular file", path.display());
        }
        Ok(file)
    }

    fn is_transient_win_lock(err: &io::Error) -> bool {
        matches!(
            err.raw_os_error(),
            Some(ERROR_ACCESS_DENIED)
                | Some(ERROR_SHARING_VIOLATION)
                | Some(ERROR_LOCK_VIOLATION)
                | Some(ERROR_UNABLE_TO_MOVE_REPLACEMENT)
                | Some(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2)
        )
    }

    pub(super) fn atomic_replace_file_win(tmp_path: &Path, target: &Path) -> Result<()> {
        let tmp_wide = path_to_wide_nul(tmp_path);
        let target_wide = path_to_wide_nul(target);
        let backoffs_ms = [10u64, 20, 40, 80];

        let mut last_err: Option<io::Error> = None;

        for attempt in 0..=backoffs_ms.len() {
            let target_exists = target.exists();
            let op_result = if target_exists {
                let ok = unsafe {
                    ReplaceFileW(
                        target_wide.as_ptr(),
                        tmp_wide.as_ptr(),
                        ptr::null(),
                        REPLACEFILE_IGNORE_MERGE_ERRORS | REPLACEFILE_IGNORE_ACL_ERRORS,
                        ptr::null_mut(),
                        ptr::null_mut(),
                    )
                };
                if ok != 0 {
                    return Ok(());
                }
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) {
                    // Target vanished between exists() and ReplaceFileW: fall through to MoveFileExW.
                    let mv_ok = unsafe {
                        MoveFileExW(
                            tmp_wide.as_ptr(),
                            target_wide.as_ptr(),
                            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                        )
                    };
                    if mv_ok != 0 {
                        return Ok(());
                    }
                    Err(io::Error::last_os_error())
                } else {
                    Err(err)
                }
            } else {
                let mv_ok = unsafe {
                    MoveFileExW(
                        tmp_wide.as_ptr(),
                        target_wide.as_ptr(),
                        MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                    )
                };
                if mv_ok != 0 {
                    return Ok(());
                }
                Err(io::Error::last_os_error())
            };

            match op_result {
                Ok(()) => return Ok(()),
                Err(err) => {
                    let retryable = is_transient_win_lock(&err);
                    last_err = Some(err);
                    if retryable && attempt < backoffs_ms.len() {
                        std::thread::sleep(Duration::from_millis(backoffs_ms[attempt]));
                        continue;
                    }
                    break;
                }
            }
        }

        // One final MoveFileExW attempt in case ReplaceFileW is unsupported on a virtual/network FS
        // (e.g. certain WebDAV/FUSE/synced shares that implement MoveFileExW but not ReplaceFileW).
        let final_mv = unsafe {
            MoveFileExW(
                tmp_wide.as_ptr(),
                target_wide.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if final_mv != 0 {
            return Ok(());
        }

        let err = last_err.unwrap_or_else(io::Error::last_os_error);
        Err(err).with_context(|| {
            format!(
                "failed atomically replacing '{}' from '{}'",
                target.display(),
                tmp_path.display()
            )
        })
    }

    pub(super) fn current_user_sid_string() -> Result<String> {
        let mut token_raw: *mut c_void = ptr::null_mut();
        let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_raw) };
        if opened == 0 || token_raw.is_null() {
            return Err(io::Error::last_os_error()).context("OpenProcessToken failed");
        }
        let _token = HandleGuard(token_raw);

        let mut needed: u32 = 0;
        let _ = unsafe {
            GetTokenInformation(
                token_raw,
                TOKEN_USER_INFO_CLASS,
                ptr::null_mut(),
                0,
                &mut needed,
            )
        };
        let err = io::Error::last_os_error();
        if needed == 0
            || (err.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER) && err.raw_os_error() != Some(0))
        {
            return Err(err).context("GetTokenInformation size query failed");
        }

        let mut buf = vec![0u8; needed as usize];
        let ok = unsafe {
            GetTokenInformation(
                token_raw,
                TOKEN_USER_INFO_CLASS,
                buf.as_mut_ptr().cast::<c_void>(),
                needed,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error()).context("GetTokenInformation failed");
        }

        let token_user = unsafe { &*(buf.as_ptr().cast::<TokenUser>()) };
        let mut wide_sid_ptr: *mut u16 = ptr::null_mut();
        let converted = unsafe { ConvertSidToStringSidW(token_user.User.Sid, &mut wide_sid_ptr) };
        if converted == 0 || wide_sid_ptr.is_null() {
            return Err(io::Error::last_os_error()).context("ConvertSidToStringSidW failed");
        }
        let _sid_guard = LocalAllocGuard(wide_sid_ptr.cast::<c_void>());

        let mut len = 0usize;
        unsafe {
            while *wide_sid_ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(wide_sid_ptr, len);
            Ok(String::from_utf16_lossy(slice))
        }
    }

    pub(super) fn is_process_token_restricted_or_appcontainer() -> bool {
        let mut token_raw: *mut c_void = ptr::null_mut();
        let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_raw) };
        if opened == 0 || token_raw.is_null() {
            return false;
        }
        let _token = HandleGuard(token_raw);

        if unsafe { IsTokenRestricted(token_raw) } != 0 {
            return true;
        }

        let mut is_app_container: u32 = 0;
        let mut returned: u32 = 0;
        let ok = unsafe {
            GetTokenInformation(
                token_raw,
                TOKEN_IS_APP_CONTAINER_INFO_CLASS,
                (&mut is_app_container as *mut u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
                &mut returned,
            )
        };
        ok != 0 && is_app_container != 0
    }

    /// Applies a protected DACL granting Full Control strictly to the current user SID and SYSTEM,
    /// blocking inherited access from other local users on Windows.
    pub(super) fn restrict_path_to_current_user_win(path: &Path) -> Result<()> {
        let user_sid = current_user_sid_string()?;
        // D:P = Protected DACL (disables inherited ACEs); (A;OICI;FA;;;<SID>) = Allow, Object+Container Inherit, Full Access.
        let sddl = format!("D:P(A;OICI;FA;;;{user_sid})(A;OICI;FA;;;SY)");
        let sddl_wide = str_to_wide_nul(&sddl);

        let mut sd_raw: *mut c_void = ptr::null_mut();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_ptr(),
                SDDL_REVISION_1,
                &mut sd_raw,
                ptr::null_mut(),
            )
        };
        if ok == 0 || sd_raw.is_null() {
            return Err(io::Error::last_os_error())
                .context("ConvertStringSecurityDescriptorToSecurityDescriptorW failed");
        }
        let _sd_guard = LocalAllocGuard(sd_raw);

        let mut dacl_present: i32 = 0;
        let mut dacl_ptr: *mut c_void = ptr::null_mut();
        let mut dacl_defaulted: i32 = 0;
        let got_dacl = unsafe {
            GetSecurityDescriptorDacl(
                sd_raw,
                &mut dacl_present,
                &mut dacl_ptr,
                &mut dacl_defaulted,
            )
        };
        if got_dacl == 0 || dacl_present == 0 || dacl_ptr.is_null() {
            bail!("GetSecurityDescriptorDacl did not return a DACL");
        }

        let mut path_wide = path_to_wide_nul(path);
        let status = unsafe {
            SetNamedSecurityInfoW(
                path_wide.as_mut_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                dacl_ptr,
                ptr::null_mut(),
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32))
                .with_context(|| format!("SetNamedSecurityInfoW failed for '{}'", path.display()));
        }
        Ok(())
    }
}

#[cfg(unix)]
mod unix_fs {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;
    use std::path::Path;

    use anyhow::{Context, Result, bail};

    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;

    #[cfg(any(target_os = "linux", target_os = "android"))]
    const O_NOFOLLOW: i32 = 0o400_000;
    #[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))]
    const O_NOFOLLOW: i32 = 0x0100;
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    const O_NOFOLLOW: i32 = 0;

    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }

    pub(super) fn try_lock_file_exclusive_unix(file: &File) -> io::Result<bool> {
        let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
        if rc == 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::WouldBlock {
            return Ok(false);
        }
        Err(err)
    }

    pub(super) fn open_regular_file_no_follow_unix(path: &Path) -> Result<File> {
        let mut opts = OpenOptions::new();
        opts.read(true);
        if O_NOFOLLOW != 0 {
            opts.custom_flags(O_NOFOLLOW);
        }
        let file = opts
            .open(path)
            .with_context(|| format!("failed opening '{}'", path.display()))?;
        let meta = file
            .metadata()
            .with_context(|| format!("cannot stat '{}'", path.display()))?;
        if !meta.is_file() {
            bail!("'{}' is not a regular file", path.display());
        }
        Ok(file)
    }
}
