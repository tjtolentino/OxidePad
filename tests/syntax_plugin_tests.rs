use std::fs;
use std::path::Path;

use oxidepad::editor::Document;
use oxidepad::syntax::{SyntaxRegistry, TokenKind};

#[test]
fn builtin_syntaxes_detect_extensions_and_highlight_tokens() {
    let reg = SyntaxRegistry::with_builtins();
    assert_eq!(reg.detect_syntax_id(Some(Path::new("src/main.rs"))), "rust");
    assert_eq!(reg.detect_syntax_id(Some(Path::new("script.py"))), "python");
    assert_eq!(reg.detect_syntax_id(Some(Path::new("app.tsx"))), "typescript");
    assert_eq!(reg.detect_syntax_id(Some(Path::new("config.toml"))), "toml");
    assert_eq!(reg.detect_syntax_id(Some(Path::new("README.md"))), "markdown");
    assert_eq!(reg.detect_syntax_id(Some(Path::new("query.sql"))), "sql");

    let rust = reg.get("rust").expect("rust module exists");
    let (spans, in_comment) =
        rust.highlight_line("pub fn greet() { let msg = \"// not a comment\"; }", false);
    assert!(!in_comment);
    assert!(spans.iter().any(|s| s.kind == TokenKind::Keyword && s.range == (0..3)));
    assert!(spans.iter().any(|s| s.kind == TokenKind::String));
    assert!(
        !spans.iter().any(|s| s.kind == TokenKind::Comment),
        "// inside string literal must not be tokenized as a comment"
    );

    // Identifiers containing keyword substrings (e.g. `notify` contains `if`) stay Plain.
    let (id_spans, _) = rust.highlight_line("notify_user", false);
    assert_eq!(id_spans.len(), 1);
    assert_eq!(id_spans[0].kind, TokenKind::Plain);
}

#[test]
fn multiline_block_comments_propagate_across_lines() {
    let reg = SyntaxRegistry::with_builtins();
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
fn external_toml_plugins_load_and_reject_invalid_manifests() {
    let temp = tempfile::tempdir().expect("tempdir");
    let bundled_go = fs::read_to_string("plugins/syntaxes/go.toml").expect("bundled go.toml");
    fs::write(temp.path().join("go.toml"), bundled_go).unwrap();

    // Write a malformed plugin with disallowed characters in `id` to ensure graceful isolation.
    fs::write(
        temp.path().join("bad.toml"),
        r#"
id = "../escape"
name = "Bad"
extensions = ["bad"]
"#,
    )
    .unwrap();

    let mut reg = SyntaxRegistry::with_builtins();
    let count = reg.load_plugins_dir(temp.path());
    assert_eq!(count, 1);
    assert_eq!(reg.load_warnings.len(), 1);
    assert_eq!(reg.detect_syntax_id(Some(Path::new("server.go"))), "go");

    let go = reg.get("go").expect("go plugin registered");
    assert!(go.is_external_plugin());
    let (spans, _) = go.highlight_line("func main() { x := 42 }", false);
    assert!(spans.iter().any(|s| s.kind == TokenKind::Keyword));
    assert!(spans.iter().any(|s| s.kind == TokenKind::Operator));
    assert!(spans.iter().any(|s| s.kind == TokenKind::Number));
}

