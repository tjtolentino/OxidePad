use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/oxidepad.rc");
    println!("cargo:rerun-if-changed=assets/oxidepad.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR set by Cargo"));
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "gnu" {
        let out_obj = out_dir.join("oxidepad_icon.o");
        let status = Command::new("windres")
            .args(["-I", "assets", "assets/oxidepad.rc", "-O", "coff", "-o"])
            .arg(&out_obj)
            .status()
            .expect("failed to invoke windres to compile Windows icon resource");
        assert!(status.success(), "windres failed compiling assets/oxidepad.rc");
        println!("cargo:rustc-link-arg-bin=oxidepad={}", out_obj.display());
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
        }
    }
}

