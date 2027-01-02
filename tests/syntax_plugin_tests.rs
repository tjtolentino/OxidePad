use std::fs;
use std::path::Path;

use oxidepad::editor::{Document, IndentStyle};
use oxidepad::syntax::{SyntaxRegistry, TokenKind};

#[test]
fn plain_registry_has_no_builtin_code_languages_until_plugins_load() {
    let mut reg = SyntaxRegistry::new_plain_only();
    assert_eq!(reg.available_syntaxes().len(), 1);
    assert_eq!(reg.detect_syntax_id(Some(Path::new("src/main.rs"))), "plain");

    let count = reg.load_plugins_dir(Path::new("plugins/syntax"));
    assert_eq!(count, 15, "expected all 15 bundled syntax TOML plugins to load");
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
    assert_eq!(reg.detect_syntax_id(Some(Path::new("build.bat"))), "batch");
    assert_eq!(reg.detect_syntax_id(Some(Path::new("git-save.cmd"))), "batch");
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
    assert_eq!(reg.suggested_save_filename("deploy", "batch"), "deploy.bat");
    assert_eq!(
        reg.suggested_save_filename("git-save.cmd", "batch"),
        "git-save.cmd"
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
    // 1 plain + 15 bundled plugins + 1 "All Files"
    assert_eq!(filters.len(), 17);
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

#[test]
fn batch_plugin_highlights_comments_labels_variables_and_commands() {
    let mut reg = SyntaxRegistry::new_plain_only();
    reg.load_plugins_dir(Path::new("plugins/syntax"));

    let batch = reg.get("batch").expect("batch plugin loaded");
    assert!(batch.is_external_plugin());
    assert_eq!(batch.name(), "Batch / CMD");

    // Line comments: ::, REM, and @rem (case-insensitive)
    for comment_line in [
        ":: double colon comment",
        "  REM indented remark",
        "@rem silent remark",
    ] {
        let (spans, _) = batch.highlight_line(comment_line, false);
        assert_eq!(spans.len(), 1, "expected full-line comment for '{comment_line}'");
        assert_eq!(spans[0].kind, TokenKind::Comment);
    }

    // Identifiers starting with "rem" must not be misclassified as REM comments.
    let (rem_id_spans, _) = batch.highlight_line("remove_temp", false);
    assert_eq!(rem_id_spans.len(), 1);
    assert_eq!(rem_id_spans[0].kind, TokenKind::Plain);

    // Label at start of line
    let (label_spans, _) = batch.highlight_line(":deploy_step", false);
    assert_eq!(label_spans.len(), 1);
    assert_eq!(label_spans[0].kind, TokenKind::Heading);

    // @echo off -> operator, built-in command, constant
    let (echo_spans, _) = batch.highlight_line("@echo off", false);
    assert!(echo_spans.iter().any(|s| s.kind == TokenKind::Operator && s.range == (0..1)));
    assert!(echo_spans.iter().any(|s| s.kind == TokenKind::Function && s.range == (1..5)));
    assert!(echo_spans.iter().any(|s| s.kind == TokenKind::Constant && s.range == (6..9)));

    // Trailing backslash inside double-quoted Windows path must still close the string cleanly.
    let path_line = r#"set "OUT=C:\Program Files\" && echo %OUT%"#;
    let (path_spans, _) = batch.highlight_line(path_line, false);
    assert!(path_spans.iter().any(|s| s.kind == TokenKind::Keyword && &path_line[s.range.clone()] == "set"));
    assert!(
        path_spans
            .iter()
            .any(|s| s.kind == TokenKind::String && &path_line[s.range.clone()] == r#""OUT=C:\Program Files\""#)
    );
    assert!(path_spans.iter().any(|s| s.kind == TokenKind::Attribute && &path_line[s.range.clone()] == "%OUT%"));

    // Parameters, delayed expansion, FOR variables, redirection, and numbers
    let complex = "for %%i in (%~dp0) do echo !COUNT! 2>&1";
    let (complex_spans, _) = batch.highlight_line(complex, false);
    assert!(complex_spans.iter().any(|s| s.kind == TokenKind::Attribute && &complex[s.range.clone()] == "%%i"));
    assert!(complex_spans.iter().any(|s| s.kind == TokenKind::Attribute && &complex[s.range.clone()] == "%~dp0"));
    assert!(complex_spans.iter().any(|s| s.kind == TokenKind::Attribute && &complex[s.range.clone()] == "!COUNT!"));
    assert!(complex_spans.iter().any(|s| s.kind == TokenKind::Operator && &complex[s.range.clone()] == "2>&1"));
}

#[test]
fn span_free_block_comment_scanner_respects_strings_line_comments_and_checkpoints() {
    let mut reg = SyntaxRegistry::new_plain_only();
    reg.load_plugins_dir(Path::new("plugins/syntax"));

    let source = concat!(
        "let s = \"/* not a comment\";\n",
        "// /* also not a block comment\n",
        "/* real block comment starts\n",
        "still inside comment\n",
        "ends here */ let x = 1;\n",
    );
    let doc = oxidepad::editor::Document::from_raw_text("tab-1", "test.rs", None, source, "rust");

    // Lines 0..2 should remain outside block comments despite `/*` inside string and `//`.
    assert!(!reg.advance_document_block_comment_state(&doc, 0, 1, false));
    assert!(!reg.advance_document_block_comment_state(&doc, 0, 2, false));
    // Line 2 opens block comment; line 3 stays inside; line 4 closes it.
    assert!(reg.advance_document_block_comment_state(&doc, 0, 3, false));
    assert!(reg.advance_document_block_comment_state(&doc, 0, 4, false));
    assert!(!reg.advance_document_block_comment_state(&doc, 0, 5, false));

    // Checkpointed highlighting matches full highlighting.
    let state_at_3 = reg.advance_document_block_comment_state(&doc, 0, 3, false);
    let (spans, states) = reg.highlight_document_lines_from_state(&doc, 3, 5, state_at_3);
    let full = reg.highlight_document_lines(&doc, 3, 5);
    assert_eq!(spans, full);
    assert_eq!(states, vec![true, false]);
}

#[test]
fn syntax_plugins_enforce_manifest_caps_prune_overrides_and_stay_linear_on_crafted_lines() {
    let temp = tempfile::tempdir().expect("tempdir");

    // 1. Overly many line_comments (> 8) is rejected.
    fs::write(
        temp.path().join("too_many_comments.toml"),
        r#"
id = "manycomments"
name = "Many Comments"
extensions = ["mc"]
line_comments = ["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9"]
"#,
    )
    .unwrap();

    // 2. Overlong ID (> 64 bytes) is rejected.
    let long_id = "a".repeat(70);
    fs::write(
        temp.path().join("long_id.toml"),
        format!("id = \"{long_id}\"\nname = \"Long\"\nextensions = [\"lng\"]\n"),
    )
    .unwrap();

    // 3. Attempted override of built-in "plain" is not counted in `load_plugins_dir`.
    fs::write(
        temp.path().join("plain_override.toml"),
        "id = \"plain\"\nname = \"Fake Plain\"\nextensions = [\"txt\"]\n",
    )
    .unwrap();

    let mut reg = SyntaxRegistry::new_plain_only();
    let count = reg.load_plugins_dir(temp.path());
    assert_eq!(count, 0);
    assert_eq!(reg.load_warnings.len(), 3);

    // 4. Overriding an existing syntax prunes stale extensions removed by the override.
    let override_dir = tempfile::tempdir().expect("override tempdir");
    fs::write(
        override_dir.path().join("custom_rust.toml"),
        "id = \"rust\"\nname = \"Rust Override\"\nextensions = [\"rso\"]\n",
    )
    .unwrap();
    reg.load_plugins_dir(Path::new("plugins/syntax"));
    assert_eq!(reg.detect_syntax_id(Some(Path::new("main.rs"))), "rust");
    let override_count = reg.load_plugins_dir(override_dir.path());
    assert_eq!(override_count, 1);
    assert_eq!(reg.detect_syntax_id(Some(Path::new("main.rso"))), "rust");
    assert_eq!(reg.detect_syntax_id(Some(Path::new("main.rs"))), "plain");

    // 5. Crafted adversarial lines with repeated unclosed delimiters highlight in linear time.
    let md = reg.get("markdown").expect("markdown plugin loaded");
    let adversarial = "[".repeat(8_000);
    let started = std::time::Instant::now();
    let (spans, _) = md.highlight_line(&adversarial, false);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "adversarial markdown line should not suffer O(L^2) slowdown"
    );
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].kind, TokenKind::Plain);
}

#[test]
fn bundled_syntax_plugins_load_indent_settings_and_default_missing_to_tabs() {
    let mut reg = SyntaxRegistry::new_plain_only();
    assert_eq!(reg.default_indent_for("plain"), (IndentStyle::Tabs, 4));
    assert_eq!(reg.default_indent_for("unknown"), (IndentStyle::Tabs, 4));

    let count = reg.load_plugins_dir(Path::new("plugins/syntax"));
    assert_eq!(count, 15);
    assert!(reg.load_warnings.is_empty(), "{:?}", reg.load_warnings);

    let expected = [
        ("batch", IndentStyle::Tabs, 4),
        ("cpp", IndentStyle::Tabs, 4),
        ("css", IndentStyle::Spaces, 2),
        ("dockerfile", IndentStyle::Tabs, 4),
        ("go", IndentStyle::Tabs, 4),
        ("html", IndentStyle::Spaces, 2),
        ("json", IndentStyle::Spaces, 2),
        ("markdown", IndentStyle::Spaces, 2),
        ("python", IndentStyle::Tabs, 4),
        ("rust", IndentStyle::Tabs, 4),
        ("shell", IndentStyle::Tabs, 4),
        ("sql", IndentStyle::Tabs, 4),
        ("toml", IndentStyle::Spaces, 2),
        ("typescript", IndentStyle::Spaces, 2),
        ("yaml", IndentStyle::Spaces, 2),
    ];
    for (id, style, spaces) in expected {
        assert_eq!(
            reg.default_indent_for(id),
            (style, spaces),
            "unexpected indent config for syntax '{id}'"
        );
    }

    // Custom plugins: missing fields default to Tabs/4; aliases work; invalid values warn.
    let temp = tempfile::tempdir().expect("tempdir");
    fs::write(
        temp.path().join("no_indent.toml"),
        "id = \"no_indent\"\nname = \"No Indent\"\nextensions = [\"ni\"]\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("width_only.toml"),
        "id = \"width_only\"\nname = \"Width Only\"\nextensions = [\"wo\"]\nindent_spaces = 2\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("aliases.toml"),
        "id = \"aliases\"\nname = \"Aliases\"\nextensions = [\"al\"]\nindent_type = \"space\"\nindent_size = 3\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("zero_spaces.toml"),
        "id = \"zero_spaces\"\nname = \"Zero\"\nextensions = [\"zs\"]\nindent_style = \"spaces\"\nindent_spaces = 0\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("too_wide.toml"),
        "id = \"too_wide\"\nname = \"Too Wide\"\nextensions = [\"tw\"]\nindent_style = \"spaces\"\nindent_spaces = 17\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("bad_style.toml"),
        "id = \"bad_style\"\nname = \"Bad Style\"\nextensions = [\"bs\"]\nindent_style = \"mixed\"\n",
    )
    .unwrap();

    let mut custom_reg = SyntaxRegistry::new_plain_only();
    let loaded = custom_reg.load_plugins_dir(temp.path());
    assert_eq!(loaded, 3);
    assert_eq!(custom_reg.load_warnings.len(), 3);
    assert_eq!(custom_reg.default_indent_for("no_indent"), (IndentStyle::Tabs, 4));
    assert_eq!(custom_reg.default_indent_for("width_only"), (IndentStyle::Tabs, 2));
    assert_eq!(custom_reg.default_indent_for("aliases"), (IndentStyle::Spaces, 3));
}

#[test]
fn syntax_plugins_configure_auto_close_tags_flag_only_where_enabled() {
    let mut reg = SyntaxRegistry::new_plain_only();
    reg.load_plugins_dir(Path::new("plugins/syntax"));

    // Built-in Plain Text and non-markup languages default to disabled.
    assert!(!reg.auto_close_tags_for("plain"));
    assert!(!reg.auto_close_tags_for("unknown"));
    assert!(reg.auto_close_tags_for("html"));

    for syn in reg.available_syntaxes() {
        let expected = syn.id == "html";
        assert_eq!(
            reg.auto_close_tags_for(&syn.id),
            expected,
            "unexpected auto_close_tags default for syntax '{}'",
            syn.id
        );
    }

    // Custom TOML plugins can opt in or omit the flag (defaulting to false).
    let temp = tempfile::tempdir().expect("tempdir");
    fs::write(
        temp.path().join("custom_xml.toml"),
        "id = \"custom_xml\"\nname = \"Custom XML\"\nextensions = [\"cxml\"]\nauto_close_tags = true\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("custom_plain.toml"),
        "id = \"custom_plain\"\nname = \"Custom Plain\"\nextensions = [\"cpl\"]\n",
    )
    .unwrap();

    let mut custom_reg = SyntaxRegistry::new_plain_only();
    assert_eq!(custom_reg.load_plugins_dir(temp.path()), 2);
    assert!(custom_reg.load_warnings.is_empty());
    assert!(custom_reg.auto_close_tags_for("custom_xml"));
    assert!(!custom_reg.auto_close_tags_for("custom_plain"));
}


