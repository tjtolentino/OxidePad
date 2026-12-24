use std::fs;
use std::path::{Path, PathBuf};

use oxidepad::editor::{Document, IndentStyle};
use oxidepad::storage::{
    AppSettings, ExternalFileChange, MAX_RECENT_FILES, MAX_STATUS_LOG_ENTRIES, SessionStore,
    StatusLog, TabPosition, current_local_timestamp, file_fingerprint, format_unix_timestamp_utc,
    inspect_external_file_change, normalize_startup_untitled, record_recent_file,
};
use oxidepad::syntax::SyntaxRegistry;

#[test]
fn autosave_persists_scratch_tabs_tab_position_theme_and_recent_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));
    let backed_file = dir.path().join("backed.rs");
    fs::write(&backed_file, "fn old() {}\n").unwrap();

    let mut scratch = Document::new_untitled("tab-1", 1);
    scratch.indent_style = IndentStyle::Spaces;
    scratch.indent_spaces = 3;
    scratch.insert_text("scratch note preserved across restart");

    let mut file_doc = Document::from_raw_text(
        "tab-2",
        "backed.rs",
        Some(backed_file.clone()),
        "fn old() {}\n",
        "rust",
    );
    assert_eq!(file_doc.indent_style, IndentStyle::Tabs);
    file_doc.mark_saved();
    file_doc.select_all();
    file_doc.insert_text("fn updated() {}\n");
    assert!(file_doc.is_dirty());

    assert_eq!(TabPosition::Top.cycled(), TabPosition::Left);
    assert_eq!(TabPosition::Left.cycled(), TabPosition::Right);
    assert_eq!(TabPosition::Right.cycled(), TabPosition::Top);

    let settings = AppSettings {
        theme_id: "nord".to_owned(),
        tab_position: TabPosition::Right,
        font_family: "Cascadia Mono".to_owned(),
        font_size: 16.0,
        autosave_enabled: true,
        ..AppSettings::default()
    };

    let mut recent = Vec::new();
    record_recent_file(&mut recent, PathBuf::from("first.txt"));
    record_recent_file(&mut recent, backed_file.clone());

    let mut docs = vec![scratch, file_doc];
    let saved = store
        .perform_autosave(&settings, &mut docs, 1, 3, &recent)
        .unwrap();
    assert!(saved >= 2);
    assert!(!docs[1].is_dirty(), "file-backed tab autosaved to disk");
    assert!(fs::read_to_string(&backed_file).unwrap().contains("fn updated()"));

    let mut reg = SyntaxRegistry::new_plain_only();
    reg.load_plugins_dir(Path::new("plugins/syntax"));

    let (manifest, restored) = store.load_session(&reg).expect("session loads");
    assert_eq!(manifest.settings.theme_id, "nord");
    assert_eq!(manifest.settings.tab_position, TabPosition::Right);
    assert_eq!(manifest.settings.font_family, "Cascadia Mono");
    assert_eq!(manifest.settings.font_size, 16.0);
    assert_eq!(manifest.active_tab_index, 1);
    assert_eq!(manifest.recent_files.len(), 2);
    assert_eq!(manifest.recent_files[0], backed_file);
    assert_eq!(restored.len(), 2);
    assert_eq!(
        restored[0].document.text(),
        "scratch note preserved across restart"
    );
    assert_eq!(restored[0].document.indent_style, IndentStyle::Spaces);
    assert_eq!(restored[0].document.clamped_indent_spaces(), 3);
    assert_eq!(restored[0].document.indent_status_label(), "Spaces: 3");
    assert!(restored[1].document.text().contains("fn updated()"));
    assert_eq!(restored[1].document.indent_style, IndentStyle::Tabs);
    assert_eq!(restored[1].document.clamped_indent_spaces(), 4);
    assert_eq!(restored[1].document.indent_status_label(), "Tabs");
}

#[test]
fn recent_files_deduplicates_mru_order_and_caps_at_max_limit() {
    let mut recent = Vec::new();
    for i in 0..(MAX_RECENT_FILES + 5) {
        record_recent_file(&mut recent, PathBuf::from(format!("file_{}.rs", i)));
    }
    assert_eq!(recent.len(), MAX_RECENT_FILES);
    assert_eq!(
        recent[0],
        PathBuf::from(format!("file_{}.rs", MAX_RECENT_FILES + 4))
    );

    // Re-opening an older file promotes it to index 0 without duplicating.
    record_recent_file(&mut recent, PathBuf::from("file_10.rs"));
    assert_eq!(recent.len(), MAX_RECENT_FILES);
    assert_eq!(recent[0], PathBuf::from("file_10.rs"));
    assert_eq!(
        recent
            .iter()
            .filter(|p| p.as_path() == Path::new("file_10.rs"))
            .count(),
        1
    );
}

#[test]
fn autosave_rejects_path_traversal_buffer_ids() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));
    let bad_doc = Document::new_untitled("../escape", 1);
    let mut docs = vec![bad_doc];
    let result = store.perform_autosave(&AppSettings::default(), &mut docs, 0, 2, &[]);
    assert!(result.is_err());
}

#[test]
fn notepad_icon_assets_have_valid_headers_and_resolutions() {
    let ico_bytes = fs::read("assets/oxidepad.ico").expect("assets/oxidepad.ico exists");
    assert!(ico_bytes.len() > 6 + 16 * 4);
    assert_eq!(&ico_bytes[0..6], &[0, 0, 1, 0, 4, 0]);
    assert_eq!(ico_bytes[6], 16);
    assert_eq!(ico_bytes[6 + 16], 32);
    assert_eq!(ico_bytes[6 + 32], 48);
    assert_eq!(ico_bytes[6 + 48], 0);

    let glyph_svg =
        fs::read_to_string("assets/oxidepad_glyph.svg").expect("assets/oxidepad_glyph.svg exists");
    assert!(glyph_svg.contains("<svg") && glyph_svg.contains("<path"));
}

#[test]
fn single_empty_untitled_tab_resets_count_to_one_on_startup() {
    // 1. Single empty untitled tab resets back to "Untitled 1" and next counter = 2.
    let mut empty_docs = vec![Document::new_untitled("tab-5", 5)];
    let mut next_idx = 6usize;
    assert!(normalize_startup_untitled(&mut empty_docs, &mut next_idx));
    assert_eq!(empty_docs[0].id, "tab-1");
    assert_eq!(empty_docs[0].title, "Untitled 1");
    assert_eq!(next_idx, 2);

    // 2. Single non-empty untitled scratch tab preserves its numbering.
    let mut draft = Document::new_untitled("tab-5", 5);
    draft.insert_text("unsaved scratch notes");
    let mut non_empty_docs = vec![draft];
    let mut next_idx_draft = 6usize;
    assert!(!normalize_startup_untitled(
        &mut non_empty_docs,
        &mut next_idx_draft
    ));
    assert_eq!(non_empty_docs[0].title, "Untitled 5");
    assert_eq!(next_idx_draft, 6);

    // 3. Single empty untitled tab with a custom user name keeps its name across restarts.
    let mut renamed = Document::new_untitled("tab-5", 5);
    assert!(renamed.rename_untitled("meeting_notes"));
    let mut renamed_docs = vec![renamed];
    let mut next_idx_renamed = 6usize;
    assert!(!normalize_startup_untitled(
        &mut renamed_docs,
        &mut next_idx_renamed
    ));
    assert_eq!(renamed_docs[0].title, "meeting_notes");
    assert_eq!(next_idx_renamed, 6);

    // 4. Empty restored tab list resets counter back to 1.
    let mut no_docs: Vec<Document> = Vec::new();
    let mut next_idx_none = 8usize;
    assert!(normalize_startup_untitled(&mut no_docs, &mut next_idx_none));
    assert_eq!(next_idx_none, 1);
}

#[test]
fn session_load_sanitizes_settings_deduplicates_tab_ids_and_enforces_size_limit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));
    store.ensure_dirs().unwrap();

    // Write a session manifest with extreme settings, duplicate tab IDs, and control chars.
    let crafted_manifest = r#"{
        "settings": {
            "theme_id": "oxide-dark",
            "tab_position": "top",
            "font_family": "Consolas",
            "word_wrap": false,
            "show_line_numbers": true,
            "font_size": 9999.0,
            "tab_spaces": 99999999,
            "autosave_enabled": true,
            "autosave_interval_secs": 0
        },
        "active_tab_index": 0,
        "next_untitled_index": 0,
        "tabs": [
            {
                "id": "tab-1",
                "title": "hello\nworld",
                "file_path": null,
                "syntax_id": "plain",
                "line_ending": "lf",
                "cursor_offset": 0,
                "has_unsaved_buffer": false
            },
            {
                "id": "tab-1",
                "title": "duplicate",
                "file_path": null,
                "syntax_id": "plain",
                "line_ending": "lf",
                "cursor_offset": 0,
                "has_unsaved_buffer": false
            }
        ],
        "recent_files": []
    }"#;
    fs::write(store.manifest_path(), crafted_manifest).unwrap();

    let reg = SyntaxRegistry::new_plain_only();
    let (manifest, restored) = store.load_session(&reg).expect("sanitized session loads");
    assert_eq!(manifest.settings.font_size, 32.0);
    assert_eq!(manifest.settings.tab_spaces, 16);
    assert_eq!(manifest.settings.autosave_interval_secs, 1);
    assert_eq!(manifest.next_untitled_index, 1);
    assert_eq!(restored.len(), 1, "duplicate tab IDs must be dropped");
    assert_eq!(restored[0].document.title, "hello world");
    assert_eq!(restored[0].document.indent_style, IndentStyle::Tabs);
    assert_eq!(restored[0].document.clamped_indent_spaces(), 4);

    // Verify bounded file reader rejects files above the limit and non-regular paths.
    let big_file = dir.path().join("too_big.txt");
    fs::write(&big_file, "0123456789abcdef").unwrap();
    assert!(oxidepad::storage::read_file_to_string_limited(&big_file, 8).is_err());
    assert_eq!(
        oxidepad::storage::read_file_to_string_limited(&big_file, 16).unwrap(),
        "0123456789abcdef"
    );
    assert!(oxidepad::storage::read_file_to_string_limited(dir.path(), 1024).is_err());
}

#[test]
fn autosave_skips_direct_overwrite_when_file_changed_externally() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));
    let target = dir.path().join("shared.txt");
    fs::write(&target, "original disk content").unwrap();

    let mut doc = Document::from_raw_text(
        "tab-1",
        "shared.txt",
        Some(target.clone()),
        "original disk content",
        "plain",
    );
    doc.disk_fingerprint = oxidepad::storage::file_fingerprint(&target);
    doc.mark_saved();
    doc.insert_text("local edit ");

    // Simulate another process changing the file on disk (different length).
    fs::write(&target, "externally updated content from another tool").unwrap();

    let mut docs = vec![doc];
    store
        .perform_autosave(&AppSettings::default(), &mut docs, 0, 2, &[])
        .unwrap();

    // External disk file must NOT be clobbered; local edit stays dirty & saved in recovery buffer.
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "externally updated content from another tool"
    );
    assert!(docs[0].is_dirty());
    assert!(store.autosave_dir().join("tab-1.buffer").exists());
}

#[test]
fn crash_recovery_falls_back_to_backup_manifest_when_primary_is_corrupted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));

    let mut scratch = Document::new_untitled("tab-1", 1);
    scratch.insert_text("important unsaved note before crash");
    let mut docs = vec![scratch];

    store
        .perform_autosave(&AppSettings::default(), &mut docs, 0, 2, &[])
        .unwrap();
    assert!(store.backup_manifest_path().exists());

    // Simulate power loss truncating/corrupting the primary session.json.
    fs::write(store.manifest_path(), "{ truncated json").unwrap();

    let reg = SyntaxRegistry::new_plain_only();
    let loaded = store
        .load_session_with_report(&reg)
        .expect("should recover from session.json.bak");
    assert!(loaded.recovered_from_incident);
    assert_eq!(loaded.tabs.len(), 1);
    assert_eq!(
        loaded.tabs[0].document.text(),
        "important unsaved note before crash"
    );
    assert!(loaded.tabs[0].document.is_dirty());
}

#[test]
fn crash_recovery_restores_orphan_buffers_even_when_all_manifests_are_lost() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));

    let mut doc1 = Document::new_untitled("tab-1", 1);
    doc1.insert_text("first scratch tab");
    let mut doc2 = Document::new_untitled("tab-2", 2);
    doc2.insert_text("second scratch tab");
    let mut docs = vec![doc1, doc2];

    store
        .perform_autosave(&AppSettings::default(), &mut docs, 1, 3, &[])
        .unwrap();

    // Simulate catastrophic loss of both session.json and session.json.bak.
    fs::remove_file(store.manifest_path()).unwrap();
    fs::remove_file(store.backup_manifest_path()).unwrap();

    let reg = SyntaxRegistry::new_plain_only();
    let loaded = store
        .load_session_with_report(&reg)
        .expect("orphan buffers must still be recovered");
    assert!(loaded.recovered_from_incident);
    assert_eq!(loaded.tabs.len(), 2);
    assert_eq!(loaded.tabs[0].document.text(), "first scratch tab");
    assert_eq!(loaded.tabs[1].document.text(), "second scratch tab");
    assert!(loaded.tabs[0].document.is_dirty());
    assert!(loaded.tabs[1].document.is_dirty());
}

#[test]
fn crash_recovery_recovers_mid_write_buffer_and_deleted_file_snapshot() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));

    let intact_file = dir.path().join("intact.txt");
    let vanished_file = dir.path().join("vanished.txt");
    fs::write(&intact_file, "v1 on disk").unwrap();
    fs::write(&vanished_file, "contents before drive vanished").unwrap();

    let mut doc_intact = Document::from_raw_text(
        "tab-1",
        "intact.txt",
        Some(intact_file.clone()),
        "v1 on disk",
        "plain",
    );
    doc_intact.disk_fingerprint = oxidepad::storage::file_fingerprint(&intact_file);
    doc_intact.mark_saved();

    let mut doc_vanished = Document::from_raw_text(
        "tab-2",
        "vanished.txt",
        Some(vanished_file.clone()),
        "contents before drive vanished",
        "plain",
    );
    doc_vanished.disk_fingerprint = oxidepad::storage::file_fingerprint(&vanished_file);
    doc_vanished.mark_saved();

    let mut docs = vec![doc_intact, doc_vanished];
    store
        .perform_autosave(&AppSettings::default(), &mut docs, 0, 3, &[])
        .unwrap();

    // 1. Simulate crash after writing tab-1.buffer but BEFORE session.json updated has_unsaved_buffer.
    fs::write(
        store.autosave_dir().join("tab-1.buffer"),
        "v2 unsaved edit before crash",
    )
    .unwrap();

    // 2. Simulate vanished.txt disappearing from disk (e.g. unplugged drive or accidental delete).
    fs::remove_file(&vanished_file).unwrap();

    let reg = SyntaxRegistry::new_plain_only();
    let loaded = store
        .load_session_with_report(&reg)
        .expect("session should recover both tabs");
    assert!(loaded.recovered_from_incident);
    assert_eq!(loaded.tabs.len(), 2);

    assert_eq!(
        loaded.tabs[0].document.text(),
        "v2 unsaved edit before crash"
    );
    assert!(loaded.tabs[0].document.is_dirty());

    assert_eq!(
        loaded.tabs[1].document.text(),
        "contents before drive vanished"
    );
    assert_eq!(
        loaded.tabs[1].document.file_path.as_deref(),
        Some(vanished_file.as_path())
    );
    assert!(loaded.tabs[1].document.is_dirty());
}

#[test]
fn recovery_flush_preserves_unsaved_edits_without_overwriting_disk_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));
    let target = dir.path().join("notes.txt");
    fs::write(&target, "saved version").unwrap();

    let mut doc = Document::from_raw_text(
        "tab-1",
        "notes.txt",
        Some(target.clone()),
        "saved version",
        "plain",
    );
    doc.disk_fingerprint = oxidepad::storage::file_fingerprint(&target);
    doc.mark_saved();
    doc.insert_text(" + draft");

    let mut docs = vec![doc];
    let mut cache = None;
    let written = store
        .perform_recovery_flush_cached(&AppSettings::default(), &mut docs, 0, 2, &[], &mut cache)
        .unwrap();
    assert_eq!(written, 1);

    // User file on disk stays untouched during fast recovery flush, while buffer + manifest persist.
    assert_eq!(fs::read_to_string(&target).unwrap(), "saved version");
    assert!(docs[0].is_dirty());
    assert!(store.autosave_dir().join("tab-1.buffer").exists());
    assert!(store.manifest_path().exists());
    assert!(store.backup_manifest_path().exists());

    // Simulating crash + restart recovers the draft edits cleanly.
    let reg = SyntaxRegistry::new_plain_only();
    let loaded = store.load_session_with_report(&reg).unwrap();
    assert_eq!(loaded.tabs.len(), 1);
    assert_eq!(loaded.tabs[0].document.text(), " + draftsaved version");
    assert!(loaded.tabs[0].document.is_dirty());
}

#[test]
fn status_log_prepends_timestamps_sanitizes_lines_and_keeps_latest_100() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log_path = dir.path().join("oxidepad.log");
    let log = StatusLog::new(log_path.clone());

    for i in 1..=125 {
        log.record_with_timestamp(&format!("Message {i}"), "2026-12-24 13:15:00")
            .unwrap();
    }
    // Multiline messages are flattened to a single log entry.
    log.record_with_timestamp("Line one\nLine two\r\nDone", "2026-12-24 13:16:00")
        .unwrap();

    let raw = fs::read_to_string(&log_path).unwrap();
    let lines: Vec<&str> = raw.lines().collect();
    assert_eq!(lines.len(), MAX_STATUS_LOG_ENTRIES);
    assert_eq!(lines[0], "[2026-12-24 13:15:00] Message 27");
    assert_eq!(
        lines[MAX_STATUS_LOG_ENTRIES - 2],
        "[2026-12-24 13:15:00] Message 125"
    );
    assert_eq!(
        lines[MAX_STATUS_LOG_ENTRIES - 1],
        "[2026-12-24 13:16:00] Line one Line two Done"
    );

    // Local timestamp formatting and deterministic UTC converter produce YYYY-MM-DD HH:MM:SS.
    let local_ts = current_local_timestamp();
    assert_eq!(local_ts.len(), 19);
    assert_eq!(&local_ts[4..5], "-");
    assert_eq!(&local_ts[7..8], "-");
    assert_eq!(&local_ts[10..11], " ");
    assert_eq!(&local_ts[13..14], ":");
    assert_eq!(&local_ts[16..17], ":");
    assert_eq!(format_unix_timestamp_utc(0), "1970-01-01 00:00:00");
    assert_eq!(
        format_unix_timestamp_utc(1_798_089_600),
        "2026-12-24 05:20:00"
    );
}

#[test]
fn external_file_change_detection_and_auto_reload_setting_persist() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));
    let target = dir.path().join("watched.txt");
    fs::write(&target, "initial content\n").unwrap();

    // Auto-reload defaults to enabled and persists when toggled off.
    let mut settings = AppSettings::default();
    assert!(settings.auto_reload_changed_files);
    settings.auto_reload_changed_files = false;

    let mut docs = vec![Document::new_untitled("tab-1", 1)];
    store
        .perform_autosave(&settings, &mut docs, 0, 2, &[])
        .unwrap();
    let reg = SyntaxRegistry::new_plain_only();
    let (manifest, _) = store.load_session(&reg).unwrap();
    assert!(!manifest.settings.auto_reload_changed_files);

    // Inspect unchanged file.
    let fp1 = file_fingerprint(&target);
    assert!(fp1.is_some());
    assert_eq!(
        inspect_external_file_change(&target, fp1, true),
        ExternalFileChange::Unchanged
    );

    // Modify file on disk (different length guarantees a distinct fingerprint immediately).
    fs::write(&target, "updated externally from another editor\r\n").unwrap();
    match inspect_external_file_change(&target, fp1, false) {
        ExternalFileChange::Modified {
            reloaded_text,
            read_error,
            ..
        } => {
            assert!(reloaded_text.is_none());
            assert!(read_error.is_none());
        }
        other => panic!("expected Modified without read, got {other:?}"),
    }

    match inspect_external_file_change(&target, fp1, true) {
        ExternalFileChange::Modified {
            fingerprint,
            reloaded_text,
            read_error,
        } => {
            assert!(read_error.is_none());
            assert_eq!(
                reloaded_text.as_deref(),
                Some("updated externally from another editor\r\n")
            );
            assert_eq!(
                inspect_external_file_change(&target, Some(fingerprint), true),
                ExternalFileChange::Unchanged
            );
        }
        other => panic!("expected Modified with reloaded text, got {other:?}"),
    }

    // Deleting the file reports Missing.
    fs::remove_file(&target).unwrap();
    assert_eq!(
        inspect_external_file_change(&target, fp1, true),
        ExternalFileChange::Missing
    );
}
