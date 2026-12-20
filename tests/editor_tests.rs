use std::fs;
use std::path::PathBuf;

use oxidepad::editor::{
    Document, IndentStyle, LineEnding, is_default_untitled_title, split_line_for_wrap,
};

#[test]
fn editing_undo_redo_and_dirty_state_roundtrip() {
    let mut doc = Document::new_untitled("tab-1", 1);
    assert!(!doc.is_dirty());
    assert_eq!(doc.line_count(), 1);

    doc.insert_text("fn main() {\n    println!(\"hi\");\n}");
    assert!(doc.is_dirty());
    assert_eq!(doc.line_count(), 3);
    assert_eq!(doc.line_text(1), "    println!(\"hi\");");

    doc.mark_saved();
    assert!(!doc.is_dirty());

    doc.insert_text("\n// trailing comment");
    assert!(doc.is_dirty());

    assert!(doc.undo());
    assert!(!doc.is_dirty(), "undoing back to saved revision clears dirty flag");

    assert!(doc.redo());
    assert!(doc.is_dirty());
}

#[test]
fn crlf_normalization_and_disk_encoding() {
    let raw = "first line\r\nsecond line\r\nthird line";
    let mut doc = Document::from_raw_text("tab-2", "notes.txt", None, raw, "plain");
    assert_eq!(doc.line_ending, LineEnding::CrLf);
    assert_eq!(doc.text(), "first line\nsecond line\nthird line");
    assert_eq!(doc.encoded_for_disk(), raw);

    doc.line_ending = doc.line_ending.toggled();
    assert_eq!(doc.line_ending, LineEnding::Lf);
    assert_eq!(doc.encoded_for_disk(), "first line\nsecond line\nthird line");
}

#[test]
fn auto_indent_and_block_indent_unindent() {
    let mut doc = Document::from_raw_text("tab-3", "main.rs", None, "    let x = 1;", "rust");
    doc.move_line_end(false);
    doc.insert_newline_auto_indent();
    doc.insert_text("let y = 2;");
    assert_eq!(doc.text(), "    let x = 1;\n    let y = 2;");

    doc.select_all();
    doc.indent_selection(IndentStyle::Spaces, 4);
    assert_eq!(doc.text(), "        let x = 1;\n        let y = 2;");

    doc.unindent_selection(4);
    assert_eq!(doc.text(), "    let x = 1;\n    let y = 2;");
}

#[test]
fn indent_supports_tabs_and_custom_space_widths() {
    // 0. New and opened documents default to Tabs indentation.
    let fresh = Document::new_untitled("tab-ind-0", 1);
    assert_eq!(fresh.indent_style, IndentStyle::Tabs);
    assert_eq!(fresh.clamped_indent_spaces(), 4);
    assert_eq!(fresh.indent_status_label(), "Tabs");

    // 1. Single-cursor and multi-line indentation with Tabs.
    let mut tab_doc = Document::from_raw_text("tab-ind-1", "main.go", None, "alpha\nbeta", "go");
    assert_eq!(tab_doc.indent_style, IndentStyle::Tabs);
    tab_doc.set_cursor(0);
    tab_doc.indent_selection(IndentStyle::Tabs, 4);
    assert_eq!(tab_doc.text(), "\talpha\nbeta");

    tab_doc.select_all();
    tab_doc.indent_selection(IndentStyle::Tabs, 4);
    assert_eq!(tab_doc.text(), "\t\talpha\n\tbeta");

    tab_doc.unindent_selection(4);
    assert_eq!(tab_doc.text(), "\talpha\nbeta");

    // Auto-indent on Enter preserves tab indentation.
    tab_doc.go_to_line(1);
    tab_doc.move_line_end(false);
    tab_doc.insert_newline_auto_indent();
    tab_doc.insert_text("gamma");
    assert_eq!(tab_doc.text(), "\talpha\n\tgamma\nbeta");

    // 2. Single-cursor and multi-line indentation with a custom space width (3 spaces).
    let mut space_doc =
        Document::from_raw_text("tab-ind-2", "notes.txt", None, "one\ntwo", "plain");
    space_doc.indent_style = IndentStyle::Spaces;
    space_doc.indent_spaces = 3;
    assert_eq!(space_doc.indent_status_label(), "Spaces: 3");
    space_doc.set_cursor(0);
    space_doc.indent_selection(space_doc.indent_style, space_doc.clamped_indent_spaces());
    assert_eq!(space_doc.text(), "   one\ntwo");

    space_doc.select_all();
    space_doc.indent_selection(space_doc.indent_style, space_doc.clamped_indent_spaces());
    assert_eq!(space_doc.text(), "      one\n   two");

    space_doc.unindent_selection(space_doc.clamped_indent_spaces());
    assert_eq!(space_doc.text(), "   one\ntwo");
}

#[test]
fn utf16_surrogate_pair_conversion_and_unicode_find_replace() {
    let mut doc = Document::from_raw_text("tab-4", "unicode.txt", None, "A🙂漢Z hello HELLO", "plain");
    // 'A' = 1 UTF-16 CU (1 byte), '🙂' = 2 UTF-16 CUs (4 bytes), '漢' = 1 UTF-16 CU (3 bytes)
    assert_eq!(doc.utf8_to_utf16_offset(0), 0);
    assert_eq!(doc.utf8_to_utf16_offset(1), 1);
    assert_eq!(doc.utf8_to_utf16_offset(5), 3);
    assert_eq!(doc.utf8_to_utf16_offset(8), 4);
    assert_eq!(doc.utf16_to_utf8_offset(3), 5);
    assert_eq!(doc.utf16_to_utf8_offset(4), 8);

    let matches = doc.find_all("hello", false);
    assert_eq!(matches.len(), 2);

    let replaced = doc.replace_all("hello", "world", false);
    assert_eq!(replaced, 2);
    assert_eq!(doc.text(), "A🙂漢Z world world");
}

#[test]
fn smart_home_and_go_to_line() {
    let mut doc = Document::from_raw_text("tab-5", "code.py", None, "line1\n    indented\nline3", "python");
    doc.go_to_line(2);
    assert_eq!(doc.cursor_line_col_1based(), (2, 1));

    doc.move_line_home(false);
    assert_eq!(doc.cursor_line_col_1based(), (2, 5));

    doc.move_line_home(false);
    assert_eq!(doc.cursor_line_col_1based(), (2, 1));
}

#[test]
fn delete_line_case_transform_sort_and_trim_whitespace() {
    let mut doc = Document::from_raw_text(
        "tab-6",
        "notes.txt",
        None,
        "cherry  \napple\t\nbanana\nremove_me",
        "plain",
    );

    // Delete last line cleanly without leaving a trailing newline.
    doc.go_to_line(4);
    assert!(doc.delete_selected_lines());
    assert_eq!(doc.text(), "cherry  \napple\t\nbanana");

    // Trim trailing whitespace across lines.
    assert_eq!(doc.trim_trailing_whitespace(), 2);
    assert_eq!(doc.text(), "cherry\napple\nbanana");

    // Sort lines alphabetically.
    assert!(doc.sort_selected_lines());
    assert_eq!(doc.text(), "apple\nbanana\ncherry");

    // Uppercase and lowercase transforms on selection.
    doc.set_selection(0, 5);
    assert!(doc.transform_selection_uppercase());
    assert_eq!(doc.selected_text(), "APPLE");
    assert!(doc.transform_selection_lowercase());
    assert_eq!(doc.selected_text(), "apple");
}

#[test]
fn word_wrap_handles_spaces_at_wrap_boundary_unicode_and_readme() {
    assert_eq!(split_line_for_wrap("", 80), vec![0..0]);

    let tricky_samples = [
        "123456789 next_word", // space directly on col 10 (previously panicked)
        "          leading and   multiple   spaces          ",
        "\t\tindented\twith\ttabs\tand long_unbroken_identifier_0123456789abcdef",
        "—…🙂漢A🙂漢—… multi-byte UTF-8 mixed with words and spaces 🙂漢!",
    ];

    let readme = fs::read_to_string("README.md").expect("README.md exists");
    let mut all_lines: Vec<&str> = tricky_samples.to_vec();
    all_lines.extend(readme.lines());

    for max_cols in 1..=100 {
        for line in &all_lines {
            let ranges = split_line_for_wrap(line, max_cols);
            if line.is_empty() {
                assert_eq!(ranges, vec![0..0]);
                continue;
            }
            assert_eq!(ranges.first().unwrap().start, 0);
            assert_eq!(ranges.last().unwrap().end, line.len());

            let mut expected_start = 0usize;
            for r in &ranges {
                assert_eq!(r.start, expected_start);
                assert!(r.start < r.end);
                assert!(line.is_char_boundary(r.start));
                assert!(line.is_char_boundary(r.end));
                let seg = &line[r.clone()];
                assert!(seg.chars().count() <= max_cols);
                expected_start = r.end;
            }
        }
    }
}

#[test]
fn rename_untitled_tab_validates_and_rejects_file_backed_docs() {
    let mut doc = Document::new_untitled("tab-1", 1);
    assert!(doc.is_untitled());
    assert!(is_default_untitled_title(&doc.title));

    // Rejects blank / control-only names without modifying the current title.
    assert!(!doc.rename_untitled("   \t\n  "));
    assert_eq!(doc.display_title(), "Untitled 1");

    // Accepts trimmed custom names and replaces control chars.
    assert!(doc.rename_untitled("  scratch\nnotes  "));
    assert_eq!(doc.display_title(), "scratch notes");
    assert!(!is_default_untitled_title(&doc.title));

    // Refuses renaming once backed by a file on disk.
    doc.set_file_path(PathBuf::from("saved.rs"), Some("rust".to_owned()));
    assert!(!doc.is_untitled());
    assert!(!doc.rename_untitled("different_name"));
    assert_eq!(doc.display_title(), "saved.rs");
}

#[test]
fn cached_word_count_selected_char_count_and_marked_range_clearing() {
    let mut doc = Document::from_raw_text("tab-7", "notes.txt", None, "hello 🙂 world", "plain");
    assert_eq!(doc.word_count(), 3);
    // Repeated reads hit cache and return identical count.
    assert_eq!(doc.word_count(), 3);

    // Zero-allocation selected_char_count handles multi-byte UTF-8 accurately.
    doc.select_all();
    assert_eq!(doc.selected_char_count(), doc.len_chars());
    assert_eq!(doc.selected_char_count(), 13);

    // Mutating operations must clear active IME marked_range and clamp tab_spaces safely.
    doc.marked_range = Some(0..5);
    doc.indent_selection(IndentStyle::Spaces, 999_999);
    assert!(doc.marked_range.is_none());
    assert!(doc.text().starts_with(&" ".repeat(16)));

    doc.marked_range = Some(0..5);
    doc.unindent_selection(999_999);
    assert!(doc.marked_range.is_none());

    doc.marked_range = Some(0..5);
    assert_eq!(doc.replace_all("world", "oxide pad", false), 1);
    assert!(doc.marked_range.is_none());
    assert_eq!(doc.word_count(), 4);
}

#[test]
fn close_confirmation_triggers_only_for_unsaved_content() {
    // 1. Fresh empty untitled tab does not prompt.
    let mut untitled = Document::new_untitled("tab-1", 1);
    assert!(!untitled.needs_close_confirmation());

    // 2. Untitled tab with content prompts before closing.
    untitled.insert_text("draft note");
    assert!(untitled.needs_close_confirmation());

    // 3. Emptying an untitled tab clears the close warning.
    untitled.select_all();
    assert!(untitled.backspace());
    assert!(untitled.is_empty());
    assert!(!untitled.needs_close_confirmation());

    // 3b. Renaming an empty unsaved tab so it is no longer default "Untitled N" triggers prompt.
    assert!(untitled.rename_untitled("scratch_notes"));
    assert!(untitled.is_empty());
    assert!(untitled.needs_close_confirmation());

    // 4. Clean file-backed tab does not prompt; editing it triggers prompt; saving clears it.
    let mut backed = Document::from_raw_text(
        "tab-2",
        "notes.txt",
        Some(PathBuf::from("notes.txt")),
        "saved text",
        "plain",
    );
    backed.mark_saved();
    assert!(!backed.needs_close_confirmation());

    backed.insert_text(" + edit");
    assert!(backed.needs_close_confirmation());

    backed.mark_saved();
    assert!(!backed.needs_close_confirmation());

    // 4b. Toggling line endings marks a file-backed tab dirty and triggers prompt.
    backed.toggle_line_ending();
    assert!(backed.needs_close_confirmation());
    backed.mark_saved();
    assert!(!backed.needs_close_confirmation());

    // 5. Recovered dirty tab also prompts.
    backed.mark_dirty_recovered();
    assert!(backed.needs_close_confirmation());
}

