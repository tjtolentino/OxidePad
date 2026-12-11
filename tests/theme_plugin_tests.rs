use std::fs;
use std::path::Path;

use oxidepad::theme::{ThemeAppearance, ThemeRegistry, parse_hex_color};

#[test]
fn loads_all_bundled_theme_plugins_and_cycles_cleanly() {
    let mut reg = ThemeRegistry::empty();
    let count = reg.load_themes_dir(Path::new("plugins/themes"));
    assert_eq!(count, 4, "expected 4 theme plugins in plugins/themes");
    assert!(
        reg.load_warnings.is_empty(),
        "unexpected theme warnings: {:?}",
        reg.load_warnings
    );

    let dark = reg.get("oxide-dark").expect("oxide-dark loaded");
    assert_eq!(dark.appearance, ThemeAppearance::Dark);

    let light = reg.get("oxide-light").expect("oxide-light loaded");
    assert_eq!(light.appearance, ThemeAppearance::Light);

    // Legacy "dark" / "light" session aliases resolve smoothly.
    assert_eq!(reg.resolve_id("dark").as_deref(), Some("oxide-dark"));
    assert_eq!(reg.resolve_id("light").as_deref(), Some("oxide-light"));

    let next = reg.next_theme_id("oxide-dark");
    assert_ne!(next, "oxide-dark");
}

#[test]
fn parses_rgb_and_rgba_hex_and_rejects_invalid_themes() {
    assert!(parse_hex_color("#181b21").is_ok());
    assert!(parse_hex_color("#4c8dff3d").is_ok());
    assert!(parse_hex_color("#12345").is_err());

    let temp = tempfile::tempdir().expect("tempdir");
    fs::write(
        temp.path().join("broken.toml"),
        r#"
id = "../bad"
name = "Broken"
"#,
    )
    .unwrap();

    let mut reg = ThemeRegistry::empty();
    let count = reg.load_themes_dir(temp.path());
    assert_eq!(count, 0);
    assert_eq!(reg.load_warnings.len(), 1);
}

