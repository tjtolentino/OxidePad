use std::fs;
use std::path::{Path, PathBuf};

use oxidepad::editor::{Document, IndentStyle};
use oxidepad::storage::{
    AppSettings, DEFAULT_FILE_ICON_FILENAME, DEFAULT_ZOOM_PERCENT, ExternalFileChange,
    MAX_IPC_PATHS_PER_REQUEST, MAX_IPC_PAYLOAD_BYTES, MAX_RECENT_FILES, MAX_STARRED_RECENT_FILES,
    MAX_STATUS_LOG_ENTRIES, MAX_ZOOM_PERCENT, MIN_ZOOM_PERCENT, RecentFilesRef, SessionStore,
    StarToggleOutcome, StartupAction, StatusLog, TabPosition, WINDOWS_CAPABILITIES_SUBKEY,
    WINDOWS_GENERIC_PROG_ID, WINDOWS_REGISTERED_APP_NAME, build_windows_association_plan,
    coordinate_startup, current_local_date, current_local_timestamp, file_fingerprint,
    format_unix_timestamp_utc, inspect_external_file_change, is_recent_file_starred,
    is_status_log_path, is_valid_calendar_date, load_file_content,
    migrate_legacy_session_dir_if_needed, normalize_startup_untitled,
    read_regular_file_with_fingerprint, record_recent_file, resolve_app_data_dir,
    resolve_cli_paths, resolve_icon_location_for_group, sanitize_display_name, sanitize_extension,
    sanitize_icon_stem, sanitize_prog_id_suffix, sanitize_recent_file_list,
    should_run_startup_update_check, strip_status_log_documents, toggle_starred_recent_file,
    validate_and_decode_request,
};
use oxidepad::syntax::{SyntaxFileTypeGroup, SyntaxRegistry};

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

#[test]
fn read_regular_file_with_fingerprint_loads_updated_content_and_rejects_non_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let target = dir.path().join("conflict.txt");
    fs::write(&target, "disk version v1\n").unwrap();

    let (text, fp1) = read_regular_file_with_fingerprint(&target).expect("regular file read");
    assert_eq!(text, "disk version v1\n");
    assert!(fp1.is_some());
    assert_eq!(
        inspect_external_file_change(&target, fp1, false),
        ExternalFileChange::Unchanged
    );

    // After another disk edit, reloading returns the new text and matching fingerprint.
    fs::write(&target, "disk version v2 with extra text\r\n").unwrap();
    let (text2, fp2) = read_regular_file_with_fingerprint(&target).expect("updated file read");
    assert_eq!(text2, "disk version v2 with extra text\r\n");
    assert_ne!(fp1, fp2);
    assert_eq!(
        inspect_external_file_change(&target, fp2, false),
        ExternalFileChange::Unchanged
    );

    // Rejects directories and missing paths cleanly without panicking.
    assert!(read_regular_file_with_fingerprint(dir.path()).is_err());
    assert!(read_regular_file_with_fingerprint(&dir.path().join("missing.txt")).is_err());
}

#[test]
fn strip_status_log_documents_removes_oxidepad_log_and_preserves_active_tab() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log_path = dir.path().join("oxidepad.log");
    let other_log = dir.path().join("nested").join("OXIDEPAD.LOG");
    let notes_path = dir.path().join("notes.txt");
    let todo_path = dir.path().join("todo.txt");

    assert!(is_status_log_path(&log_path, &log_path));
    assert!(is_status_log_path(&other_log, &log_path));
    assert!(!is_status_log_path(&notes_path, &log_path));

    // Active tab after oxidepad.log stays selected after stripping.
    let mut docs = vec![
        Document::from_raw_text("tab-1", "oxidepad.log", Some(log_path.clone()), "", "plain"),
        Document::from_raw_text("tab-2", "notes.txt", Some(notes_path.clone()), "a", "plain"),
        Document::from_raw_text("tab-3", "todo.txt", Some(todo_path.clone()), "b", "plain"),
    ];
    let mut active = 2;
    let removed = strip_status_log_documents(&mut docs, &mut active, &log_path);
    assert_eq!(removed, vec!["tab-1".to_owned()]);
    assert_eq!(docs.len(), 2);
    assert_eq!(docs[active].id, "tab-3");

    // Removing the only tab (oxidepad.log) empties the list and resets active_index to 0.
    let mut only_log = vec![Document::from_raw_text(
        "tab-9",
        "oxidepad.log",
        Some(other_log),
        "log line",
        "plain",
    )];
    let mut active_only = 0;
    let removed_only = strip_status_log_documents(&mut only_log, &mut active_only, &log_path);
    assert_eq!(removed_only, vec!["tab-9".to_owned()]);
    assert!(only_log.is_empty());
    assert_eq!(active_only, 0);
}

fn assert_valid_4_resolution_ico(path: &Path) {
    let bytes =
        fs::read(path).unwrap_or_else(|e| panic!("failed reading '{}': {e}", path.display()));
    assert!(
        bytes.len() > 6 + 16 * 4,
        "icon '{}' is too small",
        path.display()
    );
    assert_eq!(&bytes[0..6], &[0, 0, 1, 0, 4, 0]);
    assert_eq!(bytes[6], 16);
    assert_eq!(bytes[6 + 16], 32);
    assert_eq!(bytes[6 + 32], 48);
    assert_eq!(bytes[6 + 48], 0);
}

#[test]
fn plugin_icon_assets_cover_all_bundled_syntax_files_and_default_icon() {
    let icons_dir = Path::new("plugins/icons");
    assert_valid_4_resolution_ico(&icons_dir.join(DEFAULT_FILE_ICON_FILENAME));
    assert_valid_4_resolution_ico(&icons_dir.join("plain.ico"));

    // Every bundled `plugins/syntax/<name>.toml` must have a matching `plugins/icons/<name>.ico`.
    let mut syntax_stems = Vec::new();
    for entry in fs::read_dir("plugins/syntax").expect("plugins/syntax directory should exist") {
        let path = entry.unwrap().path();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
        {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .expect("valid syntax filename stem")
                .to_ascii_lowercase();
            assert_valid_4_resolution_ico(&icons_dir.join(format!("{stem}.ico")));
            syntax_stems.push(stem);
        }
    }
    assert!(syntax_stems.len() >= 15);

    // Every loaded syntax group exposes an `icon_name` matching its bundled `<name>.ico`.
    let mut reg = SyntaxRegistry::new_plain_only();
    reg.load_plugins_dir(Path::new("plugins/syntax"));
    let groups = reg.supported_file_type_groups();
    assert!(groups.len() >= 16);

    let abs_icons_dir = fs::canonicalize(icons_dir).expect("canonicalize plugins/icons");
    let icon_dirs = vec![abs_icons_dir];
    for group in &groups {
        let resolved =
            resolve_icon_location_for_group(&group.icon_name, &icon_dirs, r#""C:\app.exe",0"#);
        let expected_suffix = format!(r#"{}.ico",0"#, group.icon_name);
        assert!(
            resolved.to_ascii_lowercase().ends_with(&expected_suffix),
            "expected '{}' to resolve to '{}', got '{}'",
            group.syntax_id,
            expected_suffix,
            resolved
        );
    }

    // A custom plugin whose filename stem differs from its `id` matches `<filename-stem>.ico`.
    let temp = tempfile::tempdir().expect("tempdir");
    let custom_syntax_dir = temp.path().join("syntax");
    fs::create_dir_all(&custom_syntax_dir).unwrap();
    fs::write(
        custom_syntax_dir.join("web_markup.toml"),
        "id = \"custom_markup\"\nname = \"Custom Markup\"\nextensions = [\"wm\"]\n",
    )
    .unwrap();
    let mut custom_reg = SyntaxRegistry::new_plain_only();
    custom_reg.load_plugins_dir(&custom_syntax_dir);
    let custom_group = custom_reg
        .supported_file_type_groups()
        .into_iter()
        .find(|g| g.syntax_id == "custom_markup")
        .expect("custom_markup group loaded");
    assert_eq!(custom_group.icon_name, "web_markup");
}

#[test]
fn windows_file_association_plan_sanitizes_inputs_assigns_plugin_icons_and_registers_capabilities() {
    assert_eq!(sanitize_extension("RS").as_deref(), Some(".rs"));
    assert_eq!(sanitize_extension(".txt").as_deref(), Some(".txt"));
    assert_eq!(sanitize_extension("*"), None);
    assert_eq!(sanitize_extension("../evil"), None);
    assert_eq!(sanitize_extension("bad ext"), None);
    assert_eq!(sanitize_icon_stem("HTML.ico").as_deref(), Some("html"));
    assert_eq!(sanitize_icon_stem("../evil"), None);
    assert_eq!(sanitize_icon_stem("a/b"), None);
    assert_eq!(sanitize_prog_id_suffix("My Lang!"), "my_lang");
    assert_eq!(sanitize_prog_id_suffix("   "), "document");

    // Set up temporary user + bundled `plugins/icons/` folders to test precedence & fallback.
    let temp = tempfile::tempdir().expect("tempdir");
    let user_icons = temp.path().join("user_icons");
    let bundled_icons = temp.path().join("bundled_icons");
    fs::create_dir_all(&user_icons).unwrap();
    fs::create_dir_all(&bundled_icons).unwrap();
    // User overrides `html.ico` and `default.ico`; bundled provides `html.ico`, `toml.ico`,
    // `rust.ico`, `plain.ico`, and `default.ico`.
    fs::write(user_icons.join("html.ico"), b"user-html").unwrap();
    fs::write(user_icons.join(DEFAULT_FILE_ICON_FILENAME), b"user-default").unwrap();
    fs::write(bundled_icons.join("html.ico"), b"bundled-html").unwrap();
    fs::write(bundled_icons.join("toml.ico"), b"bundled-toml").unwrap();
    fs::write(bundled_icons.join("rust.ico"), b"bundled-rust").unwrap();
    fs::write(bundled_icons.join("plain.ico"), b"bundled-plain").unwrap();
    fs::write(
        bundled_icons.join(DEFAULT_FILE_ICON_FILENAME),
        b"bundled-default",
    )
    .unwrap();
    let icon_dirs = vec![user_icons.clone(), bundled_icons.clone()];

    let mut reg = SyntaxRegistry::new_plain_only();
    reg.load_plugins_dir(Path::new("plugins/syntax"));
    let mut groups = reg.supported_file_type_groups();
    // Include a custom user plugin without a matching `.ico` + noisy/duplicate extensions.
    groups.push(SyntaxFileTypeGroup {
        syntax_id: "custom_dsl".to_owned(),
        display_name: "Custom DSL".to_owned(),
        icon_name: "custom_dsl".to_owned(),
        extensions: vec![
            "dsl".to_owned(),
            "rs".to_owned(), // duplicate of bundled Rust
            "../bad".to_owned(),
        ],
    });

    // Rejects relative paths and paths with embedded quotes.
    assert!(build_windows_association_plan(Path::new("oxidepad.exe"), &groups, &icon_dirs).is_err());
    assert!(
        build_windows_association_plan(
            Path::new(r#"C:\Apps\"bad"\oxidepad.exe"#),
            &groups,
            &icon_dirs
        )
        .is_err()
    );

    let exe = Path::new(r"\\?\D:\Apps\OxidePad\oxidepad.exe");
    let plan = build_windows_association_plan(exe, &groups, &icon_dirs).expect("valid plan");

    assert!(plan.prog_ids.iter().any(|p| p == WINDOWS_GENERIC_PROG_ID));
    assert!(plan.prog_ids.iter().any(|p| p == "OxidePad.rust"));
    assert!(plan.prog_ids.iter().any(|p| p == "OxidePad.html"));
    assert!(plan.prog_ids.iter().any(|p| p == "OxidePad.toml"));
    assert!(plan.prog_ids.iter().any(|p| p == "OxidePad.custom_dsl"));
    assert!(plan.extensions.iter().any(|e| e == ".txt"));
    assert!(plan.extensions.iter().any(|e| e == ".rs"));
    assert!(plan.extensions.iter().any(|e| e == ".dsl"));
    assert_eq!(plan.extensions.iter().filter(|e| *e == ".rs").count(), 1);
    assert!(plan.writes.iter().any(|w| {
        w.subkey == r"Software\Classes\OxidePad.plain"
            && w.value_name.is_none()
            && w.value_data == "Text File"
    }));

    let expected_user_default = format!(
        "\"{}\",0",
        user_icons.join(DEFAULT_FILE_ICON_FILENAME).display()
    );
    let expected_user_html = format!("\"{}\",0", user_icons.join("html.ico").display());
    let expected_bundled_toml = format!("\"{}\",0", bundled_icons.join("toml.ico").display());
    let expected_bundled_rust = format!("\"{}\",0", bundled_icons.join("rust.ico").display());

    // Generic ProgID points to `default.ico` (preferring user override).
    assert!(plan.writes.iter().any(|w| {
        w.subkey == format!(r"Software\Classes\{WINDOWS_GENERIC_PROG_ID}\DefaultIcon")
            && w.value_name.is_none()
            && w.value_data == expected_user_default
    }));

    // User `html.ico` overrides bundled `html.ico`.
    assert!(plan.writes.iter().any(|w| {
        w.subkey == r"Software\Classes\OxidePad.html\DefaultIcon"
            && w.value_data == expected_user_html
    }));

    // Bundled `toml.ico` and `rust.ico` are used even though user dir has a `default.ico`.
    assert!(plan.writes.iter().any(|w| {
        w.subkey == r"Software\Classes\OxidePad.toml\DefaultIcon"
            && w.value_data == expected_bundled_toml
    }));
    assert!(plan.writes.iter().any(|w| {
        w.subkey == r"Software\Classes\OxidePad.rust\DefaultIcon"
            && w.value_data == expected_bundled_rust
    }));

    // Custom plugin without a dedicated `.ico` falls back to `default.ico`.
    assert!(plan.writes.iter().any(|w| {
        w.subkey == r"Software\Classes\OxidePad.custom_dsl\DefaultIcon"
            && w.value_data == expected_user_default
    }));

    // When no `.ico` files exist on disk at all, gracefully fall back to the app executable icon.
    let plan_no_icons = build_windows_association_plan(exe, &groups, &[]).expect("fallback plan");
    assert!(plan_no_icons.writes.iter().any(|w| {
        w.subkey == r"Software\Classes\OxidePad.rust\DefaultIcon"
            && w.value_data == r#""D:\Apps\OxidePad\oxidepad.exe",0"#
    }));

    // Official HKCU RegisteredApplications and Capabilities\FileAssociations entries exist.
    assert!(plan.writes.iter().any(|w| {
        w.subkey == r"Software\RegisteredApplications"
            && w.value_name.as_deref() == Some(WINDOWS_REGISTERED_APP_NAME)
            && w.value_data == WINDOWS_CAPABILITIES_SUBKEY
    }));
    assert!(plan.writes.iter().any(|w| {
        w.subkey == format!(r"{WINDOWS_CAPABILITIES_SUBKEY}\FileAssociations")
            && w.value_name.as_deref() == Some(".rs")
            && w.value_data == "OxidePad.rust"
    }));
}

#[test]
fn multi_instance_sessions_isolate_live_windows_and_recover_crashed_secondary_tabs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app_root = dir.path().join("OxidePad");
    let reg = SyntaxRegistry::new_plain_only();

    // 1. Primary instance acquires the primary lock and saves its own tab + settings.
    let primary = SessionStore::acquire_instance_slot(app_root.clone()).expect("primary lock");
    assert!(!primary.is_secondary_instance());
    assert_eq!(primary.session_dir(), primary.root_dir());

    let primary_settings = AppSettings {
        theme_id: "nord".to_owned(),
        ..AppSettings::default()
    };
    let mut primary_doc = Document::new_untitled("tab-1", 1);
    primary_doc.insert_text("primary scratch note");
    let mut primary_docs = vec![primary_doc];
    primary
        .perform_autosave(&primary_settings, &mut primary_docs, 0, 2, &[])
        .unwrap();

    // 2. Concurrent secondary instance acquires isolated `sessions/instance-1` slot,
    //    inherits primary settings read-only, and saves its own tab without clobbering primary.
    let secondary = SessionStore::acquire_instance_slot(app_root.clone()).expect("secondary lock");
    assert!(secondary.is_secondary_instance());
    assert_ne!(secondary.session_dir(), primary.session_dir());

    let inherited = secondary
        .load_session_with_report(&reg)
        .expect("fresh secondary inherits settings");
    assert_eq!(inherited.manifest.settings.theme_id, "nord");
    assert!(inherited.tabs.is_empty());

    let mut secondary_doc = Document::new_untitled("tab-1", 1);
    secondary_doc.insert_text("secondary crashed draft");
    let mut secondary_docs = vec![secondary_doc];
    secondary
        .perform_autosave(&inherited.manifest.settings, &mut secondary_docs, 0, 2, &[])
        .unwrap();

    // Primary buffer and manifest remain completely intact (never pruned by secondary).
    assert_eq!(
        fs::read_to_string(primary.autosave_dir().join("tab-1.buffer")).unwrap(),
        "primary scratch note"
    );

    // 3. While secondary is STILL LIVE (lock held), restarting primary skips the live secondary slot.
    drop(primary);
    let primary_restarted =
        SessionStore::acquire_instance_slot(app_root.clone()).expect("re-acquire primary");
    let loaded_while_live = primary_restarted
        .load_session_with_report(&reg)
        .expect("primary loads");
    assert_eq!(loaded_while_live.tabs.len(), 1);
    assert_eq!(loaded_while_live.tabs[0].document.text(), "primary scratch note");
    assert!(loaded_while_live.recovered_secondary_slots.is_empty());

    // 4. Simulate secondary crash (drop lock while its dirty session remains on disk).
    //    Next primary startup automatically recovers and merges secondary's unsaved tab!
    let secondary_slot_dir = secondary.session_dir().to_path_buf();
    drop(secondary);
    drop(primary_restarted);

    let primary_after_crash =
        SessionStore::acquire_instance_slot(app_root.clone()).expect("primary after crash");
    let recovered = primary_after_crash
        .load_session_with_report(&reg)
        .expect("primary recovers crashed secondary");
    assert!(recovered.recovered_from_incident);
    assert_eq!(recovered.tabs.len(), 2);
    assert_eq!(recovered.tabs[0].document.text(), "primary scratch note");
    assert_eq!(recovered.tabs[1].document.text(), "secondary crashed draft");
    assert_ne!(recovered.tabs[0].document.id, recovered.tabs[1].document.id);
    assert_eq!(recovered.recovered_secondary_slots, vec![secondary_slot_dir.clone()]);

    // Flush merged session, then clean up recovered secondary slot.
    let mut merged_docs: Vec<Document> = recovered.tabs.into_iter().map(|t| t.document).collect();
    primary_after_crash
        .perform_autosave(&recovered.manifest.settings, &mut merged_docs, 0, 3, &[])
        .unwrap();
    primary_after_crash.cleanup_recovered_secondary_slots(&recovered.recovered_secondary_slots);
    assert!(!secondary_slot_dir.join("session.json").exists());

    // 5. Clean secondary close with only a blank untitled tab cleans up its slot files.
    let secondary2 = SessionStore::acquire_instance_slot(app_root).expect("secondary2 lock");
    let mut blank_docs = vec![Document::new_untitled("tab-1", 1)];
    secondary2
        .perform_autosave(&AppSettings::default(), &mut blank_docs, 0, 2, &[])
        .unwrap();
    assert!(secondary2.manifest_path().exists());
    secondary2.cleanup_empty_secondary_slot(&blank_docs);
    assert!(!secondary2.manifest_path().exists());
}

#[test]
fn persisted_recovery_fingerprint_prevents_overwriting_external_edits_made_while_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));
    let target = dir.path().join("shared.txt");
    fs::write(&target, "original disk v1").unwrap();

    let mut doc = Document::from_raw_text(
        "tab-1",
        "shared.txt",
        Some(target.clone()),
        "original disk v1",
        "plain",
    );
    doc.disk_fingerprint = oxidepad::storage::file_fingerprint(&target);
    doc.mark_saved();
    doc.insert_text("local unsaved draft ");

    // Flush recovery buffer without overwriting disk file (simulates crash before direct save).
    let mut docs = vec![doc];
    let mut cache = None;
    store
        .perform_recovery_flush_cached(&AppSettings::default(), &mut docs, 0, 2, &[], &mut cache)
        .unwrap();

    // Another editor modifies `shared.txt` while OxidePad is closed.
    fs::write(&target, "external edit made while oxidepad was closed!").unwrap();

    // On restart, OxidePad restores the dirty buffer with the ORIGINAL persisted disk_fingerprint,
    // so direct autosave refuses to silently clobber the external edit.
    let reg = SyntaxRegistry::new_plain_only();
    let loaded = store.load_session_with_report(&reg).unwrap();
    let mut restored_docs: Vec<Document> = loaded.tabs.into_iter().map(|t| t.document).collect();
    assert_eq!(restored_docs.len(), 1);
    assert!(restored_docs[0].is_dirty());

    let mut autosave_cache = None;
    let outcome = store
        .perform_autosave_detailed_cached(
            &AppSettings::default(),
            &mut restored_docs,
            0,
            2,
            &[],
            &mut autosave_cache,
        )
        .unwrap();
    assert_eq!(outcome.direct_saved, 0);
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "external edit made while oxidepad was closed!"
    );
}

#[test]
fn autosave_backs_off_on_readonly_files_and_preserves_recovery_buffer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));
    let target = dir.path().join("readonly.txt");
    fs::write(&target, "locked content").unwrap();

    let mut perms = fs::metadata(&target).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&target, perms).unwrap();

    let mut doc = Document::from_raw_text(
        "tab-1",
        "readonly.txt",
        Some(target.clone()),
        "locked content",
        "plain",
    );
    doc.disk_fingerprint = oxidepad::storage::file_fingerprint(&target);
    doc.mark_saved();
    doc.insert_text("draft ");

    let mut docs = vec![doc];
    let mut cache = None;
    let first = store
        .perform_autosave_detailed_cached(
            &AppSettings::default(),
            &mut docs,
            0,
            2,
            &[],
            &mut cache,
        )
        .unwrap();
    assert_eq!(first.direct_saved, 0);
    assert_eq!(first.recovery_saved, 1);
    assert!(store.autosave_dir().join("tab-1.buffer").exists());

    // Second autosave pass at the same revision must back off with zero disk writes.
    let second = store
        .perform_autosave_detailed_cached(
            &AppSettings::default(),
            &mut docs,
            0,
            2,
            &[],
            &mut cache,
        )
        .unwrap();
    assert_eq!(second.total_written(), 0);

    // Cleanup read-only flag so tempdir removes cleanly on Windows.
    let mut writable = fs::metadata(&target).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    writable.set_readonly(false);
    fs::set_permissions(&target, writable).unwrap();
}

#[test]
fn session_restore_adjusts_active_tab_index_and_status_log_sanitizes_timestamps() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));
    store.ensure_dirs().unwrap();

    let real_file = dir.path().join("kept.txt");
    fs::write(&real_file, "kept content").unwrap();

    // Manifest has an invalid tab-0 before the active real tab at index 1.
    let manifest_json = serde_json::json!({
        "settings": AppSettings::default(),
        "active_tab_index": 1,
        "next_untitled_index": 3,
        "tabs": [
            {
                "id": "../bad-id",
                "title": "Bad",
                "file_path": null,
                "syntax_id": "plain",
                "line_ending": "lf",
                "cursor_offset": 0,
                "has_unsaved_buffer": false
            },
            {
                "id": "tab-2",
                "title": "kept.txt",
                "file_path": real_file,
                "syntax_id": "plain",
                "line_ending": "lf",
                "cursor_offset": 0,
                "has_unsaved_buffer": false
            }
        ],
        "recent_files": []
    });
    fs::write(
        store.manifest_path(),
        serde_json::to_vec_pretty(&manifest_json).unwrap(),
    )
    .unwrap();

    let reg = SyntaxRegistry::new_plain_only();
    let loaded = store.load_session_with_report(&reg).unwrap();
    assert_eq!(loaded.tabs.len(), 1);
    assert_eq!(loaded.manifest.active_tab_index, 0);

    // StatusLog sanitizes injected newlines in timestamp as well as message.
    let log_path = dir.path().join("oxidepad.log");
    let log = StatusLog::new(log_path.clone());
    log.record_with_timestamp("Hello", "2026-12-25\nINJECTED")
        .unwrap();
    let raw = fs::read_to_string(&log_path).unwrap();
    assert_eq!(raw.lines().count(), 1);
    assert_eq!(raw.trim(), "[2026-12-25 INJECTED] Hello");

    // Windows path normalization matches `/` vs `\` and `\\?\` verbatim prefixes.
    #[cfg(windows)]
    {
        assert!(oxidepad::storage::paths_match(
            Path::new(r"\\?\D:\Folder\File.txt"),
            Path::new("d:/folder/file.txt")
        ));
    }
}

#[test]
fn background_recovery_task_persists_buffers_and_manifest_with_streaming_rope() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));

    let mut doc = Document::new_untitled("tab-1", 1);
    doc.insert_text("background flushed draft\nsecond line");
    let mut docs = vec![doc];

    let task = store
        .prepare_background_recovery_task(&AppSettings::default(), &mut docs, 0, 2, &[])
        .expect("prepare background task");
    assert_eq!(task.buffers_to_write.len(), 1);
    assert!(!docs[0].needs_autosave());

    let updated = store
        .execute_background_recovery_task(task, None)
        .expect("execute background task");
    assert!(updated.is_some());

    let reg = SyntaxRegistry::new_plain_only();
    let loaded = store.load_session_with_report(&reg).expect("reload");
    assert_eq!(loaded.tabs.len(), 1);
    assert_eq!(
        loaded.tabs[0].document.text(),
        "background flushed draft\nsecond line"
    );
}

#[test]
fn file_associations_harden_names_exe_paths_executable_extensions_and_prog_id_collisions() {
    // 1. Executable/shell extensions are denylisted.
    for blocked in ["exe", ".dll", "COM", ".lnk", "msi", "scr", "pif", "cpl", "msc"] {
        assert!(
            sanitize_extension(blocked).is_none(),
            "executable extension '{blocked}' should be denylisted"
        );
    }

    // 2. Display name sanitization strips control chars, leading '@', and caps length.
    assert_eq!(sanitize_display_name("@shell32.dll,-101\r\n"), "shell32.dll,-101");
    assert_eq!(sanitize_display_name("@@@   "), "Text");
    assert_eq!(sanitize_display_name(&"A".repeat(120)).len(), 80);

    // 3. Executable paths containing '%' are rejected to prevent Windows Shell expansion.
    let groups = vec![SyntaxFileTypeGroup {
        syntax_id: "plain".to_owned(),
        display_name: "Plain Text".to_owned(),
        icon_name: "plain".to_owned(),
        extensions: vec!["txt".to_owned()],
    }];
    assert!(build_windows_association_plan(Path::new(r"C:\Apps\%1\oxidepad.exe"), &groups, &[]).is_err());

    // 4. Distinct syntax IDs like c, c++, c# and colliding custom IDs get distinct ProgIDs.
    let colliding_groups = vec![
        SyntaxFileTypeGroup {
            syntax_id: "c".to_owned(),
            display_name: "C".to_owned(),
            icon_name: "c".to_owned(),
            extensions: vec!["c".to_owned()],
        },
        SyntaxFileTypeGroup {
            syntax_id: "c++".to_owned(),
            display_name: "C++".to_owned(),
            icon_name: "cpp".to_owned(),
            extensions: vec!["cpp".to_owned()],
        },
        SyntaxFileTypeGroup {
            syntax_id: "c#".to_owned(),
            display_name: "@C#\x07".to_owned(),
            icon_name: "cs".to_owned(),
            extensions: vec!["cs".to_owned()],
        },
        SyntaxFileTypeGroup {
            syntax_id: "c!".to_owned(),
            display_name: "C Bang".to_owned(),
            icon_name: "c".to_owned(),
            extensions: vec!["cbang".to_owned()],
        },
    ];
    let plan = build_windows_association_plan(
        Path::new(r"D:\Apps\OxidePad\oxidepad.exe"),
        &colliding_groups,
        &[],
    )
    .expect("plan builds cleanly");
    assert!(plan.prog_ids.iter().any(|p| p == "OxidePad.c"));
    assert!(plan.prog_ids.iter().any(|p| p == "OxidePad.c_plus_plus"));
    assert!(plan.prog_ids.iter().any(|p| p == "OxidePad.c_sharp"));
    assert!(plan.prog_ids.iter().any(|p| p == "OxidePad.c_2"));
    assert!(plan.writes.iter().any(|w| {
        w.subkey == r"Software\Classes\OxidePad.c_sharp"
            && w.value_name.is_none()
            && w.value_data == "C# File"
    }));
}

#[test]
fn single_instance_forwards_explorer_documents_to_existing_leader() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app_root = dir.path().join("app_root");

    let mut leader = match coordinate_startup(&app_root, &[]) {
        StartupAction::RunApp(handle) => handle,
        StartupAction::ForwardedToExisting => panic!("first instance must become leader"),
    };

    let doc_a = dir.path().join("notes.txt");
    let doc_b = dir.path().join("readme.md");
    let action = coordinate_startup(&app_root, &[doc_a.clone(), doc_b.clone()]);
    assert!(
        matches!(action, StartupAction::ForwardedToExisting),
        "opening files while an instance is running should forward instead of spawning a new window"
    );

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let received = loop {
        if let Some(batch) = leader.try_recv() {
            break batch;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for forwarded paths"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(received, vec![doc_a, doc_b]);
    leader.shutdown();
}

#[test]
fn single_instance_concurrent_multi_file_launch_elects_one_leader_and_collects_all_files() {
    use std::collections::HashSet;
    use std::sync::{Arc, Barrier};

    let dir = tempfile::tempdir().expect("tempdir");
    let app_root = dir.path().join("concurrent_root");
    let total_clients = 6usize;
    let barrier = Arc::new(Barrier::new(total_clients));

    let mut threads = Vec::with_capacity(total_clients);
    let mut expected_paths = HashSet::new();

    for idx in 0..total_clients {
        let root = app_root.clone();
        let file = dir.path().join(format!("doc_{idx}.txt"));
        expected_paths.insert(file.clone());
        let b = barrier.clone();
        threads.push(std::thread::spawn(move || {
            b.wait();
            let action = coordinate_startup(&root, std::slice::from_ref(&file));
            (file, action)
        }));
    }

    let mut leaders = Vec::new();
    let mut forwarded_count = 0usize;

    for handle in threads {
        let (own_file, action) = handle.join().expect("worker thread should not panic");
        match action {
            StartupAction::RunApp(si) => leaders.push((own_file, si)),
            StartupAction::ForwardedToExisting => forwarded_count += 1,
        }
    }

    assert_eq!(
        leaders.len(),
        1,
        "exactly one process must win IPC leadership on simultaneous Explorer opens"
    );
    assert_eq!(forwarded_count, total_clients - 1);

    let (leader_file, mut leader_handle) = leaders.pop().unwrap();
    let mut collected = HashSet::new();
    collected.insert(leader_file);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while collected.len() < total_clients {
        if let Some(batch) = leader_handle.try_recv() {
            for p in batch {
                collected.insert(p);
            }
            continue;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for all forwarded paths (got {} of {})",
            collected.len(),
            total_clients
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    assert_eq!(collected, expected_paths);
    leader_handle.shutdown();
}

#[test]
fn single_instance_standby_window_promotes_to_leader_when_primary_closes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app_root = dir.path().join("failover_root");

    // Window 1 starts with no CLI args and becomes the IPC leader.
    let mut window1 = match coordinate_startup(&app_root, &[]) {
        StartupAction::RunApp(handle) => handle,
        StartupAction::ForwardedToExisting => panic!("window1 should run"),
    };

    // Window 2 also starts with no CLI args (user intentionally opened a second window) -> standby.
    let mut window2 = match coordinate_startup(&app_root, &[]) {
        StartupAction::RunApp(handle) => handle,
        StartupAction::ForwardedToExisting => panic!("no-arg launch must still open a new window"),
    };

    // First document goes to Window 1.
    let first_doc = dir.path().join("first.txt");
    assert!(matches!(
        coordinate_startup(&app_root, std::slice::from_ref(&first_doc)),
        StartupAction::ForwardedToExisting
    ));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let w1_received = loop {
        if let Some(batch) = window1.try_recv() {
            break batch;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(w1_received, vec![first_doc]);

    // Window 1 closes: Window 2 should automatically promote to leader and serve the next file.
    window1.shutdown();

    let second_doc = dir.path().join("second.txt");
    assert!(matches!(
        coordinate_startup(&app_root, std::slice::from_ref(&second_doc)),
        StartupAction::ForwardedToExisting
    ));
    let deadline2 = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let w2_received = loop {
        if let Some(batch) = window2.try_recv() {
            break batch;
        }
        assert!(
            std::time::Instant::now() < deadline2,
            "window2 should have taken over IPC leadership after window1 closed"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(w2_received, vec![second_doc]);
    window2.shutdown();
}

#[test]
fn single_instance_resolve_cli_paths_filters_empty_and_resolves_relative() {
    let cwd = std::env::current_dir().expect("current_dir");
    let abs = cwd.join("absolute_sample.txt");
    let resolved = resolve_cli_paths(vec![
        PathBuf::new(),
        PathBuf::from("relative_doc.rs"),
        abs.clone(),
    ]);
    assert_eq!(resolved.len(), 2);
    assert_eq!(resolved[0], cwd.join("relative_doc.rs"));
    assert_eq!(resolved[1], abs);
}

#[test]
fn single_instance_request_validation_enforces_security_bounds() {
    // Reject empty or malformed JSON.
    assert!(validate_and_decode_request(b"").is_err());
    assert!(validate_and_decode_request(b"not-json").is_err());

    // Reject unsupported protocol version.
    assert!(validate_and_decode_request(br#"{"version":99,"paths":["a.txt"]}"#).is_err());

    // Reject empty path list and empty/NUL-containing paths.
    assert!(validate_and_decode_request(br#"{"version":1,"paths":[]}"#).is_err());
    assert!(validate_and_decode_request(br#"{"version":1,"paths":[""]}"#).is_err());
    assert!(validate_and_decode_request(br#"{"version":1,"paths":["bad\u0000path.txt"]}"#).is_err());

    // Reject payloads exceeding MAX_IPC_PAYLOAD_BYTES.
    let huge = vec![b' '; MAX_IPC_PAYLOAD_BYTES + 1];
    assert!(validate_and_decode_request(&huge).is_err());

    // Reject path lists exceeding MAX_IPC_PATHS_PER_REQUEST.
    let too_many: Vec<String> = (0..=MAX_IPC_PATHS_PER_REQUEST)
        .map(|i| format!("f{i}.txt"))
        .collect();
    let too_many_json = serde_json::json!({
        "version": 1,
        "paths": too_many,
    })
    .to_string();
    assert!(validate_and_decode_request(too_many_json.as_bytes()).is_err());

    // Accept valid request.
    let valid = br#"{"version":1,"paths":["C:\\docs\\hello.txt"]}"#;
    let parsed = validate_and_decode_request(valid).expect("valid payload should decode");
    assert_eq!(parsed, vec![PathBuf::from(r"C:\docs\hello.txt")]);
}

#[test]
fn starred_recent_files_toggle_deduplicate_respect_cap_and_survive_clear() {
    let mut recent = Vec::new();
    let mut starred = Vec::new();

    let fav = PathBuf::from(r"C:\docs\notes.md");
    let temp = PathBuf::from(r"C:\docs\scratch.txt");
    record_recent_file(&mut recent, fav.clone());
    record_recent_file(&mut recent, temp.clone());

    // Starring adds the file to starred_recent_files and matches case-insensitively on Windows.
    assert_eq!(
        toggle_starred_recent_file(&mut starred, fav.clone()),
        StarToggleOutcome::Starred
    );
    assert!(is_recent_file_starred(&starred, &fav));
    #[cfg(windows)]
    assert!(is_recent_file_starred(&starred, Path::new("c:/DOCS/NOTES.MD")));

    // Clearing unstarred recent history leaves starred favorites intact.
    recent.clear();
    assert!(recent.is_empty());
    assert_eq!(starred, vec![fav.clone()]);

    // Unstarring removes the favorite.
    assert_eq!(
        toggle_starred_recent_file(&mut starred, fav.clone()),
        StarToggleOutcome::Unstarred
    );
    assert!(starred.is_empty());

    // Cap enforcement prevents silently evicting existing favorites.
    for i in 0..MAX_STARRED_RECENT_FILES {
        assert_eq!(
            toggle_starred_recent_file(&mut starred, PathBuf::from(format!("fav_{i}.txt"))),
            StarToggleOutcome::Starred
        );
    }
    assert_eq!(
        toggle_starred_recent_file(&mut starred, PathBuf::from("overflow.txt")),
        StarToggleOutcome::LimitReached
    );
    assert_eq!(starred.len(), MAX_STARRED_RECENT_FILES);
    assert!(!is_recent_file_starred(&starred, Path::new("overflow.txt")));

    // Sanitization drops empty entries, deduplicates, and caps length.
    let mut messy = vec![
        PathBuf::new(),
        PathBuf::from("a.txt"),
        PathBuf::from("a.txt"),
        PathBuf::from("b.txt"),
    ];
    sanitize_recent_file_list(&mut messy, 2);
    assert_eq!(messy, vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")]);
}

#[test]
fn starred_recent_files_persist_in_manifest_and_inherit_in_secondary_sessions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app_root = dir.path().join("app_data");
    let primary = SessionStore::acquire_instance_slot(app_root.clone()).expect("primary lock");

    let fav_path = dir.path().join("important.rs");
    let recent_path = dir.path().join("transient.txt");
    fs::write(&fav_path, "fn main() {}\n").unwrap();
    fs::write(&recent_path, "temp\n").unwrap();

    let mut docs = vec![Document::new_untitled("tab-1", 1)];
    let mut cache = None;
    let recent = vec![recent_path.clone(), fav_path.clone()];
    let starred = vec![fav_path.clone()];

    primary
        .perform_recovery_flush_cached_with_recent(
            &AppSettings::default(),
            &mut docs,
            0,
            2,
            RecentFilesRef {
                recent: &recent,
                starred: &starred,
            },
            &mut cache,
        )
        .expect("flush with starred");

    let reg = SyntaxRegistry::new_plain_only();
    let loaded = primary.load_session_with_report(&reg).expect("reload primary");
    assert_eq!(loaded.manifest.starred_recent_files, vec![fav_path.clone()]);
    assert_eq!(loaded.manifest.recent_files, vec![recent_path.clone(), fav_path.clone()]);

    // Secondary window inherits starred favorites along with settings and recent files.
    let secondary = SessionStore::acquire_instance_slot(app_root).expect("secondary lock");
    let inherited = secondary
        .load_session_with_report(&reg)
        .expect("secondary should inherit primary preferences");
    assert_eq!(inherited.manifest.starred_recent_files, vec![fav_path.clone()]);

    // Simulate clicking Clear Recent Files: recent_files becomes empty while starred persists.
    let cleared_recent: Vec<PathBuf> = Vec::new();
    primary
        .perform_autosave_detailed_cached_with_recent(
            &AppSettings::default(),
            &mut docs,
            0,
            2,
            RecentFilesRef {
                recent: &cleared_recent,
                starred: &starred,
            },
            &mut cache,
        )
        .expect("autosave after clear");

    let reloaded = primary
        .load_session_with_report(&reg)
        .expect("reload after clear");
    assert!(reloaded.manifest.recent_files.is_empty());
    assert_eq!(reloaded.manifest.starred_recent_files, vec![fav_path]);
}

#[test]
fn zoom_percent_and_show_whitespace_persist_and_sanitize_cleanly() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));

    let mut settings = AppSettings::default();
    assert_eq!(settings.zoom_percent, DEFAULT_ZOOM_PERCENT);
    assert!(!settings.show_whitespace);
    assert!((settings.effective_font_size() - 14.0).abs() < 1e-4);

    settings.font_size = 16.0;
    settings.zoom_percent = 150;
    settings.show_whitespace = true;
    assert!((settings.effective_font_size() - 24.0).abs() < 1e-4);

    let mut docs = vec![Document::new_untitled("tab-1", 1)];
    store
        .perform_autosave(&settings, &mut docs, 0, 2, &[])
        .expect("save settings");

    let reg = SyntaxRegistry::new_plain_only();
    let (manifest, _) = store.load_session(&reg).expect("reload settings");
    assert_eq!(manifest.settings.zoom_percent, 150);
    assert!(manifest.settings.show_whitespace);
    assert!((manifest.settings.effective_font_size() - 24.0).abs() < 1e-4);

    // Out-of-range zoom values clamp cleanly on sanitize.
    let mut low = AppSettings {
        zoom_percent: 5,
        ..AppSettings::default()
    };
    low.sanitize();
    assert_eq!(low.zoom_percent, MIN_ZOOM_PERCENT);

    let mut high = AppSettings {
        zoom_percent: 999,
        ..AppSettings::default()
    };
    high.sanitize();
    assert_eq!(high.zoom_percent, MAX_ZOOM_PERCENT);
}

#[test]
fn startup_update_check_date_validation_and_daily_throttle() {
    let today = current_local_date();
    assert!(
        is_valid_calendar_date(&today),
        "current_local_date should produce valid YYYY-MM-DD: {today}"
    );

    // Valid dates including leap years.
    assert!(is_valid_calendar_date("2026-12-28"));
    assert!(is_valid_calendar_date("2024-02-29"));
    assert!(is_valid_calendar_date("2000-02-29"));

    // Invalid dates and malformed formats.
    assert!(!is_valid_calendar_date("2026-02-29"));
    assert!(!is_valid_calendar_date("2100-02-29"));
    assert!(!is_valid_calendar_date("2026-13-01"));
    assert!(!is_valid_calendar_date("2026-00-10"));
    assert!(!is_valid_calendar_date("2026-04-31"));
    assert!(!is_valid_calendar_date("2026-12-00"));
    assert!(!is_valid_calendar_date("1969-12-31"));
    assert!(!is_valid_calendar_date("2026/12/28"));
    assert!(!is_valid_calendar_date("2026-12-28 00:00:00"));
    assert!(!is_valid_calendar_date(""));

    // Daily startup eligibility rules.
    assert!(should_run_startup_update_check(None, "2026-12-28"));
    assert!(should_run_startup_update_check(
        Some("2026-12-27"),
        "2026-12-28"
    ));
    assert!(!should_run_startup_update_check(
        Some("2026-12-28"),
        "2026-12-28"
    ));
    // Clock rollback or corrupt stored date recovers cleanly by running a check.
    assert!(should_run_startup_update_check(
        Some("2027-01-01"),
        "2026-12-28"
    ));
    assert!(should_run_startup_update_check(
        Some("not-a-date"),
        "2026-12-28"
    ));
}

#[test]
fn last_update_check_date_persists_sanitizes_and_inherits_to_secondary_windows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app_root = dir.path().join("app_data");
    let primary = SessionStore::acquire_instance_slot(app_root.clone()).expect("primary lock");

    let settings = AppSettings {
        last_update_check_date: Some("2026-12-28".to_owned()),
        ..AppSettings::default()
    };
    let mut docs = vec![Document::new_untitled("tab-1", 1)];
    primary
        .perform_autosave(&settings, &mut docs, 0, 2, &[])
        .expect("autosave primary session");

    let reg = SyntaxRegistry::new_plain_only();
    let (manifest, _) = primary.load_session(&reg).expect("reload primary session");
    assert_eq!(
        manifest.settings.last_update_check_date.as_deref(),
        Some("2026-12-28")
    );

    // Secondary window inherits last_update_check_date so it skips duplicate startup checks.
    let secondary = SessionStore::acquire_instance_slot(app_root).expect("secondary lock");
    let inherited = secondary
        .load_session_with_report(&reg)
        .expect("secondary should inherit settings");
    assert_eq!(
        inherited.manifest.settings.last_update_check_date.as_deref(),
        Some("2026-12-28")
    );

    // Invalid stored dates sanitize back to None, and legacy JSON without the field defaults to None.
    let mut bad = AppSettings {
        last_update_check_date: Some("2026-02-30".to_owned()),
        ..AppSettings::default()
    };
    bad.sanitize();
    assert_eq!(bad.last_update_check_date, None);

    let legacy_json = r#"{
        "theme_id": "oxide-dark",
        "word_wrap": false,
        "show_line_numbers": true,
        "font_size": 14.0,
        "autosave_enabled": true,
        "autosave_interval_secs": 3
    }"#;
    let parsed: AppSettings = serde_json::from_str(legacy_json).expect("legacy settings parse");
    assert_eq!(parsed.last_update_check_date, None);
    assert!(parsed.check_updates_on_startup);
}

#[test]
fn session_restore_falls_back_to_syntax_indent_when_legacy_entry_omits_indent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));
    store.ensure_dirs().unwrap();

    let yaml_file = dir.path().join("config.yaml");
    let rs_file = dir.path().join("lib.rs");
    fs::write(&yaml_file, "name: oxidepad\n").unwrap();
    fs::write(&rs_file, "fn hi() {}\n").unwrap();

    let manifest_json = serde_json::json!({
        "settings": AppSettings::default(),
        "active_tab_index": 0,
        "next_untitled_index": 4,
        "tabs": [
            {
                "id": "tab-1",
                "title": "config.yaml",
                "file_path": yaml_file,
                "syntax_id": "yaml",
                "line_ending": "lf",
                "cursor_offset": 0,
                "has_unsaved_buffer": false
            },
            {
                "id": "tab-2",
                "title": "lib.rs",
                "file_path": rs_file,
                "syntax_id": "rust",
                "line_ending": "lf",
                "indent_style": "spaces",
                "indent_spaces": 8,
                "cursor_offset": 0,
                "has_unsaved_buffer": false
            },
            {
                "id": "tab-3",
                "title": "Untitled 1",
                "file_path": null,
                "syntax_id": "plain",
                "line_ending": "crlf",
                "cursor_offset": 0,
                "has_unsaved_buffer": false
            }
        ],
        "recent_files": []
    });
    fs::write(
        store.manifest_path(),
        serde_json::to_vec_pretty(&manifest_json).unwrap(),
    )
    .unwrap();

    let mut reg = SyntaxRegistry::new_plain_only();
    reg.load_plugins_dir(Path::new("plugins/syntax"));

    let (_, restored) = store.load_session(&reg).expect("session restores");
    assert_eq!(restored.len(), 3);

    // Legacy YAML entry without indent fields adopts yaml.toml (Spaces: 2).
    assert_eq!(restored[0].document.indent_style, IndentStyle::Spaces);
    assert_eq!(restored[0].document.clamped_indent_spaces(), 2);
    assert!(!restored[0].document.indent_customized);

    // Explicit per-tab override (Spaces, width 8 on Rust) is preserved and marked customized.
    assert_eq!(restored[1].document.indent_style, IndentStyle::Spaces);
    assert_eq!(restored[1].document.clamped_indent_spaces(), 8);
    assert!(restored[1].document.indent_customized);

    // Plain Text without indent fields defaults to Tabs (4).
    assert_eq!(restored[2].document.indent_style, IndentStyle::Tabs);
    assert_eq!(restored[2].document.clamped_indent_spaces(), 4);
    assert!(!restored[2].document.indent_customized);
}

#[test]
fn deferred_session_metadata_restore_and_loading_tab_persistence_preserve_recovery_data() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));
    let clean_file = dir.path().join("clean.rs");
    let dirty_file = dir.path().join("dirty.txt");
    fs::write(&clean_file, "fn main() {}\r\n").unwrap();
    fs::write(&dirty_file, "disk original\n").unwrap();

    let mut clean_doc = Document::from_raw_text(
        "tab-1",
        "clean.rs",
        Some(clean_file.clone()),
        "fn main() {}\r\n",
        "rust",
    );
    clean_doc.disk_fingerprint = file_fingerprint(&clean_file);
    clean_doc.set_cursor(3);
    clean_doc.mark_saved();

    let mut dirty_doc = Document::from_raw_text(
        "tab-2",
        "dirty.txt",
        Some(dirty_file.clone()),
        "disk original\n",
        "plain",
    );
    dirty_doc.disk_fingerprint = file_fingerprint(&dirty_file);
    dirty_doc.mark_saved();
    dirty_doc.select_all();
    dirty_doc.insert_text("unsaved edits in buffer");
    dirty_doc.set_cursor(7);

    let settings = AppSettings {
        autosave_enabled: false,
        ..AppSettings::default()
    };
    let mut docs = vec![clean_doc, dirty_doc];
    store
        .perform_autosave(&settings, &mut docs, 1, 3, &[])
        .unwrap();

    let mut reg = SyntaxRegistry::new_plain_only();
    reg.load_plugins_dir(Path::new("plugins/syntax"));

    // 1. Metadata-only restore creates loading placeholders without reading file bodies.
    let mut meta = store
        .load_session_metadata(&reg)
        .expect("metadata restores");
    assert_eq!(meta.placeholder_documents.len(), 2);
    assert_eq!(meta.deferred_loads.len(), 2);
    assert!(meta.placeholder_documents[0].is_loading());
    assert!(meta.placeholder_documents[1].is_loading());
    assert!(meta.placeholder_documents[0].is_empty());
    assert!(meta.placeholder_documents[1].is_empty());
    assert!(meta.placeholder_documents[1].needs_close_confirmation());
    assert!(!meta.placeholder_documents[0].needs_close_confirmation());

    // 2. Running recovery flush and background recovery while tabs are still loading MUST NOT
    //    overwrite or delete existing `.buffer`/`.snapshot` files or lose manifest cursor/dirty flags.
    let mut cache = None;
    store
        .perform_recovery_flush_cached(
            &settings,
            &mut meta.placeholder_documents,
            1,
            3,
            &[],
            &mut cache,
        )
        .unwrap();
    let bg_task = store
        .prepare_background_recovery_task(
            &settings,
            &mut meta.placeholder_documents,
            1,
            3,
            &[],
        )
        .unwrap();
    assert!(bg_task.buffers_to_write.is_empty());
    assert!(bg_task.buffers_to_remove.is_empty());
    assert!(bg_task.snapshots_to_write.is_empty());
    store
        .execute_background_recovery_task(bg_task, None)
        .unwrap();

    // 3. Deferred background loads still recover full clean + unsaved buffer contents & cursors.
    let clean_loaded = store
        .load_restored_tab_content(&meta.deferred_loads[0])
        .expect("clean tab loads");
    assert!(!clean_loaded.is_recovered_dirty);
    assert!(clean_loaded.snapshot_already_current);
    assert_eq!(clean_loaded.cursor_offset, 3);
    assert_eq!(clean_loaded.prepared.rope.to_string(), "fn main() {}\n");

    let dirty_loaded = store
        .load_restored_tab_content(&meta.deferred_loads[1])
        .expect("dirty tab loads from preserved .buffer");
    assert!(dirty_loaded.is_recovered_dirty);
    assert_eq!(dirty_loaded.cursor_offset, 7);
    assert_eq!(
        dirty_loaded.prepared.rope.to_string(),
        "unsaved edits in buffer"
    );

    // 4. `load_file_content` prepares Rope + word count + fingerprint off the UI thread.
    let (prepared, fp) = load_file_content(&clean_file).expect("file loads");
    assert!(fp.is_some());
    assert_eq!(prepared.word_count, 3);
    assert_eq!(prepared.rope.to_string(), "fn main() {}\n");
}

#[test]
fn resolve_app_data_dir_prefers_writable_exe_dir_and_falls_back_when_missing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let exe_dir = dir.path().join("app_folder");
    let fallback_dir = dir.path().join("fallback_appdata");
    fs::create_dir_all(&exe_dir).unwrap();

    // Writable executable folder is chosen directly.
    assert_eq!(
        resolve_app_data_dir(Some(&exe_dir), fallback_dir.clone()),
        exe_dir
    );

    // Non-existent or omitted exe_dir falls back cleanly.
    let missing_dir = dir.path().join("does_not_exist");
    assert_eq!(
        resolve_app_data_dir(Some(&missing_dir), fallback_dir.clone()),
        fallback_dir
    );
    assert_eq!(resolve_app_data_dir(None, fallback_dir.clone()), fallback_dir);
}

#[test]
fn migrate_legacy_session_dir_copies_once_without_overwriting_bundled_plugins_or_existing_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let legacy_dir = dir.path().join("legacy_localappdata");
    let app_dir = dir.path().join("oxidepad_app");
    fs::create_dir_all(legacy_dir.join("autosave")).unwrap();
    fs::create_dir_all(legacy_dir.join("sessions/instance-1/autosave")).unwrap();
    fs::create_dir_all(legacy_dir.join("plugins/syntax")).unwrap();
    fs::create_dir_all(app_dir.join("plugins/syntax")).unwrap();

    // Populate legacy session, backup, buffer, secondary slot, and plugins.
    fs::write(legacy_dir.join("session.json"), r#"{"settings":{}}"#).unwrap();
    fs::write(legacy_dir.join("session.json.bak"), r#"{"settings":{}}"#).unwrap();
    fs::write(legacy_dir.join("autosave/tab-1.buffer"), "legacy scratch").unwrap();
    fs::write(
        legacy_dir.join("sessions/instance-1/session.json"),
        r#"{"settings":{}}"#,
    )
    .unwrap();
    fs::write(
        legacy_dir.join("sessions/instance-1/autosave/tab-9.buffer"),
        "secondary scratch",
    )
    .unwrap();
    fs::write(legacy_dir.join("plugins/syntax/rust.toml"), "legacy-rust").unwrap();
    fs::write(legacy_dir.join("plugins/syntax/custom.toml"), "custom-lang").unwrap();

    // App folder already has bundled `rust.toml` that must NOT be overwritten.
    fs::write(app_dir.join("plugins/syntax/rust.toml"), "bundled-rust").unwrap();

    assert!(migrate_legacy_session_dir_if_needed(&legacy_dir, &app_dir));
    assert_eq!(
        fs::read_to_string(app_dir.join("session.json")).unwrap(),
        r#"{"settings":{}}"#
    );
    assert_eq!(
        fs::read_to_string(app_dir.join("autosave/tab-1.buffer")).unwrap(),
        "legacy scratch"
    );
    assert_eq!(
        fs::read_to_string(app_dir.join("sessions/instance-1/autosave/tab-9.buffer")).unwrap(),
        "secondary scratch"
    );
    assert_eq!(
        fs::read_to_string(app_dir.join("plugins/syntax/rust.toml")).unwrap(),
        "bundled-rust"
    );
    assert_eq!(
        fs::read_to_string(app_dir.join("plugins/syntax/custom.toml")).unwrap(),
        "custom-lang"
    );

    // Second run is a no-op once `session.json` exists in `app_dir`.
    fs::write(legacy_dir.join("session.json"), r#"{"changed":true}"#).unwrap();
    assert!(!migrate_legacy_session_dir_if_needed(&legacy_dir, &app_dir));
    assert_eq!(
        fs::read_to_string(app_dir.join("session.json")).unwrap(),
        r#"{"settings":{}}"#
    );
}







