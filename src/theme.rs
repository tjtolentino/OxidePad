use gpui::{Rgba, rgb, rgba};
use serde::{Deserialize, Serialize};

use crate::syntax::TokenKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

impl ThemeMode {
    pub fn toggled(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }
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
    pub mode: ThemeMode,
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
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self::oxide_dark(),
            ThemeMode::Light => Self::oxide_light(),
        }
    }

    pub fn oxide_dark() -> Self {
        Self {
            mode: ThemeMode::Dark,
            app_bg: rgb(0x131519),
            toolbar_bg: rgb(0x171a20),
            tab_bar_bg: rgb(0x14171c),
            tab_active_bg: rgb(0x1c2027),
            tab_hover_bg: rgb(0x191d24),
            editor_bg: rgb(0x181b21),
            gutter_bg: rgb(0x181b21),
            active_line_bg: rgba(0xffffff08),
            status_bar_bg: rgb(0x14171c),
            elevated_bg: rgb(0x20252e),
            border: rgb(0x282e39),
            border_subtle: rgb(0x20252f),
            text_primary: rgb(0xe4e8ef),
            text_secondary: rgb(0xa3adbd),
            text_muted: rgb(0x636d7e),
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

    pub fn oxide_light() -> Self {
        Self {
            mode: ThemeMode::Light,
            app_bg: rgb(0xf3f5f8),
            toolbar_bg: rgb(0xf6f7fa),
            tab_bar_bg: rgb(0xedeff4),
            tab_active_bg: rgb(0xffffff),
            tab_hover_bg: rgb(0xf5f7fb),
            editor_bg: rgb(0xffffff),
            gutter_bg: rgb(0xffffff),
            active_line_bg: rgba(0x14233c09),
            status_bar_bg: rgb(0xedeff4),
            elevated_bg: rgb(0xffffff),
            border: rgb(0xd8dde7),
            border_subtle: rgb(0xe6eaf1),
            text_primary: rgb(0x1e2430),
            text_secondary: rgb(0x525c6e),
            text_muted: rgb(0x8a94a6),
            accent: rgb(0x2468d8),
            accent_soft: rgba(0x2468d81c),
            selection_bg: rgba(0x2468d82b),
            find_match_bg: rgba(0xf0b42945),
            cursor: rgb(0x1e5cc8),
            dirty_dot: rgb(0xd47a17),
            saved_badge: rgb(0x20884c),
            syntax: SyntaxPalette {
                plain: rgb(0x222936),
                keyword: rgb(0x7c3aed),
                type_name: rgb(0x0d7a6f),
                function: rgb(0x1d5fd1),
                string: rgb(0x257942),
                number: rgb(0xb85614),
                comment: rgb(0x8792a3),
                operator: rgb(0x0b7299),
                attribute: rgb(0x9e630c),
                heading: rgb(0x1855c6),
                constant: rgb(0xc03535),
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

