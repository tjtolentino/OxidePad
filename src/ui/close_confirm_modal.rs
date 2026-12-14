use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString, Styled,
    div, px, rgba,
};

use crate::theme::ThemePalette;
use crate::ui::workspace::OxideWorkspace;

pub const CLOSE_CONFIRM_TITLE: &str = "Unsaved Changes";
pub const CLOSE_CONFIRM_SUBTITLE: &str =
    "Your unsaved changes will be lost if you close without saving.";

pub fn format_close_confirm_message(tab_title: &str) -> String {
    let trimmed = tab_title.trim();
    let display = if trimmed.is_empty() {
        "Untitled".to_owned()
    } else if trimmed.chars().count() > 48 {
        let prefix: String = trimmed.chars().take(47).collect();
        format!("{}…", prefix)
    } else {
        trimmed.to_owned()
    };
    format!("Do you want to save changes to \"{}\" before closing?", display)
}

pub fn render_close_confirm_modal(
    tab_title: &str,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let prompt_message = SharedString::from(format_close_confirm_message(tab_title));

    div()
        .id("close-confirm-backdrop")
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
                ws.cancel_close_confirmation(window, cx);
            }),
        )
        .child(
            div()
                .id("close-confirm-card")
                .w(px(412.0))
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
                        .gap(px(10.0))
                        .child(
                            div()
                                .w(px(28.0))
                                .h(px(28.0))
                                .rounded(px(14.0))
                                .border_1()
                                .border_color(palette.dirty_dot)
                                .bg(palette.tab_bar_bg)
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .text_size(px(14.0))
                                .text_color(palette.dirty_dot)
                                .child("!"),
                        )
                        .child(
                            div()
                                .text_size(px(16.0))
                                .text_color(palette.text_primary)
                                .child(CLOSE_CONFIRM_TITLE),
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
                                .child(CLOSE_CONFIRM_SUBTITLE),
                        ),
                )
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
                        .justify_end()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("close-confirm-cancel-button")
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
                                        ws.cancel_close_confirmation(window, cx);
                                    }),
                                )
                                .child("Cancel"),
                        )
                        .child(
                            div()
                                .id("close-confirm-discard-button")
                                .px(px(14.0))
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
                                        ws.confirm_discard_pending_tab(window, cx);
                                    }),
                                )
                                .child("Don't Save"),
                        )
                        .child(
                            div()
                                .id("close-confirm-save-button")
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
                                        ws.confirm_save_and_close_pending_tab(window, cx);
                                    }),
                                )
                                .child("Save"),
                        ),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::format_close_confirm_message;

    #[test]
    fn close_confirm_message_formats_and_truncates_long_titles() {
        assert_eq!(
            format_close_confirm_message("Untitled 1"),
            "Do you want to save changes to \"Untitled 1\" before closing?"
        );
        assert_eq!(
            format_close_confirm_message("   "),
            "Do you want to save changes to \"Untitled\" before closing?"
        );
        let long = "a".repeat(80);
        let msg = format_close_confirm_message(&long);
        assert!(msg.contains('…'));
        assert!(msg.len() < 120);
    }
}
