use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

use oxidepad::storage::SessionStore;
use oxidepad::updater::installer::strip_windows_verbatim_prefix;
use oxidepad::updater::runner::{
    DEFAULT_MAIN_EXE_NAME, GitHubUpdateSource, UpdateConfig, run_update_workflow,
};
use oxidepad::updater::version::parse_version;

const FALLBACK_APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const ALLOWED_RELEASE_NOTES_FILENAME: &str = "pending_update_notes.md";

fn main() -> ExitCode {
    match parse_args_and_run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("oxidepadupdater error: {err:#}");
            ExitCode::from(1)
        }
    }
}

fn parse_args_and_run() -> Result<()> {
    let default_install_dir = resolve_default_install_dir()?;
    let allowed_app_dir = SessionStore::default_app_dir();
    let config = parse_cli_args(
        std::env::args().skip(1),
        &default_install_dir,
        &allowed_app_dir,
    )?;
    let source = GitHubUpdateSource;
    let _ = run_update_workflow(&config, &source)?;
    Ok(())
}

fn resolve_default_install_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("failed to resolve oxidepadupdater.exe path")?;
    let canonical = std::fs::canonicalize(&exe).unwrap_or(exe);
    let cleaned = strip_windows_verbatim_prefix(canonical);
    cleaned
        .parent()
        .map(Path::to_path_buf)
        .context("could not determine oxidepadupdater.exe installation directory")
}

fn normalize_dir_for_compare(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let cleaned = strip_windows_verbatim_prefix(resolved);
    let raw = cleaned
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_owned();
    #[cfg(target_os = "windows")]
    {
        raw.to_ascii_lowercase()
    }
    #[cfg(not(target_os = "windows"))]
    {
        raw
    }
}

fn validate_version_arg(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_'))
        || parse_version(trimmed).is_none()
    {
        bail!("invalid --current-version value: '{raw}'");
    }
    Ok(trimmed.to_owned())
}

fn validate_exe_name_arg(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || trimmed == "."
        || trimmed == ".."
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        || !trimmed.to_ascii_lowercase().ends_with(".exe")
    {
        bail!("invalid --exe-name value: '{raw}'");
    }
    Ok(trimmed.to_owned())
}

fn validate_install_dir_arg(candidate: &Path, expected_updater_dir: &Path) -> Result<PathBuf> {
    if !candidate.is_dir() {
        bail!(
            "--install-dir '{}' does not exist or is not a directory",
            candidate.display()
        );
    }
    let cand_norm = normalize_dir_for_compare(candidate);
    let expected_norm = normalize_dir_for_compare(expected_updater_dir);
    if cand_norm != expected_norm {
        bail!(
            "refusing --install-dir '{}' because it does not match the updater's own directory '{}'",
            candidate.display(),
            expected_updater_dir.display()
        );
    }
    Ok(expected_updater_dir.to_path_buf())
}

fn validate_release_notes_dest_arg(candidate: &Path, allowed_app_dir: &Path) -> Result<PathBuf> {
    let file_name = candidate
        .file_name()
        .and_then(|n| n.to_str())
        .context("invalid --release-notes-dest filename")?;
    if !file_name.eq_ignore_ascii_case(ALLOWED_RELEASE_NOTES_FILENAME) {
        bail!(
            "refusing --release-notes-dest '{}': filename must be '{ALLOWED_RELEASE_NOTES_FILENAME}'",
            candidate.display()
        );
    }
    let parent = candidate
        .parent()
        .context("invalid --release-notes-dest parent directory")?;
    if normalize_dir_for_compare(parent) != normalize_dir_for_compare(allowed_app_dir) {
        bail!(
            "refusing --release-notes-dest '{}' outside OxidePad app-data directory '{}'",
            candidate.display(),
            allowed_app_dir.display()
        );
    }
    Ok(allowed_app_dir.join(ALLOWED_RELEASE_NOTES_FILENAME))
}

fn parse_cli_args<I>(
    args: I,
    default_install_dir: &Path,
    allowed_app_dir: &Path,
) -> Result<UpdateConfig>
where
    I: IntoIterator<Item = String>,
{
    let mut install_dir: Option<PathBuf> = None;
    let mut current_version: Option<String> = None;
    let mut exe_name = DEFAULT_MAIN_EXE_NAME.to_owned();
    let mut parent_pid: Option<u32> = None;
    let mut release_notes_dest: Option<PathBuf> = None;
    let mut skip_relaunch = false;
    let mut force_replace = false;

    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--install-dir" => {
                let value = iter
                    .next()
                    .context("missing path value after --install-dir")?;
                install_dir = Some(validate_install_dir_arg(
                    Path::new(&value),
                    default_install_dir,
                )?);
            }
            "--current-version" => {
                let value = iter
                    .next()
                    .context("missing version value after --current-version")?;
                current_version = Some(validate_version_arg(&value)?);
            }
            "--exe-name" => {
                let value = iter
                    .next()
                    .context("missing filename value after --exe-name")?;
                exe_name = validate_exe_name_arg(&value)?;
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
                release_notes_dest = Some(validate_release_notes_dest_arg(
                    Path::new(&value),
                    allowed_app_dir,
                )?);
            }
            "--skip-relaunch" => {
                skip_relaunch = true;
            }
            "--force-replace" => {
                force_replace = true;
            }
            "-h" | "--help" => {
                println!(
                    "oxidepadupdater - Standalone OxidePad updater\n\
                     Options:\n\
                       --install-dir <DIR>         OxidePad installation folder (must match updater folder)\n\
                       --current-version <VER>     Currently installed OxidePad version\n\
                       --exe-name <NAME>           Main executable filename (default: oxidepad.exe)\n\
                       --parent-pid <PID>          PID of the launching OxidePad process\n\
                       --release-notes-dest <PATH> Optional path for pending_update_notes.md\n\
                       --skip-relaunch             Do not relaunch OxidePad after updating\n\
                       --force-replace             Extract and overwrite binaries even on hash mismatch"
                );
                std::process::exit(0);
            }
            other => {
                bail!("unrecognized argument '{other}'");
            }
        }
    }

    let resolved_dir = install_dir.unwrap_or_else(|| default_install_dir.to_path_buf());
    let version = current_version.unwrap_or_else(|| FALLBACK_APP_VERSION.to_owned());

    let mut config = UpdateConfig::new(resolved_dir, version);
    config.exe_name = exe_name;
    config.parent_pid = parent_pid;
    config.release_notes_dest = release_notes_dest;
    config.skip_relaunch = skip_relaunch;
    config.force_replace = force_replace;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_validation_blocks_arbitrary_paths_and_header_injection() {
        let root = tempfile::tempdir().expect("tempdir");
        let install_dir = root.path().join("install");
        let other_dir = root.path().join("other");
        let app_dir = root.path().join("app_data");
        std::fs::create_dir_all(&install_dir).unwrap();
        std::fs::create_dir_all(&other_dir).unwrap();
        std::fs::create_dir_all(&app_dir).unwrap();

        // Valid invocation succeeds.
        let valid_notes = app_dir.join("pending_update_notes.md");
        let cfg = parse_cli_args(
            vec![
                "--install-dir".into(),
                install_dir.to_string_lossy().into_owned(),
                "--current-version".into(),
                "26.12.25".into(),
                "--exe-name".into(),
                "oxidepad.exe".into(),
                "--release-notes-dest".into(),
                valid_notes.to_string_lossy().into_owned(),
                "--skip-relaunch".into(),
                "--force-replace".into(),
            ],
            &install_dir,
            &app_dir,
        )
        .expect("valid CLI args should parse");
        assert_eq!(cfg.current_version, "26.12.25");
        assert_eq!(cfg.exe_name, "oxidepad.exe");
        assert!(cfg.skip_relaunch);
        assert!(cfg.force_replace);

        // Foreign --install-dir is rejected.
        assert!(
            parse_cli_args(
                vec![
                    "--install-dir".into(),
                    other_dir.to_string_lossy().into_owned(),
                ],
                &install_dir,
                &app_dir,
            )
            .is_err()
        );

        // Arbitrary --release-notes-dest outside app_dir or wrong filename is rejected.
        assert!(
            parse_cli_args(
                vec![
                    "--release-notes-dest".into(),
                    other_dir.join("pending_update_notes.md").to_string_lossy().into_owned(),
                ],
                &install_dir,
                &app_dir,
            )
            .is_err()
        );
        assert!(
            parse_cli_args(
                vec![
                    "--release-notes-dest".into(),
                    app_dir.join("evil.bat").to_string_lossy().into_owned(),
                ],
                &install_dir,
                &app_dir,
            )
            .is_err()
        );

        // Drive-relative / ADS / non-.exe --exe-name rejected.
        for bad_exe in ["C:evil.exe", "oxidepad.exe:ads", "script.bat", "../a.exe"] {
            assert!(
                parse_cli_args(vec!["--exe-name".into(), bad_exe.into()], &install_dir, &app_dir)
                    .is_err(),
                "should reject --exe-name {bad_exe}"
            );
        }

        // CR/LF header injection or non-version --current-version rejected.
        for bad_ver in ["26.12.25\r\nX-Evil: 1", "not-a-version", "26.12.25 evil"] {
            assert!(
                parse_cli_args(
                    vec!["--current-version".into(), bad_ver.into()],
                    &install_dir,
                    &app_dir,
                )
                .is_err(),
                "should reject --current-version {bad_ver:?}"
            );
        }
    }
}
