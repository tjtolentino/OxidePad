pub mod checksum;
pub mod http;
pub mod installer;
pub mod runner;
pub mod version;
pub mod zip_extract;

use std::path::Path;

use anyhow::Result;

pub use checksum::{
    ExpectedChecksum, GITHUB_CHECKSUM_FILE_URL, GITHUB_UPDATER_CHECKSUM_FILE_URL,
    ManifestHashComparison, compute_file_sha256, format_multi_sha256_manifest,
    format_sha256_manifest, hashes_match, normalize_sha256_hex, parse_sha256_manifest,
    verify_file_sha256,
};
pub use http::resolve_redirect_url;
pub use installer::{
    cleanup_old_updater_binary, is_safe_archive_entry_path, launch_external_updater,
    launch_external_updater_with_options, resolve_current_install_target, validate_update_zip,
    verify_dir_writable,
};
pub use runner::{
    DEFAULT_MAIN_EXE_NAME, GitHubUpdateSource, MAX_LIVE_LOG_LINES, MAX_LIVE_LOG_TAIL_BYTES,
    UPDATER_EXE_NAME, UPDATER_LOG_FILE_NAME, UPDATER_OLD_EXE_NAME, UpdateConfig, UpdateLogger,
    UpdateRunOutcome, UpdateSource, compare_local_hashes_against_manifest, read_updater_log_tail,
    resolve_updater_log_path, run_update_workflow,
};
pub use version::{
    GITHUB_RELEASES_FALLBACK_URL, LATEST_RELEASE_API_URL, ParsedHttpsUrl, ParsedVersion,
    UpdateCheckOutcome, UpdateInfo, evaluate_release_update, format_release_notes_tab,
    is_newer_version, normalize_display_version, parse_release_update, parse_version,
    resolve_latest_release, validate_https_github_url,
};
pub use zip_extract::{ExtractedArchive, extract_update_zip, is_allowed_release_entry_path};

fn build_user_agent(current_version: &str) -> String {
    format!("OxidePad/{}", normalize_display_version(current_version))
}

/// Compares the running installation's executable SHA-256 hash(es) against the remote checksum
/// manifest(s) via `source`, fetching GitHub's latest release metadata only when a hash differs.
pub fn check_for_update_with_source(
    install_dir: &Path,
    exe_name: &str,
    current_version: &str,
    checksum_url: &str,
    updater_checksum_url: Option<&str>,
    release_api_url: &str,
    source: &dyn UpdateSource,
) -> Result<UpdateCheckOutcome> {
    let user_agent = build_user_agent(current_version);
    let comparison = compare_local_hashes_against_manifest(
        install_dir,
        exe_name,
        checksum_url,
        updater_checksum_url,
        &user_agent,
        source,
        None,
    )?;

    if !comparison.update_needed() {
        let latest_version = comparison
            .manifest_version
            .unwrap_or_else(|| normalize_display_version(current_version));
        return Ok(UpdateCheckOutcome::UpToDate { latest_version });
    }

    let json_bytes = source.fetch_release_json(release_api_url, &user_agent)?;
    resolve_latest_release(
        &json_bytes,
        current_version,
        comparison.manifest_version.as_deref(),
    )
}

/// Checks the remote SHA-256 checksum manifest(s) against the running installation's binaries
/// and returns a detailed outcome suitable for background checks and status-bar feedback.
pub fn check_for_update_detailed(current_version: &str) -> Result<UpdateCheckOutcome> {
    let (install_dir, exe_name) = resolve_current_install_target()?;
    let source = GitHubUpdateSource;
    check_for_update_with_source(
        &install_dir,
        &exe_name,
        current_version,
        GITHUB_CHECKSUM_FILE_URL,
        Some(GITHUB_UPDATER_CHECKSUM_FILE_URL),
        LATEST_RELEASE_API_URL,
        &source,
    )
}

/// Checks the remote SHA-256 checksum manifest(s) once and returns `Some(UpdateInfo)` when
/// installed binaries differ from the manifest and a release `.zip` archive is available.
pub fn check_for_update(current_version: &str) -> Result<Option<UpdateInfo>> {
    match check_for_update_detailed(current_version)? {
        UpdateCheckOutcome::UpdateAvailable(info) => Ok(Some(info)),
        _ => Ok(None),
    }
}
