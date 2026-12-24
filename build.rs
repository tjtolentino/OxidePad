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
        compile_windows_icon(&out_dir);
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
fn sync_directory_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    println!("cargo:rerun-if-changed={}", src.display());
    fs::create_dir_all(dst)?;

    let mut expected_names = HashSet::new();
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let file_name = entry.file_name();
        expected_names.insert(file_name.clone());
        let dst_path = dst.join(&file_name);

        if src_path.is_dir() {
            sync_directory_recursive(&src_path, &dst_path)?;
        } else if src_path.is_file() {
            println!("cargo:rerun-if-changed={}", src_path.display());
            fs::copy(&src_path, &dst_path)?;
        }
    }

    // Prune stale files/folders removed from source `plugins/`.
    if let Ok(dst_entries) = fs::read_dir(dst) {
        for dst_entry in dst_entries.flatten() {
            if !expected_names.contains(&dst_entry.file_name()) {
                let stale = dst_entry.path();
                if stale.is_dir() {
                    let _ = fs::remove_dir_all(stale);
                } else {
                    let _ = fs::remove_file(stale);
                }
            }
        }
    }

    Ok(())
}

fn compile_windows_icon(out_dir: &Path) {
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "gnu" {
        let out_obj = out_dir.join("oxidepad_icon.o");
        let status = Command::new("windres")
            .args(["-I", "assets", "assets/oxidepad.rc", "-O", "coff", "-o"])
            .arg(&out_obj)
            .status()
            .expect("failed to invoke windres to compile Windows icon resource");
        assert!(
            status.success(),
            "windres failed compiling assets/oxidepad.rc"
        );
        println!("cargo:rustc-link-arg-bin=oxidepad={}", out_obj.display());
        println!(
            "cargo:rustc-link-arg-bin=UpdateOxidePad={}",
            out_obj.display()
        );
    } else if target_env == "msvc" {
        let out_res = out_dir.join("oxidepad_icon.res");
        if let Ok(status) = Command::new("rc.exe")
            .args(["/nologo", "/I", "assets", "/fo"])
            .arg(&out_res)
            .arg("assets/oxidepad.rc")
            .status()
            && status.success()
        {
            println!("cargo:rustc-link-arg-bin=oxidepad={}", out_res.display());
            println!(
                "cargo:rustc-link-arg-bin=UpdateOxidePad={}",
                out_res.display()
            );
        }
    }
}
