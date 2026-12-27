use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use crate::syntax::SyntaxFileTypeGroup;

pub const WINDOWS_REGISTERED_APP_NAME: &str = "OxidePad";
pub const WINDOWS_APP_DESCRIPTION: &str =
    "Clean, GPU-accelerated tabbed notepad replacement built with Rust and GPUI";
pub const WINDOWS_GENERIC_PROG_ID: &str = "OxidePad.Document";
pub const WINDOWS_CAPABILITIES_SUBKEY: &str = r"Software\OxidePad\Capabilities";
pub const WINDOWS_DEFAULT_APPS_URI: &str = "ms-settings:defaultapps?registeredAppUser=OxidePad";
pub const WINDOWS_DEFAULT_APPS_FALLBACK_URI: &str = "ms-settings:defaultapps";

/// Default fallback icon filename looked up under `plugins/icons/` when no matching
/// `<syntax-file-stem>.ico` exists for a file type group.
pub const DEFAULT_FILE_ICON_FILENAME: &str = "default.ico";

/// A single `HKCU` `REG_SZ` write operation produced by [`build_windows_association_plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryWriteOp {
    pub subkey: String,
    /// `None` writes the key's `(Default)` value.
    pub value_name: Option<String>,
    pub value_data: String,
}

/// Complete, validated per-user Windows file-association registration plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileAssociationPlan {
    pub prog_ids: Vec<String>,
    pub extensions: Vec<String>,
    pub writes: Vec<RegistryWriteOp>,
}

/// Validates and normalizes an icon filename stem (without `.ico`) so it can safely be
/// joined onto a `plugins/icons/` directory without path traversal.
pub fn sanitize_icon_stem(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let without_ext = trimmed
        .strip_suffix(".ico")
        .or_else(|| trimmed.strip_suffix(".ICO"))
        .unwrap_or(trimmed);
    let lower = without_ext.to_ascii_lowercase();
    if lower.is_empty() || lower.len() > 64 {
        return None;
    }
    if !lower
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return None;
    }
    Some(lower)
}

/// Executable and shell-handler extensions that OxidePad must never claim in HKCU.
const DENYLISTED_EXTENSIONS: &[&str] = &[
    "exe", "com", "dll", "sys", "msi", "msp", "lnk", "pif", "scr", "cpl", "msc",
];

/// Validates and normalizes a raw syntax extension into a safe lowercase `.<ext>` string.
/// Rejects wildcards, path separators, whitespace, non-ASCII characters, and executable types.
pub fn sanitize_extension(raw: &str) -> Option<String> {
    let stripped = raw.trim().trim_start_matches('.').to_ascii_lowercase();
    if stripped.is_empty() || stripped.len() > 32 {
        return None;
    }
    if !stripped
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+'))
    {
        return None;
    }
    if DENYLISTED_EXTENSIONS.contains(&stripped.as_str()) {
        return None;
    }
    Some(format!(".{stripped}"))
}

/// Sanitizes a plugin display name before writing it into Windows registry labels.
/// Strips control/NUL characters and leading `@` (which Windows Shell treats as an
/// indirect resource DLL reference) and caps the result at 80 characters.
pub fn sanitize_display_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && *c != '\0')
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('@').trim();
    if trimmed.is_empty() {
        "Text".to_owned()
    } else {
        trimmed.chars().take(80).collect()
    }
}

/// Normalizes a syntax ID into a safe ProgID suffix (e.g. `"rust"` -> `"rust"`,
/// `"c++"` -> `"c_plus_plus"`, `"c#"` -> `"c_sharp"`).
pub fn sanitize_prog_id_suffix(raw: &str) -> String {
    let mut cleaned = String::new();
    for c in raw.trim().chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            cleaned.push(c.to_ascii_lowercase());
        } else if c == '+' {
            cleaned.push_str("_plus");
        } else if c == '#' {
            cleaned.push_str("_sharp");
        } else {
            cleaned.push('_');
        }
    }
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "document".to_owned()
    } else {
        trimmed.chars().take(48).collect()
    }
}

/// Normalizes an absolute filesystem path for safe storage in Windows registry values,
/// stripping any `\\?\` verbatim prefix and rejecting quotes or control characters.
fn normalize_registry_path(path: &Path) -> anyhow::Result<String> {
    if !path.is_absolute() {
        bail!("path '{}' must be absolute", path.display());
    }
    let raw = path.to_str().context("path is not valid UTF-8")?;
    let clean = if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        if let Some(unc) = stripped.strip_prefix(r"UNC\") {
            format!(r"\\{unc}")
        } else {
            stripped.to_owned()
        }
    } else {
        raw.to_owned()
    };
    let clean = clean.trim();
    if clean.is_empty()
        || clean
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\0'))
    {
        bail!("path '{}' contains invalid characters", clean);
    }
    Ok(clean.to_owned())
}

/// Normalizes an executable path for Windows registry values and extracts its filename.
/// Rejects `%` so Windows Shell cannot expand placeholders (`%1`, `%*`, `%VAR%`) inside
/// `shell\open\command`.
fn normalize_exe_path(exe_path: &Path) -> anyhow::Result<(String, String)> {
    let clean = normalize_registry_path(exe_path)
        .with_context(|| format!("invalid executable path '{}'", exe_path.display()))?;
    if clean.contains('%') {
        bail!("executable path '{}' must not contain '%'", clean);
    }
    let exe_name = Path::new(&clean)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .context("executable path is missing a filename")?
        .to_owned();
    Ok((clean, exe_name))
}

/// Searches `icon_dirs` in priority order for `filename`, returning a quoted Windows
/// `DefaultIcon` location (`"<path>",0`) for the first existing regular file.
fn find_icon_file_in_dirs(icon_dirs: &[PathBuf], filename: &str) -> Option<String> {
    for dir in icon_dirs {
        let candidate = dir.join(filename);
        if candidate.is_file()
            && let Ok(clean) = normalize_registry_path(&candidate)
        {
            return Some(format!("\"{clean}\",0"));
        }
    }
    None
}

/// Resolves the Windows `DefaultIcon` registry value for a syntax group by checking
/// `icon_dirs` (user overrides first, then bundled `plugins/icons/`) for:
/// 1. `<icon_name>.ico` (matching the syntax `.toml` filename stem, e.g. `html.toml` -> `html.ico`)
/// 2. `default.ico`
/// 3. `fallback_icon` (the executable's embedded app icon when `default.ico` is missing on disk)
pub fn resolve_icon_location_for_group(
    icon_name: &str,
    icon_dirs: &[PathBuf],
    fallback_icon: &str,
) -> String {
    if let Some(stem) = sanitize_icon_stem(icon_name) {
        let specific_name = format!("{stem}.ico");
        if let Some(location) = find_icon_file_in_dirs(icon_dirs, &specific_name) {
            return location;
        }
    }
    find_icon_file_in_dirs(icon_dirs, DEFAULT_FILE_ICON_FILENAME)
        .unwrap_or_else(|| fallback_icon.to_owned())
}

/// Builds the complete set of per-user `HKCU` registry writes needed to register OxidePad
/// as a Windows Default Apps file handler for all supported syntax groups, resolving each
/// group's icon from `plugins/icons/<syntax-filename>.ico` (falling back to `default.ico`,
/// then the app executable icon).
pub fn build_windows_association_plan(
    exe_path: &Path,
    groups: &[SyntaxFileTypeGroup],
    icon_dirs: &[PathBuf],
) -> anyhow::Result<FileAssociationPlan> {
    let (exe_str, exe_name) = normalize_exe_path(exe_path)?;
    let open_command = format!("\"{exe_str}\" \"%1\"");
    let app_icon = format!("\"{exe_str}\",0");
    let generic_doc_icon =
        find_icon_file_in_dirs(icon_dirs, DEFAULT_FILE_ICON_FILENAME).unwrap_or_else(|| app_icon.clone());

    let mut writes: Vec<RegistryWriteOp> = Vec::new();
    let mut prog_ids: Vec<String> = Vec::new();
    let mut extensions: Vec<String> = Vec::new();
    let mut seen_exts: HashSet<String> = HashSet::new();
    let mut seen_prog_ids: HashSet<String> = HashSet::new();

    // 1. Register generic fallback ProgID with `plugins/icons/default.ico`.
    push_prog_id_writes(
        &mut writes,
        WINDOWS_GENERIC_PROG_ID,
        "OxidePad Document",
        &generic_doc_icon,
        &open_command,
    );
    seen_prog_ids.insert(WINDOWS_GENERIC_PROG_ID.to_ascii_lowercase());
    prog_ids.push(WINDOWS_GENERIC_PROG_ID.to_owned());

    // 2. Register Applications\<exe_name> for Windows "Open With" integration.
    let app_key = format!(r"Software\Classes\Applications\{exe_name}");
    writes.push(RegistryWriteOp {
        subkey: app_key.clone(),
        value_name: Some("FriendlyAppName".to_owned()),
        value_data: WINDOWS_REGISTERED_APP_NAME.to_owned(),
    });
    writes.push(RegistryWriteOp {
        subkey: format!(r"{app_key}\DefaultIcon"),
        value_name: None,
        value_data: app_icon.clone(),
    });
    writes.push(RegistryWriteOp {
        subkey: format!(r"{app_key}\shell\open\command"),
        value_name: None,
        value_data: open_command.clone(),
    });

    // 3. Register per-syntax ProgIDs, OpenWithProgids, SupportedTypes, and Capabilities\FileAssociations.
    let supported_types_key = format!(r"{app_key}\SupportedTypes");
    let file_assoc_key = format!(r"{WINDOWS_CAPABILITIES_SUBKEY}\FileAssociations");

    for group in groups {
        let mut group_exts = Vec::new();
        for raw_ext in &group.extensions {
            if let Some(ext) = sanitize_extension(raw_ext)
                && seen_exts.insert(ext.clone())
            {
                group_exts.push(ext);
            }
        }
        if group_exts.is_empty() {
            continue;
        }

        let suffix = sanitize_prog_id_suffix(&group.syntax_id);
        let base_prog_id = if suffix.eq_ignore_ascii_case("document") {
            "OxidePad.syntax_document".to_owned()
        } else {
            format!("OxidePad.{suffix}")
        };
        let mut prog_id = base_prog_id.clone();
        let mut disambiguator = 2usize;
        while !seen_prog_ids.insert(prog_id.to_ascii_lowercase()) {
            prog_id = format!("{base_prog_id}_{disambiguator}");
            disambiguator += 1;
        }

        let icon_stem = if group.icon_name.trim().is_empty() {
            group.syntax_id.as_str()
        } else {
            group.icon_name.as_str()
        };
        let group_icon = resolve_icon_location_for_group(icon_stem, icon_dirs, &app_icon);
        let safe_display = sanitize_display_name(&group.display_name);
        let label = if safe_display.eq_ignore_ascii_case("Plain Text") {
            "Text File".to_owned()
        } else {
            format!("{safe_display} File")
        };
        push_prog_id_writes(&mut writes, &prog_id, &label, &group_icon, &open_command);
        prog_ids.push(prog_id.clone());

        for ext in group_exts {
            writes.push(RegistryWriteOp {
                subkey: supported_types_key.clone(),
                value_name: Some(ext.clone()),
                value_data: String::new(),
            });
            writes.push(RegistryWriteOp {
                subkey: format!(r"Software\Classes\{ext}\OpenWithProgids"),
                value_name: Some(prog_id.clone()),
                value_data: String::new(),
            });
            writes.push(RegistryWriteOp {
                subkey: file_assoc_key.clone(),
                value_name: Some(ext.clone()),
                value_data: prog_id.clone(),
            });
            extensions.push(ext);
        }
    }

    if extensions.is_empty() {
        bail!("no supported file extensions found to register");
    }

    // 4. Register official per-user Default Programs Capabilities + RegisteredApplications pointer.
    writes.push(RegistryWriteOp {
        subkey: WINDOWS_CAPABILITIES_SUBKEY.to_owned(),
        value_name: Some("ApplicationName".to_owned()),
        value_data: WINDOWS_REGISTERED_APP_NAME.to_owned(),
    });
    writes.push(RegistryWriteOp {
        subkey: WINDOWS_CAPABILITIES_SUBKEY.to_owned(),
        value_name: Some("ApplicationDescription".to_owned()),
        value_data: WINDOWS_APP_DESCRIPTION.to_owned(),
    });
    writes.push(RegistryWriteOp {
        subkey: WINDOWS_CAPABILITIES_SUBKEY.to_owned(),
        value_name: Some("ApplicationIcon".to_owned()),
        value_data: app_icon,
    });
    writes.push(RegistryWriteOp {
        subkey: r"Software\RegisteredApplications".to_owned(),
        value_name: Some(WINDOWS_REGISTERED_APP_NAME.to_owned()),
        value_data: WINDOWS_CAPABILITIES_SUBKEY.to_owned(),
    });

    Ok(FileAssociationPlan {
        prog_ids,
        extensions,
        writes,
    })
}

fn push_prog_id_writes(
    writes: &mut Vec<RegistryWriteOp>,
    prog_id: &str,
    friendly_type_name: &str,
    icon_value: &str,
    open_command: &str,
) {
    let base = format!(r"Software\Classes\{prog_id}");
    writes.push(RegistryWriteOp {
        subkey: base.clone(),
        value_name: None,
        value_data: friendly_type_name.to_owned(),
    });
    writes.push(RegistryWriteOp {
        subkey: format!(r"{base}\DefaultIcon"),
        value_name: None,
        value_data: icon_value.to_owned(),
    });
    writes.push(RegistryWriteOp {
        subkey: format!(r"{base}\shell\open\command"),
        value_name: None,
        value_data: open_command.to_owned(),
    });
}

/// Registers OxidePad under `HKEY_CURRENT_USER` for all supported file types, notifies
/// Windows Explorer to refresh file associations/icons, and opens Windows Default Apps
/// directly to OxidePad's registration page. Returns the number of registered extensions.
#[cfg(target_os = "windows")]
pub fn register_as_windows_default_handler(
    exe_path: &Path,
    groups: &[SyntaxFileTypeGroup],
    icon_dirs: &[PathBuf],
) -> anyhow::Result<usize> {
    let plan = build_windows_association_plan(exe_path, groups, icon_dirs)?;
    win_registry::apply_hkcu_writes(&plan.writes)?;
    win_registry::notify_shell_associations_changed();
    win_registry::open_default_apps_settings()?;
    Ok(plan.extensions.len())
}

#[cfg(not(target_os = "windows"))]
pub fn register_as_windows_default_handler(
    _exe_path: &Path,
    _groups: &[SyntaxFileTypeGroup],
    _icon_dirs: &[PathBuf],
) -> anyhow::Result<usize> {
    bail!("setting Windows default file associations is only supported on Windows")
}

#[cfg(target_os = "windows")]
mod win_registry {
    use std::collections::BTreeMap;
    use std::ffi::c_void;
    use std::ptr;

    use anyhow::{Context, bail};

    use super::{
        RegistryWriteOp, WINDOWS_DEFAULT_APPS_FALLBACK_URI, WINDOWS_DEFAULT_APPS_URI,
    };

    type Hkey = *mut c_void;

    // In Win32 `winreg.h`, `HKEY_CURRENT_USER` is `(HKEY)(ULONG_PTR)((LONG)0x80000001)`
    // which sign-extends on 64-bit Windows.
    const HKEY_CURRENT_USER: Hkey = (0x8000_0001_u32 as i32 as isize) as Hkey;
    const REG_OPTION_NON_VOLATILE: u32 = 0;
    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_SZ: u32 = 1;
    const ERROR_SUCCESS: i32 = 0;

    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    const SHCNF_IDLIST: u32 = 0x0000;
    const SW_SHOWNORMAL: i32 = 1;

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const S_OK: i32 = 0;
    const S_FALSE: i32 = 1;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegCreateKeyExW(
            hkey: Hkey,
            sub_key: *const u16,
            reserved: u32,
            class: *mut u16,
            options: u32,
            sam_desired: u32,
            security_attributes: *const c_void,
            result: *mut Hkey,
            disposition: *mut u32,
        ) -> i32;

        fn RegSetValueExW(
            hkey: Hkey,
            value_name: *const u16,
            reserved: u32,
            value_type: u32,
            data: *const u8,
            cb_data: u32,
        ) -> i32;

        fn RegCloseKey(hkey: Hkey) -> i32;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHChangeNotify(event_id: i32, flags: u32, item1: *const c_void, item2: *const c_void);

        fn ShellExecuteW(
            hwnd: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show_cmd: i32,
        ) -> isize;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
        fn CoUninitialize();
    }

    /// Ensures COM STA is initialized for `ShellExecuteW` on background threads and cleanly
    /// paired with `CoUninitialize` only when this call initialized COM.
    struct ComStaGuard {
        should_uninit: bool,
    }

    impl ComStaGuard {
        fn enter() -> Self {
            let hr = unsafe {
                CoInitializeEx(
                    ptr::null_mut(),
                    COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
                )
            };
            Self {
                should_uninit: hr == S_OK || hr == S_FALSE,
            }
        }
    }

    impl Drop for ComStaGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    fn to_wide_nul(s: &str) -> anyhow::Result<Vec<u16>> {
        if s.contains('\0') {
            bail!("registry string contains embedded NUL character");
        }
        Ok(s.encode_utf16().chain(std::iter::once(0)).collect())
    }

    pub(super) fn apply_hkcu_writes(writes: &[RegistryWriteOp]) -> anyhow::Result<()> {
        // Group writes by subkey so each HKCU key is opened and closed once instead of once per value.
        let mut grouped: BTreeMap<&str, Vec<&RegistryWriteOp>> = BTreeMap::new();
        for op in writes {
            grouped.entry(op.subkey.as_str()).or_default().push(op);
        }

        for (subkey, ops) in grouped {
            let subkey_w = to_wide_nul(subkey)?;
            let mut handle: Hkey = ptr::null_mut();
            let create_status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    subkey_w.as_ptr(),
                    0,
                    ptr::null_mut(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_WRITE,
                    ptr::null(),
                    &mut handle,
                    ptr::null_mut(),
                )
            };
            if create_status != ERROR_SUCCESS || handle.is_null() {
                bail!(
                    "failed to open HKCU\\{} (Win32 error {})",
                    subkey,
                    create_status
                );
            }

            let mut write_result: anyhow::Result<()> = Ok(());
            for op in ops {
                let name_w = match op.value_name.as_deref() {
                    Some(name) => match to_wide_nul(name) {
                        Ok(w) => Some(w),
                        Err(err) => {
                            write_result = Err(err);
                            break;
                        }
                    },
                    None => None,
                };
                let data_w = match to_wide_nul(&op.value_data) {
                    Ok(w) => w,
                    Err(err) => {
                        write_result = Err(err);
                        break;
                    }
                };
                let byte_len = match u32::try_from(data_w.len() * std::mem::size_of::<u16>())
                    .context("registry value exceeds u32 byte limit")
                {
                    Ok(len) => len,
                    Err(err) => {
                        write_result = Err(err);
                        break;
                    }
                };

                let name_ptr = name_w.as_ref().map_or(ptr::null(), |v| v.as_ptr());
                let set_status = unsafe {
                    RegSetValueExW(
                        handle,
                        name_ptr,
                        0,
                        REG_SZ,
                        data_w.as_ptr() as *const u8,
                        byte_len,
                    )
                };
                if set_status != ERROR_SUCCESS {
                    write_result = Err(anyhow::anyhow!(
                        "failed to write HKCU\\{} value {:?} (Win32 error {})",
                        op.subkey,
                        op.value_name,
                        set_status
                    ));
                    break;
                }
            }

            unsafe {
                let _ = RegCloseKey(handle);
            }
            write_result?;
        }
        Ok(())
    }

    pub(super) fn notify_shell_associations_changed() {
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, ptr::null(), ptr::null());
        }
    }

    pub(super) fn open_default_apps_settings() -> anyhow::Result<()> {
        let _com_guard = ComStaGuard::enter();
        let verb = to_wide_nul("open")?;
        let deep_link = to_wide_nul(WINDOWS_DEFAULT_APPS_URI)?;
        let result = unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                verb.as_ptr(),
                deep_link.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if result > 32 {
            return Ok(());
        }

        // Fallback for older Windows 10 builds that do not support the `registeredAppUser` query.
        let fallback = to_wide_nul(WINDOWS_DEFAULT_APPS_FALLBACK_URI)?;
        let fallback_result = unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                verb.as_ptr(),
                fallback.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if fallback_result > 32 {
            Ok(())
        } else {
            bail!(
                "could not open Windows Default Apps settings (ShellExecuteW returned {})",
                fallback_result
            )
        }
    }
}
