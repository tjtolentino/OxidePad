use std::collections::HashMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, bail};
use gpui::{Rgba, rgb, rgba};
use serde::{Deserialize, Serialize};

use crate::syntax::TokenKind;

/// Maximum theme manifest file size (128 KiB) to guard against malformed files.
const MAX_THEME_FILE_BYTES: u64 = 128 * 1024;
/// Maximum number of theme plugins loaded from a single directory.
const MAX_THEMES_PER_DIR: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeAppearance {
    #[default]
    Dark,
    Light,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeInfo {
    pub id: String,
    pub name: String,
    pub appearance: ThemeAppearance,
}

#[derive(Debug, Clone, Copy)]
pub struct SyntaxPalette {
    pub plain: Rgba,
    pub keyword: Rgba,
    pub type_name: Rgba,
    pub function: Rgba,
    pub string: Rgba,
    pub number: Rgba,
    pub comment: Rgba,
    pub operator: Rgba,
    pub attribute: Rgba,
    pub heading: Rgba,
    pub constant: Rgba,
}

#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub appearance: ThemeAppearance,
    pub app_bg: Rgba,
    pub toolbar_bg: Rgba,
    pub tab_bar_bg: Rgba,
    pub tab_active_bg: Rgba,
    pub tab_hover_bg: Rgba,
    pub editor_bg: Rgba,
    pub gutter_bg: Rgba,
    pub active_line_bg: Rgba,
    pub status_bar_bg: Rgba,
    pub elevated_bg: Rgba,
    pub border: Rgba,
    pub border_subtle: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    pub accent: Rgba,
    pub accent_soft: Rgba,
    pub selection_bg: Rgba,
    pub find_match_bg: Rgba,
    pub cursor: Rgba,
    pub dirty_dot: Rgba,
    pub saved_badge: Rgba,
    pub syntax: SyntaxPalette,
}

impl ThemePalette {
    /// Minimal neutral fallback used ONLY if `plugins/themes` is missing or empty on disk.
    pub fn emergency_fallback() -> Self {
        Self {
            appearance: ThemeAppearance::Dark,
            app_bg: rgb(0x16181d),
            toolbar_bg: rgb(0x1a1d23),
            tab_bar_bg: rgb(0x16191f),
            tab_active_bg: rgb(0x20242c),
            tab_hover_bg: rgb(0x1c2028),
            editor_bg: rgb(0x1a1d24),
            gutter_bg: rgb(0x1a1d24),
            active_line_bg: rgba(0xffffff08),
            status_bar_bg: rgb(0x16191f),
            elevated_bg: rgb(0x222730),
            border: rgb(0x2c323d),
            border_subtle: rgb(0x232832),
            text_primary: rgb(0xe4e8ef),
            text_secondary: rgb(0xa3adbd),
            text_muted: rgb(0x687282),
            accent: rgb(0x5b9dff),
            accent_soft: rgba(0x5b9dff26),
            selection_bg: rgba(0x4c8dff3d),
            find_match_bg: rgba(0xf2b84b42),
            cursor: rgb(0x69a7ff),
            dirty_dot: rgb(0xf0b45b),
            saved_badge: rgb(0x63c888),
            syntax: SyntaxPalette {
                plain: rgb(0xdde2ea),
                keyword: rgb(0xc68dff),
                type_name: rgb(0x63c7b8),
                function: rgb(0x6caaff),
                string: rgb(0x98d17c),
                number: rgb(0xf0a668),
                comment: rgb(0x697386),
                operator: rgb(0x7cc5e8),
                attribute: rgb(0xe7b968),
                heading: rgb(0x6bb1ff),
                constant: rgb(0xf28b82),
            },
        }
    }

    pub fn color_for_token(&self, kind: TokenKind) -> Rgba {
        match kind {
            TokenKind::Plain => self.syntax.plain,
            TokenKind::Keyword => self.syntax.keyword,
            TokenKind::TypeName => self.syntax.type_name,
            TokenKind::Function => self.syntax.function,
            TokenKind::String => self.syntax.string,
            TokenKind::Number => self.syntax.number,
            TokenKind::Comment => self.syntax.comment,
            TokenKind::Operator => self.syntax.operator,
            TokenKind::Attribute => self.syntax.attribute,
            TokenKind::Heading => self.syntax.heading,
            TokenKind::Constant => self.syntax.constant,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiColorsSpec {
    pub app_bg: String,
    pub toolbar_bg: String,
    pub tab_bar_bg: String,
    pub tab_active_bg: String,
    pub tab_hover_bg: String,
    pub editor_bg: String,
    pub gutter_bg: String,
    pub active_line_bg: String,
    pub status_bar_bg: String,
    pub elevated_bg: String,
    pub border: String,
    pub border_subtle: String,
    pub text_primary: String,
    pub text_secondary: String,
    pub text_muted: String,
    pub accent: String,
    pub accent_soft: String,
    pub selection_bg: String,
    pub find_match_bg: String,
    pub cursor: String,
    pub dirty_dot: String,
    pub saved_badge: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyntaxColorsSpec {
    pub plain: String,
    pub keyword: String,
    pub type_name: String,
    pub function: String,
    pub string: String,
    pub number: String,
    pub comment: String,
    pub operator: String,
    pub attribute: String,
    pub heading: String,
    pub constant: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemePluginManifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub appearance: ThemeAppearance,
    pub ui: UiColorsSpec,
    pub syntax: SyntaxColorsSpec,
}

impl ThemePluginManifest {
    pub fn compile(self) -> anyhow::Result<(ThemeInfo, ThemePalette)> {
        const MAX_THEME_ID_LEN: usize = 64;
        const MAX_THEME_NAME_LEN: usize = 128;

        let trimmed_id = self.id.trim();
        let trimmed_name = self.name.trim();
        if trimmed_id.is_empty() || trimmed_name.is_empty() {
            bail!("theme plugin id and name must not be empty");
        }
        if trimmed_id.len() > MAX_THEME_ID_LEN {
            bail!(
                "theme plugin id '{}' exceeds max length ({} bytes)",
                trimmed_id,
                MAX_THEME_ID_LEN
            );
        }
        if trimmed_name.len() > MAX_THEME_NAME_LEN {
            bail!(
                "theme plugin '{}' name exceeds max length ({} bytes)",
                trimmed_id,
                MAX_THEME_NAME_LEN
            );
        }
        if !trimmed_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            bail!(
                "theme plugin id '{}' must contain only ASCII letters, digits, '-' or '_'",
                trimmed_id
            );
        }

        let u = &self.ui;
        let s = &self.syntax;
        let palette = ThemePalette {
            appearance: self.appearance,
            app_bg: parse_hex_color(&u.app_bg).context("ui.app_bg")?,
            toolbar_bg: parse_hex_color(&u.toolbar_bg).context("ui.toolbar_bg")?,
            tab_bar_bg: parse_hex_color(&u.tab_bar_bg).context("ui.tab_bar_bg")?,
            tab_active_bg: parse_hex_color(&u.tab_active_bg).context("ui.tab_active_bg")?,
            tab_hover_bg: parse_hex_color(&u.tab_hover_bg).context("ui.tab_hover_bg")?,
            editor_bg: parse_hex_color(&u.editor_bg).context("ui.editor_bg")?,
            gutter_bg: parse_hex_color(&u.gutter_bg).context("ui.gutter_bg")?,
            active_line_bg: parse_hex_color(&u.active_line_bg).context("ui.active_line_bg")?,
            status_bar_bg: parse_hex_color(&u.status_bar_bg).context("ui.status_bar_bg")?,
            elevated_bg: parse_hex_color(&u.elevated_bg).context("ui.elevated_bg")?,
            border: parse_hex_color(&u.border).context("ui.border")?,
            border_subtle: parse_hex_color(&u.border_subtle).context("ui.border_subtle")?,
            text_primary: parse_hex_color(&u.text_primary).context("ui.text_primary")?,
            text_secondary: parse_hex_color(&u.text_secondary).context("ui.text_secondary")?,
            text_muted: parse_hex_color(&u.text_muted).context("ui.text_muted")?,
            accent: parse_hex_color(&u.accent).context("ui.accent")?,
            accent_soft: parse_hex_color(&u.accent_soft).context("ui.accent_soft")?,
            selection_bg: parse_hex_color(&u.selection_bg).context("ui.selection_bg")?,
            find_match_bg: parse_hex_color(&u.find_match_bg).context("ui.find_match_bg")?,
            cursor: parse_hex_color(&u.cursor).context("ui.cursor")?,
            dirty_dot: parse_hex_color(&u.dirty_dot).context("ui.dirty_dot")?,
            saved_badge: parse_hex_color(&u.saved_badge).context("ui.saved_badge")?,
            syntax: SyntaxPalette {
                plain: parse_hex_color(&s.plain).context("syntax.plain")?,
                keyword: parse_hex_color(&s.keyword).context("syntax.keyword")?,
                type_name: parse_hex_color(&s.type_name).context("syntax.type_name")?,
                function: parse_hex_color(&s.function).context("syntax.function")?,
                string: parse_hex_color(&s.string).context("syntax.string")?,
                number: parse_hex_color(&s.number).context("syntax.number")?,
                comment: parse_hex_color(&s.comment).context("syntax.comment")?,
                operator: parse_hex_color(&s.operator).context("syntax.operator")?,
                attribute: parse_hex_color(&s.attribute).context("syntax.attribute")?,
                heading: parse_hex_color(&s.heading).context("syntax.heading")?,
                constant: parse_hex_color(&s.constant).context("syntax.constant")?,
            },
        };

        let info = ThemeInfo {
            id: trimmed_id.to_ascii_lowercase(),
            name: trimmed_name.to_owned(),
            appearance: self.appearance,
        };
        Ok((info, palette))
    }
}

pub fn parse_hex_color(raw: &str) -> anyhow::Result<Rgba> {
    let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("expected #RRGGBB or #RRGGBBAA hex color, got '{}'", raw);
    }
    match hex.len() {
        6 => {
            let rgb_val = u32::from_str_radix(hex, 16)
                .with_context(|| format!("invalid 6-digit hex color '{}'", raw))?;
            Ok(rgb(rgb_val))
        }
        8 => {
            let rgba_val = u32::from_str_radix(hex, 16)
                .with_context(|| format!("invalid 8-digit hex color '{}'", raw))?;
            Ok(rgba(rgba_val))
        }
        _ => bail!(
            "expected #RRGGBB or #RRGGBBAA hex color, got '{}'",
            raw
        ),
    }
}

pub fn load_theme_file(path: &Path) -> anyhow::Result<(ThemeInfo, ThemePalette)> {
    let raw = crate::storage::read_file_to_string_limited(path, MAX_THEME_FILE_BYTES)
        .with_context(|| format!("failed reading theme plugin '{}'", path.display()))?;
    let manifest: ThemePluginManifest = toml::from_str(&raw)
        .with_context(|| format!("invalid TOML in theme plugin '{}'", path.display()))?;
    manifest.compile()
}

#[derive(Default)]
pub struct ThemeRegistry {
    palettes: HashMap<String, ThemePalette>,
    infos: HashMap<String, ThemeInfo>,
    ordered_ids: Vec<String>,
    pub load_warnings: Vec<String>,
}

impl ThemeRegistry {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn register(&mut self, info: ThemeInfo, palette: ThemePalette) {
        let id = info.id.to_ascii_lowercase();
        if !self.palettes.contains_key(&id) {
            self.ordered_ids.push(id.clone());
        }
        self.infos.insert(id.clone(), info);
        self.palettes.insert(id, palette);
    }

    pub fn load_themes_dir(&mut self, dir: &Path) -> usize {
        let Ok(entries) = fs::read_dir(dir) else {
            return 0;
        };
        let mut paths: Vec<_> = entries
            .filter_map(|e| {
                let entry = e.ok()?;
                // Skip symlinks and subdirectories before opening.
                entry.file_type().ok()?.is_file().then(|| entry.path())
            })
            .filter(|p| {
                p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
            })
            .collect();
        paths.sort();

        let mut count = 0usize;
        for path in paths.into_iter().take(MAX_THEMES_PER_DIR) {
            match load_theme_file(&path) {
                Ok((info, palette)) => {
                    self.register(info, palette);
                    count += 1;
                }
                Err(err) => {
                    self.load_warnings
                        .push(format!("{}: {:#}", path.display(), err));
                }
            }
        }
        count
    }

    pub fn resolve_id(&self, requested_id: &str) -> Option<String> {
        let lowered = requested_id.to_ascii_lowercase();
        if self.palettes.contains_key(&lowered) {
            return Some(lowered);
        }
        // Compatibility aliases for earlier `dark` / `light` session values.
        if lowered == "dark" {
            if self.palettes.contains_key("oxide-dark") {
                return Some("oxide-dark".to_owned());
            }
            return self
                .ordered_ids
                .iter()
                .find(|id| {
                    self.infos
                        .get(*id)
                        .is_some_and(|i| i.appearance == ThemeAppearance::Dark)
                })
                .cloned();
        }
        if lowered == "light" {
            if self.palettes.contains_key("oxide-light") {
                return Some("oxide-light".to_owned());
            }
            return self
                .ordered_ids
                .iter()
                .find(|id| {
                    self.infos
                        .get(*id)
                        .is_some_and(|i| i.appearance == ThemeAppearance::Light)
                })
                .cloned();
        }
        self.ordered_ids.first().cloned()
    }

    pub fn get(&self, id: &str) -> Option<ThemePalette> {
        let resolved = self.resolve_id(id)?;
        self.palettes.get(&resolved).copied()
    }

    pub fn get_or_fallback(&self, id: &str) -> ThemePalette {
        self.get(id).unwrap_or_else(ThemePalette::emergency_fallback)
    }

    pub fn display_name(&self, id: &str) -> String {
        self.resolve_id(id)
            .and_then(|rid| self.infos.get(&rid))
            .map(|info| info.name.clone())
            .unwrap_or_else(|| "Default".to_owned())
    }

    pub fn available_themes(&self) -> Vec<ThemeInfo> {
        self.ordered_ids
            .iter()
            .filter_map(|id| self.infos.get(id).cloned())
            .collect()
    }

    pub fn next_theme_id(&self, current_id: &str) -> String {
        if self.ordered_ids.is_empty() {
            return "oxide-dark".to_owned();
        }
        let resolved = self.resolve_id(current_id).unwrap_or_default();
        let pos = self
            .ordered_ids
            .iter()
            .position(|id| *id == resolved)
            .unwrap_or(0);
        self.ordered_ids[(pos + 1) % self.ordered_ids.len()].clone()
    }
}
