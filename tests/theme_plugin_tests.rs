use std::fs;
use std::path::Path;

use oxidepad::theme::{ThemeAppearance, ThemeRegistry, parse_hex_color};

#[test]
fn loads_all_bundled_theme_plugins_and_cycles_cleanly() {
    let mut reg = ThemeRegistry::empty();
    let count = reg.load_themes_dir(Path::new("plugins/themes"));
    assert_eq!(count, 7, "expected 7 theme plugins in plugins/themes");
    assert!(
        reg.load_warnings.is_empty(),
        "unexpected theme warnings: {:?}",
        reg.load_warnings
    );

    let dark = reg.get("oxide-dark").expect("oxide-dark loaded");
    assert_eq!(dark.appearance, ThemeAppearance::Dark);

    let light = reg.get("oxide-light").expect("oxide-light loaded");
    assert_eq!(light.appearance, ThemeAppearance::Light);

    for id in ["terminal-green", "terminal-blue", "terminal-orange"] {
        let theme = reg.get(id).unwrap_or_else(|| panic!("{id} loaded"));
        assert_eq!(theme.appearance, ThemeAppearance::Dark);
    }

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
    assert!(parse_hex_color("#+12345").is_err());
    assert!(parse_hex_color("+123456").is_err());

    let temp = tempfile::tempdir().expect("tempdir");
    fs::write(
        temp.path().join("broken.toml"),
        r#"
id = "../bad"
name = "Broken"
"#,
    )
    .unwrap();
    let long_id = "t".repeat(70);
    fs::write(
        temp.path().join("too_long.toml"),
        format!(
            "id = \"{long_id}\"\nname = \"Too Long\"\n\
             [ui]\napp_bg=\"#000000\"\ntoolbar_bg=\"#000000\"\ntab_bar_bg=\"#000000\"\n\
             tab_active_bg=\"#000000\"\ntab_hover_bg=\"#000000\"\neditor_bg=\"#000000\"\n\
             gutter_bg=\"#000000\"\nactive_line_bg=\"#000000\"\nstatus_bar_bg=\"#000000\"\n\
             elevated_bg=\"#000000\"\nborder=\"#000000\"\nborder_subtle=\"#000000\"\n\
             text_primary=\"#ffffff\"\ntext_secondary=\"#ffffff\"\ntext_muted=\"#ffffff\"\n\
             accent=\"#ffffff\"\naccent_soft=\"#ffffff\"\nselection_bg=\"#ffffff\"\n\
             find_match_bg=\"#ffffff\"\ncursor=\"#ffffff\"\ndirty_dot=\"#ffffff\"\n\
             saved_badge=\"#ffffff\"\n\
             [syntax]\nplain=\"#ffffff\"\nkeyword=\"#ffffff\"\ntype_name=\"#ffffff\"\n\
             function=\"#ffffff\"\nstring=\"#ffffff\"\nnumber=\"#ffffff\"\n\
             comment=\"#ffffff\"\noperator=\"#ffffff\"\nattribute=\"#ffffff\"\n\
             heading=\"#ffffff\"\nconstant=\"#ffffff\"\n"
        ),
    )
    .unwrap();

    let mut reg = ThemeRegistry::empty();
    let count = reg.load_themes_dir(temp.path());
    assert_eq!(count, 0);
    assert_eq!(reg.load_warnings.len(), 2);
}

