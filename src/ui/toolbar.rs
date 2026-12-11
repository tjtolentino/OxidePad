use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Styled, div, px, svg,
};

const NOTEPAD_GLYPH_SVG: &[u8] = include_bytes!("../../assets/oxidepad_glyph.svg");

use crate::storage::{AppSettings, TabOrientation};
use crate::theme::{ThemeMode, ThemePalette};
use crate::ui::workspace::OxideWorkspace;

pub fn render_toolbar(
    settings: &AppSettings,
    palette: ThemePalette,
    is_active_dirty: bool,
    find_open: bool,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let tab_mode_label = match settings.tab_orientation {
        TabOrientation::Horizontal => "Tabs: Top",
        TabOrientation::Vertical => "Tabs: Side",
    };
    let theme_label = match settings.theme {
        ThemeMode::Dark => "Theme: Dark",
        ThemeMode::Light => "Theme: Light",
    };

    div()
        .flex()
        .items_center()
        .justify_between()
        .h(px(36.0))
        .px(px(10.0))
        .bg(palette.toolbar_bg)
        .border_b_1()
        .border_color(palette.border_subtle)
        .text_size(px(12.0))
        .text_color(palette.text_secondary)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .px(px(4.0))
                        .mr(px(2.0))
                        .child(
                            svg()
                                .data(NOTEPAD_GLYPH_SVG)
                                .size(px(15.0))
                                .text_color(palette.accent),
                        ),
                )
                .child(toolbar_btn("New", false, palette, cx.listener(|ws, _, window, cx| {
                    ws.create_new_tab(window, cx);
                })))
                .child(toolbar_btn("Open", false, palette, cx.listener(|ws, _, window, cx| {
                    ws.open_file_dialog(window, cx);
                })))
                .child(toolbar_btn(
                    "Save",
                    is_active_dirty,
                    palette,
                    cx.listener(|ws, _, window, cx| {
                        ws.save_active_tab(false, window, cx);
                    }),
                ))
                .child(toolbar_btn(
                    "Find",
                    find_open,
                    palette,
                    cx.listener(|ws, _, window, cx| {
                        ws.toggle_find_bar(window, cx);
                    }),
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(toolbar_btn(
                    "Wrap",
                    settings.word_wrap,
                    palette,
                    cx.listener(|ws, _, window, cx| {
                        ws.toggle_word_wrap(window, cx);
                    }),
                ))
                .child(toolbar_btn(
                    tab_mode_label,
                    settings.tab_orientation == TabOrientation::Vertical,
                    palette,
                    cx.listener(|ws, _, window, cx| {
                        ws.toggle_tab_orientation(window, cx);
                    }),
                ))
                .child(toolbar_btn(
                    theme_label,
                    false,
                    palette,
                    cx.listener(|ws, _, window, cx| {
                        ws.toggle_theme(window, cx);
                    }),
                )),
        )
}

fn toolbar_btn<F>(
    label: &'static str,
    active: bool,
    palette: ThemePalette,
    on_click: F,
) -> impl IntoElement
where
    F: Fn(&gpui::MouseUpEvent, &mut gpui::Window, &mut gpui::App) + 'static,
{
    let bg = if active {
        palette.accent_soft
    } else {
        gpui::transparent_black().into()
    };
    let fg = if active {
        palette.accent
    } else {
        palette.text_secondary
    };

    div()
        .px(px(8.0))
        .py(px(4.0))
        .rounded(px(4.0))
        .bg(bg)
        .text_color(fg)
        .hover(move |style| {
            style
                .bg(if active {
                    palette.accent_soft
                } else {
                    palette.tab_hover_bg
                })
                .text_color(palette.text_primary)
                .cursor_pointer()
        })
        .on_mouse_up(MouseButton::Left, on_click)
        .child(label)
}

