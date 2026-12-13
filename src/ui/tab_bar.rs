use gpui::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder, px,
};

use crate::storage::TabPosition;
use crate::theme::ThemePalette;
use crate::ui::mini_input::MiniTextInput;
use crate::ui::workspace::OxideWorkspace;

/// Main-axis width consumed by the horizontal `<` and `>` buttons plus their flex gaps.
pub const HORIZONTAL_SCROLL_BUTTONS_RESERVE_PX: f32 = 48.0;
/// Vertical scroll buttons live inside the existing header and consume no list height.
pub const VERTICAL_SCROLL_BUTTONS_RESERVE_PX: f32 = 0.0;

const OVERFLOW_SHOW_THRESHOLD_PX: f32 = 1.0;
const EDGE_EPSILON_PX: f32 = 0.5;
const HORIZONTAL_STEP_RATIO: f32 = 0.65;
const HORIZONTAL_STEP_MIN_PX: f32 = 140.0;
const HORIZONTAL_STEP_MAX_PX: f32 = 360.0;
const VERTICAL_STEP_RATIO: f32 = 0.65;
const VERTICAL_STEP_MIN_PX: f32 = 90.0;
const VERTICAL_STEP_MAX_PX: f32 = 240.0;

#[derive(Debug, Clone)]
pub struct TabSummary {
    pub index: usize,
    pub title: String,
    pub is_dirty: bool,
    pub is_active: bool,
    pub is_untitled: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TabScrollState {
    pub show_controls: bool,
    pub can_scroll_prev: bool,
    pub can_scroll_next: bool,
}

impl TabScrollState {
    /// Evaluates scroll button visibility and direction states from layout metrics.
    ///
    /// Uses a hysteresis deadband based on `buttons_reserve_px` so showing or hiding the
    /// scroll arrow buttons cannot oscillate when tab content sits near the viewport edge.
    pub fn evaluate(
        was_showing: bool,
        offset_px: f32,
        max_offset_px: f32,
        buttons_reserve_px: f32,
    ) -> Self {
        let max_offset = max_offset_px.max(0.0);
        let show_controls = if was_showing {
            let hide_threshold =
                (buttons_reserve_px - OVERFLOW_SHOW_THRESHOLD_PX).max(EDGE_EPSILON_PX);
            max_offset > hide_threshold
        } else {
            max_offset > OVERFLOW_SHOW_THRESHOLD_PX
        };

        Self {
            show_controls,
            can_scroll_prev: false,
            can_scroll_next: false,
        }
        .with_live_edges(offset_px, max_offset)
    }

    /// Recomputes arrow enabled states from live scroll offsets while keeping `show_controls`.
    pub fn with_live_edges(self, offset_px: f32, max_offset_px: f32) -> Self {
        let max_offset = max_offset_px.max(0.0);
        if !self.show_controls || max_offset <= EDGE_EPSILON_PX {
            return Self {
                show_controls: self.show_controls,
                can_scroll_prev: false,
                can_scroll_next: false,
            };
        }

        let clamped_offset = offset_px.clamp(-max_offset, 0.0);
        Self {
            show_controls: true,
            can_scroll_prev: clamped_offset < -EDGE_EPSILON_PX,
            can_scroll_next: clamped_offset > -(max_offset - EDGE_EPSILON_PX),
        }
    }
}

pub fn compute_horizontal_scroll_step(viewport_width_px: f32) -> f32 {
    if viewport_width_px <= 0.0 {
        return HORIZONTAL_STEP_MIN_PX;
    }
    (viewport_width_px * HORIZONTAL_STEP_RATIO)
        .clamp(HORIZONTAL_STEP_MIN_PX, HORIZONTAL_STEP_MAX_PX)
}

pub fn compute_vertical_scroll_step(viewport_height_px: f32) -> f32 {
    if viewport_height_px <= 0.0 {
        return VERTICAL_STEP_MIN_PX;
    }
    (viewport_height_px * VERTICAL_STEP_RATIO).clamp(VERTICAL_STEP_MIN_PX, VERTICAL_STEP_MAX_PX)
}

/// Computes the next clamped GPUI scroll offset (`<= 0.0`) after stepping by `step_px`.
/// Negative `direction` scrolls toward the start (`0.0`); positive `direction` scrolls toward `-max_offset_px`.
pub fn next_scroll_offset(
    current_offset_px: f32,
    max_offset_px: f32,
    direction: i8,
    step_px: f32,
) -> f32 {
    let max_offset = max_offset_px.max(0.0);
    let step = step_px.max(1.0);
    let current = current_offset_px.clamp(-max_offset, 0.0);
    let delta = if direction < 0 {
        step
    } else if direction > 0 {
        -step
    } else {
        0.0
    };
    (current + delta).clamp(-max_offset, 0.0)
}

pub fn render_horizontal_tabs(
    tabs: &[TabSummary],
    renaming_tab: Option<(usize, &Entity<MiniTextInput>)>,
    scroll_handle: &ScrollHandle,
    scroll_state: TabScrollState,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let items: Vec<AnyElement> = tabs
        .iter()
        .map(|tab| {
            let rename_input =
                renaming_tab.and_then(|(idx, input)| (idx == tab.index).then_some(input));
            render_horizontal_tab_item(tab, rename_input, palette, cx).into_any_element()
        })
        .collect();

    let weak_ws = cx.weak_entity();
    let tracked_handle = scroll_handle.clone();
    let rendered_state = scroll_state;

    div()
        .id("horizontal-tab-bar")
        .flex()
        .items_center()
        .h(px(34.0))
        .w_full()
        .overflow_hidden()
        .bg(palette.tab_bar_bg)
        .border_b_1()
        .border_color(palette.border)
        .px(px(6.0))
        .gap(px(2.0))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|ws, event: &MouseDownEvent, window, cx| {
                if event.click_count == 2 {
                    ws.create_new_tab(window, cx);
                } else {
                    ws.commit_rename_tab(window, cx);
                }
            }),
        )
        .when(scroll_state.show_controls, |bar| {
            bar.child(render_horizontal_scroll_button(
                "htab-scroll-left",
                "‹",
                -1,
                scroll_state.can_scroll_prev,
                palette,
                cx,
            ))
        })
        .child(
            div()
                .on_children_prepainted(move |_bounds, _window, cx| {
                    let next = TabScrollState::evaluate(
                        rendered_state.show_controls,
                        f32::from(tracked_handle.offset().x),
                        f32::from(tracked_handle.max_offset().x),
                        HORIZONTAL_SCROLL_BUTTONS_RESERVE_PX,
                    );
                    if next != rendered_state {
                        let weak = weak_ws.clone();
                        cx.defer(move |cx| {
                            let _ = weak.update(cx, |ws, cx| {
                                ws.sync_horizontal_tab_scroll_state(next, cx);
                            });
                        });
                    }
                })
                .id("horizontal-tab-strip")
                .flex()
                .items_center()
                .flex_shrink_1()
                .min_w(px(0.0))
                .h_full()
                .overflow_x_scroll()
                .track_scroll(scroll_handle)
                .gap(px(2.0))
                .children(items),
        )
        .when(scroll_state.show_controls, |bar| {
            bar.child(render_horizontal_scroll_button(
                "htab-scroll-right",
                "›",
                1,
                scroll_state.can_scroll_next,
                palette,
                cx,
            ))
        })
        .child(
            div()
                .id("htab-new-btn")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(26.0))
                .h(px(24.0))
                .rounded(px(4.0))
                .text_size(px(14.0))
                .text_color(palette.text_muted)
                .cursor_pointer()
                .hover(move |s| {
                    s.bg(palette.tab_hover_bg)
                        .text_color(palette.text_primary)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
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

fn render_horizontal_scroll_button(
    id: &'static str,
    glyph: &'static str,
    direction: i8,
    enabled: bool,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(22.0))
        .h(px(24.0))
        .rounded(px(4.0))
        .text_size(px(14.0))
        .text_color(if enabled {
            palette.text_secondary
        } else {
            palette.text_muted
        })
        .when(!enabled, |el| el.opacity(0.45))
        .when(enabled, |el| {
            el.cursor_pointer().hover(move |s| {
                s.bg(palette.tab_hover_bg)
                    .text_color(palette.text_primary)
            })
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, _, _window, cx| {
                cx.stop_propagation();
                if enabled {
                    ws.scroll_horizontal_tabs(direction, cx);
                }
            }),
        )
        .child(glyph)
}

fn render_horizontal_tab_item(
    tab: &TabSummary,
    rename_input: Option<&Entity<MiniTextInput>>,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let idx = tab.index;
    let is_active = tab.is_active;
    let is_untitled = tab.is_untitled;
    let is_renaming = rename_input.is_some();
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
        .flex_none()
        .items_center()
        .justify_between()
        .h(px(28.0))
        .min_w(if is_renaming { px(160.0) } else { px(110.0) })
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
            cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if is_renaming {
                    return;
                }
                if event.click_count == 2 && is_untitled {
                    ws.begin_rename_tab(idx, window, cx);
                } else {
                    ws.activate_tab(idx, window, cx);
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |ws, event: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                ws.open_tab_context_menu(idx, event.position, cx);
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
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap(px(6.0))
                .overflow_hidden()
                .when_some(tab.is_dirty.then_some(()), |el, _| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded(px(3.0))
                            .bg(palette.dirty_dot),
                    )
                })
                .when_some(rename_input, |el, input| {
                    el.child(div().flex_1().min_w(px(64.0)).child(input.clone()))
                })
                .when(!is_renaming, |el| {
                    el.child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .child(SharedString::from(tab.title.clone())),
                    )
                }),
        )
        .child(
            div()
                .id(SharedString::from(format!("htab-close-{}", idx)))
                .flex()
                .flex_shrink_0()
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
    renaming_tab: Option<(usize, &Entity<MiniTextInput>)>,
    side: TabPosition,
    scroll_handle: &ScrollHandle,
    scroll_state: TabScrollState,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let is_right = side == TabPosition::Right;
    let items: Vec<AnyElement> = tabs
        .iter()
        .map(|tab| {
            let rename_input =
                renaming_tab.and_then(|(idx, input)| (idx == tab.index).then_some(input));
            render_vertical_tab_item(tab, rename_input, is_right, palette, cx).into_any_element()
        })
        .collect();

    let weak_ws = cx.weak_entity();
    let tracked_handle = scroll_handle.clone();
    let rendered_state = scroll_state;

    div()
        .flex()
        .flex_col()
        .w(px(208.0))
        .h_full()
        .overflow_hidden()
        .bg(palette.tab_bar_bg)
        .when(!is_right, |el| el.border_r_1())
        .when(is_right, |el| el.border_l_1())
        .border_color(palette.border)
        .child(
            div()
                .flex()
                .flex_shrink_0()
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
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .when(scroll_state.show_controls, |actions| {
                            actions
                                .child(render_vertical_scroll_button(
                                    "vtab-scroll-up",
                                    "▲",
                                    -1,
                                    scroll_state.can_scroll_prev,
                                    palette,
                                    cx,
                                ))
                                .child(render_vertical_scroll_button(
                                    "vtab-scroll-down",
                                    "▼",
                                    1,
                                    scroll_state.can_scroll_next,
                                    palette,
                                    cx,
                                ))
                        })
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
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(|ws, _, window, cx| {
                                        ws.create_new_tab(window, cx);
                                    }),
                                )
                                .child("+"),
                        ),
                ),
        )
        .child(
            div()
                .on_children_prepainted(move |_bounds, _window, cx| {
                    let next = TabScrollState::evaluate(
                        rendered_state.show_controls,
                        f32::from(tracked_handle.offset().y),
                        f32::from(tracked_handle.max_offset().y),
                        VERTICAL_SCROLL_BUTTONS_RESERVE_PX,
                    );
                    if next != rendered_state {
                        let weak = weak_ws.clone();
                        cx.defer(move |cx| {
                            let _ = weak.update(cx, |ws, cx| {
                                ws.sync_vertical_tab_scroll_state(next, cx);
                            });
                        });
                    }
                })
                .id("vertical-tab-list")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .track_scroll(scroll_handle)
                .p(px(6.0))
                .gap(px(2.0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, event: &MouseDownEvent, window, cx| {
                        if event.click_count == 2 {
                            ws.create_new_tab(window, cx);
                        } else {
                            ws.commit_rename_tab(window, cx);
                        }
                    }),
                )
                .children(items),
        )
}

fn render_vertical_scroll_button(
    id: &'static str,
    glyph: &'static str,
    direction: i8,
    enabled: bool,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(20.0))
        .h(px(20.0))
        .rounded(px(4.0))
        .text_size(px(9.0))
        .text_color(if enabled {
            palette.text_secondary
        } else {
            palette.text_muted
        })
        .when(!enabled, |el| el.opacity(0.45))
        .when(enabled, |el| {
            el.cursor_pointer().hover(move |s| {
                s.bg(palette.tab_hover_bg)
                    .text_color(palette.text_primary)
            })
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, _, _window, cx| {
                cx.stop_propagation();
                if enabled {
                    ws.scroll_vertical_tabs(direction, cx);
                }
            }),
        )
        .child(glyph)
}

fn render_vertical_tab_item(
    tab: &TabSummary,
    rename_input: Option<&Entity<MiniTextInput>>,
    is_right: bool,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let idx = tab.index;
    let is_active = tab.is_active;
    let is_untitled = tab.is_untitled;
    let is_renaming = rename_input.is_some();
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
        .flex_shrink_0()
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
            cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if is_renaming {
                    return;
                }
                if event.click_count == 2 && is_untitled {
                    ws.begin_rename_tab(idx, window, cx);
                } else {
                    ws.activate_tab(idx, window, cx);
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |ws, event: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                ws.open_tab_context_menu(idx, event.position, cx);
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
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap(px(7.0))
                .overflow_hidden()
                .when_some(tab.is_dirty.then_some(()), |el, _| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded(px(3.0))
                            .bg(palette.dirty_dot),
                    )
                })
                .when_some(rename_input, |el, input| {
                    el.child(div().flex_1().min_w(px(64.0)).child(input.clone()))
                })
                .when(!is_renaming, |el| {
                    el.child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .child(SharedString::from(tab.title.clone())),
                    )
                }),
        )
        .child(
            div()
                .id(SharedString::from(format!("vtab-close-{}", idx)))
                .flex()
                .flex_shrink_0()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_scroll_controls_show_on_overflow_without_oscillating() {
        let reserve = HORIZONTAL_SCROLL_BUTTONS_RESERVE_PX;

        // Content fits: controls remain hidden.
        let hidden = TabScrollState::evaluate(false, 0.0, 0.0, reserve);
        assert!(!hidden.show_controls);
        assert!(!hidden.can_scroll_prev);
        assert!(!hidden.can_scroll_next);

        // Content exceeds viewport by 2px: controls appear.
        let shown = TabScrollState::evaluate(false, 0.0, 2.0, reserve);
        assert!(shown.show_controls);
        assert!(!shown.can_scroll_prev);
        assert!(shown.can_scroll_next);

        // Once shown, the buttons shrink the viewport by `reserve`, so max_offset becomes `reserve + 2`.
        // Re-evaluating must remain stable (no oscillation back to hidden).
        let stable_shown = TabScrollState::evaluate(true, 0.0, reserve + 2.0, reserve);
        assert!(stable_shown.show_controls);
        assert!(stable_shown.can_scroll_next);

        // When tabs close so content fits with 2px to spare, max_offset drops to `reserve - 2`.
        // Re-evaluating hides controls cleanly.
        let hides_cleanly = TabScrollState::evaluate(true, 0.0, reserve - 2.0, reserve);
        assert!(!hides_cleanly.show_controls);
        assert!(!hides_cleanly.can_scroll_prev);
        assert!(!hides_cleanly.can_scroll_next);

        // Once hidden again, max_offset is 0 and stays hidden.
        let stable_hidden = TabScrollState::evaluate(false, 0.0, 0.0, reserve);
        assert!(!stable_hidden.show_controls);
    }

    #[test]
    fn vertical_scroll_controls_track_edges_accurately() {
        let at_top = TabScrollState::evaluate(false, 0.0, 120.0, VERTICAL_SCROLL_BUTTONS_RESERVE_PX);
        assert!(at_top.show_controls);
        assert!(!at_top.can_scroll_prev);
        assert!(at_top.can_scroll_next);

        let middle =
            TabScrollState::evaluate(true, -60.0, 120.0, VERTICAL_SCROLL_BUTTONS_RESERVE_PX);
        assert!(middle.show_controls);
        assert!(middle.can_scroll_prev);
        assert!(middle.can_scroll_next);

        let at_bottom =
            TabScrollState::evaluate(true, -120.0, 120.0, VERTICAL_SCROLL_BUTTONS_RESERVE_PX);
        assert!(at_bottom.show_controls);
        assert!(at_bottom.can_scroll_prev);
        assert!(!at_bottom.can_scroll_next);
    }

    #[test]
    fn scroll_steps_and_offsets_clamp_to_valid_bounds() {
        assert_eq!(compute_horizontal_scroll_step(0.0), HORIZONTAL_STEP_MIN_PX);
        assert_eq!(compute_horizontal_scroll_step(100.0), HORIZONTAL_STEP_MIN_PX);
        assert_eq!(compute_horizontal_scroll_step(400.0), 260.0);
        assert_eq!(compute_horizontal_scroll_step(2000.0), HORIZONTAL_STEP_MAX_PX);

        assert_eq!(compute_vertical_scroll_step(0.0), VERTICAL_STEP_MIN_PX);
        assert_eq!(compute_vertical_scroll_step(200.0), 130.0);
        assert_eq!(compute_vertical_scroll_step(1000.0), VERTICAL_STEP_MAX_PX);

        // Forward (+1) moves offset more negative, clamped to -max_offset.
        assert_eq!(next_scroll_offset(0.0, 300.0, 1, 180.0), -180.0);
        assert_eq!(next_scroll_offset(-180.0, 300.0, 1, 180.0), -300.0);

        // Backward (-1) moves offset back toward 0.0, clamped to 0.0.
        assert_eq!(next_scroll_offset(-300.0, 300.0, -1, 180.0), -120.0);
        assert_eq!(next_scroll_offset(-120.0, 300.0, -1, 180.0), 0.0);
    }
}

