use std::fs;
use std::path::{Path, PathBuf};

use oxidepad::editor::Document;
use oxidepad::storage::{
    AppSettings, MAX_RECENT_FILES, SessionStore, TabPosition, normalize_startup_untitled,
    record_recent_file,
};
use oxidepad::syntax::SyntaxRegistry;

#[test]
fn autosave_persists_scratch_tabs_tab_position_theme_and_recent_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::new(dir.path().join("app_data"));
    let backed_file = dir.path().join("backed.rs");
    fs::write(&backed_file, "fn old() {}\n").unwrap();

    let mut scratch = Document::new_untitled("tab-1", 1);
    scratch.insert_text("scratch note preserved across restart");

    let mut file_doc = Document::from_raw_text(
        "tab-2",
        "backed.rs",
        Some(backed_file.clone()),
        "fn old() {}\n",
        "rust",
    );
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
    assert!(restored[1].document.text().contains("fn updated()"));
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
