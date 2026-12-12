use gpui::{
    Context, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString,
    Styled, div, prelude::FluentBuilder, px,
};

use crate::theme::ThemePalette;
use crate::ui::mini_input::MiniTextInput;
use crate::ui::workspace::OxideWorkspace;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayMode {
    Find,
    Replace,
    GoToLine,
}

pub struct OverlayBarProps<'a> {
    pub mode: OverlayMode,
    pub find_input: &'a Entity<MiniTextInput>,
    pub replace_input: &'a Entity<MiniTextInput>,
    pub goto_input: &'a Entity<MiniTextInput>,
    pub case_sensitive: bool,
    pub match_count: usize,
    pub palette: ThemePalette,
}

pub fn render_overlay_bar(
    props: OverlayBarProps<'_>,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let OverlayBarProps {
        mode,
        find_input,
        replace_input,
        goto_input,
        case_sensitive,
        match_count,
        palette,
    } = props;
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .px(px(12.0))
        .py(px(7.0))
        .bg(palette.toolbar_bg)
        .border_b_1()
        .border_color(palette.border)
        .text_size(px(12.0))
        .text_color(palette.text_secondary)
        .when(mode == OverlayMode::GoToLine, |container| {
            container.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child("Go to Line:")
                    .child(div().w(px(140.0)).child(goto_input.clone()))
                    .child(bar_btn("Go", false, palette, cx.listener(|ws, _, window, cx| {
                        ws.execute_go_to_line(window, cx);
                    })))
                    .child(bar_btn("Close", false, palette, cx.listener(|ws, _, window, cx| {
                        ws.dismiss_overlay(window, cx);
                    }))),
            )
        })
        .when(mode != OverlayMode::GoToLine, |container| {
            let matches_label = SharedString::from(format!("{} matches", match_count));
            container
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(div().w(px(54.0)).child("Find"))
                        .child(div().w(px(220.0)).child(find_input.clone()))
                        .child(bar_btn(
                            "Aa",
                            case_sensitive,
                            palette,
                            cx.listener(|ws, _, window, cx| {
                                ws.toggle_find_case_sensitive(window, cx);
                            }),
                        ))
                        .child(bar_btn("Prev", false, palette, cx.listener(|ws, _, window, cx| {
                            ws.find_previous(window, cx);
                        })))
                        .child(bar_btn("Next", false, palette, cx.listener(|ws, _, window, cx| {
                            ws.find_next(window, cx);
                        })))
                        .child(
                            div()
                                .px(px(6.0))
                                .text_size(px(11.5))
                                .text_color(palette.text_muted)
                                .child(matches_label),
                        )
                        .when(mode == OverlayMode::Find, |row| {
                            row.child(bar_btn(
                                "Replace...",
                                false,
                                palette,
                                cx.listener(|ws, _, window, cx| {
                                    ws.open_overlay(OverlayMode::Replace, window, cx);
                                }),
                            ))
                        })
                        .child(bar_btn("×", false, palette, cx.listener(|ws, _, window, cx| {
                            ws.dismiss_overlay(window, cx);
                        }))),
                )
                .when(mode == OverlayMode::Replace, |col| {
                    col.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().w(px(54.0)).child("Replace"))
                            .child(div().w(px(220.0)).child(replace_input.clone()))
                            .child(bar_btn(
                                "Replace",
                                false,
                                palette,
                                cx.listener(|ws, _, window, cx| {
                                    ws.replace_next(window, cx);
                                }),
                            ))
                            .child(bar_btn(
                                "Replace All",
                                false,
                                palette,
                                cx.listener(|ws, _, window, cx| {
                                    ws.replace_all(window, cx);
                                }),
                            )),
                    )
                })
        })
}

fn bar_btn<F>(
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
        palette.elevated_bg
    };
    let fg = if active {
        palette.accent
    } else {
        palette.text_secondary
    };

    div()
        .id(SharedString::from(format!("find-bar-btn-{}", label)))
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(palette.border)
        .bg(bg)
        .text_color(fg)
        .cursor_pointer()
        .hover(move |s| {
            s.bg(palette.tab_hover_bg)
                .text_color(palette.text_primary)
        })
        .on_mouse_up(MouseButton::Left, on_click)
        .child(label)
}

