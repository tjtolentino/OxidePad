use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, rgba,
};

use crate::theme::ThemePalette;
use crate::ui::workspace::OxideWorkspace;
use crate::updater::{UPDATER_LOG_FILE_NAME, UpdateInfo};

pub const UPDATE_MODAL_TITLE: &str = "Update Available";
pub const UPDATE_MODAL_NOTICE: &str = "Installing this update will close any running instances of OxidePad in this folder, extract the new files into the same folder, and relaunch automatically. Open tabs are autosaved first.";

/// Tracks the lifecycle of the startup self-update confirmation modal.
#[derive(Debug, Clone)]
pub enum UpdatePromptState {
    Available(UpdateInfo),
    Installing { info: UpdateInfo, force_replace: bool },
    Failed { info: UpdateInfo, error: String },
}

impl UpdatePromptState {
    pub fn info(&self) -> &UpdateInfo {
        match self {
            Self::Available(info)
            | Self::Installing { info, .. }
            | Self::Failed { info, .. } => info,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Installing { .. })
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

pub fn format_version_badge(info: &UpdateInfo) -> String {
    if info.current_version.eq_ignore_ascii_case(&info.latest_version) {
        format!("v{} (New Build)", info.latest_version)
    } else {
        format!("v{}  →  v{}", info.current_version, info.latest_version)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateLogLevel {
    Error,
    Warn,
    Step,
    Info,
}

/// Classifies a line from `update.log` for visual highlighting in the live log viewer.
pub fn classify_update_log_line(line: &str) -> UpdateLogLevel {
    if line.contains("[ERROR]") {
        UpdateLogLevel::Error
    } else if line.contains("[WARN]") {
        UpdateLogLevel::Warn
    } else if line.contains("Step ") || line.contains("PASSED") || line.contains("completed successfully")
    {
        UpdateLogLevel::Step
    } else {
        UpdateLogLevel::Info
    }
}

/// Returns `true` when the failure summary or captured `update.log` lines indicate a
/// SHA-256 hash or checksum manifest verification problem.
pub fn has_hash_verification_issue(error: &str, log_lines: &[String]) -> bool {
    let mentions_hash = |text: &str| {
        let lower = text.to_ascii_lowercase();
        lower.contains("sha-256")
            || lower.contains("sha256")
            || lower.contains("checksum")
            || lower.contains("hash")
            || lower.contains("mismatch")
    };
    mentions_hash(error) || log_lines.iter().any(|line| mentions_hash(line))
}

/// Builds the explicit warning copy shown before the user confirms Force Replace.
pub fn format_force_replace_warning(error: &str, log_lines: &[String]) -> String {
    if has_hash_verification_issue(error, log_lines) {
        "Hash verification issue detected in the failed update. Force Replace skips SHA-256 hash checks, extracts the latest GitHub release archive, and overwrites oxidepad.exe and oxidepadupdater.exe even if hashes are missing or mismatched. Only proceed if you trust this release.".to_owned()
    } else {
        "Force Replace skips SHA-256 hash verification (even if hashes are missing, stale, or mismatched), extracts the latest GitHub release archive, and overwrites oxidepad.exe and oxidepadupdater.exe. Only proceed if you trust this release.".to_owned()
    }
}

pub struct UpdateModalProps<'a> {
    pub state: &'a UpdatePromptState,
    pub show_logs: bool,
    pub confirm_force_replace: bool,
    pub log_lines: &'a [String],
    pub log_scroll_handle: &'a ScrollHandle,
    pub palette: ThemePalette,
}

pub fn render_update_modal(
    props: UpdateModalProps<'_>,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let UpdateModalProps {
        state,
        show_logs,
        confirm_force_replace,
        log_lines,
        log_scroll_handle,
        palette,
    } = props;
    let info = state.info();
    let is_busy = state.is_busy();
    let version_badge = SharedString::from(format_version_badge(info));
    let prompt_message = if info.current_version.eq_ignore_ascii_case(&info.latest_version) {
        "An updated build of OxidePad is available. Would you like to download and install it now?"
    } else {
        "A newer version of OxidePad is available. Would you like to download and install it now?"
    };
    let package_summary = SharedString::from(format_package_summary(info));
    let release_url = info.release_url.clone();

    let status_banner: Option<(SharedString, bool)> = match state {
        UpdatePromptState::Available(_) => None,
        UpdatePromptState::Installing { force_replace, .. } => Some((
            SharedString::from(if *force_replace {
                "Force-extracting and replacing OxidePad binaries from the latest release..."
            } else {
                "oxidepadupdater.exe is verifying, downloading, and installing the update..."
            }),
            false,
        )),
        UpdatePromptState::Failed { error, .. } => {
            Some((SharedString::from(format!("Update failed: {}", error)), true))
        }
    };

    let failed_error = match state {
        UpdatePromptState::Failed { error, .. } => Some(error.as_str()),
        _ => None,
    };
    let is_failed = failed_error.is_some();
    let show_force_warning = is_failed && confirm_force_replace;
    let force_warning_message = failed_error
        .filter(|_| show_force_warning)
        .map(|err| SharedString::from(format_force_replace_warning(err, log_lines)));
    let logs_visible = is_failed && show_logs;
    let has_logs = !log_lines.is_empty();
    let card_width = if logs_visible {
        px(600.0)
    } else if is_failed {
        px(486.0)
    } else {
        px(436.0)
    };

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
                .w(card_width)
                .max_w_full()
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
                                .child(prompt_message),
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
                .when(is_failed, |card| {
                    card.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .id("update-toggle-logs-button")
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .px(px(10.0))
                                            .py(px(5.0))
                                            .rounded(px(5.0))
                                            .border_1()
                                            .border_color(palette.border)
                                            .bg(palette.tab_bar_bg)
                                            .text_size(px(11.5))
                                            .text_color(palette.text_secondary)
                                            .cursor_pointer()
                                            .hover(move |s| {
                                                s.bg(palette.tab_hover_bg)
                                                    .text_color(palette.text_primary)
                                            })
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|ws, _, _window, cx| {
                                                    ws.toggle_update_logs(cx);
                                                }),
                                            )
                                            .child(if logs_visible {
                                                "▾ Hide Update Logs"
                                            } else {
                                                "▸ View Update Logs"
                                            }),
                                    )
                                    .when(logs_visible, |row| {
                                        row.child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.0))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(4.0))
                                                        .text_size(px(11.0))
                                                        .text_color(palette.saved_badge)
                                                        .child("● Live"),
                                                )
                                                .child(
                                                    div()
                                                        .id("update-copy-logs-button")
                                                        .px(px(8.0))
                                                        .py(px(3.0))
                                                        .rounded(px(4.0))
                                                        .border_1()
                                                        .border_color(palette.border_subtle)
                                                        .bg(palette.tab_bar_bg)
                                                        .text_size(px(11.0))
                                                        .text_color(if has_logs {
                                                            palette.text_secondary
                                                        } else {
                                                            palette.text_muted
                                                        })
                                                        .when(has_logs, |btn| {
                                                            btn.cursor_pointer()
                                                                .hover(move |s| {
                                                                    s.bg(palette.tab_hover_bg)
                                                                        .text_color(
                                                                            palette.text_primary,
                                                                        )
                                                                })
                                                                .on_mouse_up(
                                                                    MouseButton::Left,
                                                                    cx.listener(
                                                                        |ws, _, _window, cx| {
                                                                            ws.copy_update_logs(cx);
                                                                        },
                                                                    ),
                                                                )
                                                        })
                                                        .child("Copy"),
                                                ),
                                        )
                                    }),
                            )
                            .when(logs_visible, |section| {
                                section.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .rounded(px(6.0))
                                        .border_1()
                                        .border_color(palette.border_subtle)
                                        .bg(palette.editor_bg)
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .px(px(10.0))
                                                .py(px(5.0))
                                                .border_b_1()
                                                .border_color(palette.border_subtle)
                                                .bg(palette.tab_bar_bg)
                                                .text_size(px(10.5))
                                                .text_color(palette.text_muted)
                                                .child(UPDATER_LOG_FILE_NAME),
                                        )
                                        .child(
                                            div()
                                                .id("update-log-scroll-area")
                                                .h(px(210.0))
                                                .w_full()
                                                .overflow_y_scroll()
                                                .track_scroll(log_scroll_handle)
                                                .p(px(8.0))
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.0))
                                                .text_size(px(11.0))
                                                .when(log_lines.is_empty(), |box_el| {
                                                    box_el.child(
                                                        div()
                                                            .text_color(palette.text_muted)
                                                            .child(format!(
                                                                "No entries recorded in {} yet.",
                                                                UPDATER_LOG_FILE_NAME
                                                            )),
                                                    )
                                                })
                                                .children(log_lines.iter().enumerate().map(
                                                    |(idx, line)| {
                                                        let color =
                                                            match classify_update_log_line(line) {
                                                                UpdateLogLevel::Error
                                                                | UpdateLogLevel::Warn => {
                                                                    palette.dirty_dot
                                                                }
                                                                UpdateLogLevel::Step => {
                                                                    palette.text_primary
                                                                }
                                                                UpdateLogLevel::Info => {
                                                                    palette.text_secondary
                                                                }
                                                            };
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "update-log-line-{}",
                                                                idx
                                                            )))
                                                            .w_full()
                                                            .text_color(color)
                                                            .child(SharedString::from(line.clone()))
                                                    },
                                                )),
                                        ),
                                )
                            }),
                    )
                })
                .when_some(force_warning_message, |card, warning_msg| {
                    card.child(
                        div()
                            .p(px(10.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(palette.dirty_dot)
                            .bg(palette.tab_bar_bg)
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(palette.dirty_dot)
                                    .child("Warning: Bypassing SHA-256 Hash Verification"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(palette.text_primary)
                                    .child(warning_msg),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .id("update-force-cancel-button")
                                            .px(px(10.0))
                                            .py(px(5.0))
                                            .rounded(px(5.0))
                                            .border_1()
                                            .border_color(palette.border)
                                            .bg(palette.elevated_bg)
                                            .text_size(px(11.5))
                                            .text_color(palette.text_secondary)
                                            .cursor_pointer()
                                            .hover(move |s| {
                                                s.bg(palette.tab_hover_bg)
                                                    .text_color(palette.text_primary)
                                            })
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|ws, _, _window, cx| {
                                                    ws.cancel_force_replace_update(cx);
                                                }),
                                            )
                                            .child("Cancel"),
                                    )
                                    .child(
                                        div()
                                            .id("update-force-confirm-button")
                                            .px(px(12.0))
                                            .py(px(5.0))
                                            .rounded(px(5.0))
                                            .border_1()
                                            .border_color(palette.dirty_dot)
                                            .bg(palette.elevated_bg)
                                            .text_size(px(11.5))
                                            .text_color(palette.dirty_dot)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(palette.tab_hover_bg))
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|ws, _, window, cx| {
                                                    ws.confirm_force_replace_update(window, cx);
                                                }),
                                            )
                                            .child("Extract & Force Replace"),
                                    ),
                            ),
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
                                        .when(is_failed && !show_force_warning, |actions| {
                                            actions.child(
                                                div()
                                                    .id("update-force-request-button")
                                                    .px(px(12.0))
                                                    .py(px(6.0))
                                                    .rounded(px(5.0))
                                                    .border_1()
                                                    .border_color(palette.dirty_dot)
                                                    .bg(palette.tab_bar_bg)
                                                    .text_size(px(12.0))
                                                    .text_color(palette.dirty_dot)
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(palette.tab_hover_bg))
                                                    .on_mouse_up(
                                                        MouseButton::Left,
                                                        cx.listener(|ws, _, _window, cx| {
                                                            ws.request_force_replace_update(cx);
                                                        }),
                                                    )
                                                    .child("Force Replace"),
                                            )
                                        })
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
    use super::{
        UpdateLogLevel, classify_update_log_line, format_asset_size, format_force_replace_warning,
        format_package_summary, format_version_badge, has_hash_verification_issue,
    };
    use crate::updater::UpdateInfo;

    #[test]
    fn force_replace_warning_highlights_hash_issues() {
        let log_with_mismatch = vec![
            "[2026-12-27 22:00:00] [ERROR] SHA-256 verification FAILED in staging!".to_owned(),
        ];
        assert!(has_hash_verification_issue(
            "oxidepadupdater.exe failed (exit code Some(1))",
            &log_with_mismatch
        ));
        let specific_warning = format_force_replace_warning(
            "oxidepadupdater.exe failed (exit code Some(1))",
            &log_with_mismatch,
        );
        assert!(specific_warning.contains("Hash verification issue detected"));
        assert!(specific_warning.contains("SHA-256"));

        assert!(!has_hash_verification_issue("network timeout", &[]));
        let generic_warning = format_force_replace_warning("network timeout", &[]);
        assert!(generic_warning.contains("skips SHA-256 hash verification"));
    }

    #[test]
    fn classifies_update_log_lines_by_severity() {
        assert_eq!(
            classify_update_log_line("[2026-12-27 19:20:00] [ERROR] SHA-256 mismatch"),
            UpdateLogLevel::Error
        );
        assert_eq!(
            classify_update_log_line("[2026-12-27 19:20:00] [WARN] Could not remove backup"),
            UpdateLogLevel::Warn
        );
        assert_eq!(
            classify_update_log_line("[2026-12-27 19:20:00] [INFO] Step 4/8: Pre-verifying"),
            UpdateLogLevel::Step
        );
        assert_eq!(
            classify_update_log_line("[2026-12-27 19:20:00] [INFO] SHA-256 verification PASSED."),
            UpdateLogLevel::Step
        );
        assert_eq!(
            classify_update_log_line("[2026-12-27 19:20:00] [INFO] Downloaded archive"),
            UpdateLogLevel::Info
        );
    }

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
        assert_eq!(format_version_badge(&info), "v26.12.20  →  v26.12.21");

        let mut same_day = info;
        same_day.current_version = "26.12.27".to_owned();
        same_day.latest_version = "26.12.27".to_owned();
        assert_eq!(format_version_badge(&same_day), "v26.12.27 (New Build)");
    }
}
