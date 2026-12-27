use std::fs;
use std::io::Write;
use std::path::Path;

use flate2::Compression;
use flate2::write::DeflateEncoder;

use oxidepad::editor::Document;
use oxidepad::storage::{AppSettings, SessionStore};
use oxidepad::syntax::SyntaxRegistry;
use oxidepad::updater::{
    BinaryHashStatus, GITHUB_CHECKSUM_FILE_URL, GITHUB_UPDATER_CHECKSUM_FILE_URL,
    LATEST_RELEASE_API_URL, MAX_LIVE_LOG_LINES, MAX_LIVE_LOG_TAIL_BYTES, UPDATER_EXE_NAME,
    UPDATER_LOG_FILE_NAME, UPDATER_OLD_EXE_NAME, UpdateCheckOutcome, UpdateConfig, UpdateLogger,
    UpdateRunOutcome, UpdateSource, check_for_update_with_source, compute_file_sha256,
    evaluate_release_update, extract_update_zip, format_multi_sha256_manifest,
    format_release_notes_tab, format_sha256_manifest, is_allowed_release_entry_path,
    is_newer_version, is_safe_archive_entry_path, parse_release_update, parse_sha256_manifest,
    parse_version, read_updater_log_tail, resolve_redirect_url, run_update_workflow,
    validate_https_github_url, validate_update_zip, verify_dir_writable, verify_file_sha256,
    verify_installed_hashes_with_source,
};

/// Minimal IEEE CRC-32 for building valid uncompressed (STORE) ZIP archives in tests
/// without requiring any extra dev-dependencies.
fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Builds a valid uncompressed ZIP archive containing the provided `(entry_name, bytes)` pairs.
fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central_dir = Vec::new();

    for &(name, content) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(content);
        let size = content.len() as u32;
        let local_offset = out.len() as u32;

        // Local file header (PK\x03\x04)
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // general purpose flags
        out.extend_from_slice(&0u16.to_le_bytes()); // compression method: STORE (0)
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes()); // compressed size
        out.extend_from_slice(&size.to_le_bytes()); // uncompressed size
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(content);

        // Central directory header (PK\x01\x02)
        central_dir.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // flags
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // method: STORE
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central_dir.extend_from_slice(&crc.to_le_bytes());
        central_dir.extend_from_slice(&size.to_le_bytes());
        central_dir.extend_from_slice(&size.to_le_bytes());
        central_dir.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // disk number
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central_dir.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central_dir.extend_from_slice(&local_offset.to_le_bytes());
        central_dir.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central_dir.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central_dir);

    // End of Central Directory record (PK\x05\x06)
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len

    out
}

#[test]
fn version_parsing_and_numeric_comparison() {
    assert!(is_newer_version("26.12.20", "v26.12.21"));
    assert!(is_newer_version("26.12.9", "v26.12.20"));
    assert!(is_newer_version("26.12.20", "27.1.1"));
    assert!(is_newer_version("26.12.20", "26.12.20a"));
    assert!(is_newer_version("26.12.20a", "26.12.20b"));
    assert!(is_newer_version("26.12.20-rc1", "26.12.20"));
    assert!(is_newer_version("26.12.20", "261221a"));

    assert!(!is_newer_version("26.12.20", "v26.12.20"));
    assert!(!is_newer_version("26.12.21", "v26.12.20"));
    assert!(!is_newer_version("26.12.20", "26.12.20-beta1"));
    assert!(!is_newer_version("26.12.20", "not-a-version"));
    assert_eq!(parse_version(""), None);
    assert_eq!(parse_version("v"), None);
}

#[test]
fn github_url_validation_blocks_http_and_untrusted_hosts() {
    assert!(validate_https_github_url(LATEST_RELEASE_API_URL).is_ok());
    assert!(
        validate_https_github_url(
            "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.21/oxidepad_261221a.zip"
        )
        .is_ok()
    );
    assert!(
        validate_https_github_url(
            "https://objects.githubusercontent.com/github-production-release-asset/123"
        )
        .is_ok()
    );

    assert!(validate_https_github_url("http://github.com/tjtolentino/OxidePad").is_err());
    assert!(validate_https_github_url("https://evil.example.com/oxidepad.zip").is_err());
    assert!(validate_https_github_url("https://github.com.evil.example.com/a.zip").is_err());
    assert!(validate_https_github_url("https://github.com@evil.example.com/a.zip").is_err());
    assert!(validate_https_github_url("https://github.com/a b.zip").is_err());
}

#[test]
fn parse_release_update_selects_windows_zip_and_ignores_drafts_or_older() {
    let payload = br#"{
        "tag_name": "v26.12.21",
        "name": "OxidePad v26.12.21",
        "html_url": "https://github.com/tjtolentino/OxidePad/releases/tag/v26.12.21",
        "draft": false,
        "prerelease": false,
        "assets": [
            {
                "name": "checksums.txt",
                "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.21/checksums.txt",
                "size": 128
            },
            {
                "name": "source.zip",
                "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.21/source.zip",
                "size": 1000
            },
            {
                "name": "oxidepad-v26.12.21-windows-x86_64.zip",
                "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.21/oxidepad-v26.12.21-windows-x86_64.zip",
                "size": 5242880
            }
        ]
    }"#;

    let update = parse_release_update(payload, "26.12.20")
        .expect("JSON should parse")
        .expect("newer update should be found");
    assert_eq!(update.current_version, "26.12.20");
    assert_eq!(update.latest_version, "26.12.21");
    assert_eq!(update.asset_name, "oxidepad-v26.12.21-windows-x86_64.zip");
    assert_eq!(update.asset_size, Some(5_242_880));

    // Same version returns None.
    assert_eq!(parse_release_update(payload, "26.12.21").unwrap(), None);

    // Build-package style naming (`oxidepad_261221a.zip`) is also picked cleanly.
    let compact_payload = br#"{
        "tag_name": "v26.12.21",
        "html_url": "https://github.com/tjtolentino/OxidePad/releases/tag/v26.12.21",
        "draft": false,
        "prerelease": false,
        "assets": [
            {
                "name": "oxidepad_261221a.zip",
                "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.21/oxidepad_261221a.zip",
                "size": 4096
            }
        ]
    }"#;
    let compact = parse_release_update(compact_payload, "26.12.20")
        .unwrap()
        .expect("compact zip should match");
    assert_eq!(compact.asset_name, "oxidepad_261221a.zip");

    // Prereleases and untrusted download hosts are skipped.
    let prerelease_payload = br#"{
        "tag_name": "v26.12.22",
        "prerelease": true,
        "assets": [{
            "name": "oxidepad_261222a.zip",
            "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.22/oxidepad_261222a.zip"
        }]
    }"#;
    assert_eq!(parse_release_update(prerelease_payload, "26.12.20").unwrap(), None);

    let untrusted_payload = br#"{
        "tag_name": "v26.12.22",
        "assets": [{
            "name": "oxidepad_261222a.zip",
            "browser_download_url": "https://evil.example.com/oxidepad_261222a.zip"
        }]
    }"#;
    assert_eq!(parse_release_update(untrusted_payload, "26.12.20").unwrap(), None);
}

#[test]
fn evaluate_release_update_reports_missing_assets_and_flexible_versions() {
    // Release tagged `latest` with numeric title `26.12.24` but no uploaded zip assets.
    let missing_asset_payload = br#"{
        "tag_name": "latest",
        "name": "26.12.24",
        "html_url": "https://github.com/tjtolentino/OxidePad/releases/tag/latest",
        "draft": false,
        "prerelease": false,
        "assets": []
    }"#;
    assert_eq!(
        evaluate_release_update(missing_asset_payload, "26.12.21").unwrap(),
        UpdateCheckOutcome::MissingReleaseAsset {
            latest_version: "26.12.24".to_owned(),
            release_url: "https://github.com/tjtolentino/OxidePad/releases/tag/latest".to_owned(),
        }
    );
    assert_eq!(
        evaluate_release_update(missing_asset_payload, "26.12.24").unwrap(),
        UpdateCheckOutcome::UpToDate {
            latest_version: "26.12.24".to_owned(),
        }
    );

    // Release tagged `latest` with a descriptive title containing the version token.
    let descriptive_title_payload = br#"{
        "tag_name": "latest",
        "name": "OxidePad v26.12.24",
        "html_url": "https://github.com/tjtolentino/OxidePad/releases/tag/latest",
        "draft": false,
        "prerelease": false,
        "assets": [{
            "name": "oxidepad_261224a.zip",
            "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/latest/oxidepad_261224a.zip",
            "size": 5474714
        }]
    }"#;
    match evaluate_release_update(descriptive_title_payload, "26.12.23").unwrap() {
        UpdateCheckOutcome::UpdateAvailable(info) => {
            assert_eq!(info.latest_version, "26.12.24");
            assert_eq!(info.asset_name, "oxidepad_261224a.zip");
        }
        other => panic!("expected UpdateAvailable, got {other:?}"),
    }

    // Release tagged `latest` with a non-version title falls back to the zip filename date
    // without triggering an infinite same-day update loop from the `a-z` package suffix.
    let zip_fallback_payload = br#"{
        "tag_name": "latest",
        "name": "Latest Build",
        "html_url": "https://github.com/tjtolentino/OxidePad/releases/tag/latest",
        "draft": false,
        "prerelease": false,
        "assets": [{
            "name": "oxidepad_261224a.zip",
            "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/latest/oxidepad_261224a.zip",
            "size": 5474714
        }]
    }"#;
    match evaluate_release_update(zip_fallback_payload, "26.12.23").unwrap() {
        UpdateCheckOutcome::UpdateAvailable(info) => {
            assert_eq!(info.latest_version, "26.12.24");
        }
        other => panic!("expected UpdateAvailable, got {other:?}"),
    }
    assert_eq!(
        evaluate_release_update(zip_fallback_payload, "26.12.24").unwrap(),
        UpdateCheckOutcome::UpToDate {
            latest_version: "26.12.24".to_owned(),
        }
    );

    // Release notes body & published_at are parsed and formatted for the "New Updates" tab,
    // and null/empty bodies produce a clear fallback message.
    let notes_payload = br###"{
        "tag_name": "latest",
        "name": "26.12.24",
        "html_url": "https://github.com/tjtolentino/OxidePad/releases/tag/latest",
        "published_at": "2026-12-23T16:10:09Z",
        "body": "## Fixes\r\n- Better recovery\r\n\r\n## Features\r\n- Aligned tabs",
        "assets": [{
            "name": "oxidepad_261224a.zip",
            "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/latest/oxidepad_261224a.zip",
            "size": 5474714
        }]
    }"###;
    let info = parse_release_update(notes_payload, "26.12.23")
        .unwrap()
        .expect("update should be found");
    assert_eq!(info.published_at.as_deref(), Some("2026-12-23T16:10:09Z"));
    let formatted = format_release_notes_tab(&info);
    assert!(formatted.contains("# OxidePad v26.12.24"));
    assert!(formatted.contains("Updated from v26.12.23 to v26.12.24"));
    assert!(formatted.contains("Published: 2026-12-23T16:10:09Z"));
    assert!(formatted.contains("## Fixes\n- Better recovery"));

    let null_body_payload = br#"{
        "tag_name": "v26.12.24",
        "body": null,
        "assets": [{
            "name": "oxidepad_261224a.zip",
            "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.24/oxidepad_261224a.zip"
        }]
    }"#;
    let null_info = parse_release_update(null_body_payload, "26.12.23")
        .unwrap()
        .expect("null body release should still parse");
    assert!(format_release_notes_tab(&null_info).contains("No release notes were provided"));
}

#[test]
fn pending_update_notes_are_consumed_once_from_session_store() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));
    assert_eq!(store.take_pending_update_notes(), None);

    fs::create_dir_all(store.root_dir()).unwrap();
    fs::write(
        store.pending_update_notes_path(),
        "# OxidePad v26.12.24\n\n- Fixed updater\n",
    )
    .unwrap();

    let first = store.take_pending_update_notes();
    assert_eq!(
        first.as_deref(),
        Some("# OxidePad v26.12.24\n\n- Fixed updater\n")
    );
    assert!(!store.pending_update_notes_path().exists());
    assert_eq!(store.take_pending_update_notes(), None);
}

#[test]
fn zip_validation_accepts_valid_archives_and_rejects_traversal_or_missing_exe() {
    assert!(is_safe_archive_entry_path("oxidepad.exe"));
    assert!(is_safe_archive_entry_path("plugins/syntax/rust.toml"));
    assert!(!is_safe_archive_entry_path("../oxidepad.exe"));
    assert!(!is_safe_archive_entry_path("plugins/../../evil.exe"));
    assert!(!is_safe_archive_entry_path("/etc/passwd"));
    assert!(!is_safe_archive_entry_path(r"\Windows\System32\cmd.exe"));
    assert!(!is_safe_archive_entry_path(r"C:\evil.exe"));

    let dir = tempfile::tempdir().expect("tempdir");
    verify_dir_writable(dir.path()).expect("tempdir should be writable");

    // 1. Valid flat release zip.
    let flat_zip = dir.path().join("flat.zip");
    fs::write(
        &flat_zip,
        build_stored_zip(&[
            ("oxidepad.exe", b"new-binary"),
            ("plugins/syntax/rust.toml", b"id = \"rust\""),
        ]),
    )
    .unwrap();
    validate_update_zip(&flat_zip, "oxidepad.exe").expect("flat archive should be valid");

    // 2. Valid single-wrapper-folder release zip.
    let wrapped_zip = dir.path().join("wrapped.zip");
    fs::write(
        &wrapped_zip,
        build_stored_zip(&[
            ("oxidepad-v26.12.21/oxidepad.exe", b"new-binary"),
            ("oxidepad-v26.12.21/plugins/themes/nord.toml", b"id = \"nord\""),
        ]),
    )
    .unwrap();
    validate_update_zip(&wrapped_zip, "oxidepad.exe").expect("wrapped archive should be valid");

    // 3. Zip Slip traversal entry is rejected.
    let traversal_zip = dir.path().join("traversal.zip");
    fs::write(
        &traversal_zip,
        build_stored_zip(&[
            ("oxidepad.exe", b"new-binary"),
            ("../escape.txt", b"malicious"),
        ]),
    )
    .unwrap();
    assert!(validate_update_zip(&traversal_zip, "oxidepad.exe").is_err());

    // 4. Archive missing oxidepad.exe is rejected.
    let missing_exe_zip = dir.path().join("missing_exe.zip");
    fs::write(
        &missing_exe_zip,
        build_stored_zip(&[("plugins/syntax/rust.toml", b"id = \"rust\"")]),
    )
    .unwrap();
    assert!(validate_update_zip(&missing_exe_zip, "oxidepad.exe").is_err());

    // 5. Corrupted non-ZIP payload is rejected.
    let junk = dir.path().join("junk.zip");
    fs::write(&junk, b"definitely not a zip file").unwrap();
    assert!(validate_update_zip(&junk, "oxidepad.exe").is_err());
}

#[test]
fn check_updates_on_startup_setting_defaults_true_and_persists() {
    assert!(AppSettings::default().check_updates_on_startup);

    // Legacy session JSON without `check_updates_on_startup` should default to `true`.
    let legacy_json = r#"{
        "theme_id": "oxide-dark",
        "tab_position": "top",
        "font_family": "Consolas",
        "word_wrap": false,
        "show_line_numbers": true,
        "font_size": 14.0,
        "autosave_enabled": true,
        "autosave_interval_secs": 3
    }"#;
    let parsed: AppSettings = serde_json::from_str(legacy_json).expect("legacy settings parse");
    assert!(parsed.check_updates_on_startup);

    // Persisting `false` through SessionStore restores `false`.
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));
    let settings = AppSettings {
        check_updates_on_startup: false,
        ..AppSettings::default()
    };
    let mut docs = vec![Document::new_untitled("tab-1", 1)];
    store.perform_autosave(&settings, &mut docs, 0, 2, &[]).unwrap();

    let reg = SyntaxRegistry::new_plain_only();
    let (manifest, _) = store.load_session(&reg).expect("session should load");
    assert!(!manifest.settings.check_updates_on_startup);
}

/// Builds a valid DEFLATE-compressed ZIP archive containing `(entry_name, bytes)` pairs.
fn build_deflated_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central_dir = Vec::new();

    for &(name, content) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(content);
        let uncompressed_size = content.len() as u32;

        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(content).unwrap();
        let compressed = encoder.finish().unwrap();
        let compressed_size = compressed.len() as u32;
        let local_offset = out.len() as u32;

        // Local file header (PK\x03\x04)
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes()); // DEFLATE (8)
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&compressed_size.to_le_bytes());
        out.extend_from_slice(&uncompressed_size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&compressed);

        // Central directory entry (PK\x01\x02)
        central_dir.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central_dir.extend_from_slice(&20u16.to_le_bytes());
        central_dir.extend_from_slice(&20u16.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&8u16.to_le_bytes()); // DEFLATE (8)
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&crc.to_le_bytes());
        central_dir.extend_from_slice(&compressed_size.to_le_bytes());
        central_dir.extend_from_slice(&uncompressed_size.to_le_bytes());
        central_dir.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&0u32.to_le_bytes());
        central_dir.extend_from_slice(&local_offset.to_le_bytes());
        central_dir.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central_dir.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central_dir);

    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    out
}

struct MockUpdateSource {
    release_json: Vec<u8>,
    checksum_text: String,
    zip_bytes: Vec<u8>,
}

impl UpdateSource for MockUpdateSource {
    fn fetch_release_json(&self, _url: &str, _user_agent: &str) -> anyhow::Result<Vec<u8>> {
        Ok(self.release_json.clone())
    }

    fn fetch_checksum_text(&self, _url: &str, _user_agent: &str) -> anyhow::Result<String> {
        Ok(self.checksum_text.clone())
    }

    fn download_zip(&self, _url: &str, _user_agent: &str, dest_path: &Path) -> anyhow::Result<u64> {
        fs::write(dest_path, &self.zip_bytes)?;
        Ok(self.zip_bytes.len() as u64)
    }
}

#[test]
fn sha256_manifest_parsing_formatting_and_file_verification() {
    let dir = tempfile::tempdir().expect("tempdir");

    // Verify FIPS 180-4 NIST standard test vectors (empty, "abc", and 56-byte boundary).
    let empty_file = dir.path().join("empty.bin");
    fs::write(&empty_file, b"").unwrap();
    assert_eq!(
        compute_file_sha256(&empty_file).unwrap(),
        "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855"
    );

    let abc_file = dir.path().join("abc.bin");
    fs::write(&abc_file, b"abc").unwrap();
    assert_eq!(
        compute_file_sha256(&abc_file).unwrap(),
        "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"
    );

    let boundary_file = dir.path().join("boundary.bin");
    fs::write(
        &boundary_file,
        b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
    )
    .unwrap();
    assert_eq!(
        compute_file_sha256(&boundary_file).unwrap(),
        "248D6A61D20638B8E5C026930C3E6039A33CE45964FF2167F6ECEDD419DB06C1"
    );

    let sample = dir.path().join("oxidepad.exe");
    fs::write(&sample, b"hello oxidepad").unwrap();

    let computed = compute_file_sha256(&sample).unwrap();
    assert_eq!(computed.len(), 64);

    let (ok, actual) = verify_file_sha256(&sample, &computed.to_ascii_lowercase()).unwrap();
    assert!(ok);
    assert_eq!(actual, computed);

    let wrong = "0".repeat(64);
    let (ok_wrong, _) = verify_file_sha256(&sample, &wrong).unwrap();
    assert!(!ok_wrong);

    // Canonical format round-trips cleanly.
    let manifest = format_sha256_manifest("v26.12.24", "oxidepad.exe", &computed).unwrap();
    let parsed = parse_sha256_manifest(&manifest).unwrap();
    assert_eq!(parsed.version.as_deref(), Some("26.12.24"));
    assert_eq!(parsed.filename.as_deref(), Some("oxidepad.exe"));
    assert_eq!(parsed.sha256, computed);

    // Key-value format and bare hash are also accepted.
    let kv = format!("version=26.12.25\nsha256={}\nfile=oxidepad.exe\n", computed.to_ascii_lowercase());
    let parsed_kv = parse_sha256_manifest(&kv).unwrap();
    assert_eq!(parsed_kv.version.as_deref(), Some("26.12.25"));
    assert_eq!(parsed_kv.sha256, computed);

    let parsed_bare = parse_sha256_manifest(&computed).unwrap();
    assert_eq!(parsed_bare.version, None);
    assert_eq!(parsed_bare.sha256, computed);

    assert!(parse_sha256_manifest("not-a-valid-hash").is_err());
}

#[test]
fn zip_extraction_supports_stored_and_deflate_and_blocks_traversal() {
    let dir = tempfile::tempdir().expect("tempdir");

    // 1. Deflate-compressed archive with a single wrapper folder.
    let deflated_zip = dir.path().join("deflated.zip");
    let exe_bytes = b"oxidepad-binary-payload-repeated-repeated-repeated";
    let plugin_bytes = b"id = \"rust\"\nname = \"Rust\"\n";
    fs::write(
        &deflated_zip,
        build_deflated_zip(&[
            ("oxidepad-v26.12.25/oxidepad.exe", exe_bytes),
            ("oxidepad-v26.12.25/plugins/syntax/rust.toml", plugin_bytes),
        ]),
    )
    .unwrap();

    let extract_dir = dir.path().join("out_deflate");
    let extracted = extract_update_zip(&deflated_zip, &extract_dir, "oxidepad.exe")
        .expect("deflated archive should extract");
    assert_eq!(
        fs::read(extracted.payload_root.join("oxidepad.exe")).unwrap(),
        exe_bytes
    );
    assert_eq!(
        fs::read(extracted.payload_root.join("plugins/syntax/rust.toml")).unwrap(),
        plugin_bytes
    );

    // 2. Malicious Zip Slip traversal archive is rejected without writing outside dest_dir.
    let bad_zip = dir.path().join("bad.zip");
    fs::write(
        &bad_zip,
        build_stored_zip(&[
            ("oxidepad.exe", b"tampered"),
            ("../outside_escape.txt", b"nope"),
        ]),
    )
    .unwrap();
    assert!(extract_update_zip(&bad_zip, &dir.path().join("out_bad"), "oxidepad.exe").is_err());
    assert!(!dir.path().join("outside_escape.txt").exists());
}

#[test]
fn update_workflow_verifies_hash_replaces_files_logs_and_cleans_up() {
    let root = tempfile::tempdir().expect("tempdir");
    let install_dir = root.path().join("app_folder");
    let app_data_dir = root.path().join("app_data");
    let notes_dest = app_data_dir.join("pending_update_notes.md");
    fs::create_dir_all(install_dir.join("plugins/syntax")).unwrap();

    // Seed old installation files (including an existing oxidepadupdater.exe).
    fs::write(install_dir.join("oxidepad.exe"), b"old-binary-v1").unwrap();
    fs::write(install_dir.join(UPDATER_EXE_NAME), b"old-updater-v1").unwrap();
    fs::write(install_dir.join("plugins/syntax/rust.toml"), b"old-rust").unwrap();

    let new_exe_bytes = b"new-verified-oxidepad-binary-v2";
    let new_updater_bytes = b"new-updater-v2";
    let temp_exe_file = root.path().join("new_exe_for_hash.bin");
    let temp_updater_file = root.path().join("new_updater_for_hash.bin");
    fs::write(&temp_exe_file, new_exe_bytes).unwrap();
    fs::write(&temp_updater_file, new_updater_bytes).unwrap();
    let expected_hash = compute_file_sha256(&temp_exe_file).unwrap();
    let expected_updater_hash = compute_file_sha256(&temp_updater_file).unwrap();

    let checksum_manifest = format_multi_sha256_manifest(
        "26.12.25",
        &[
            ("oxidepad.exe", &expected_hash),
            (UPDATER_EXE_NAME, &expected_updater_hash),
        ],
    )
    .unwrap();
    let release_json = br###"{
        "tag_name": "v26.12.25",
        "name": "OxidePad v26.12.25",
        "html_url": "https://github.com/tjtolentino/OxidePad/releases/tag/v26.12.25",
        "published_at": "2026-12-25T00:00:00Z",
        "body": "## Changes\n- Standalone updater with SHA-256 verification",
        "draft": false,
        "prerelease": false,
        "assets": [{
            "name": "oxidepad_261225a.zip",
            "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.25/oxidepad_261225a.zip",
            "size": 12345
        }]
    }"###
    .to_vec();

    let zip_bytes = build_deflated_zip(&[
        ("oxidepad.exe", new_exe_bytes),
        (UPDATER_EXE_NAME, b"new-updater-v2"),
        ("plugins/syntax/rust.toml", b"new-rust"),
        ("plugins/themes/new-theme.toml", b"id = \"new\""),
    ]);

    let source = MockUpdateSource {
        release_json,
        checksum_text: checksum_manifest,
        zip_bytes,
    };

    let mut config = UpdateConfig::new(install_dir.clone(), "26.12.24".to_owned());
    config.release_notes_dest = Some(notes_dest.clone());
    config.skip_relaunch = true;

    let outcome = run_update_workflow(&config, &source).expect("update workflow should succeed");
    assert_eq!(
        outcome,
        UpdateRunOutcome::Updated {
            from_version: "26.12.24".to_owned(),
            to_version: "26.12.25".to_owned(),
            verified_sha256: expected_hash.clone(),
        }
    );

    // Binary, updater, and plugins were updated cleanly.
    assert_eq!(
        fs::read(install_dir.join("oxidepad.exe")).unwrap(),
        new_exe_bytes
    );
    assert_eq!(
        fs::read(install_dir.join(UPDATER_EXE_NAME)).unwrap(),
        b"new-updater-v2"
    );
    assert_eq!(
        fs::read(install_dir.join("plugins/syntax/rust.toml")).unwrap(),
        b"new-rust"
    );
    assert_eq!(
        fs::read(install_dir.join("plugins/themes/new-theme.toml")).unwrap(),
        b"id = \"new\""
    );

    // Backup & stale updater files were cleaned up.
    assert!(!install_dir.join("oxidepad.exe.bak").exists());
    assert!(!install_dir.join(UPDATER_OLD_EXE_NAME).exists());

    // Release notes were delivered.
    let notes = fs::read_to_string(&notes_dest).unwrap();
    assert!(notes.contains("# OxidePad v26.12.25"));
    assert!(notes.contains("Standalone updater with SHA-256 verification"));

    // update.log recorded all steps including SHA-256 verification and cleanup.
    assert_eq!(UPDATER_LOG_FILE_NAME, "update.log");
    let log_content = fs::read_to_string(install_dir.join(UPDATER_LOG_FILE_NAME)).unwrap();
    assert!(log_content.contains("Step 1/8"));
    assert!(log_content.contains("Step 7/8"));
    assert!(log_content.contains("SHA-256 verification PASSED"));
    assert!(log_content.contains(&expected_hash));
    assert!(log_content.contains("Step 8/8: Performing post-update cleanup"));
    assert!(log_content.contains("Update completed successfully"));
}

#[test]
fn update_workflow_aborts_before_modifying_install_dir_on_hash_mismatch() {
    let root = tempfile::tempdir().expect("tempdir");
    let install_dir = root.path().join("app_folder");
    let notes_dest = root.path().join("app_data/pending_update_notes.md");
    fs::create_dir_all(install_dir.join("plugins/syntax")).unwrap();

    let original_exe_bytes = b"trusted-original-oxidepad-v1";
    let original_updater_bytes = b"trusted-original-updater-v1";
    let original_plugin_bytes = b"id = \"rust\"";
    fs::write(install_dir.join("oxidepad.exe"), original_exe_bytes).unwrap();
    fs::write(install_dir.join(UPDATER_EXE_NAME), original_updater_bytes).unwrap();
    fs::write(install_dir.join("plugins/syntax/rust.toml"), original_plugin_bytes).unwrap();

    // Checksum manifest expects a different hash than the tampered exe inside the zip.
    let expected_hash = "A".repeat(64);
    let checksum_manifest =
        format_sha256_manifest("26.12.25", "oxidepad.exe", &expected_hash).unwrap();
    let release_json = br#"{
        "tag_name": "v26.12.25",
        "html_url": "https://github.com/tjtolentino/OxidePad/releases/tag/v26.12.25",
        "assets": [{
            "name": "oxidepad_261225a.zip",
            "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.25/oxidepad_261225a.zip"
        }]
    }"#
    .to_vec();

    let zip_bytes = build_deflated_zip(&[
        ("oxidepad.exe", b"tampered-binary-v2"),
        (UPDATER_EXE_NAME, b"tampered-updater-v2"),
        ("plugins/syntax/rust.toml", b"tampered-plugin"),
    ]);
    let source = MockUpdateSource {
        release_json,
        checksum_text: checksum_manifest,
        zip_bytes,
    };

    let mut config = UpdateConfig::new(install_dir.clone(), "26.12.24".to_owned());
    config.release_notes_dest = Some(notes_dest.clone());
    config.skip_relaunch = true;

    let err = run_update_workflow(&config, &source)
        .expect_err("hash mismatch must abort before modifying install_dir");
    assert!(err.to_string().contains("SHA-256 mismatch"));

    // Original binary, updater, and plugins remain completely untouched, and notes were NOT delivered.
    assert_eq!(
        fs::read(install_dir.join("oxidepad.exe")).unwrap(),
        original_exe_bytes
    );
    assert_eq!(
        fs::read(install_dir.join(UPDATER_EXE_NAME)).unwrap(),
        original_updater_bytes
    );
    assert_eq!(
        fs::read(install_dir.join("plugins/syntax/rust.toml")).unwrap(),
        original_plugin_bytes
    );
    assert!(!install_dir.join("oxidepad.exe.bak").exists());
    assert!(!notes_dest.exists());

    // update.log recorded the staging mismatch.
    let log_content = fs::read_to_string(install_dir.join(UPDATER_LOG_FILE_NAME)).unwrap();
    assert!(log_content.contains("SHA-256 verification FAILED in staging"));
}

#[test]
fn sha256_manifest_handles_multibyte_utf8_without_panicking_and_rejects_conflicts() {
    let valid_hash = "A".repeat(64);
    let other_hash = "B".repeat(64);

    // Multi-byte UTF-8 lines where byte offset 8 falls inside a multi-byte char must never panic.
    let utf8_manifest = format!(
        "# 日本語テスト\n# Version: 26.12.25\n🚀🔥✨\n{valid_hash}  oxidepad.exe\n{other_hash}  oxidepadupdater.exe\n"
    );
    let parsed = parse_sha256_manifest(&utf8_manifest).expect("UTF-8 comments should parse safely");
    assert_eq!(parsed.version.as_deref(), Some("26.12.25"));
    assert_eq!(parsed.hash_for("oxidepad.exe"), Some(valid_hash.as_str()));
    assert_eq!(
        parsed.hash_for("oxidepadupdater.exe"),
        Some(other_hash.as_str())
    );

    // Conflicting duplicate hashes for the same filename must be rejected.
    let conflicting = format!("{valid_hash}  oxidepad.exe\n{other_hash}  OXIDEPAD.EXE\n");
    assert!(parse_sha256_manifest(&conflicting).is_err());
}

#[test]
fn zip_allowlist_blocks_dlls_scripts_and_duplicate_entries() {
    assert!(is_allowed_release_entry_path("oxidepad.exe", "oxidepad.exe"));
    assert!(is_allowed_release_entry_path(
        "oxidepadupdater.exe",
        "oxidepad.exe"
    ));
    assert!(is_allowed_release_entry_path(
        "plugins/syntax/rust.toml",
        "oxidepad.exe"
    ));
    assert!(is_allowed_release_entry_path(
        "plugins/themes/nord.toml",
        "oxidepad.exe"
    ));
    assert!(is_allowed_release_entry_path(
        "plugins/icons/rust.ico",
        "oxidepad.exe"
    ));

    // Disallowed DLLs, scripts, unexpected exes, and nested paths must be rejected.
    for blocked in [
        "winhttp.dll",
        "d3d11.dll",
        "evil.bat",
        "payload.ps1",
        "other.exe",
        "plugins/syntax/evil.dll",
        "plugins/syntax/nested/rust.toml",
        "plugins/unknown/foo.toml",
    ] {
        assert!(
            !is_allowed_release_entry_path(blocked, "oxidepad.exe"),
            "should block disallowed archive path '{blocked}'"
        );
    }

    let dir = tempfile::tempdir().expect("tempdir");

    // Archive containing a side-loaded DLL must be rejected before extraction.
    let dll_zip = dir.path().join("dll.zip");
    fs::write(
        &dll_zip,
        build_stored_zip(&[
            ("oxidepad.exe", b"legit"),
            ("winhttp.dll", b"hijack"),
        ]),
    )
    .unwrap();
    assert!(validate_update_zip(&dll_zip, "oxidepad.exe").is_err());

    // Archive containing duplicate / case-colliding entries must be rejected.
    let dup_zip = dir.path().join("dup.zip");
    fs::write(
        &dup_zip,
        build_stored_zip(&[
            ("oxidepad.exe", b"first"),
            ("OXIDEPAD.EXE", b"second"),
        ]),
    )
    .unwrap();
    assert!(validate_update_zip(&dup_zip, "oxidepad.exe").is_err());
}

#[test]
fn redirect_url_resolution_blocks_untrusted_hosts_and_non_443_ports() {
    let base = validate_https_github_url(
        "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.25/oxidepad_261225a.zip",
    )
    .unwrap();

    // Redirect to trusted GitHub CDN succeeds.
    assert!(
        resolve_redirect_url(
            &base,
            "https://objects.githubusercontent.com/github-production-release-asset/123"
        )
        .is_ok()
    );
    // Relative redirect on trusted host succeeds.
    assert_eq!(
        resolve_redirect_url(&base, "/tjtolentino/OxidePad/releases/latest").unwrap(),
        "https://github.com/tjtolentino/OxidePad/releases/latest"
    );

    // Redirect to arbitrary external host, HTTP downgrade, untrusted githubusercontent subdomain, or non-443 port fails.
    for bad in [
        "https://evil.example.com/payload.zip",
        "http://github.com/tjtolentino/OxidePad/releases/latest",
        "https://gist.githubusercontent.com/attacker/1/raw/oxidepad.zip",
        "https://github.com:8443/tjtolentino/OxidePad/releases/latest",
    ] {
        assert!(
            resolve_redirect_url(&base, bad).is_err(),
            "should block redirect target '{bad}'"
        );
    }
}

#[test]
fn update_workflow_skips_when_hashes_match_and_rejects_checksum_version_mismatch() {
    let root = tempfile::tempdir().expect("tempdir");
    let install_dir = root.path().join("app_folder");
    fs::create_dir_all(&install_dir).unwrap();
    let current_exe_path = install_dir.join("oxidepad.exe");
    fs::write(&current_exe_path, b"current-exe").unwrap();
    let current_exe_hash = compute_file_sha256(&current_exe_path).unwrap();

    // 1. Installed hash matches manifest -> skips even when the GitHub release carries a higher version.
    let up_to_date_source = MockUpdateSource {
        release_json: br#"{
            "tag_name": "v26.12.28",
            "assets": [{
                "name": "oxidepad_261228a.zip",
                "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.28/oxidepad_261228a.zip"
            }]
        }"#
        .to_vec(),
        checksum_text: current_exe_hash,
        zip_bytes: Vec::new(),
    };

    let mut config = UpdateConfig::new(install_dir.clone(), "26.12.24".to_owned());
    config.skip_relaunch = true;

    let outcome = run_update_workflow(&config, &up_to_date_source).unwrap();
    assert!(matches!(outcome, UpdateRunOutcome::Skipped { .. }));
    assert_eq!(
        fs::read(install_dir.join("oxidepad.exe")).unwrap(),
        b"current-exe"
    );

    // 2. Version mismatch between release (26.12.25) and legacy oxidepad.exe.sha256 (26.12.24) aborts safely.
    let stale_checksum_source = MockUpdateSource {
        release_json: br#"{
            "tag_name": "v26.12.25",
            "assets": [{
                "name": "oxidepad_261225a.zip",
                "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.25/oxidepad_261225a.zip"
            }]
        }"#
        .to_vec(),
        checksum_text: format_sha256_manifest("26.12.24", "oxidepad.exe", &"B".repeat(64)).unwrap(),
        zip_bytes: Vec::new(),
    };
    let err = run_update_workflow(&config, &stale_checksum_source)
        .expect_err("stale checksum version should abort before downloading");
    assert!(err.to_string().contains("version mismatch"));
    assert_eq!(
        fs::read(install_dir.join("oxidepad.exe")).unwrap(),
        b"current-exe"
    );
}

#[test]
fn archive_entry_guard_blocks_windows_device_names_and_updater_log_rotates_past_limit() {
    for unsafe_path in [
        "CON",
        "plugins/NUL.toml",
        "plugins/COM1.ico",
        "LPT9",
        "oxidepad.exe.",
        "oxidepad.exe ",
        "plugins/bad*name.toml",
        "plugins/bad?name.toml",
        "plugins/bad|name.toml",
        "plugins/ctrl\x07.toml",
    ] {
        assert!(
            !is_safe_archive_entry_path(unsafe_path),
            "expected unsafe ZIP entry path '{unsafe_path}' to be rejected"
        );
    }
    assert!(is_safe_archive_entry_path("plugins/syntax/rust.toml"));

    // UpdateLogger rotates logs >= 1 MiB to `<log>.1` before appending new entries.
    let dir = tempfile::tempdir().expect("tempdir");
    let log_path = dir.path().join(UPDATER_LOG_FILE_NAME);
    fs::write(&log_path, vec![b'x'; 1024 * 1024 + 16]).unwrap();

    let mut logger = UpdateLogger::open(log_path.clone());
    logger.info("fresh session after rotation");
    drop(logger);

    let rotated = dir.path().join(format!("{UPDATER_LOG_FILE_NAME}.1"));
    assert!(rotated.is_file(), "expected rotated .1 backup log");
    assert!(fs::metadata(&rotated).unwrap().len() >= 1024 * 1024);
    let fresh = fs::read_to_string(&log_path).unwrap();
    assert!(fresh.contains("fresh session after rotation"));
    assert!(fresh.len() < 1024);
}

#[test]
fn read_updater_log_tail_streams_incrementally_handles_rotation_and_enforces_caps() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log_path = dir.path().join(UPDATER_LOG_FILE_NAME);

    // Missing file yields empty lines safely.
    assert!(read_updater_log_tail(&log_path, 0).is_empty());

    // Initial old log run.
    let mut logger = UpdateLogger::open(log_path.clone());
    logger.info("old run entry");
    let start_offset = fs::metadata(&log_path).unwrap().len();

    // New run appends incrementally and only lines after `start_offset` appear.
    logger.info("Step 1/8: Checking release");
    let after_step1 = read_updater_log_tail(&log_path, start_offset);
    assert_eq!(after_step1.len(), 1);
    assert!(after_step1[0].contains("Step 1/8: Checking release"));

    logger.error("SHA-256 verification FAILED");
    let after_error = read_updater_log_tail(&log_path, start_offset);
    assert_eq!(after_error.len(), 2);
    assert!(after_error[1].contains("[ERROR] SHA-256 verification FAILED"));
    drop(logger);

    // Rotation (file becomes shorter than `start_offset`) cleanly resets to offset 0.
    fs::write(&log_path, "[2026-12-27 19:30:00] [INFO] rotated\n").unwrap();
    let after_rotate = read_updater_log_tail(&log_path, start_offset + 500);
    assert_eq!(after_rotate, vec!["[2026-12-27 19:30:00] [INFO] rotated"]);

    // Large logs respect MAX_LIVE_LOG_LINES and MAX_LIVE_LOG_TAIL_BYTES without panicking.
    let mut big = String::new();
    for i in 0..(MAX_LIVE_LOG_LINES + 100) {
        big.push_str(&format!("[2026-12-27 19:30:00] [INFO] line-{i:04} {}\n", "a".repeat(220)));
    }
    assert!(big.len() as u64 > MAX_LIVE_LOG_TAIL_BYTES);
    fs::write(&log_path, &big).unwrap();
    let capped = read_updater_log_tail(&log_path, 0);
    assert!(!capped.is_empty());
    assert!(capped.len() <= MAX_LIVE_LOG_LINES);
    assert!(
        capped
            .last()
            .unwrap()
            .contains(&format!("line-{:04}", MAX_LIVE_LOG_LINES + 99))
    );
}

#[test]
fn update_workflow_verifies_separate_bare_hash_manifests_for_both_exes() {
    struct SplitChecksumMockSource {
        release_json: Vec<u8>,
        exe_hash_only: String,
        updater_hash_only: String,
        zip_bytes: Vec<u8>,
    }

    impl UpdateSource for SplitChecksumMockSource {
        fn fetch_release_json(&self, _url: &str, _user_agent: &str) -> anyhow::Result<Vec<u8>> {
            Ok(self.release_json.clone())
        }

        fn fetch_checksum_text(&self, url: &str, _user_agent: &str) -> anyhow::Result<String> {
            if url.ends_with("oxidepadupdater.exe.sha256") {
                Ok(self.updater_hash_only.clone())
            } else {
                Ok(self.exe_hash_only.clone())
            }
        }

        fn download_zip(
            &self,
            _url: &str,
            _user_agent: &str,
            dest_path: &Path,
        ) -> anyhow::Result<u64> {
            fs::write(dest_path, &self.zip_bytes)?;
            Ok(self.zip_bytes.len() as u64)
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let install_dir = dir.path().join("install");
    fs::create_dir_all(&install_dir).unwrap();
    fs::write(install_dir.join("oxidepad.exe"), b"old-exe").unwrap();
    fs::write(install_dir.join(UPDATER_EXE_NAME), b"old-updater").unwrap();

    let new_exe = b"new-oxidepad-bare-hash-payload";
    let new_updater = b"new-updater-bare-hash-payload";
    let tmp_exe = dir.path().join("tmp_exe.bin");
    let tmp_upd = dir.path().join("tmp_upd.bin");
    fs::write(&tmp_exe, new_exe).unwrap();
    fs::write(&tmp_upd, new_updater).unwrap();
    let expected_exe_hash = compute_file_sha256(&tmp_exe).unwrap();
    let expected_upd_hash = compute_file_sha256(&tmp_upd).unwrap();

    let zip_bytes = build_deflated_zip(&[
        ("oxidepad.exe", new_exe),
        (UPDATER_EXE_NAME, new_updater),
    ]);
    let release_json = br#"{
        "tag_name": "v26.12.27",
        "html_url": "https://github.com/tjtolentino/OxidePad/releases/tag/v26.12.27",
        "assets": [{
            "name": "oxidepad_261227f.zip",
            "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.27/oxidepad_261227f.zip",
            "size": 100
        }]
    }"#
    .to_vec();

    let mut config = UpdateConfig::new(install_dir.clone(), "26.12.26".to_owned());
    config.skip_relaunch = true;

    // 1. Mismatched bare updater hash aborts safely without modifying install_dir.
    let bad_source = SplitChecksumMockSource {
        release_json: release_json.clone(),
        exe_hash_only: expected_exe_hash.clone(),
        updater_hash_only: "0".repeat(64),
        zip_bytes: zip_bytes.clone(),
    };
    assert!(run_update_workflow(&config, &bad_source).is_err());
    assert_eq!(fs::read(install_dir.join("oxidepad.exe")).unwrap(), b"old-exe");
    assert_eq!(fs::read(install_dir.join(UPDATER_EXE_NAME)).unwrap(), b"old-updater");

    // 2. Valid bare hashes update and verify both oxidepad.exe and oxidepadupdater.exe.
    let good_source = SplitChecksumMockSource {
        release_json,
        exe_hash_only: expected_exe_hash.clone(),
        updater_hash_only: expected_upd_hash,
        zip_bytes,
    };
    let outcome = run_update_workflow(&config, &good_source).expect("bare-hash update should pass");
    assert_eq!(
        outcome,
        UpdateRunOutcome::Updated {
            from_version: "26.12.26".to_owned(),
            to_version: "26.12.27".to_owned(),
            verified_sha256: expected_exe_hash,
        }
    );
    assert_eq!(fs::read(install_dir.join("oxidepad.exe")).unwrap(), new_exe);
    assert_eq!(fs::read(install_dir.join(UPDATER_EXE_NAME)).unwrap(), new_updater);
}

#[test]
fn hash_comparison_triggers_same_version_and_updater_only_updates_and_skips_matching_hashes() {
    struct SplitHashCheckSource {
        release_json: Option<Vec<u8>>,
        exe_hash: String,
        updater_hash: String,
        zip_bytes: Vec<u8>,
    }

    impl UpdateSource for SplitHashCheckSource {
        fn fetch_release_json(&self, _url: &str, _user_agent: &str) -> anyhow::Result<Vec<u8>> {
            self.release_json
                .clone()
                .ok_or_else(|| anyhow::anyhow!("release API should not be called when hashes match"))
        }

        fn fetch_checksum_text(&self, url: &str, _user_agent: &str) -> anyhow::Result<String> {
            if url.ends_with("oxidepadupdater.exe.sha256") {
                Ok(self.updater_hash.clone())
            } else {
                Ok(self.exe_hash.clone())
            }
        }

        fn download_zip(
            &self,
            _url: &str,
            _user_agent: &str,
            dest_path: &Path,
        ) -> anyhow::Result<u64> {
            fs::write(dest_path, &self.zip_bytes)?;
            Ok(self.zip_bytes.len() as u64)
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let install_dir = dir.path().join("install");
    fs::create_dir_all(&install_dir).unwrap();

    let exe_v1 = b"oxidepad-26.12.27-build-a";
    let exe_v2 = b"oxidepad-26.12.27-build-b";
    let upd_v1 = b"oxidepadupdater-26.12.27-build-a";
    let upd_v2 = b"oxidepadupdater-26.12.27-build-b";

    fs::write(install_dir.join("oxidepad.exe"), exe_v1).unwrap();
    fs::write(install_dir.join(UPDATER_EXE_NAME), upd_v1).unwrap();

    let hash_exe_v1 = compute_file_sha256(&install_dir.join("oxidepad.exe")).unwrap();
    let hash_upd_v1 = compute_file_sha256(&install_dir.join(UPDATER_EXE_NAME)).unwrap();

    let tmp_exe_v2 = dir.path().join("exe_v2.bin");
    let tmp_upd_v2 = dir.path().join("upd_v2.bin");
    fs::write(&tmp_exe_v2, exe_v2).unwrap();
    fs::write(&tmp_upd_v2, upd_v2).unwrap();
    let hash_exe_v2 = compute_file_sha256(&tmp_exe_v2).unwrap();
    let hash_upd_v2 = compute_file_sha256(&tmp_upd_v2).unwrap();

    let same_version_release_json = br#"{
        "tag_name": "v26.12.27",
        "name": "OxidePad v26.12.27",
        "html_url": "https://github.com/tjtolentino/OxidePad/releases/tag/v26.12.27",
        "body": "- Same-day hotfix",
        "assets": [{
            "name": "oxidepad_261227b.zip",
            "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.27/oxidepad_261227b.zip",
            "size": 2048
        }]
    }"#
    .to_vec();

    // 1. Both local hashes match manifests -> UpToDate WITHOUT calling GitHub Releases API.
    let matching_source = SplitHashCheckSource {
        release_json: None,
        exe_hash: hash_exe_v1.clone(),
        updater_hash: hash_upd_v1.clone(),
        zip_bytes: Vec::new(),
    };
    let outcome = check_for_update_with_source(
        &install_dir,
        "oxidepad.exe",
        "26.12.27",
        GITHUB_CHECKSUM_FILE_URL,
        Some(GITHUB_UPDATER_CHECKSUM_FILE_URL),
        LATEST_RELEASE_API_URL,
        &matching_source,
    )
    .expect("matching hashes should succeed without hitting releases API");
    assert_eq!(
        outcome,
        UpdateCheckOutcome::UpToDate {
            latest_version: "26.12.27".to_owned()
        }
    );

    // 2. Main exe matches, but oxidepadupdater.exe hash differs -> triggers UpdateAvailable!
    let updater_diff_source = SplitHashCheckSource {
        release_json: Some(same_version_release_json.clone()),
        exe_hash: hash_exe_v1.clone(),
        updater_hash: hash_upd_v2.clone(),
        zip_bytes: build_deflated_zip(&[("oxidepad.exe", exe_v1), (UPDATER_EXE_NAME, upd_v2)]),
    };
    match check_for_update_with_source(
        &install_dir,
        "oxidepad.exe",
        "26.12.27",
        GITHUB_CHECKSUM_FILE_URL,
        Some(GITHUB_UPDATER_CHECKSUM_FILE_URL),
        LATEST_RELEASE_API_URL,
        &updater_diff_source,
    )
    .unwrap()
    {
        UpdateCheckOutcome::UpdateAvailable(info) => {
            assert_eq!(info.current_version, "26.12.27");
            assert_eq!(info.latest_version, "26.12.27");
            assert!(format_release_notes_tab(&info).contains("Updated to latest build of v26.12.27"));
        }
        other => panic!("expected UpdateAvailable for updater hash mismatch, got {other:?}"),
    }

    // 3. Same-version build (`26.12.27` -> `26.12.27`) with different hashes installs cleanly.
    let same_day_source = SplitHashCheckSource {
        release_json: Some(same_version_release_json),
        exe_hash: hash_exe_v2.clone(),
        updater_hash: hash_upd_v2.clone(),
        zip_bytes: build_deflated_zip(&[("oxidepad.exe", exe_v2), (UPDATER_EXE_NAME, upd_v2)]),
    };
    let mut config = UpdateConfig::new(install_dir.clone(), "26.12.27".to_owned());
    config.skip_relaunch = true;

    let run_outcome =
        run_update_workflow(&config, &same_day_source).expect("same-version hash update should run");
    assert_eq!(
        run_outcome,
        UpdateRunOutcome::Updated {
            from_version: "26.12.27".to_owned(),
            to_version: "26.12.27".to_owned(),
            verified_sha256: hash_exe_v2.clone(),
        }
    );
    assert_eq!(fs::read(install_dir.join("oxidepad.exe")).unwrap(), exe_v2);
    assert_eq!(fs::read(install_dir.join(UPDATER_EXE_NAME)).unwrap(), upd_v2);

    // 4. Re-running after install skips because both installed hashes now match manifests.
    let post_outcome =
        run_update_workflow(&config, &same_day_source).expect("post-update run should skip");
    assert!(matches!(post_outcome, UpdateRunOutcome::Skipped { .. }));
}

#[test]
fn force_replace_overwrites_binaries_despite_hash_mismatch_while_preserving_zip_security() {
    struct ForceReplaceMockSource {
        release_json: Vec<u8>,
        checksum_result: Result<String, &'static str>,
        zip_bytes: Vec<u8>,
    }

    impl UpdateSource for ForceReplaceMockSource {
        fn fetch_release_json(&self, _url: &str, _user_agent: &str) -> anyhow::Result<Vec<u8>> {
            Ok(self.release_json.clone())
        }

        fn fetch_checksum_text(&self, _url: &str, _user_agent: &str) -> anyhow::Result<String> {
            match &self.checksum_result {
                Ok(text) => Ok(text.clone()),
                Err(msg) => anyhow::bail!("{msg}"),
            }
        }

        fn download_zip(
            &self,
            _url: &str,
            _user_agent: &str,
            dest_path: &Path,
        ) -> anyhow::Result<u64> {
            fs::write(dest_path, &self.zip_bytes)?;
            Ok(self.zip_bytes.len() as u64)
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let install_dir = dir.path().join("install");
    fs::create_dir_all(&install_dir).unwrap();
    fs::write(install_dir.join("oxidepad.exe"), b"old-exe").unwrap();
    fs::write(install_dir.join(UPDATER_EXE_NAME), b"old-updater").unwrap();

    let new_exe = b"force-replaced-oxidepad-binary";
    let new_updater = b"force-replaced-updater-binary";
    let release_json = br#"{
        "tag_name": "v26.12.27",
        "html_url": "https://github.com/tjtolentino/OxidePad/releases/tag/v26.12.27",
        "assets": [{
            "name": "oxidepad_261227j.zip",
            "browser_download_url": "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.27/oxidepad_261227j.zip",
            "size": 1024
        }]
    }"#
    .to_vec();

    // 1. Force replace succeeds even when the manifest has a mismatched SHA-256 hash.
    let mismatched_source = ForceReplaceMockSource {
        release_json: release_json.clone(),
        checksum_result: Ok("0".repeat(64)),
        zip_bytes: build_deflated_zip(&[
            ("oxidepad.exe", new_exe),
            (UPDATER_EXE_NAME, new_updater),
        ]),
    };
    let mut config = UpdateConfig::new(install_dir.clone(), "26.12.27".to_owned());
    config.skip_relaunch = true;
    config.force_replace = true;

    let outcome = run_update_workflow(&config, &mismatched_source)
        .expect("force replace should overwrite binaries even when manifest hash differs");
    assert!(matches!(outcome, UpdateRunOutcome::Updated { .. }));
    assert_eq!(fs::read(install_dir.join("oxidepad.exe")).unwrap(), new_exe);
    assert_eq!(
        fs::read(install_dir.join(UPDATER_EXE_NAME)).unwrap(),
        new_updater
    );
    let log_content = fs::read_to_string(install_dir.join(UPDATER_LOG_FILE_NAME)).unwrap();
    assert!(log_content.contains("FORCE REPLACE MODE ENABLED"));
    assert!(log_content.contains("[WARN]"));

    // 2. Force replace also succeeds when fetching the remote manifest fails completely.
    let newer_exe = b"force-replaced-without-manifest";
    let missing_manifest_source = ForceReplaceMockSource {
        release_json: release_json.clone(),
        checksum_result: Err("HTTP 404"),
        zip_bytes: build_deflated_zip(&[("oxidepad.exe", newer_exe)]),
    };
    let outcome2 = run_update_workflow(&config, &missing_manifest_source)
        .expect("force replace should proceed when checksum manifest is unavailable");
    assert!(matches!(outcome2, UpdateRunOutcome::Updated { .. }));
    assert_eq!(
        fs::read(install_dir.join("oxidepad.exe")).unwrap(),
        newer_exe
    );

    // 3. Force replace STILL enforces ZIP security allowlist (rejecting side-loaded DLLs).
    let malicious_zip_source = ForceReplaceMockSource {
        release_json,
        checksum_result: Err("HTTP 404"),
        zip_bytes: build_stored_zip(&[
            ("oxidepad.exe", b"legit"),
            ("evil.dll", b"side-loaded"),
        ]),
    };
    assert!(
        run_update_workflow(&config, &malicious_zip_source).is_err(),
        "force replace must never bypass ZIP payload allowlist security"
    );
    assert_eq!(
        fs::read(install_dir.join("oxidepad.exe")).unwrap(),
        newer_exe
    );
}

#[test]
fn verify_installed_hashes_reports_verified_mismatch_missing_and_unavailable_states() {
    struct HashVerifyMockSource {
        exe_manifest: String,
        updater_manifest: Option<String>,
    }

    impl UpdateSource for HashVerifyMockSource {
        fn fetch_release_json(&self, _url: &str, _user_agent: &str) -> anyhow::Result<Vec<u8>> {
            anyhow::bail!("release API should not be called during hash verification")
        }

        fn fetch_checksum_text(&self, url: &str, _user_agent: &str) -> anyhow::Result<String> {
            if url.ends_with("oxidepadupdater.exe.sha256") {
                self.updater_manifest
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("404"))
            } else {
                Ok(self.exe_manifest.clone())
            }
        }

        fn download_zip(
            &self,
            _url: &str,
            _user_agent: &str,
            _dest_path: &Path,
        ) -> anyhow::Result<u64> {
            anyhow::bail!("download_zip should not be called during hash verification")
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let install_dir = dir.path().join("install");
    fs::create_dir_all(&install_dir).unwrap();
    fs::write(install_dir.join("oxidepad.exe"), b"exe-bytes").unwrap();
    fs::write(install_dir.join(UPDATER_EXE_NAME), b"updater-bytes").unwrap();

    let exe_hash = compute_file_sha256(&install_dir.join("oxidepad.exe")).unwrap();
    let updater_hash = compute_file_sha256(&install_dir.join(UPDATER_EXE_NAME)).unwrap();

    // 1. Both binaries match their manifests -> All Verified.
    let ok_source = HashVerifyMockSource {
        exe_manifest: exe_hash.clone(),
        updater_manifest: Some(updater_hash.clone()),
    };
    let report = verify_installed_hashes_with_source(
        &install_dir,
        "oxidepad.exe",
        "26.12.27",
        GITHUB_CHECKSUM_FILE_URL,
        Some(GITHUB_UPDATER_CHECKSUM_FILE_URL),
        &ok_source,
    )
    .expect("verification should succeed");
    assert!(report.all_verified());
    assert!(!report.has_mismatch());
    assert_eq!(report.binaries.len(), 2);
    assert_eq!(report.binaries[0].status, BinaryHashStatus::Verified);
    assert_eq!(report.binaries[1].status, BinaryHashStatus::Verified);

    // 2. Updater hash mismatch -> Mismatch Detected.
    let mismatch_source = HashVerifyMockSource {
        exe_manifest: exe_hash.clone(),
        updater_manifest: Some("0".repeat(64)),
    };
    let mismatch_report = verify_installed_hashes_with_source(
        &install_dir,
        "oxidepad.exe",
        "26.12.27",
        GITHUB_CHECKSUM_FILE_URL,
        Some(GITHUB_UPDATER_CHECKSUM_FILE_URL),
        &mismatch_source,
    )
    .unwrap();
    assert!(!mismatch_report.all_verified());
    assert!(mismatch_report.has_mismatch());
    assert_eq!(mismatch_report.binaries[0].status, BinaryHashStatus::Verified);
    assert_eq!(mismatch_report.binaries[1].status, BinaryHashStatus::Mismatch);

    // 3. Updater manifest unavailable -> ManifestUnavailable.
    let unavail_source = HashVerifyMockSource {
        exe_manifest: exe_hash.clone(),
        updater_manifest: None,
    };
    let unavail_report = verify_installed_hashes_with_source(
        &install_dir,
        "oxidepad.exe",
        "26.12.27",
        GITHUB_CHECKSUM_FILE_URL,
        Some(GITHUB_UPDATER_CHECKSUM_FILE_URL),
        &unavail_source,
    )
    .unwrap();
    assert!(!unavail_report.all_verified());
    assert!(!unavail_report.has_mismatch());
    assert_eq!(
        unavail_report.binaries[1].status,
        BinaryHashStatus::ManifestUnavailable
    );

    // 4. Local oxidepadupdater.exe missing -> MissingLocal.
    fs::remove_file(install_dir.join(UPDATER_EXE_NAME)).unwrap();
    let missing_report = verify_installed_hashes_with_source(
        &install_dir,
        "oxidepad.exe",
        "26.12.27",
        GITHUB_CHECKSUM_FILE_URL,
        Some(GITHUB_UPDATER_CHECKSUM_FILE_URL),
        &ok_source,
    )
    .unwrap();
    assert!(!missing_report.all_verified());
    assert_eq!(
        missing_report.binaries[1].status,
        BinaryHashStatus::MissingLocal
    );
}
