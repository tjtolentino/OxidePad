use std::fs;
use std::path::PathBuf;

use oxidepad::editor::{
    Document, IndentStyle, LineEnding, PreparedDocumentContent, find_urls_in_line,
    is_default_untitled_title, next_available_untitled_number, normalize_line_endings,
    sanitize_openable_url, spaces_to_next_tab_stop, split_line_for_wrap, visual_column_after,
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

#[test]
fn untitled_tab_numbering_starts_at_one_and_reuses_gaps() {
    // Empty workspace starts at 1.
    assert_eq!(next_available_untitled_number(&[]), 1);

    // Only file-backed or custom-renamed tabs open -> still starts at 1.
    let file_doc = Document::from_raw_text(
        "tab-1",
        "notes.txt",
        Some(PathBuf::from("notes.txt")),
        "hello",
        "plain",
    );
    let mut custom = Document::new_untitled("tab-2", 1);
    assert!(custom.rename_untitled("scratch"));
    assert_eq!(next_available_untitled_number(&[file_doc.clone(), custom.clone()]), 1);

    // Untitled 1 exists -> goes up to 2.
    let u1 = Document::new_untitled("tab-3", 1);
    assert_eq!(next_available_untitled_number(std::slice::from_ref(&u1)), 2);

    // Untitled 1 and Untitled 2 exist -> goes up to 3.
    let u2 = Document::new_untitled("tab-4", 2);
    assert_eq!(next_available_untitled_number(&[u1.clone(), u2.clone()]), 3);

    // Closing Untitled 1 while Untitled 2 stays open -> next untitled starts at 1 again.
    assert_eq!(next_available_untitled_number(std::slice::from_ref(&u2)), 1);

    // Untitled 1 and Untitled 3 exist -> fills the lowest missing slot (2).
    let u3 = Document::new_untitled("tab-5", 3);
    assert_eq!(next_available_untitled_number(&[u1, u3]), 2);

    // Case-insensitive match prevents visually duplicate "untitled 1" vs "Untitled 1".
    let mut lower_u1 = Document::new_untitled("tab-6", 9);
    assert!(lower_u1.rename_untitled("untitled 1"));
    assert_eq!(next_available_untitled_number(&[lower_u1]), 2);
}

#[test]
fn url_detection_accepts_valid_web_urls_and_rejects_non_web_schemes() {
    // Explicit scheme URLs with and without subdomains, query, fragment, and balanced parens.
    let line = "See https://en.wikipedia.org/wiki/Rust_(programming_language) and (http://example.com:8080/api?a=1&b=2#top).";
    let spans = find_urls_in_line(line);
    assert_eq!(spans.len(), 2);
    assert_eq!(
        &line[spans[0].range.clone()],
        "https://en.wikipedia.org/wiki/Rust_(programming_language)"
    );
    assert_eq!(
        spans[0].url,
        "https://en.wikipedia.org/wiki/Rust_(programming_language)"
    );
    assert_eq!(
        &line[spans[1].range.clone()],
        "http://example.com:8080/api?a=1&b=2#top"
    );
    assert_eq!(spans[1].url, "http://example.com:8080/api?a=1&b=2#top");

    // Optional scheme and optional subdomain (domain + TLD always required).
    let web_line = "Visit www.rust-lang.org/learn, github.com/tjtolentino/OxidePad, docs.example.co.uk/guide, https://docs.rs/gpui!";
    let web_spans = find_urls_in_line(web_line);
    assert_eq!(web_spans.len(), 4);
    assert_eq!(web_spans[0].url, "https://www.rust-lang.org/learn");
    assert_eq!(web_spans[1].url, "https://github.com/tjtolentino/OxidePad");
    assert_eq!(web_spans[2].url, "https://docs.example.co.uk/guide");
    assert_eq!(web_spans[3].url, "https://docs.rs/gpui");

    // Markdown link syntax strips the surrounding `(` and `)`.
    let md = "Check [OxidePad](https://github.com/tjtolentino/OxidePad) now.";
    let md_spans = find_urls_in_line(md);
    assert_eq!(md_spans.len(), 1);
    assert_eq!(
        &md[md_spans[0].range.clone()],
        "https://github.com/tjtolentino/OxidePad"
    );

    // Local development, intranet, and IP literal URLs (with explicit scheme or bare localhost:port).
    let local_line = "Dev: http://localhost:5173, https://localhost/api, localhost:5173/app, http://intranet/docs, http://127.0.0.1:8080, http://[::1]:3000/status.";
    let local_spans = find_urls_in_line(local_line);
    assert_eq!(local_spans.len(), 6);
    assert_eq!(local_spans[0].url, "http://localhost:5173");
    assert_eq!(local_spans[1].url, "https://localhost/api");
    assert_eq!(local_spans[2].url, "http://localhost:5173/app");
    assert_eq!(local_spans[3].url, "http://intranet/docs");
    assert_eq!(local_spans[4].url, "http://127.0.0.1:8080");
    assert_eq!(local_spans[5].url, "http://[::1]:3000/status");

    // Non-web schemes, bare localhost without port, invalid ports/hosts, bad TLDs, and code filenames must NOT match.
    let ignored = "file:///C:/Windows/calc.exe ftp://files.example.com postgres://localhost:5432 mailto:user@example.com javascript:alert(1) main.rs app.py config.toml localhost https:// https://example.com:99999 http://localhost:0 http://localhost:+5173 http://2130706433 http://999.0.0.1:8080 http://[::1]:99999 https://example.123 https://-bad.com www.local";
    assert!(find_urls_in_line(ignored).is_empty());

    // Defense-in-depth sanitizer enforces http:// and https:// with a valid host (domain, single-label, or IP).
    assert_eq!(
        sanitize_openable_url("HTTPS://Example.COM/Path").as_deref(),
        Some("https://Example.COM/Path")
    );
    assert_eq!(
        sanitize_openable_url("http://localhost:5173").as_deref(),
        Some("http://localhost:5173")
    );
    assert_eq!(
        sanitize_openable_url("http://127.0.0.1:8080").as_deref(),
        Some("http://127.0.0.1:8080")
    );
    assert_eq!(
        sanitize_openable_url("http://[::1]:3000/status").as_deref(),
        Some("http://[::1]:3000/status")
    );
    assert_eq!(
        sanitize_openable_url("https://intranet/docs").as_deref(),
        Some("https://intranet/docs")
    );
    assert!(sanitize_openable_url("file:///etc/passwd").is_none());
    assert!(sanitize_openable_url("ftp://example.com").is_none());
    assert!(sanitize_openable_url("mailto:test@example.com").is_none());
    assert!(sanitize_openable_url("javascript:alert(1)").is_none());
    assert!(sanitize_openable_url("https://example.com/bad url").is_none());
    assert!(sanitize_openable_url("http://localhost:0").is_none());
    assert!(sanitize_openable_url("http://2130706433").is_none());
    assert!(sanitize_openable_url("http://[::1]extra").is_none());
}

#[test]
fn auto_close_brackets_places_cursor_between_pair_and_supports_continuous_typing() {
    let mut doc = Document::new_untitled("tab-ac-1", 1);

    // Typing `(`, `[`, `{` auto-closes and leaves cursor directly between the delimiters.
    doc.insert_typed_text("(");
    assert_eq!(doc.text(), "()");
    assert_eq!(doc.cursor_offset(), 1);
    assert!(!doc.has_selection());

    // Continuous typing inserts inside the pair.
    doc.insert_typed_text("a");
    doc.insert_typed_text(",");
    doc.insert_typed_text(" ");
    doc.insert_typed_text("[");
    assert_eq!(doc.text(), "(a, [])");
    assert_eq!(doc.cursor_offset(), 5);

    doc.insert_typed_text("{");
    assert_eq!(doc.text(), "(a, [{}])");
    assert_eq!(doc.cursor_offset(), 6);

    doc.insert_typed_text("k");
    assert_eq!(doc.text(), "(a, [{k}])");
    assert_eq!(doc.cursor_offset(), 7);

    // Typing matching closing delimiters skips over the already-present closers.
    doc.insert_typed_text("}");
    assert_eq!(doc.text(), "(a, [{k}])");
    assert_eq!(doc.cursor_offset(), 8);
    doc.insert_typed_text("]");
    assert_eq!(doc.text(), "(a, [{k}])");
    assert_eq!(doc.cursor_offset(), 9);
    doc.insert_typed_text(")");
    assert_eq!(doc.text(), "(a, [{k}])");
    assert_eq!(doc.cursor_offset(), 10);

    // Backspace between an empty auto-closed pair deletes both characters in one step.
    doc.insert_typed_text("{");
    assert_eq!(doc.text(), "(a, [{k}]){}");
    assert_eq!(doc.cursor_offset(), 11);
    assert!(doc.backspace());
    assert_eq!(doc.text(), "(a, [{k}])");
    assert_eq!(doc.cursor_offset(), 10);

    // Undo restores the deleted empty pair cleanly.
    assert!(doc.undo());
    assert_eq!(doc.text(), "(a, [{k}]){}");

    // Enter between an empty pair expands onto an indented line with closing delimiter below.
    let mut block_doc = Document::from_raw_text("tab-ac-2", "main.rs", None, "    fn f() ", "rust");
    block_doc.indent_style = IndentStyle::Spaces;
    block_doc.indent_spaces = 4;
    block_doc.move_line_end(false);
    block_doc.insert_typed_text("{");
    assert_eq!(block_doc.text(), "    fn f() {}");
    block_doc.insert_newline_auto_indent();
    assert_eq!(block_doc.text(), "    fn f() {\n        \n    }");
    assert_eq!(block_doc.cursor_line_col_1based(), (2, 9));

    // Selection wrapping wraps selected text in the bracket pair.
    let mut wrap_doc = Document::from_raw_text("tab-ac-3", "notes.txt", None, "hello", "plain");
    wrap_doc.select_all();
    wrap_doc.insert_typed_text("(");
    assert_eq!(wrap_doc.text(), "(hello)");
    assert_eq!(wrap_doc.selected_text(), "hello");

    // Typing `(` right before an identifier does not insert a spurious `)`.
    let mut id_doc = Document::from_raw_text("tab-ac-4", "notes.txt", None, "value", "plain");
    id_doc.set_cursor(0);
    id_doc.insert_typed_text("(");
    assert_eq!(id_doc.text(), "(value");
    assert_eq!(id_doc.cursor_offset(), 1);

    // Literal paste (`insert_text`) never auto-closes brackets.
    let mut paste_doc = Document::new_untitled("tab-ac-5", 1);
    paste_doc.insert_text("(");
    assert_eq!(paste_doc.text(), "(");
}

#[test]
fn tab_stops_align_soft_tabs_visual_columns_and_vertical_navigation() {
    // 1. Visual column expansion and next-stop calculation across prefixes.
    assert_eq!(spaces_to_next_tab_stop(0, 4), 4);
    assert_eq!(spaces_to_next_tab_stop(1, 4), 3);
    assert_eq!(spaces_to_next_tab_stop(2, 4), 2);
    assert_eq!(spaces_to_next_tab_stop(3, 4), 1);
    assert_eq!(spaces_to_next_tab_stop(4, 4), 4);

    assert_eq!(visual_column_after("\t", 0, 4), 4);
    assert_eq!(visual_column_after("a\t", 0, 4), 4);
    assert_eq!(visual_column_after("ab\t", 0, 4), 4);
    assert_eq!(visual_column_after("abc\t", 0, 4), 4);
    assert_eq!(visual_column_after("abcd\t", 0, 4), 8);
    assert_eq!(visual_column_after("id\t\t", 0, 4), 8);

    // 2. Pressing Tab mid-line in Spaces mode inserts just enough spaces to align across lines.
    let mut doc = Document::from_raw_text("tab-align-1", "table.txt", None, "a\nab\nabc\nabcd", "plain");
    doc.indent_style = IndentStyle::Spaces;
    doc.indent_spaces = 4;

    for line_num in 1..=4 {
        doc.go_to_line(line_num);
        doc.move_line_end(false);
        doc.indent_selection(IndentStyle::Spaces, 4);
        doc.insert_text("X");
    }
    assert_eq!(doc.text(), "a   X\nab  X\nabc X\nabcd    X");

    // Pressing Tab in Spaces mode after a literal '\t' also aligns to the next tab stop.
    let mut mixed = Document::from_raw_text("tab-align-2", "mixed.txt", None, "\ta", "plain");
    mixed.move_line_end(false);
    mixed.indent_selection(IndentStyle::Spaces, 4);
    assert_eq!(mixed.text(), "\ta   ");
    assert_eq!(mixed.cursor_line_col_1based(), (1, 9));

    // 3. Status bar column and Up/Down movement stay aligned across lines with tabs and spaces.
    let mut nav = Document::from_raw_text(
        "tab-align-3",
        "aligned.txt",
        None,
        "a\t1\nabc\t2\n    3\nid\t\t4",
        "plain",
    );
    nav.indent_spaces = 4;

    // Place cursor right before '1' on line 1 (byte 2 -> visual col 4 -> 1-based Col 5).
    nav.set_cursor(2);
    assert_eq!(nav.cursor_line_col_1based(), (1, 5));

    // Moving down onto "abc\t2" lands on '2' (Col 5).
    nav.move_vertical(1, false);
    assert_eq!(nav.cursor_line_col_1based(), (2, 5));
    assert_eq!(nav.slice_bytes(nav.cursor_offset()..(nav.cursor_offset() + 1)), "2");

    // Moving down onto "    3" lands on '3' (Col 5).
    nav.move_vertical(1, false);
    assert_eq!(nav.cursor_line_col_1based(), (3, 5));
    assert_eq!(nav.slice_bytes(nav.cursor_offset()..(nav.cursor_offset() + 1)), "3");

    // Moving down onto "id\t\t4" lands between the two tabs (Col 5), then up returns to '1'.
    nav.move_vertical(1, false);
    assert_eq!(nav.cursor_line_col_1based(), (4, 5));
    nav.move_vertical(-3, false);
    assert_eq!(nav.cursor_line_col_1based(), (1, 5));
    assert_eq!(nav.slice_bytes(nav.cursor_offset()..(nav.cursor_offset() + 1)), "1");
}

#[test]
fn reload_from_raw_text_updates_content_clamps_cursor_and_clears_dirty_state() {
    let mut doc = Document::from_raw_text(
        "tab-reload-1",
        "notes.txt",
        Some(std::path::PathBuf::from("notes.txt")),
        "line 1\nline 2\nline 3\nline 4\nline 5",
        "plain",
    );
    doc.indent_style = IndentStyle::Spaces;
    doc.indent_spaces = 2;
    doc.scroll_offset_lines = 4.0;
    doc.set_cursor(doc.len_bytes());
    let prev_rev = doc.revision();

    // Reload with shorter CRLF text containing multibyte UTF-8 characters.
    doc.reload_from_raw_text("hi 😀\r\n", Some((8, None)));

    assert_eq!(doc.text(), "hi 😀\n");
    assert_eq!(doc.line_ending, LineEnding::CrLf);
    assert_eq!(doc.indent_style, IndentStyle::Spaces);
    assert_eq!(doc.indent_spaces, 2);
    assert_eq!(doc.cursor_offset(), doc.len_bytes());
    assert!(doc.scroll_offset_lines <= 1.0);
    assert_ne!(doc.revision(), prev_rev);
    assert!(!doc.is_dirty());
    assert_eq!(doc.disk_fingerprint, Some((8, None)));
}

#[test]
fn save_undo_edit_never_aliases_revision_or_loses_dirty_state() {
    let mut doc = Document::from_raw_text(
        "tab-rev-1",
        "notes.txt",
        Some(std::path::PathBuf::from("notes.txt")),
        "base",
        "plain",
    );
    doc.mark_saved();
    assert!(!doc.is_dirty());

    // Edit A -> Save
    doc.set_cursor(doc.len_bytes());
    doc.insert_text(" A");
    assert_eq!(doc.text(), "base A");
    assert!(doc.is_dirty());
    let rev_a = doc.revision();
    doc.mark_saved();
    assert!(!doc.is_dirty());

    // Undo back to "base" -> must be dirty (differs from saved "base A") and monotonic revision.
    assert!(doc.undo());
    assert_eq!(doc.text(), "base");
    assert!(doc.is_dirty());
    assert!(doc.revision() > rev_a);

    // Edit B (different content) -> must STILL be dirty and never alias saved revision!
    doc.set_cursor(doc.len_bytes());
    doc.insert_text(" B");
    assert_eq!(doc.text(), "base B");
    assert!(doc.is_dirty());
    assert!(doc.needs_close_confirmation());
    assert!(doc.needs_autosave());
    assert!(doc.revision() > rev_a + 1);

    // Undo + redo to exact saved state restores clean state cleanly.
    doc.mark_saved();
    assert!(!doc.is_dirty());
    doc.insert_text("!");
    assert!(doc.is_dirty());
    assert!(doc.undo());
    assert!(!doc.is_dirty());

    // Toggling line ending stays dirty even if a prior text edit is undone.
    doc.insert_text("x");
    doc.toggle_line_ending();
    assert!(doc.is_dirty());
    assert!(doc.undo());
    assert!(doc.is_dirty());
}

#[test]
fn ime_replace_and_mark_handles_empty_text_and_reversed_utf16_ranges() {
    let mut doc = Document::from_raw_text("tab-ime-1", "ime.txt", None, "hello world", "plain");
    doc.set_cursor(doc.len_bytes()); // head = 11

    // Empty range + empty replacement must clear marked_range without spanning start..head.
    let inserted = doc.replace_and_mark_byte_range(2..2, "", true);
    assert_eq!(inserted, 2..2);
    assert_eq!(doc.marked_range, None);
    assert_eq!(doc.text(), "hello world");

    // Non-empty replacement sets exact marked_range over inserted UTF-8 bytes.
    let inserted_ime = doc.replace_and_mark_byte_range(5..5, " 日本語", true);
    assert_eq!(inserted_ime, 5..15);
    assert_eq!(doc.marked_range, Some(5..15));

    // Reversed UTF-16 range normalizes start <= end.
    let reversed = std::ops::Range { start: 5, end: 2 };
    assert_eq!(doc.utf16_range_to_utf8(&reversed), 2..5);
}

#[test]
fn unicode_line_separators_do_not_break_lf_line_boundaries() {
    let mut doc = Document::from_raw_text(
        "tab-lf-1",
        "formfeed.txt",
        None,
        "hello\x0Cworld\u{2028}tail\nsecond line",
        "plain",
    );
    assert_eq!(doc.line_count(), 2);
    assert_eq!(doc.line_text(0), "hello\x0Cworld\u{2028}tail");
    assert_eq!(doc.line_text(1), "second line");

    // Deleting line 0 must preserve the entire second line intact.
    doc.set_cursor(0);
    assert!(doc.delete_selected_lines());
    assert_eq!(doc.text(), "second line");
}

#[test]
fn incremental_word_count_matches_full_recount_across_edits_and_undo() {
    let mut doc = Document::from_raw_text("tab-wc-1", "wc.txt", None, "hello world", "plain");
    assert_eq!(doc.word_count(), 2);

    // Splitting a word increases count by 1 ("hel lo world").
    doc.replace_byte_range(3..3, " ");
    assert_eq!(doc.word_count(), 3);
    assert_eq!(doc.text().split_whitespace().count(), 3);

    // Merging two words decreases count by 1 ("hello world").
    doc.replace_byte_range(3..4, "");
    assert_eq!(doc.word_count(), 2);

    // Replacing across whitespace boundary ("hello brave new world").
    doc.replace_byte_range(5..6, " brave new ");
    assert_eq!(doc.word_count(), 4);
    assert_eq!(doc.text().split_whitespace().count(), 4);

    // Undo/redo keep word count accurate.
    assert!(doc.undo());
    assert_eq!(doc.word_count(), 2);
    assert!(doc.redo());
    assert_eq!(doc.word_count(), 4);
}

#[test]
fn line_by_line_find_replace_handles_directional_wrap_crlf_queries_and_unicode_expansion() {
    let mut doc = Document::from_raw_text(
        "tab-find-1",
        "find.txt",
        None,
        "alpha beta\ngamma ALPHA\na\u{0130} word\nalpha end",
        "plain",
    );

    // Line-by-line case-insensitive find_all finds all 3 "alpha" occurrences and skips partial 'İ'.
    let matches = doc.find_all("alpha", false);
    assert_eq!(matches.len(), 3);
    assert!(doc.find_all("ai", false).is_empty());

    // Directional find_next / find_previous wraps around accurately.
    doc.set_cursor(0);
    let m1 = doc.find_next("alpha", false).unwrap();
    assert_eq!(doc.slice_bytes(m1), "alpha");
    let m2 = doc.find_next("alpha", false).unwrap();
    assert_eq!(doc.slice_bytes(m2.clone()), "ALPHA");
    let m3 = doc.find_next("alpha", false).unwrap();
    assert_eq!(doc.slice_bytes(m3.clone()), "alpha");
    assert!(m3.start > m2.start);
    let wrapped = doc.find_next("alpha", false).unwrap();
    assert_eq!(wrapped.start, 0);

    let prev = doc.find_previous("alpha", false).unwrap();
    assert_eq!(prev, m3);

    // CRLF multi-line query normalizes cleanly against LF rope.
    let multi = doc.find_all("beta\r\ngamma", true);
    assert_eq!(multi.len(), 1);
    assert_eq!(doc.slice_bytes(multi[0].clone()), "beta\ngamma");
}

#[test]
fn bounded_wrap_prefix_and_paste_budget_guard_large_inputs() {
    let huge_line = "word ".repeat(5_000);
    let bounded = oxidepad::editor::split_line_for_wrap_max(&huge_line, 40, 5);
    assert_eq!(bounded.len(), 5);

    let doc = Document::from_raw_text("tab-big-1", "big.txt", None, &huge_line, "plain");
    let prefix = doc.line_text_prefix(0, 20);
    assert_eq!(prefix.chars().count(), 20);
    assert_eq!(prefix, "word word word word ");

    // Paste size budget accepts small text and rejects text exceeding MAX_DOCUMENT_BYTES.
    assert!(doc.can_accept_replacement(0..0, "small paste"));
    let oversized = "x".repeat(oxidepad::editor::MAX_DOCUMENT_BYTES);
    assert!(!doc.can_accept_replacement(0..0, &oversized));
}

#[test]
fn url_hardening_sort_trailing_newline_and_ime_bracket_bypass_work_cleanly() {
    // 1. Unsafe characters and phishing `userinfo@` authorities are rejected.
    for bad in [
        "https://trusted.com@evil.com/login",
        "https://example.com/a\"b",
        "https://example.com/a'b",
        "https://example.com/a`b",
        "https://example.com/a<b",
        "https://example.com/a>b",
        r"https://example.com/a\b",
    ] {
        assert!(
            sanitize_openable_url(bad).is_none(),
            "expected unsafe URL '{bad}' to be rejected"
        );
    }

    // 2. Trailing unmatched parentheses trim in linear time without stalling.
    let noisy = format!("https://example.com/path{}", ")".repeat(4_000));
    let detected = find_urls_in_line(&noisy);
    assert_eq!(detected.len(), 1);
    assert_eq!(detected[0].url, "https://example.com/path");

    // 3. Sorting a document ending with `\n` preserves the trailing newline at the bottom.
    let mut sort_doc =
        Document::from_raw_text("tab-sort-nl", "list.txt", None, "cherry\napple\nbanana\n", "plain");
    assert!(sort_doc.sort_selected_lines());
    assert_eq!(sort_doc.text(), "apple\nbanana\ncherry\n");

    // 4. Active IME marked_range bypasses bracket auto-close.
    let mut ime_doc = Document::new_untitled("tab-ime-br", 1);
    ime_doc.replace_and_mark_byte_range(0..0, "あ", true);
    ime_doc.insert_typed_text("(");
    assert_eq!(ime_doc.text(), "(");
    assert!(ime_doc.marked_range.is_none());
}

#[test]
fn selection_occurrence_highlighting_matches_exact_text_and_excludes_active_selection() {
    let source = "alpha beta alpha\nAlpha alpha\n   \nfoo\nbar\nfoo\nbar";
    let mut doc = Document::from_raw_text("tab-occ-1", "occ.txt", None, source, "plain");
    let full = 0..doc.len_bytes();

    // No selection -> no occurrence highlights.
    assert!(doc.find_selection_occurrences_in_range(full.clone()).is_empty());

    // Selecting first "alpha" (0..5) highlights the two other exact "alpha" matches (not "Alpha" or itself).
    doc.set_selection(0, 5);
    let occs = doc.find_selection_occurrences_in_range(full.clone());
    assert_eq!(occs.len(), 2);
    assert!(occs.iter().all(|r| doc.slice_bytes(r.clone()) == "alpha"));
    assert!(occs.iter().all(|r| r != &(0..5)));

    // Viewport slicing returns only occurrences intersecting the requested visible range.
    let line0_only = doc.find_selection_occurrences_in_range(0..16);
    assert_eq!(line0_only.len(), 1);
    assert_eq!(line0_only[0], 11..16);

    // Pure-whitespace selection produces no highlights.
    let ws_start = source.find("   ").unwrap();
    doc.set_selection(ws_start, ws_start + 3);
    assert!(doc.find_selection_occurrences_in_range(full.clone()).is_empty());

    // Multi-line selection highlights identical multi-line occurrences outside the active selection.
    let multi_start = source.find("foo\nbar").unwrap();
    doc.set_selection(multi_start, multi_start + 7);
    let multi_occs = doc.find_selection_occurrences_in_range(full);
    assert_eq!(multi_occs.len(), 1);
    assert_eq!(doc.slice_bytes(multi_occs[0].clone()), "foo\nbar");
    assert_ne!(multi_occs[0].start, multi_start);

    // Oversized selections (> 512 bytes) skip occurrence scanning cleanly.
    let huge = "abc ".repeat(200);
    let mut big_doc = Document::from_raw_text("tab-occ-2", "big.txt", None, &huge, "plain");
    big_doc.set_selection(0, 600);
    assert!(
        big_doc
            .find_selection_occurrences_in_range(0..big_doc.len_bytes())
            .is_empty()
    );
}

#[test]
fn matching_bracket_pair_highlights_open_and_close_for_cursor_at_or_after_brackets() {
    let source = "fn f(a: [Vec<i32>; 2]) { let x = (1 + (2)); }";
    let mut doc = Document::from_raw_text("tab-br-1", "br.rs", None, source, "rust");

    // 1. Cursor AT '(' (index 4) and RIGHT AFTER '(' (index 5) both match outer '('.
    let outer_open = source.find('(').unwrap();
    let outer_close = source.find(')').unwrap();
    doc.set_cursor(outer_open);
    assert_eq!(
        doc.matching_bracket_pair(),
        Some((outer_open..(outer_open + 1), outer_close..(outer_close + 1)))
    );
    doc.set_cursor(outer_open + 1);
    assert_eq!(
        doc.matching_bracket_pair(),
        Some((outer_open..(outer_open + 1), outer_close..(outer_close + 1)))
    );

    // 2. Square brackets '[' and ']' match at and right after '['.
    let sq_open = source.find('[').unwrap();
    let sq_close = source.find(']').unwrap();
    doc.set_cursor(sq_open);
    assert_eq!(
        doc.matching_bracket_pair(),
        Some((sq_open..(sq_open + 1), sq_close..(sq_close + 1)))
    );
    doc.set_cursor(sq_open + 1);
    assert_eq!(
        doc.matching_bracket_pair(),
        Some((sq_open..(sq_open + 1), sq_close..(sq_close + 1)))
    );

    // 3. Curly braces '{' and '}' match at and right after '{', and also at/after '}'.
    let brace_open = source.find('{').unwrap();
    let brace_close = source.rfind('}').unwrap();
    doc.set_cursor(brace_open);
    assert_eq!(
        doc.matching_bracket_pair(),
        Some((brace_open..(brace_open + 1), brace_close..(brace_close + 1)))
    );
    doc.set_cursor(brace_open + 1);
    assert_eq!(
        doc.matching_bracket_pair(),
        Some((brace_open..(brace_open + 1), brace_close..(brace_close + 1)))
    );
    doc.set_cursor(brace_close);
    assert_eq!(
        doc.matching_bracket_pair(),
        Some((brace_open..(brace_open + 1), brace_close..(brace_close + 1)))
    );
    doc.set_cursor(brace_close + 1);
    assert_eq!(
        doc.matching_bracket_pair(),
        Some((brace_open..(brace_open + 1), brace_close..(brace_close + 1)))
    );

    // 4. Nested parentheses "(1 + (2))" resolve outer and inner pairs accurately.
    let nested_outer_open = source.find("(1").unwrap();
    let nested_inner_open = source.find("(2").unwrap();
    let nested_inner_close = nested_inner_open + 2;
    let nested_outer_close = nested_inner_close + 1;

    doc.set_cursor(nested_outer_open);
    assert_eq!(
        doc.matching_bracket_pair(),
        Some((
            nested_outer_open..(nested_outer_open + 1),
            nested_outer_close..(nested_outer_close + 1)
        ))
    );
    doc.set_cursor(nested_inner_open + 1);
    assert_eq!(
        doc.matching_bracket_pair(),
        Some((
            nested_inner_open..(nested_inner_open + 1),
            nested_inner_close..(nested_inner_close + 1)
        ))
    );

    // 5. Active selection disables bracket-pair highlight.
    doc.set_selection(outer_open, outer_open + 1);
    assert_eq!(doc.matching_bracket_pair(), None);

    // 6. Unmatched brackets return None, and Unicode between brackets preserves byte offsets.
    let mut unmatched = Document::from_raw_text("tab-br-2", "u.txt", None, "(unclosed [ok]", "plain");
    unmatched.set_cursor(0);
    assert_eq!(unmatched.matching_bracket_pair(), None);

    let unicode_src = "é(日本語🎉)";
    let mut udoc = Document::from_raw_text("tab-br-3", "uni.txt", None, unicode_src, "plain");
    let u_open = unicode_src.find('(').unwrap();
    let u_close = unicode_src.find(')').unwrap();
    udoc.set_cursor(u_open + 1);
    assert_eq!(
        udoc.matching_bracket_pair(),
        Some((u_open..(u_open + 1), u_close..(u_close + 1)))
    );
    udoc.set_cursor(u_close + 1);
    assert_eq!(
        udoc.matching_bracket_pair(),
        Some((u_open..(u_open + 1), u_close..(u_close + 1)))
    );
}

#[test]
fn word_range_at_selects_full_word_punctuation_whitespace_and_stops_at_line_breaks() {
    let source = "   hello_world::café\n\nfoo bar";
    let doc = Document::from_raw_text("tab-wr-1", "words.txt", None, source, "plain");

    // 1. Inside leading spaces selects only the spaces, not the following word.
    assert_eq!(&source[doc.word_range_at(0)], "   ");
    assert_eq!(&source[doc.word_range_at(1)], "   ");

    // 2. Clicking anywhere across a word (start, interior, or right half of last letter) selects the whole word.
    let hello_start = source.find("hello_world").unwrap();
    let hello_end = hello_start + "hello_world".len();
    for pos in [hello_start, hello_start + 3, hello_end - 1, hello_end] {
        assert_eq!(&source[doc.word_range_at(pos)], "hello_world", "pos={pos}");
    }

    // 3. Punctuation run between words selects only the punctuation run.
    let colons_start = source.find("::").unwrap();
    assert_eq!(&source[doc.word_range_at(colons_start + 1)], "::");

    // 4. Multi-byte UTF-8 word before newline selects cleanly, including at line-end boundary.
    let cafe_start = source.find("café").unwrap();
    let cafe_end = cafe_start + "café".len();
    assert_eq!(&source[doc.word_range_at(cafe_start + 3)], "café");
    assert_eq!(&source[doc.word_range_at(cafe_end)], "café");

    // 5. Empty line returns an empty range at that line without jumping across newlines.
    let empty_line_offset = cafe_end + 1;
    assert_eq!(
        doc.word_range_at(empty_line_offset),
        empty_line_offset..empty_line_offset
    );

    // 6. End-of-document click right after last word selects that last word.
    assert_eq!(&source[doc.word_range_at(source.len())], "bar");
}

#[test]
fn prepared_document_content_normalizes_mixed_line_endings_and_precomputes_word_count() {
    let raw = "hello world\r\nsecond\rline\nthird  café\r\n";
    assert_eq!(
        normalize_line_endings(raw),
        "hello world\nsecond\nline\nthird  café\n"
    );

    let prepared = PreparedDocumentContent::from_raw_text(raw);
    assert_eq!(prepared.line_ending, LineEnding::CrLf);
    assert_eq!(prepared.word_count, 6);

    let mut loading = Document::new_loading(
        "tab-async-1",
        "big.log",
        Some(PathBuf::from("big.log")),
        "plain",
        LineEnding::Lf,
        None,
        12,
        false,
    );
    assert!(loading.is_loading());
    assert!(!loading.needs_close_confirmation());
    assert_eq!(loading.pending_cursor_offset(), 12);

    loading.finish_loading_prepared(prepared, None, None, 12, false);
    assert!(!loading.is_loading());
    assert!(!loading.is_dirty());
    assert_eq!(loading.line_ending, LineEnding::CrLf);
    assert_eq!(loading.word_count(), 6);
    assert_eq!(loading.cursor_offset(), 12);
    assert_eq!(loading.text(), "hello world\nsecond\nline\nthird  café\n");
}

#[test]
fn loading_document_lifecycle_handles_reload_cancel_and_unsaved_close_guard() {
    // 1. Restored loading tab with unsaved recovery buffer still requires close confirmation.
    let unsaved_loading = Document::new_loading(
        "tab-async-2",
        "draft.txt",
        Some(PathBuf::from("draft.txt")),
        "plain",
        LineEnding::Lf,
        None,
        4,
        true,
    );
    assert!(unsaved_loading.is_loading());
    assert!(unsaved_loading.needs_close_confirmation());

    // 2. Existing loaded tab entering async reload can cancel cleanly on failure or finish cleanly.
    let mut doc = Document::from_raw_text(
        "tab-async-3",
        "notes.txt",
        Some(PathBuf::from("notes.txt")),
        "alpha beta\ngamma",
        "plain",
    );
    doc.set_cursor(6);
    doc.mark_saved();

    let gen1 = doc.begin_loading();
    assert!(doc.is_loading());
    assert_eq!(doc.load_generation(), gen1);
    doc.cancel_loading();
    assert!(!doc.is_loading());
    assert_eq!(doc.text(), "alpha beta\ngamma");
    assert_eq!(doc.cursor_offset(), 6);

    let gen2 = doc.begin_loading();
    assert!(gen2 != gen1);
    let updated = PreparedDocumentContent::from_raw_text("one two three four\n");
    doc.finish_reload_prepared(updated, None);
    assert!(!doc.is_loading());
    assert!(!doc.is_dirty());
    assert_eq!(doc.word_count(), 4);
    assert_eq!(doc.text(), "one two three four\n");
    assert_eq!(doc.cursor_offset(), 6);
}

#[test]
fn auto_close_tags_handles_opening_attributes_void_tags_comments_xml_and_enter_expand() {
    // 1. Disabled when `auto_close_tags == false`.
    let mut plain_doc = Document::from_raw_text("tab-tag-off", "a.rs", None, "<div", "rust");
    plain_doc.set_cursor(plain_doc.len_bytes());
    plain_doc.insert_typed_text_with_options(">", false);
    assert_eq!(plain_doc.text(), "<div>");

    // 2. Basic HTML opening tag auto-closes and places cursor between tags; single-step undo works.
    let mut html_doc = Document::from_raw_text(
        "tab-tag-html",
        "index.html",
        Some(PathBuf::from("index.html")),
        "<div",
        "html",
    );
    html_doc.apply_indent_config(IndentStyle::Spaces, 2);
    html_doc.set_cursor(html_doc.len_bytes());
    html_doc.insert_typed_text_with_options(">", true);
    assert_eq!(html_doc.text(), "<div></div>");
    assert_eq!(html_doc.cursor_offset(), 5);

    // Pressing Enter between `<div>|</div>` expands onto an indented inner line.
    html_doc.insert_newline_auto_indent_with_options(true);
    assert_eq!(html_doc.text(), "<div>\n  \n</div>");
    assert_eq!(html_doc.cursor_line_col_1based(), (2, 3));

    // Undo reverts Enter, then reverts the auto-closed `></div>` atomically.
    assert!(html_doc.undo());
    assert_eq!(html_doc.text(), "<div></div>");
    assert!(html_doc.undo());
    assert_eq!(html_doc.text(), "<div");

    // 3. Attributes (including `>` inside quotes and multiline attributes) and namespaced tags.
    let mut attr_doc = Document::from_raw_text(
        "tab-tag-attr",
        "page.html",
        Some(PathBuf::from("page.html")),
        "<svg:g\n  data-cmp=\"a > b\"\n  class=\"hero\"",
        "html",
    );
    attr_doc.set_cursor(attr_doc.len_bytes());
    attr_doc.insert_typed_text_with_options(">", true);
    assert_eq!(
        attr_doc.text(),
        "<svg:g\n  data-cmp=\"a > b\"\n  class=\"hero\"></svg:g>"
    );

    // 4. HTML void tags, self-closing tags, comments, DOCTYPE, processing instructions, and
    //    unclosed attribute quotes do NOT auto-close.
    for (label, prefix) in [
        ("html void br", "<br"),
        ("html void img", "<img src=\"logo.png\""),
        ("html void input", "<input type=\"text\""),
        ("self-closing", "<custom-card /"),
        ("self-closing compact", "<custom-card/"),
        ("closing tag", "</div"),
        ("comment", "<!-- comment --"),
        ("doctype", "<!DOCTYPE html"),
        ("xml pi", "<?xml version=\"1.0\"?"),
        ("inside quote", "<div title=\"a"),
        ("url-like", "<https://example.com"),
    ] {
        let mut doc = Document::from_raw_text(
            "tab-tag-skip",
            "page.html",
            Some(PathBuf::from("page.html")),
            prefix,
            "html",
        );
        doc.set_cursor(doc.len_bytes());
        doc.insert_typed_text_with_options(">", true);
        assert_eq!(
            doc.text(),
            format!("{prefix}>"),
            "unexpected auto-close for case '{label}'"
        );
    }

    // 5. XML files DO auto-close tags whose names overlap HTML5 void tags (e.g. `<link>`).
    let mut xml_doc = Document::from_raw_text(
        "tab-tag-xml",
        "feed.xml",
        Some(PathBuf::from("feed.xml")),
        "<link",
        "html",
    );
    xml_doc.set_cursor(xml_doc.len_bytes());
    xml_doc.insert_typed_text_with_options(">", true);
    assert_eq!(xml_doc.text(), "<link></link>");
    assert_eq!(xml_doc.cursor_offset(), 6);

    // 6. Re-typing `>` immediately before an existing `</div>` does not duplicate the closer.
    let mut dup_doc = Document::from_raw_text(
        "tab-tag-dup",
        "index.html",
        Some(PathBuf::from("index.html")),
        "<div</div>",
        "html",
    );
    dup_doc.set_cursor(4);
    dup_doc.insert_typed_text_with_options(">", true);
    assert_eq!(dup_doc.text(), "<div></div>");
    assert_eq!(dup_doc.cursor_offset(), 5);
}

#[test]
fn auto_close_tags_completes_closing_tag_on_slash_without_duplicating_balanced_tags() {
    // Typing `/` after `<` closes the nearest unclosed ancestor tag.
    let mut doc = Document::from_raw_text(
        "tab-tag-slash",
        "index.html",
        Some(PathBuf::from("index.html")),
        "<section>\n  <p>Hello\n  <",
        "html",
    );
    doc.set_cursor(doc.len_bytes());
    doc.insert_typed_text_with_options("/", true);
    assert_eq!(doc.text(), "<section>\n  <p>Hello\n  </p>");

    // Typing `</` again now closes the outer `<section>`.
    doc.insert_typed_text_with_options("\n<", true);
    doc.insert_typed_text_with_options("/", true);
    assert_eq!(doc.text(), "<section>\n  <p>Hello\n  </p>\n</section>");

    // Already-balanced `<div><|</div>` does not insert a duplicate `</div>`.
    let mut balanced = Document::from_raw_text(
        "tab-tag-balanced",
        "index.html",
        Some(PathBuf::from("index.html")),
        "<div><</div>",
        "html",
    );
    balanced.set_cursor(6);
    balanced.insert_typed_text_with_options("/", true);
    assert_eq!(balanced.text(), "<div></</div>");
}

#[test]
fn delete_word_backward_removes_words_punctuation_indentation_newlines_and_selections() {
    // 1. Deletes whole word, trailing spaces + previous word, and punctuation runs in steps.
    let mut doc = Document::from_raw_text(
        "tab-del-word-1",
        "notes.txt",
        None,
        "hello world_123::  ",
        "plain",
    );
    doc.set_cursor(doc.len_bytes());

    assert!(doc.delete_word_backward());
    assert_eq!(doc.text(), "hello world_123");
    assert!(doc.delete_word_backward());
    assert_eq!(doc.text(), "hello ");
    assert!(doc.delete_word_backward());
    assert_eq!(doc.text(), "");
    // At byte 0, returns false (no-op).
    assert!(!doc.delete_word_backward());

    // Undo restores the deleted word atomically.
    assert!(doc.undo());
    assert_eq!(doc.text(), "hello ");

    // 2. Deletes partial word from mid-word cursor without touching the suffix.
    let mut mid = Document::from_raw_text("tab-del-word-2", "mid.txt", None, "foobar", "plain");
    mid.set_cursor(3);
    assert!(mid.delete_word_backward());
    assert_eq!(mid.text(), "bar");
    assert_eq!(mid.cursor_offset(), 0);

    // 3. Respects line boundaries: leading indentation stops at column 0, then deletes `\n` only.
    let mut lines = Document::from_raw_text(
        "tab-del-word-3",
        "lines.txt",
        None,
        "first line\n    second",
        "plain",
    );
    let indent_end = "first line\n    ".len();
    lines.set_cursor(indent_end);
    assert!(lines.delete_word_backward());
    assert_eq!(lines.text(), "first line\nsecond");
    assert_eq!(lines.cursor_offset(), "first line\n".len());

    assert!(lines.delete_word_backward());
    assert_eq!(lines.text(), "first linesecond");
    assert_eq!(lines.cursor_offset(), "first line".len());

    // 4. With active selection, deletes only the selected range.
    let mut sel = Document::from_raw_text(
        "tab-del-word-4",
        "sel.txt",
        None,
        "alpha beta gamma",
        "plain",
    );
    sel.set_selection(6, 10);
    assert!(sel.delete_word_backward());
    assert_eq!(sel.text(), "alpha  gamma");
    assert_eq!(sel.cursor_offset(), 6);
}






