use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString, Styled,
    div, prelude::FluentBuilder, px, rgba,
};

use crate::theme::ThemePalette;
use crate::ui::workspace::OxideWorkspace;
use crate::updater::UpdateInfo;

pub const UPDATE_MODAL_TITLE: &str = "Update Available";
pub const UPDATE_MODAL_NOTICE: &str = "Installing this update will close any running instances of OxidePad in this folder, extract the new files into the same folder, and relaunch automatically. Open tabs are autosaved first.";

/// Tracks the lifecycle of the startup self-update confirmation modal.
#[derive(Debug, Clone)]
pub enum UpdatePromptState {
    Available(UpdateInfo),
    Installing(UpdateInfo),
    Failed { info: UpdateInfo, error: String },
}

impl UpdatePromptState {
    pub fn info(&self) -> &UpdateInfo {
        match self {
            Self::Available(info)
            | Self::Installing(info)
            | Self::Failed { info, .. } => info,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Installing(_))
    }
}

pub fn format_asset_size(bytes: Option<u64>) -> Option<String> {
    let bytes = bytes?;
    if bytes >= 1024 * 1024 {
        Some(format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0)))
    } else if bytes >= 1024 {
        Some(format!("{:.1} KB", bytes as f64 / 1024.0))
    } else {
        Some(format!("{} B", bytes))
    }
}

pub fn format_package_summary(info: &UpdateInfo) -> String {
    match format_asset_size(info.asset_size) {
        Some(size) => format!("Package: {} ({})", info.asset_name, size),
        None => format!("Package: {}", info.asset_name),
    }
}

pub fn render_update_modal(
    state: &UpdatePromptState,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let info = state.info();
    let is_busy = state.is_busy();
    let version_badge = SharedString::from(format!(
        "v{}  →  v{}",
        info.current_version, info.latest_version
    ));
    let package_summary = SharedString::from(format_package_summary(info));
    let release_url = info.release_url.clone();

    let status_banner: Option<(SharedString, bool)> = match state {
        UpdatePromptState::Available(_) => None,
        UpdatePromptState::Installing(_) => Some((
            SharedString::from(
                "UpdateOxidePad is verifying, downloading, and installing the update...",
            ),
            false,
        )),
        UpdatePromptState::Failed { error, .. } => {
            Some((SharedString::from(format!("Update failed: {}", error)), true))
        }
    };

    let is_failed = matches!(state, UpdatePromptState::Failed { .. });

    div()
        .id("update-modal-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x00000078))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, _, window, cx| {
                cx.stop_propagation();
                if !is_busy {
                    ws.dismiss_update_prompt(window, cx);
                }
            }),
        )
        .child(
            div()
                .id("update-modal-card")
                .w(px(436.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(palette.border)
                .bg(palette.elevated_bg)
                .p(px(22.0))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .w(px(28.0))
                                        .h(px(28.0))
                                        .rounded(px(14.0))
                                        .border_1()
                                        .border_color(palette.accent)
                                        .bg(palette.accent_soft)
                                        .flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(14.0))
                                        .text_color(palette.accent)
                                        .child("↑"),
                                )
                                .child(
                                    div()
                                        .text_size(px(16.0))
                                        .text_color(palette.text_primary)
                                        .child(UPDATE_MODAL_TITLE),
                                ),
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
                                .text_color(palette.accent)
                                .child(version_badge),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(palette.text_primary)
                                .child(
                                    "A newer version of OxidePad is available. Would you like to download and install it now?",
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .child(UPDATE_MODAL_NOTICE),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(palette.text_muted)
                                .child(package_summary),
                        ),
                )
                .when_some(status_banner, |card, (msg, is_error)| {
                    card.child(
                        div()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(if is_error {
                                palette.dirty_dot
                            } else {
                                palette.border_subtle
                            })
                            .bg(palette.tab_bar_bg)
                            .text_size(px(12.0))
                            .text_color(if is_error {
                                palette.dirty_dot
                            } else {
                                palette.text_primary
                            })
                            .child(msg),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .h(px(1.0))
                        .my(px(2.0))
                        .bg(palette.border_subtle),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("update-release-link")
                                .px(px(8.0))
                                .py(px(5.0))
                                .rounded(px(5.0))
                                .text_size(px(12.0))
                                .text_color(palette.accent)
                                .cursor_pointer()
                                .hover(move |s| s.bg(palette.tab_hover_bg))
                                .on_mouse_up(MouseButton::Left, move |_, _window, cx| {
                                    if crate::updater::validate_https_github_url(&release_url)
                                        .is_ok()
                                    {
                                        cx.open_url(&release_url);
                                    }
                                })
                                .child("View Release"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .when(!is_busy, |actions| {
                                    actions
                                        .child(
                                            div()
                                                .id("update-later-button")
                                                .px(px(14.0))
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
                                                    cx.listener(|ws, _, window, cx| {
                                                        ws.dismiss_update_prompt(window, cx);
                                                    }),
                                                )
                                                .child(if is_failed { "Close" } else { "Later" }),
                                        )
                                        .child(
                                            div()
                                                .id("update-confirm-button")
                                                .px(px(16.0))
                                                .py(px(6.0))
                                                .rounded(px(5.0))
                                                .border_1()
                                                .border_color(palette.accent)
                                                .bg(palette.accent_soft)
                                                .text_size(px(12.0))
                                                .text_color(palette.accent)
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(palette.selection_bg))
                                                .on_mouse_up(
                                                    MouseButton::Left,
                                                    cx.listener(|ws, _, window, cx| {
                                                        ws.confirm_install_update(window, cx);
                                                    }),
                                                )
                                                .child(if is_failed {
                                                    "Retry"
                                                } else {
                                                    "Update Now"
                                                }),
                                        )
                                })
                                .when(is_busy, |actions| {
                                    actions
                                        .child(
                                            div()
                                                .id("update-busy-close-button")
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
                                                    cx.listener(|ws, _, window, cx| {
                                                        ws.dismiss_update_prompt(window, cx);
                                                    }),
                                                )
                                                .child("Dismiss"),
                                        )
                                        .child(
                                            div()
                                                .px(px(14.0))
                                                .py(px(6.0))
                                                .rounded(px(5.0))
                                                .border_1()
                                                .border_color(palette.border_subtle)
                                                .bg(palette.tab_bar_bg)
                                                .text_size(px(12.0))
                                                .text_color(palette.text_muted)
                                                .child("Working..."),
                                        )
                                }),
                        ),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::{format_asset_size, format_package_summary};
    use crate::updater::UpdateInfo;

    #[test]
    fn formats_asset_sizes_and_package_summary() {
        assert_eq!(format_asset_size(None), None);
        assert_eq!(format_asset_size(Some(512)), Some("512 B".to_owned()));
        assert_eq!(format_asset_size(Some(2048)), Some("2.0 KB".to_owned()));
        assert_eq!(
            format_asset_size(Some(5 * 1024 * 1024)),
            Some("5.0 MB".to_owned())
        );

        let info = UpdateInfo {
            current_version: "26.12.20".to_owned(),
            latest_version: "26.12.21".to_owned(),
            tag_name: "v26.12.21".to_owned(),
            release_url: "https://github.com/tjtolentino/OxidePad/releases/tag/v26.12.21"
                .to_owned(),
            asset_name: "oxidepad_261221a.zip".to_owned(),
            download_url:
                "https://github.com/tjtolentino/OxidePad/releases/download/v26.12.21/oxidepad_261221a.zip"
                    .to_owned(),
            asset_size: Some(3 * 1024 * 1024),
            published_at: None,
            release_notes: String::new(),
        };
        assert_eq!(
            format_package_summary(&info),
            "Package: oxidepad_261221a.zip (3.0 MB)"
        );
    }
}
