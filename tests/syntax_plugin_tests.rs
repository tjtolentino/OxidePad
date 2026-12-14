use std::fs;
use std::path::Path;

use oxidepad::editor::Document;
use oxidepad::syntax::{SyntaxRegistry, TokenKind};

#[test]
fn plain_registry_has_no_builtin_code_languages_until_plugins_load() {
    let mut reg = SyntaxRegistry::new_plain_only();
    assert_eq!(reg.available_syntaxes().len(), 1);
    assert_eq!(reg.detect_syntax_id(Some(Path::new("src/main.rs"))), "plain");

    let count = reg.load_plugins_dir(Path::new("plugins/syntax"));
    assert_eq!(count, 14, "expected all 14 bundled syntax TOML plugins to load");
    assert!(
        reg.load_warnings.is_empty(),
        "unexpected plugin warnings: {:?}",
        reg.load_warnings
    );

    assert_eq!(reg.detect_syntax_id(Some(Path::new("src/main.rs"))), "rust");
    assert_eq!(reg.detect_syntax_id(Some(Path::new("script.py"))), "python");
    assert_eq!(reg.detect_syntax_id(Some(Path::new("app.tsx"))), "typescript");
    assert_eq!(reg.detect_syntax_id(Some(Path::new("config.toml"))), "toml");
    assert_eq!(reg.detect_syntax_id(Some(Path::new("README.md"))), "markdown");
    assert_eq!(reg.detect_syntax_id(Some(Path::new("query.sql"))), "sql");
    assert_eq!(reg.detect_syntax_id(Some(Path::new("server.go"))), "go");
    assert_eq!(reg.detect_syntax_id(Some(Path::new("Dockerfile"))), "dockerfile");
}

#[test]
fn loaded_syntax_plugins_tokenize_code_and_multiline_comments() {
    let mut reg = SyntaxRegistry::new_plain_only();
    reg.load_plugins_dir(Path::new("plugins/syntax"));

    let rust = reg.get("rust").expect("rust plugin loaded");
    assert!(rust.is_external_plugin());

    let (spans, in_comment) =
        rust.highlight_line("pub fn greet() { let msg = \"// not a comment\"; }", false);
    assert!(!in_comment);
    assert!(spans.iter().any(|s| s.kind == TokenKind::Keyword && s.range == (0..3)));
    assert!(spans.iter().any(|s| s.kind == TokenKind::String));
    assert!(
        !spans.iter().any(|s| s.kind == TokenKind::Comment),
        "// inside string literal must not be tokenized as a comment"
    );

    let (id_spans, _) = rust.highlight_line("notify_user", false);
    assert_eq!(id_spans.len(), 1);
    assert_eq!(id_spans[0].kind, TokenKind::Plain);

    let doc = Document::from_raw_text(
        "tab-1",
        "lib.rs",
        None,
        "let before = 1;\n/* comment start\nstill inside fn let\nend */ let after = 2;",
        "rust",
    );
    let highlighted = reg.highlight_document_lines(&doc, 0, 4);
    assert_eq!(highlighted.len(), 4);
    assert_eq!(highlighted[2].len(), 1);
    assert_eq!(highlighted[2][0].kind, TokenKind::Comment);
    assert_eq!(highlighted[3][0].kind, TokenKind::Comment);
    assert!(highlighted[3].iter().any(|s| s.kind == TokenKind::Keyword));
}

#[test]
fn syntax_loader_isolates_malformed_plugin_manifests() {
    let temp = tempfile::tempdir().expect("tempdir");
    fs::write(
        temp.path().join("bad.toml"),
        r#"
id = "../escape"
name = "Bad"
extensions = ["bad"]
"#,
    )
    .unwrap();

    let mut reg = SyntaxRegistry::new_plain_only();
    let count = reg.load_plugins_dir(temp.path());
    assert_eq!(count, 0);
    assert_eq!(reg.load_warnings.len(), 1);
}

#[test]
fn suggested_save_filename_uses_tab_name_and_selected_language_extension() {
    let mut reg = SyntaxRegistry::new_plain_only();
    reg.load_plugins_dir(Path::new("plugins/syntax"));

    assert_eq!(reg.suggested_save_filename("notes", "plain"), "notes.txt");
    assert_eq!(reg.suggested_save_filename("app", "rust"), "app.rs");
    assert_eq!(reg.suggested_save_filename("scraper", "python"), "scraper.py");
    assert_eq!(
        reg.suggested_save_filename("Untitled 1", "markdown"),
        "Untitled 1.md"
    );

    // Does not double an extension that already matches the selected language.
    assert_eq!(
        reg.suggested_save_filename("scraper.py", "python"),
        "scraper.py"
    );
    assert_eq!(
        reg.suggested_save_filename("component.tsx", "typescript"),
        "component.tsx"
    );
    assert_eq!(
        reg.suggested_save_filename("Dockerfile", "dockerfile"),
        "Dockerfile"
    );

    // Preserves dots that are not an extension of the selected language and sanitizes illegal chars.
    assert_eq!(reg.suggested_save_filename("v1.2", "yaml"), "v1.2.yaml");
    assert_eq!(
        reg.suggested_save_filename("report:2026/01", "json"),
        "report_2026_01.json"
    );
    assert_eq!(reg.suggested_save_filename("...", "rust"), "Untitled.rs");
}

#[test]
fn save_dialog_filters_include_all_plugin_languages_with_active_first() {
    let mut reg = SyntaxRegistry::new_plain_only();
    reg.load_plugins_dir(Path::new("plugins/syntax"));

    let filters = reg.save_dialog_filters("python");
    // 1 plain + 14 bundled plugins + 1 "All Files"
    assert_eq!(filters.len(), 16);
    assert_eq!(filters[0].name, "Python");
    assert_eq!(filters[0].extensions, vec!["py", "pyw", "pyi"]);
    assert_eq!(filters.last().unwrap().name, "All Files");
    assert_eq!(filters.last().unwrap().extensions, vec!["*"]);

    // Every available syntax language is represented in the Save / Save As filter list.
    for syn in reg.available_syntaxes() {
        assert!(
            filters.iter().any(|f| f.name == syn.name),
            "missing save dialog filter for language '{}'",
            syn.name
        );
    }
}

#[test]
fn syntax_registry_protects_plain_handles_long_lines_and_windows_reserved_names() {
    let temp = tempfile::tempdir().expect("tempdir");
    fs::write(
        temp.path().join("override_plain.toml"),
        r#"
id = "plain"
name = "Hijacked Plain"
extensions = ["txt"]
"#,
    )
    .unwrap();

    let mut reg = SyntaxRegistry::new_plain_only();
    reg.load_plugins_dir(Path::new("plugins/syntax"));
    reg.load_plugins_dir(temp.path());

    // Built-in "plain" syntax cannot be hijacked by an external plugin.
    assert_eq!(reg.display_name("plain"), "Plain Text");
    assert!(!reg.load_warnings.is_empty());

    // Windows reserved device names are safely prefixed.
    assert_eq!(reg.suggested_save_filename("CON", "plain"), "_CON.txt");
    assert_eq!(reg.suggested_save_filename("nul.rs", "rust"), "_nul.rs");

    // Very long lines (e.g. minified files or unclosed quotes) bypass regex O(L^2) scanning
    // while still tracking multiline block comments cleanly.
    let rust = reg.get("rust").expect("rust loaded");
    let long_unclosed = format!("\"{} /* open comment", "a".repeat(20_000));
    let (spans, in_comment) = rust.highlight_line(&long_unclosed, false);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].kind, TokenKind::Plain);
    assert!(in_comment);
}
