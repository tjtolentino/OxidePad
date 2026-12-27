pub mod checksum;
pub mod http;
pub mod installer;
pub mod runner;
pub mod version;
pub mod zip_extract;

use anyhow::Result;

pub use checksum::{
    ExpectedChecksum, GITHUB_CHECKSUM_FILE_URL, compute_file_sha256, format_multi_sha256_manifest,
    format_sha256_manifest, normalize_sha256_hex, parse_sha256_manifest, verify_file_sha256,
};
pub use http::resolve_redirect_url;
pub use installer::{
    cleanup_old_updater_binary, is_safe_archive_entry_path, launch_external_updater,
    resolve_current_install_target, validate_update_zip, verify_dir_writable,
};
pub use runner::{
    DEFAULT_MAIN_EXE_NAME, GitHubUpdateSource, MAX_LIVE_LOG_LINES, MAX_LIVE_LOG_TAIL_BYTES,
    UPDATER_EXE_NAME, UPDATER_LOG_FILE_NAME, UPDATER_OLD_EXE_NAME, UpdateConfig, UpdateLogger,
    UpdateRunOutcome, UpdateSource, read_updater_log_tail, resolve_updater_log_path,
    run_update_workflow,
};
pub use version::{
    GITHUB_RELEASES_FALLBACK_URL, LATEST_RELEASE_API_URL, ParsedHttpsUrl, ParsedVersion,
    UpdateCheckOutcome, UpdateInfo, evaluate_release_update, format_release_notes_tab,
    is_newer_version, normalize_display_version, parse_release_update, parse_version,
    validate_https_github_url,
};
pub use zip_extract::{ExtractedArchive, extract_update_zip, is_allowed_release_entry_path};

fn build_user_agent(current_version: &str) -> String {
    format!("OxidePad/{}", normalize_display_version(current_version))
}

/// Checks GitHub's latest release API once and returns a detailed outcome suitable for both
/// background checks and descriptive status-bar feedback.
pub fn check_for_update_detailed(current_version: &str) -> Result<UpdateCheckOutcome> {
    let user_agent = build_user_agent(current_version);
    let json_bytes = http::fetch_github_json(LATEST_RELEASE_API_URL, &user_agent)?;
    evaluate_release_update(&json_bytes, current_version)
}

/// Checks GitHub's latest release API once and returns `Some(UpdateInfo)` when a newer release
/// with a `.zip` archive is available.
pub fn check_for_update(current_version: &str) -> Result<Option<UpdateInfo>> {
    match check_for_update_detailed(current_version)? {
        UpdateCheckOutcome::UpdateAvailable(info) => Ok(Some(info)),
        _ => Ok(None),
    }
}
