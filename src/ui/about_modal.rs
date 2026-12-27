use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString, Styled,
    div, prelude::FluentBuilder, px, rgba, svg,
};

use crate::theme::ThemePalette;
use crate::ui::workspace::OxideWorkspace;

const NOTEPAD_GLYPH_SVG: &[u8] = include_bytes!("../../assets/oxidepad_glyph.svg");

pub const APP_NAME: &str = "OxidePad";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_CREDITS: &str = "Copyright (c) 2026 TJ Tolentino (Ozom)";
pub const APP_LICENSE: &str = "Licensed under the MIT License";
pub const GITHUB_REPO_URL: &str = "https://github.com/tjtolentino/OxidePad";
pub const BUY_ME_COFFEE_LABEL: &str = "Buy me Coffee";
pub const BUY_ME_COFFEE_URL: &str = "https://ko-fi.com/sleepyozom";

/// Lifecycle state for manual update checks triggered from Help -> About OxidePad.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum AboutUpdateCheckState {
    #[default]
    Idle,
    Checking,
    UpToDate { latest_version: String },
    UpdateAvailable { latest_version: String },
    MissingReleaseAsset { latest_version: String },
    Unavailable,
    Failed(String),
}

impl AboutUpdateCheckState {
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Checking)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AboutUpdateStatusTone {
    Accent,
    Success,
    Warning,
    Muted,
}

/// Formats the status message and visual tone shown inside the About modal.
pub fn format_about_update_status(
    state: &AboutUpdateCheckState,
    current_version: &str,
) -> Option<(String, AboutUpdateStatusTone)> {
    match state {
        AboutUpdateCheckState::Idle => None,
        AboutUpdateCheckState::Checking => Some((
            "Checking for updates...".to_owned(),
            AboutUpdateStatusTone::Accent,
        )),
        AboutUpdateCheckState::UpToDate { latest_version } => {
            let msg = if latest_version == current_version {
                format!("Up to date (v{current_version})")
            } else {
                format!("Up to date (v{current_version}; latest: v{latest_version})")
            };
            Some((msg, AboutUpdateStatusTone::Success))
        }
        AboutUpdateCheckState::UpdateAvailable { latest_version } => Some((
            format!("Update v{latest_version} available"),
            AboutUpdateStatusTone::Accent,
        )),
        AboutUpdateCheckState::MissingReleaseAsset { latest_version } => Some((
            format!("Release v{latest_version} found, but no .zip asset is attached"),
            AboutUpdateStatusTone::Warning,
        )),
        AboutUpdateCheckState::Unavailable => Some((
            "No publishable release found on GitHub".to_owned(),
            AboutUpdateStatusTone::Muted,
        )),
        AboutUpdateCheckState::Failed(err) => {
            let cleaned = err.split_whitespace().collect::<Vec<_>>().join(" ");
            let summary: String = cleaned.chars().take(120).collect();
            let msg = if summary.is_empty() {
                "Update check failed".to_owned()
            } else if cleaned.chars().count() > 120 {
                format!("Update check failed: {summary}…")
            } else {
                format!("Update check failed: {summary}")
            };
            Some((msg, AboutUpdateStatusTone::Warning))
        }
    }
}

pub fn render_about_modal(
    update_state: &AboutUpdateCheckState,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let version_label = SharedString::from(format!("Version {}", APP_VERSION));
    let is_checking = update_state.is_busy();
    let status_banner =
        format_about_update_status(update_state, APP_VERSION).map(|(text, tone)| {
            let (fg, border) = match tone {
                AboutUpdateStatusTone::Accent => (palette.accent, palette.accent),
                AboutUpdateStatusTone::Success => (palette.saved_badge, palette.border_subtle),
                AboutUpdateStatusTone::Warning => (palette.dirty_dot, palette.border),
                AboutUpdateStatusTone::Muted => (palette.text_muted, palette.border_subtle),
            };
            (SharedString::from(text), fg, border)
        });

    div()
        .id("about-modal-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x00000078))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|ws, _, window, cx| {
                cx.stop_propagation();
                ws.close_about(window, cx);
            }),
        )
        .child(
            div()
                .id("about-modal-card")
                .w(px(404.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(palette.border)
                .bg(palette.elevated_bg)
                .p(px(24.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .w(px(54.0))
                        .h(px(54.0))
                        .rounded(px(12.0))
                        .bg(palette.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .data(NOTEPAD_GLYPH_SVG)
                                .size(px(30.0))
                                .text_color(palette.accent),
                        ),
                )
                .child(
                    div()
                        .text_size(px(19.0))
                        .text_color(palette.text_primary)
                        .child(APP_NAME),
                )
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(2.0))
                        .rounded(px(10.0))
                        .bg(palette.tab_bar_bg)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .text_size(px(11.5))
                        .text_color(palette.text_secondary)
                        .child(version_label),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_muted)
                        .child("Clean, GPU-accelerated notepad built with Rust & GPUI"),
                )
                .when_some(status_banner, |card, (status_text, fg, border)| {
                    card.child(
                        div()
                            .id("about-update-status")
                            .w_full()
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(palette.tab_bar_bg)
                            .border_1()
                            .border_color(border)
                            .text_size(px(11.5))
                            .text_color(fg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(status_text),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .h(px(1.0))
                        .my(px(4.0))
                        .bg(palette.border_subtle),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(palette.text_primary)
                                .child(APP_CREDITS),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .child(APP_LICENSE),
                        ),
                )
                .child(
                    div()
                        .id("about-github-link")
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded(px(5.0))
                        .text_size(px(12.0))
                        .text_color(palette.accent)
                        .cursor_pointer()
                        .hover(move |s| s.bg(palette.tab_hover_bg))
                        .on_mouse_up(MouseButton::Left, |_, _window, cx| {
                            cx.open_url(GITHUB_REPO_URL);
                        })
                        .child(GITHUB_REPO_URL),
                )
                .child(
                    div()
                        .mt(px(6.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .when(!is_checking, |actions| {
                            actions.child(
                                div()
                                    .id("about-check-updates-button")
                                    .px(px(12.0))
                                    .py(px(6.0))
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_color(palette.border)
                                    .bg(palette.tab_bar_bg)
                                    .text_size(px(12.0))
                                    .text_color(palette.text_secondary)
                                    .cursor_pointer()
                                    .hover(move |s| {
                                        s.bg(palette.tab_hover_bg)
                                            .text_color(palette.text_primary)
                                    })
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|ws, _, _window, cx| {
                                            ws.start_about_update_check(cx);
                                        }),
                                    )
                                    .child("Check Again"),
                            )
                        })
                        .child(
                            div()
                                .id("about-coffee-button")
                                .px(px(14.0))
                                .py(px(6.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(palette.accent)
                                .bg(palette.accent_soft)
                                .text_size(px(12.0))
                                .text_color(palette.accent)
                                .cursor_pointer()
                                .hover(move |s| s.bg(palette.selection_bg))
                                .on_mouse_up(MouseButton::Left, |_, _window, cx| {
                                    cx.open_url(BUY_ME_COFFEE_URL);
                                })
                                .child(BUY_ME_COFFEE_LABEL),
                        )
                        .child(
                            div()
                                .id("about-close-button")
                                .px(px(18.0))
                                .py(px(6.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(palette.border)
                                .bg(palette.tab_active_bg)
                                .text_size(px(12.0))
                                .text_color(palette.text_primary)
                                .cursor_pointer()
                                .hover(move |s| s.bg(palette.tab_hover_bg))
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(|ws, _, window, cx| {
                                        ws.close_about(window, cx);
                                    }),
                                )
                                .child("Close"),
                        ),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::{
        APP_LICENSE, AboutUpdateCheckState, AboutUpdateStatusTone, BUY_ME_COFFEE_LABEL,
        BUY_ME_COFFEE_URL, format_about_update_status,
    };

    #[test]
    fn about_modal_metadata_is_valid() {
        assert_eq!(APP_LICENSE, "Licensed under the MIT License");
        assert_eq!(BUY_ME_COFFEE_LABEL, "Buy me Coffee");
        assert_eq!(BUY_ME_COFFEE_URL, "https://ko-fi.com/sleepyozom");
    }

    #[test]
    fn about_update_status_formats_all_states_cleanly() {
        assert_eq!(
            format_about_update_status(&AboutUpdateCheckState::Idle, "26.12.28"),
            None
        );

        assert_eq!(
            format_about_update_status(&AboutUpdateCheckState::Checking, "26.12.28"),
            Some((
                "Checking for updates...".to_owned(),
                AboutUpdateStatusTone::Accent,
            ))
        );

        assert_eq!(
            format_about_update_status(
                &AboutUpdateCheckState::UpToDate {
                    latest_version: "26.12.28".to_owned()
                },
                "26.12.28"
            ),
            Some((
                "Up to date (v26.12.28)".to_owned(),
                AboutUpdateStatusTone::Success,
            ))
        );

        assert_eq!(
            format_about_update_status(
                &AboutUpdateCheckState::UpToDate {
                    latest_version: "26.12.27".to_owned()
                },
                "26.12.28"
            ),
            Some((
                "Up to date (v26.12.28; latest: v26.12.27)".to_owned(),
                AboutUpdateStatusTone::Success,
            ))
        );

        assert_eq!(
            format_about_update_status(
                &AboutUpdateCheckState::UpdateAvailable {
                    latest_version: "26.12.29".to_owned()
                },
                "26.12.28"
            ),
            Some((
                "Update v26.12.29 available".to_owned(),
                AboutUpdateStatusTone::Accent,
            ))
        );

        assert_eq!(
            format_about_update_status(
                &AboutUpdateCheckState::MissingReleaseAsset {
                    latest_version: "26.12.29".to_owned()
                },
                "26.12.28"
            ),
            Some((
                "Release v26.12.29 found, but no .zip asset is attached".to_owned(),
                AboutUpdateStatusTone::Warning,
            ))
        );

        assert_eq!(
            format_about_update_status(&AboutUpdateCheckState::Unavailable, "26.12.28"),
            Some((
                "No publishable release found on GitHub".to_owned(),
                AboutUpdateStatusTone::Muted,
            ))
        );

        assert_eq!(
            format_about_update_status(
                &AboutUpdateCheckState::Failed("network   timeout\nerror".to_owned()),
                "26.12.28"
            ),
            Some((
                "Update check failed: network timeout error".to_owned(),
                AboutUpdateStatusTone::Warning,
            ))
        );
    }
}
