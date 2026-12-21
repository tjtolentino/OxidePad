pub mod http;
pub mod installer;
pub mod version;

use anyhow::Result;

pub use installer::{
    PreparedUpdate, WINDOWS_UPDATE_SCRIPT, is_safe_archive_entry_path,
    resolve_current_install_target, validate_update_zip, verify_dir_writable,
};
pub use version::{
    GITHUB_RELEASES_FALLBACK_URL, LATEST_RELEASE_API_URL, ParsedHttpsUrl, ParsedVersion,
    UpdateInfo, is_newer_version, normalize_display_version, parse_release_update, parse_version,
    validate_https_github_url,
};

fn build_user_agent(current_version: &str) -> String {
    format!("OxidePad/{}", normalize_display_version(current_version))
}

/// Checks GitHub's latest release API once and returns `Some(UpdateInfo)` when a newer release
/// with a `.zip` archive is available.
pub fn check_for_update(current_version: &str) -> Result<Option<UpdateInfo>> {
    let user_agent = build_user_agent(current_version);
    let json_bytes = http::fetch_github_json(LATEST_RELEASE_API_URL, &user_agent)?;
    parse_release_update(&json_bytes, current_version)
}

/// Verifies the running app's directory is writable, downloads the release `.zip` into a temporary
/// staging folder, validates its structure and paths, and returns a `PreparedUpdate` ready to
/// extract strictly into the same directory after OxidePad closes.
pub fn download_and_prepare_update(info: &UpdateInfo) -> Result<PreparedUpdate> {
    let (install_dir, exe_name) = resolve_current_install_target()?;
    verify_dir_writable(&install_dir)?;

    let staging_dir = installer::create_staging_dir()?;
    let zip_path = staging_dir.join("update.zip");
    let prepared = PreparedUpdate::new(staging_dir, zip_path.clone(), install_dir, exe_name.clone());

    let user_agent = build_user_agent(&info.current_version);
    http::download_github_asset(&info.download_url, &user_agent, &zip_path)?;
    validate_update_zip(&zip_path, &exe_name)?;

    Ok(prepared)
}
