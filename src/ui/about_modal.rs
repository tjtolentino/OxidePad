use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString, Styled,
    div, px, rgba, svg,
};

use crate::theme::ThemePalette;
use crate::ui::workspace::OxideWorkspace;

const NOTEPAD_GLYPH_SVG: &[u8] = include_bytes!("../../assets/oxidepad_glyph.svg");

pub const APP_NAME: &str = "OxidePad";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_CREDITS: &str = "Created by Ozom + AI";
pub const GITHUB_REPO_URL: &str = "https://github.com/tjtolentino/OxidePad";

pub fn render_about_modal(
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let version_label = SharedString::from(format!("Version {}", APP_VERSION));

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
                .w(px(372.0))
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
                .child(
                    div()
                        .w_full()
                        .h(px(1.0))
                        .my(px(4.0))
                        .bg(palette.border_subtle),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(palette.text_primary)
                        .child(APP_CREDITS),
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
                        .id("about-close-button")
                        .mt(px(6.0))
                        .px(px(22.0))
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
        )
}
