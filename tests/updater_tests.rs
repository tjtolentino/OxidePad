use std::fs;
use std::path::Path;

use oxidepad::editor::Document;
use oxidepad::storage::{AppSettings, SessionStore};
use oxidepad::syntax::SyntaxRegistry;
use oxidepad::updater::{
    LATEST_RELEASE_API_URL, UpdateCheckOutcome, WINDOWS_UPDATE_SCRIPT, evaluate_release_update,
    format_release_notes_tab, is_newer_version, is_safe_archive_entry_path, parse_release_update,
    parse_version, validate_https_github_url, validate_update_zip, verify_dir_writable,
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

#[cfg(target_os = "windows")]
#[test]
fn windows_update_script_extracts_strictly_into_install_dir_and_blocks_traversal() {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    let root = tempfile::tempdir().expect("tempdir");
    let install_dir = root.path().join("app_folder");
    let staging_dir = root.path().join("staging_ok");
    let app_data_dir = root.path().join("app_data");
    let notes_dest = app_data_dir.join("pending_update_notes.md");
    fs::create_dir_all(install_dir.join("plugins/syntax")).unwrap();
    fs::create_dir_all(&staging_dir).unwrap();

    // Seed existing install files that should be replaced.
    fs::write(install_dir.join("oxidepad.exe"), b"old-binary-v1").unwrap();
    fs::write(install_dir.join("plugins/syntax/rust.toml"), b"old-rust").unwrap();

    let zip_path = staging_dir.join("update.zip");
    fs::write(
        &zip_path,
        build_stored_zip(&[
            ("oxidepad.exe", b"new-binary-v2"),
            ("plugins/syntax/rust.toml", b"new-rust"),
            ("plugins/themes/new-theme.toml", b"id = \"new\""),
        ]),
    )
    .unwrap();

    let notes_source = staging_dir.join("release_notes.md");
    fs::write(&notes_source, "# OxidePad v26.12.24\n\n- Fixed updater\n").unwrap();

    let script_path = staging_dir.join("apply_update.ps1");
    fs::write(&script_path, WINDOWS_UPDATE_SCRIPT).unwrap();

    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(&script_path)
        .arg("-CurrentPid")
        .arg("0")
        .arg("-ZipPath")
        .arg(&zip_path)
        .arg("-InstallDir")
        .arg(&install_dir)
        .arg("-ExeName")
        .arg("oxidepad.exe")
        .arg("-StagingDir")
        .arg(&staging_dir)
        .arg("-ReleaseNotesSource")
        .arg(&notes_source)
        .arg("-ReleaseNotesDest")
        .arg(&notes_dest)
        .arg("-SkipRelaunch")
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .output()
        .expect("powershell.exe should run");

    assert!(
        output.status.success(),
        "update helper failed: stdout={}, stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    assert_eq!(
        fs::read(install_dir.join("oxidepad.exe")).unwrap(),
        b"new-binary-v2"
    );
    assert_eq!(
        fs::read(install_dir.join("plugins/syntax/rust.toml")).unwrap(),
        b"new-rust"
    );
    assert_eq!(
        fs::read(install_dir.join("plugins/themes/new-theme.toml")).unwrap(),
        b"id = \"new\""
    );
    assert!(!install_dir.join("oxidepad.exe.update_bak").exists());
    assert_eq!(
        fs::read_to_string(&notes_dest).unwrap(),
        "# OxidePad v26.12.24\n\n- Fixed updater\n"
    );
    assert!(!staging_dir.exists(), "explicit StagingDir should be cleaned up");

    // Now verify that a malicious zip attempting to write outside `install_dir` is rejected,
    // does not deliver pending release notes, and does not delete an un-staged zip's folder.
    let bad_dir = root.path().join("external_zip_dir");
    fs::create_dir_all(&bad_dir).unwrap();
    let bad_zip = bad_dir.join("update.zip");
    fs::write(
        &bad_zip,
        build_stored_zip(&[
            ("oxidepad.exe", b"tampered"),
            ("../outside_escape.txt", b"nope"),
        ]),
    )
    .unwrap();
    let bad_notes_src = bad_dir.join("release_notes.md");
    fs::write(&bad_notes_src, "should not be delivered").unwrap();
    let bad_notes_dest = app_data_dir.join("should_not_exist.md");
    let bad_script = bad_dir.join("apply_update.ps1");
    fs::write(&bad_script, WINDOWS_UPDATE_SCRIPT).unwrap();

    let bad_output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&bad_script)
        .arg("-CurrentPid")
        .arg("0")
        .arg("-ZipPath")
        .arg(&bad_zip)
        .arg("-InstallDir")
        .arg(&install_dir)
        .arg("-ExeName")
        .arg("oxidepad.exe")
        .arg("-ReleaseNotesSource")
        .arg(&bad_notes_src)
        .arg("-ReleaseNotesDest")
        .arg(&bad_notes_dest)
        .arg("-SkipRelaunch")
        .output()
        .expect("powershell.exe should run");

    assert!(!bad_output.status.success());
    assert!(!Path::new(&root.path().join("outside_escape.txt")).exists());
    assert!(!bad_notes_dest.exists());
    assert!(
        bad_dir.exists(),
        "parent folder of -ZipPath must remain intact when -StagingDir is not passed"
    );
    // Original valid binary remains intact.
    assert_eq!(
        fs::read(install_dir.join("oxidepad.exe")).unwrap(),
        b"new-binary-v2"
    );
}
