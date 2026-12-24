use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

use oxidepad::updater::installer::strip_windows_verbatim_prefix;
use oxidepad::updater::runner::{
    DEFAULT_MAIN_EXE_NAME, GitHubUpdateSource, UpdateConfig, run_update_workflow,
};

const FALLBACK_APP_VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    match parse_args_and_run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("UpdateOxidePad error: {err:#}");
            ExitCode::from(1)
        }
    }
}

fn parse_args_and_run() -> Result<()> {
    let config = parse_cli_args(std::env::args().skip(1))?;
    let source = GitHubUpdateSource;
    let _ = run_update_workflow(&config, &source)?;
    Ok(())
}

fn resolve_default_install_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("failed to resolve UpdateOxidePad.exe path")?;
    let canonical = std::fs::canonicalize(&exe).unwrap_or(exe);
    let cleaned = strip_windows_verbatim_prefix(canonical);
    cleaned
        .parent()
        .map(Path::to_path_buf)
        .context("could not determine UpdateOxidePad installation directory")
}

fn parse_cli_args<I>(args: I) -> Result<UpdateConfig>
where
    I: IntoIterator<Item = String>,
{
    let mut install_dir: Option<PathBuf> = None;
    let mut current_version: Option<String> = None;
    let mut exe_name = DEFAULT_MAIN_EXE_NAME.to_owned();
    let mut parent_pid: Option<u32> = None;
    let mut release_notes_dest: Option<PathBuf> = None;
    let mut skip_relaunch = false;

    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--install-dir" => {
                let value = iter
                    .next()
                    .context("missing path value after --install-dir")?;
                install_dir = Some(PathBuf::from(value));
            }
            "--current-version" => {
                let value = iter
                    .next()
                    .context("missing version value after --current-version")?;
                current_version = Some(value);
            }
            "--exe-name" => {
                let value = iter
                    .next()
                    .context("missing filename value after --exe-name")?;
                if value.trim().is_empty()
                    || value.contains('/')
                    || value.contains('\\')
                    || value.contains("..")
                {
                    bail!("invalid --exe-name value: '{value}'");
                }
                exe_name = value;
            }
            "--parent-pid" => {
                let value = iter
                    .next()
                    .context("missing numeric PID after --parent-pid")?;
                let parsed: u32 = value
                    .parse()
                    .with_context(|| format!("invalid --parent-pid value '{value}'"))?;
                if parsed > 0 {
                    parent_pid = Some(parsed);
                }
            }
            "--release-notes-dest" => {
                let value = iter
                    .next()
                    .context("missing path value after --release-notes-dest")?;
                release_notes_dest = Some(PathBuf::from(value));
            }
            "--skip-relaunch" => {
                skip_relaunch = true;
            }
            "-h" | "--help" => {
                println!(
                    "UpdateOxidePad - Standalone OxidePad updater\n\
                     Options:\n\
                       --install-dir <DIR>         OxidePad installation folder (default: updater folder)\n\
                       --current-version <VER>     Currently installed OxidePad version\n\
                       --exe-name <NAME>           Main executable filename (default: oxidepad.exe)\n\
                       --parent-pid <PID>          PID of the launching OxidePad process\n\
                       --release-notes-dest <PATH> Optional path for pending_update_notes.md\n\
                       --skip-relaunch             Do not relaunch OxidePad after updating"
                );
                std::process::exit(0);
            }
            other => {
                bail!("unrecognized argument '{other}'");
            }
        }
    }

    let resolved_dir = match install_dir {
        Some(dir) => dir,
        None => resolve_default_install_dir()?,
    };
    let version = current_version.unwrap_or_else(|| FALLBACK_APP_VERSION.to_owned());

    let mut config = UpdateConfig::new(resolved_dir, version);
    config.exe_name = exe_name;
    config.parent_pid = parent_pid;
    config.release_notes_dest = release_notes_dest;
    config.skip_relaunch = skip_relaunch;
    Ok(config)
}
