use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

use crate::storage::TabPosition;
use crate::theme::ThemePalette;
use crate::ui::workspace::OxideWorkspace;

#[derive(Debug, Clone)]
pub struct TabSummary {
    pub index: usize,
    pub title: String,
    pub is_dirty: bool,
    pub is_active: bool,
}

pub fn render_horizontal_tabs(
    tabs: &[TabSummary],
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let items: Vec<AnyElement> = tabs
        .iter()
        .map(|tab| render_horizontal_tab_item(tab, palette, cx).into_any_element())
        .collect();

    div()
        .id("horizontal-tab-strip")
        .flex()
        .items_center()
        .h(px(34.0))
        .w_full()
        .overflow_scroll()
        .bg(palette.tab_bar_bg)
        .border_b_1()
        .border_color(palette.border)
        .px(px(6.0))
        .gap(px(2.0))
        .children(items)
        .child(
            div()
                .id("htab-new-btn")
                .flex()
                .items_center()
                .justify_center()
                .w(px(26.0))
                .h(px(24.0))
                .ml(px(2.0))
                .rounded(px(4.0))
                .text_size(px(14.0))
                .text_color(palette.text_muted)
                .cursor_pointer()
                .hover(move |s| {
                    s.bg(palette.tab_hover_bg)
                        .text_color(palette.text_primary)
                })
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|ws, _, window, cx| {
                        ws.create_new_tab(window, cx);
                    }),
                )
                .child("+"),
        )
}

fn render_horizontal_tab_item(
    tab: &TabSummary,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let idx = tab.index;
    let is_active = tab.is_active;
    let bg = if is_active {
        palette.tab_active_bg
    } else {
        palette.tab_bar_bg
    };
    let text_color = if is_active {
        palette.text_primary
    } else {
        palette.text_secondary
    };
    let top_accent = if is_active {
        palette.accent
    } else {
        gpui::transparent_black().into()
    };

    div()
        .id(SharedString::from(format!("htab-{}", idx)))
        .flex()
        .items_center()
        .justify_between()
        .h(px(28.0))
        .min_w(px(110.0))
        .max_w(px(210.0))
        .px(px(10.0))
        .rounded(px(5.0))
        .bg(bg)
        .border_t_2()
        .border_color(top_accent)
        .text_size(px(12.0))
        .text_color(text_color)
        .cursor_pointer()
        .hover(move |s| {
            s.bg(if is_active {
                palette.tab_active_bg
            } else {
                palette.tab_hover_bg
            })
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, _, window, cx| {
                ws.activate_tab(idx, window, cx);
            }),
        )
        .on_mouse_up(
            MouseButton::Middle,
            cx.listener(move |ws, _, window, cx| {
                ws.close_tab_at(idx, window, cx);
            }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .overflow_hidden()
                .when_some(tab.is_dirty.then_some(()), |el, _| {
                    el.child(
                        div()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded(px(3.0))
                            .bg(palette.dirty_dot),
                    )
                })
                .child(SharedString::from(tab.title.clone())),
        )
        .child(
            div()
                .id(SharedString::from(format!("htab-close-{}", idx)))
                .flex()
                .items_center()
                .justify_center()
                .w(px(18.0))
                .h(px(18.0))
                .ml(px(6.0))
                .rounded(px(3.0))
                .text_size(px(12.0))
                .text_color(palette.text_muted)
                .cursor_pointer()
                .hover(move |s| {
                    s.bg(palette.border)
                        .text_color(palette.text_primary)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |ws, _, window, cx| {
                        cx.stop_propagation();
                        ws.close_tab_at(idx, window, cx);
                    }),
                )
                .child("×"),
        )
}

pub fn render_vertical_tabs(
    tabs: &[TabSummary],
    side: TabPosition,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let is_right = side == TabPosition::Right;
    let items: Vec<AnyElement> = tabs
        .iter()
        .map(|tab| render_vertical_tab_item(tab, is_right, palette, cx).into_any_element())
        .collect();

    div()
        .flex()
        .flex_col()
        .w(px(208.0))
        .h_full()
        .bg(palette.tab_bar_bg)
        .when(!is_right, |el| el.border_r_1())
        .when(is_right, |el| el.border_l_1())
        .border_color(palette.border)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .h(px(32.0))
                .px(px(12.0))
                .border_b_1()
                .border_color(palette.border_subtle)
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child("OPEN TABS")
                .child(
                    div()
                        .id("vtab-new-btn")
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .text_size(px(13.0))
                        .text_color(palette.text_secondary)
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(palette.tab_hover_bg)
                                .text_color(palette.text_primary)
                        })
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|ws, _, window, cx| {
                                ws.create_new_tab(window, cx);
                            }),
                        )
                        .child("+"),
                ),
        )
        .child(
            div()
                .id("vertical-tab-list")
                .flex()
                .flex_col()
                .flex_1()
                .overflow_scroll()
                .p(px(6.0))
                .gap(px(2.0))
                .children(items),
        )
}

fn render_vertical_tab_item(
    tab: &TabSummary,
    is_right: bool,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let idx = tab.index;
    let is_active = tab.is_active;
    let bg = if is_active {
        palette.tab_active_bg
    } else {
        gpui::transparent_black().into()
    };
    let text_color = if is_active {
        palette.text_primary
    } else {
        palette.text_secondary
    };
    let side_accent = if is_active {
        palette.accent
    } else {
        gpui::transparent_black().into()
    };

    div()
        .id(SharedString::from(format!("vtab-{}", idx)))
        .flex()
        .items_center()
        .justify_between()
        .h(px(30.0))
        .w_full()
        .px(px(10.0))
        .rounded(px(5.0))
        .bg(bg)
        .when(!is_right, |el| el.border_l_2())
        .when(is_right, |el| el.border_r_2())
        .border_color(side_accent)
        .text_size(px(12.0))
        .text_color(text_color)
        .cursor_pointer()
        .hover(move |s| {
            s.bg(if is_active {
                palette.tab_active_bg
            } else {
                palette.tab_hover_bg
            })
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, _, window, cx| {
                ws.activate_tab(idx, window, cx);
            }),
        )
        .on_mouse_up(
            MouseButton::Middle,
            cx.listener(move |ws, _, window, cx| {
                ws.close_tab_at(idx, window, cx);
            }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.0))
                .overflow_hidden()
                .when_some(tab.is_dirty.then_some(()), |el, _| {
                    el.child(
                        div()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded(px(3.0))
                            .bg(palette.dirty_dot),
                    )
                })
                .child(SharedString::from(tab.title.clone())),
        )
        .child(
            div()
                .id(SharedString::from(format!("vtab-close-{}", idx)))
                .flex()
                .items_center()
                .justify_center()
                .w(px(18.0))
                .h(px(18.0))
                .rounded(px(3.0))
                .text_size(px(12.0))
                .text_color(palette.text_muted)
                .cursor_pointer()
                .hover(move |s| {
                    s.bg(palette.border)
                        .text_color(palette.text_primary)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |ws, _, window, cx| {
                        cx.stop_propagation();
                        ws.close_tab_at(idx, window, cx);
                    }),
                )
                .child("×"),
        )
}

