use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/oxidepad.rc");
    println!("cargo:rerun-if-changed=assets/oxidepad.ico");
    println!("cargo:rerun-if-changed=plugins");

    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR set by Cargo"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR set by Cargo"));

    let src_plugins = manifest_dir.join("plugins");
    assert!(
        src_plugins.is_dir(),
        "required 'plugins' directory is missing at '{}'",
        src_plugins.display()
    );

    if let Some(profile_dir) = locate_cargo_profile_dir(&out_dir) {
        let dst_plugins = profile_dir.join("plugins");
        sync_directory_recursive(&src_plugins, &dst_plugins)
            .expect("failed copying 'plugins' directory into target output folder");
    }

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        compile_windows_resources(&manifest_dir, &out_dir);
    }
}

/// Resolves `<target-dir>/<profile>` (e.g. `target/release`) from Cargo's `OUT_DIR`
/// (`<target-dir>/<profile>/build/<pkg-hash>/out`).
fn locate_cargo_profile_dir(out_dir: &Path) -> Option<PathBuf> {
    for ancestor in out_dir.ancestors() {
        if ancestor.file_name().and_then(|n| n.to_str()) == Some("build") {
            return ancestor.parent().map(Path::to_path_buf);
        }
    }
    None
}

/// Recursively tracks every entry under `src` as a Cargo build dependency and mirrors
/// it into `dst` so the production output directory always includes `plugins\**\*`.
/// Skips symlinks and avoids rewriting files whose size and mtime are already up to date.
fn sync_directory_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    println!("cargo:rerun-if-changed={}", src.display());
    fs::create_dir_all(dst)?;

    let mut expected_names = HashSet::new();
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let src_path = entry.path();
        let file_name = entry.file_name();
        expected_names.insert(file_name.clone());
        let dst_path = dst.join(&file_name);

        if file_type.is_dir() {
            sync_directory_recursive(&src_path, &dst_path)?;
        } else if file_type.is_file() {
            println!("cargo:rerun-if-changed={}", src_path.display());
            if should_copy_file(&src_path, &dst_path) {
                fs::copy(&src_path, &dst_path)?;
            }
        }
    }

    // Prune stale files/folders removed from source `plugins/`.
    if let Ok(dst_entries) = fs::read_dir(dst) {
        for dst_entry in dst_entries.flatten() {
            if !expected_names.contains(&dst_entry.file_name()) {
                let stale = dst_entry.path();
                if dst_entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    let _ = fs::remove_dir_all(stale);
                } else {
                    let _ = fs::remove_file(stale);
                }
            }
        }
    }

    Ok(())
}

fn should_copy_file(src: &Path, dst: &Path) -> bool {
    let Ok(src_meta) = fs::metadata(src) else {
        return true;
    };
    let Ok(dst_meta) = fs::symlink_metadata(dst) else {
        return true;
    };
    if !dst_meta.is_file() || dst_meta.len() != src_meta.len() {
        return true;
    }
    match (src_meta.modified(), dst_meta.modified()) {
        (Ok(src_m), Ok(dst_m)) => dst_m < src_m,
        _ => true,
    }
}

fn parse_pkg_version_quad() -> (u16, u16, u16, u16) {
    let raw = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_owned());
    let mut parts = raw
        .split(['.', '-', '+'])
        .filter_map(|p| p.parse::<u16>().ok());
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

fn generate_windows_rc(
    bin_name: &str,
    original_filename: &str,
    file_description: &str,
    out_rc_path: &Path,
) {
    let (v1, v2, v3, v4) = parse_pkg_version_quad();
    let version_str = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_owned());
    // Note: `gpui_platform` already embeds a Windows RT_MANIFEST (`asInvoker`, Win10/11
    // compatibility, PerMonitorV2 DPI, SegmentHeap, Common-Controls v6), so we only embed
    // the icon and per-binary VS_VERSION_INFO here to avoid duplicate-manifest linker clashes.
    let rc_content = format!(
        r#"1 ICON "oxidepad.ico"

1 VERSIONINFO
FILEVERSION {v1},{v2},{v3},{v4}
PRODUCTVERSION {v1},{v2},{v3},{v4}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "OxidePad"
            VALUE "FileDescription", "{file_description}"
            VALUE "FileVersion", "{version_str}"
            VALUE "InternalName", "{bin_name}"
            VALUE "LegalCopyright", "MIT License - tjtolentino"
            VALUE "OriginalFilename", "{original_filename}"
            VALUE "ProductName", "OxidePad"
            VALUE "ProductVersion", "{version_str}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );
    fs::write(out_rc_path, rc_content)
        .unwrap_or_else(|err| panic!("failed writing '{}': {err}", out_rc_path.display()));
}

fn compile_windows_resources(manifest_dir: &Path, out_dir: &Path) {
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let assets_dir = manifest_dir.join("assets");
    let is_release = env::var("PROFILE").as_deref() == Ok("release");

    let targets = [
        (
            "oxidepad",
            "oxidepad.exe",
            "OxidePad - Fast GPU-accelerated tabbed notepad",
        ),
        (
            "oxidepadupdater",
            "oxidepadupdater.exe",
            "OxidePad Standalone Updater",
        ),
    ];

    for (bin_name, orig_name, description) in targets {
        let rc_path = out_dir.join(format!("{bin_name}.rc"));
        generate_windows_rc(bin_name, orig_name, description, &rc_path);

        if target_env == "gnu" {
            let out_obj = out_dir.join(format!("{bin_name}_res.o"));
            let status = Command::new("windres")
                .arg("-I")
                .arg(&assets_dir)
                .arg(&rc_path)
                .args(["-O", "coff", "-o"])
                .arg(&out_obj)
                .status()
                .expect("failed to invoke windres to compile Windows resources");
            assert!(
                status.success(),
                "windres failed compiling {}",
                rc_path.display()
            );
            println!("cargo:rustc-link-arg-bin={bin_name}={}", out_obj.display());
        } else if target_env == "msvc" {
            let out_res = out_dir.join(format!("{bin_name}_res.res"));
            let rc_status = Command::new("rc.exe")
                .arg("/nologo")
                .arg("/I")
                .arg(&assets_dir)
                .arg("/fo")
                .arg(&out_res)
                .arg(&rc_path)
                .status();

            match rc_status {
                Ok(status) if status.success() => {
                    println!("cargo:rustc-link-arg-bin={bin_name}={}", out_res.display());
                }
                Ok(status) => {
                    let msg = format!(
                        "rc.exe exited with status {status} while compiling {}",
                        rc_path.display()
                    );
                    if is_release {
                        panic!("{msg}");
                    } else {
                        println!("cargo:warning={msg}");
                    }
                }
                Err(err) => {
                    let msg = format!(
                        "rc.exe could not be invoked while compiling {}: {err}",
                        rc_path.display()
                    );
                    if is_release {
                        panic!("{msg}");
                    } else {
                        println!("cargo:warning={msg}");
                    }
                }
            }
        }
    }
}
