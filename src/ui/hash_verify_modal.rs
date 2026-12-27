use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString, Styled,
    div, prelude::FluentBuilder, px, rgba,
};

use crate::theme::ThemePalette;
use crate::ui::workspace::OxideWorkspace;
use crate::updater::{BinaryHashStatus, HashVerificationReport};

pub const HASH_VERIFY_MODAL_TITLE: &str = "Verify Binary Hashes";

/// Tracks the lifecycle of the Help -> Verify Hashes dialog.
#[derive(Debug, Clone)]
pub enum HashVerifyState {
    Checking,
    Completed(HashVerificationReport),
    Failed(String),
}

impl HashVerifyState {
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Checking)
    }
}

pub fn render_hash_verify_modal(
    state: &HashVerifyState,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let is_busy = state.is_busy();
    let (badge_text, badge_color, header_glyph) = match state {
        HashVerifyState::Checking => ("Checking...", palette.accent, "…"),
        HashVerifyState::Completed(report) if report.all_verified() => {
            ("All Verified", palette.saved_badge, "✓")
        }
        HashVerifyState::Completed(report) if report.has_mismatch() => {
            ("Mismatch Detected", palette.dirty_dot, "!")
        }
        HashVerifyState::Completed(_) => ("Incomplete", palette.dirty_dot, "!"),
        HashVerifyState::Failed(_) => ("Failed", palette.dirty_dot, "!"),
    };

    let can_copy = matches!(state, HashVerifyState::Completed(_));
    let show_update_shortcut = matches!(
        state,
        HashVerifyState::Completed(report) if report.has_mismatch()
    );

    div()
        .id("hash-verify-modal-backdrop")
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
                    ws.close_verify_hashes(window, cx);
                }
            }),
        )
        .child(
            div()
                .id("hash-verify-modal-card")
                .w(px(580.0))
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
                                        .border_color(badge_color)
                                        .bg(palette.tab_bar_bg)
                                        .flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(14.0))
                                        .text_color(badge_color)
                                        .child(header_glyph),
                                )
                                .child(
                                    div()
                                        .text_size(px(16.0))
                                        .text_color(palette.text_primary)
                                        .child(HASH_VERIFY_MODAL_TITLE),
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
                                .text_color(badge_color)
                                .child(badge_text),
                        ),
                )
                .child(match state {
                    HashVerifyState::Checking => div()
                        .px(px(12.0))
                        .py(px(14.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(palette.border_subtle)
                        .bg(palette.tab_bar_bg)
                        .text_size(px(12.5))
                        .text_color(palette.text_secondary)
                        .child(
                            "Computing local SHA-256 hashes and fetching official GitHub manifests...",
                        ),
                    HashVerifyState::Failed(err) => div()
                        .px(px(12.0))
                        .py(px(10.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(palette.dirty_dot)
                        .bg(palette.tab_bar_bg)
                        .text_size(px(12.0))
                        .text_color(palette.dirty_dot)
                        .child(SharedString::from(format!(
                            "Could not verify binary hashes: {err}"
                        ))),
                    HashVerifyState::Completed(report) => div()
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(palette.text_muted)
                                .child(SharedString::from(format!(
                                    "Install folder: {}",
                                    report.install_dir
                                ))),
                        )
                        .children(report.binaries.iter().map(|bin| {
                            let status_color = match bin.status {
                                BinaryHashStatus::Verified => palette.saved_badge,
                                BinaryHashStatus::Mismatch
                                | BinaryHashStatus::MissingLocal
                                | BinaryHashStatus::ManifestUnavailable => palette.dirty_dot,
                            };
                            let local_text = SharedString::from(format!(
                                "Local:    {}",
                                bin.local_sha256.as_deref().unwrap_or("<not found>")
                            ));
                            let manifest_text = SharedString::from(format!(
                                "Manifest: {}",
                                bin.manifest_sha256.as_deref().unwrap_or("<unavailable>")
                            ));
                            div()
                                .p(px(10.0))
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(palette.border_subtle)
                                .bg(palette.editor_bg)
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .text_color(palette.text_primary)
                                                .child(SharedString::from(bin.filename.clone())),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(status_color)
                                                .child(bin.status.label()),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(palette.text_secondary)
                                        .child(local_text),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(palette.text_muted)
                                        .child(manifest_text),
                                )
                        })),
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
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .when(can_copy, |left| {
                                    left.child(
                                        div()
                                            .id("hash-verify-copy-button")
                                            .px(px(10.0))
                                            .py(px(5.0))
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
                                                    ws.copy_hash_verify_report(cx);
                                                }),
                                            )
                                            .child("Copy Report"),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .when(!is_busy, |actions| {
                                    actions
                                        .when(show_update_shortcut, |actions| {
                                            actions.child(
                                                div()
                                                    .id("hash-verify-check-update-button")
                                                    .px(px(12.0))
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
                                                            ws.trigger_update_check_from_hash_verify(
                                                                window, cx,
                                                            );
                                                        }),
                                                    )
                                                    .child("Check for Update"),
                                            )
                                        })
                                        .child(
                                            div()
                                                .id("hash-verify-retry-button")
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
                                                        ws.open_verify_hashes(cx);
                                                    }),
                                                )
                                                .child("Re-verify"),
                                        )
                                        .child(
                                            div()
                                                .id("hash-verify-close-button")
                                                .px(px(16.0))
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
                                                        ws.close_verify_hashes(window, cx);
                                                    }),
                                                )
                                                .child("Close"),
                                        )
                                })
                                .when(is_busy, |actions| {
                                    actions.child(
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
    use crate::updater::{BinaryHashResult, BinaryHashStatus, HashVerificationReport};

    #[test]
    fn hash_verification_report_formats_summary_and_status_flags() {
        let verified = HashVerificationReport {
            install_dir: r"D:\Apps\OxidePad".to_owned(),
            binaries: vec![
                BinaryHashResult {
                    filename: "oxidepad.exe".to_owned(),
                    local_sha256: Some("A".repeat(64)),
                    manifest_sha256: Some("A".repeat(64)),
                    status: BinaryHashStatus::Verified,
                },
                BinaryHashResult {
                    filename: "oxidepadupdater.exe".to_owned(),
                    local_sha256: Some("B".repeat(64)),
                    manifest_sha256: Some("B".repeat(64)),
                    status: BinaryHashStatus::Verified,
                },
            ],
        };
        assert!(verified.all_verified());
        assert!(!verified.has_mismatch());
        let text = verified.format_clipboard_report();
        assert!(text.contains("oxidepad.exe [Verified]"));
        assert!(text.contains("oxidepadupdater.exe [Verified]"));

        let mismatched = HashVerificationReport {
            install_dir: r"D:\Apps\OxidePad".to_owned(),
            binaries: vec![BinaryHashResult {
                filename: "oxidepad.exe".to_owned(),
                local_sha256: Some("A".repeat(64)),
                manifest_sha256: Some("C".repeat(64)),
                status: BinaryHashStatus::Mismatch,
            }],
        };
        assert!(!mismatched.all_verified());
        assert!(mismatched.has_mismatch());
        assert!(mismatched.format_clipboard_report().contains("[Mismatch]"));
    }
}
