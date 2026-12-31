use gpui::{
    AnyElement, AppContext, Context, DragMoveEvent, Entity, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use crate::storage::TabPosition;
use crate::theme::ThemePalette;
use crate::ui::mini_input::MiniTextInput;
use crate::ui::workspace::OxideWorkspace;

/// Main-axis width consumed by the horizontal `<` and `>` buttons plus their flex gaps.
pub const HORIZONTAL_SCROLL_BUTTONS_RESERVE_PX: f32 = 48.0;
/// Vertical scroll buttons live inside the existing header and consume no list height.
pub const VERTICAL_SCROLL_BUTTONS_RESERVE_PX: f32 = 0.0;
/// Edge hot-zone inside a scrollable tab strip that gently auto-scrolls during tab drags.
pub const DRAG_AUTOSCROLL_EDGE_PX: f32 = 28.0;
/// Per-move scroll nudge in pixels when dragging a tab near an overflowing strip edge.
pub const DRAG_AUTOSCROLL_STEP_PX: f32 = 10.0;

const OVERFLOW_SHOW_THRESHOLD_PX: f32 = 1.0;
const EDGE_EPSILON_PX: f32 = 0.5;
const HORIZONTAL_STEP_RATIO: f32 = 0.65;
const HORIZONTAL_STEP_MIN_PX: f32 = 140.0;
const HORIZONTAL_STEP_MAX_PX: f32 = 360.0;
const VERTICAL_STEP_RATIO: f32 = 0.65;
const VERTICAL_STEP_MIN_PX: f32 = 90.0;
const VERTICAL_STEP_MAX_PX: f32 = 240.0;
const VERTICAL_LIST_PADDING_PX: f32 = 6.0;
const VERTICAL_TAB_HEIGHT_PX: f32 = 30.0;
const VERTICAL_TAB_GAP_PX: f32 = 2.0;

#[derive(Debug, Clone)]
pub struct TabSummary {
    pub index: usize,
    pub doc_id: String,
    pub title: String,
    pub is_dirty: bool,
    pub is_loading: bool,
    pub is_active: bool,
    pub is_untitled: bool,
}

/// Payload carried by GPUI while the user drags a tab to reorder it.
#[derive(Debug, Clone)]
pub struct DraggedTab {
    pub doc_id: String,
    pub title: String,
    pub is_dirty: bool,
}

/// Compact floating preview rendered under the cursor during a tab drag gesture.
struct DraggedTabPreview {
    title: String,
    is_dirty: bool,
    palette: ThemePalette,
}

impl Render for DraggedTabPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(28.0))
            .max_w(px(200.0))
            .px(px(10.0))
            .rounded(px(5.0))
            .bg(self.palette.elevated_bg)
            .border_1()
            .border_color(self.palette.accent)
            .text_size(px(12.0))
            .text_color(self.palette.text_primary)
            .opacity(0.92)
            .when(self.is_dirty, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded(px(3.0))
                        .bg(self.palette.dirty_dot),
                )
            })
            .child(
                div()
                    .truncate()
                    .child(SharedString::from(self.title.clone())),
            )
    }
}

/// Which side of a hovered tab receives the dragged tab on drop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropSide {
    Before,
    After,
}

/// Visual and logical drop anchor over a specific tab edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabDropTarget {
    pub tab_index: usize,
    pub side: DropSide,
}

/// Active tab-drag tracking state stored on `OxideWorkspace`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabDragState {
    pub dragged_doc_id: String,
    pub target: Option<TabDropTarget>,
}

/// Resolves whether `pointer_px` lies in the first half (`Before`) or second half (`After`)
/// of an element spanning `[start_px, start_px + size_px]` along the active tab axis.
pub fn drop_side_for_axis(pointer_px: f32, start_px: f32, size_px: f32) -> DropSide {
    let midpoint = start_px + (size_px.max(0.0) * 0.5);
    if pointer_px < midpoint {
        DropSide::Before
    } else {
        DropSide::After
    }
}

/// Converts a hovered tab edge into a gap insertion index in `0..=tab_count`.
pub fn insert_index_for_target(target: TabDropTarget, tab_count: usize) -> usize {
    if tab_count == 0 {
        return 0;
    }
    let clamped = target.tab_index.min(tab_count - 1);
    match target.side {
        DropSide::Before => clamped,
        DropSide::After => clamped + 1,
    }
}

/// Computes the final destination index after removing `from_index` and inserting at `insert_index`.
/// Returns `None` when the drop would leave the tab in its current position or indices are invalid.
pub fn target_index_after_removal(
    from_index: usize,
    insert_index: usize,
    tab_count: usize,
) -> Option<usize> {
    if tab_count <= 1 || from_index >= tab_count || insert_index > tab_count {
        return None;
    }
    if insert_index == from_index || insert_index == from_index + 1 {
        return None;
    }
    Some(if insert_index > from_index {
        insert_index - 1
    } else {
        insert_index
    })
}

/// Returns the drop target to highlight only when dropping there would actually change tab order.
pub fn effective_drop_indicator(
    drag_state: Option<&TabDragState>,
    tabs: &[TabSummary],
) -> Option<TabDropTarget> {
    let state = drag_state?;
    let target = state.target?;
    let from_index = tabs
        .iter()
        .position(|tab| tab.doc_id == state.dragged_doc_id)?;
    let insert_index = insert_index_for_target(target, tabs.len());
    target_index_after_removal(from_index, insert_index, tabs.len()).map(|_| target)
}

/// Returns `-1` to scroll toward the start, `+1` to scroll toward the end, or `0` when the
/// pointer is outside the edge auto-scroll hot-zones of a scrollable tab viewport.
pub fn drag_autoscroll_direction(
    pointer_px: f32,
    viewport_start_px: f32,
    viewport_size_px: f32,
) -> i8 {
    if viewport_size_px <= 1.0 {
        return 0;
    }
    let edge = (viewport_size_px * 0.2).min(DRAG_AUTOSCROLL_EDGE_PX);
    let viewport_end_px = viewport_start_px + viewport_size_px;
    if pointer_px < viewport_start_px + edge {
        -1
    } else if pointer_px > viewport_end_px - edge {
        1
    } else {
        0
    }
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

pub struct TabBarProps<'a> {
    pub tabs: &'a [TabSummary],
    pub renaming_tab: Option<(usize, &'a Entity<MiniTextInput>)>,
    pub drag_state: Option<&'a TabDragState>,
    pub scroll_handle: &'a ScrollHandle,
    pub scroll_state: TabScrollState,
    pub palette: ThemePalette,
}

struct TabItemRenderState<'a> {
    can_drag: bool,
    rename_input: Option<&'a Entity<MiniTextInput>>,
    is_being_dragged: bool,
    drop_indicator: Option<DropSide>,
}

pub fn render_horizontal_tabs(
    props: TabBarProps<'_>,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let TabBarProps {
        tabs,
        renaming_tab,
        drag_state,
        scroll_handle,
        scroll_state,
        palette,
    } = props;
    let tab_count = tabs.len();
    let active_indicator = effective_drop_indicator(drag_state, tabs);
    let dragged_doc_id = drag_state.map(|state| state.dragged_doc_id.as_str());

    let items: Vec<AnyElement> = tabs
        .iter()
        .map(|tab| {
            let state = TabItemRenderState {
                can_drag: tab_count > 1,
                rename_input: renaming_tab
                    .and_then(|(idx, input)| (idx == tab.index).then_some(input)),
                is_being_dragged: dragged_doc_id == Some(tab.doc_id.as_str()),
                drop_indicator: active_indicator
                    .filter(|target| target.tab_index == tab.index)
                    .map(|target| target.side),
            };
            render_horizontal_tab_item(tab, state, palette, cx).into_any_element()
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
        .on_drag_move(
            cx.listener(|ws, event: &DragMoveEvent<DraggedTab>, _window, cx| {
                let dragged_id = event.drag(cx).doc_id.clone();
                let pos = event.event.position;
                if !event.bounds.contains(&pos) {
                    ws.clear_tab_drag_target(&dragged_id, cx);
                    return;
                }
                let tab_count = ws.tab_count(cx);
                if tab_count <= 1 {
                    ws.clear_tab_drag_target(&dragged_id, cx);
                    return;
                }
                let strip_bounds = ws.horizontal_tab_scroll_bounds();
                if pos.x < strip_bounds.left() {
                    ws.nudge_horizontal_tab_scroll(-1, cx);
                    ws.set_tab_drag_target(
                        &dragged_id,
                        TabDropTarget {
                            tab_index: 0,
                            side: DropSide::Before,
                        },
                        cx,
                    );
                } else if pos.x >= strip_bounds.right() {
                    ws.nudge_horizontal_tab_scroll(1, cx);
                    ws.set_tab_drag_target(
                        &dragged_id,
                        TabDropTarget {
                            tab_index: tab_count - 1,
                            side: DropSide::After,
                        },
                        cx,
                    );
                } else {
                    let dir = drag_autoscroll_direction(
                        f32::from(pos.x),
                        f32::from(strip_bounds.left()),
                        f32::from(strip_bounds.size.width),
                    );
                    if dir != 0 {
                        ws.nudge_horizontal_tab_scroll(dir, cx);
                    }
                }
            }),
        )
        .on_drop(cx.listener(|ws, dragged: &DraggedTab, window, cx| {
            ws.finish_tab_drag_drop(&dragged.doc_id, window, cx);
        }))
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
                        // Let an active tab drag bubble up to `horizontal-tab-bar`'s drop handler.
                        if cx.has_active_drag() {
                            return;
                        }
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
    state: TabItemRenderState<'_>,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let TabItemRenderState {
        can_drag,
        rename_input,
        is_being_dragged,
        drop_indicator,
    } = state;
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
        .id(SharedString::from(format!("htab-{}", tab.doc_id)))
        .relative()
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
        .when(is_being_dragged, |el| el.opacity(0.45))
        .hover(move |s| {
            s.bg(if is_active {
                palette.tab_active_bg
            } else {
                palette.tab_hover_bg
            })
        })
        .when(!is_renaming && can_drag, |el| {
            let drag_payload = DraggedTab {
                doc_id: tab.doc_id.clone(),
                title: tab.title.clone(),
                is_dirty: tab.is_dirty,
            };
            el.on_drag(drag_payload, move |dragged, _offset, _window, cx| {
                let title = dragged.title.clone();
                let is_dirty = dragged.is_dirty;
                cx.new(move |_| DraggedTabPreview {
                    title,
                    is_dirty,
                    palette,
                })
            })
        })
        .on_drag_move(
            cx.listener(move |ws, event: &DragMoveEvent<DraggedTab>, _window, cx| {
                let pos = event.event.position;
                let strip_bounds = ws.horizontal_tab_scroll_bounds();
                if !strip_bounds.contains(&pos) {
                    return;
                }
                if pos.x >= event.bounds.left() && pos.x <= event.bounds.right() {
                    let dragged_id = event.drag(cx).doc_id.clone();
                    let side = drop_side_for_axis(
                        f32::from(pos.x),
                        f32::from(event.bounds.left()),
                        f32::from(event.bounds.size.width),
                    );
                    ws.set_tab_drag_target(
                        &dragged_id,
                        TabDropTarget {
                            tab_index: idx,
                            side,
                        },
                        cx,
                    );
                }
            }),
        )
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
                if cx.has_active_drag() {
                    return;
                }
                ws.close_tab_at(idx, window, cx);
            }),
        )
        .when(drop_indicator == Some(DropSide::Before), |el| {
            el.child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(3.0))
                    .bottom(px(3.0))
                    .w(px(2.0))
                    .rounded(px(1.0))
                    .bg(palette.accent),
            )
        })
        .when(drop_indicator == Some(DropSide::After), |el| {
            el.child(
                div()
                    .absolute()
                    .right(px(0.0))
                    .top(px(3.0))
                    .bottom(px(3.0))
                    .w(px(2.0))
                    .rounded(px(1.0))
                    .bg(palette.accent),
            )
        })
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap(px(6.0))
                .overflow_hidden()
                .when(tab.is_loading, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded(px(3.0))
                            .bg(palette.accent),
                    )
                })
                .when(!tab.is_loading && tab.is_dirty, |el| {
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
                .id(SharedString::from(format!("htab-close-{}", tab.doc_id)))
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
                        // Never close a tab when releasing a dragged tab over its close button.
                        if cx.has_active_drag() {
                            return;
                        }
                        cx.stop_propagation();
                        ws.close_tab_at(idx, window, cx);
                    }),
                )
                .child("×"),
        )
}

pub fn render_vertical_tabs(
    props: TabBarProps<'_>,
    side: TabPosition,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let TabBarProps {
        tabs,
        renaming_tab,
        drag_state,
        scroll_handle,
        scroll_state,
        palette,
    } = props;
    let is_right = side == TabPosition::Right;
    let tab_count = tabs.len();
    let active_indicator = effective_drop_indicator(drag_state, tabs);
    let dragged_doc_id = drag_state.map(|state| state.dragged_doc_id.as_str());

    let items: Vec<AnyElement> = tabs
        .iter()
        .map(|tab| {
            let state = TabItemRenderState {
                can_drag: tab_count > 1,
                rename_input: renaming_tab
                    .and_then(|(idx, input)| (idx == tab.index).then_some(input)),
                is_being_dragged: dragged_doc_id == Some(tab.doc_id.as_str()),
                drop_indicator: active_indicator
                    .filter(|target| target.tab_index == tab.index)
                    .map(|target| target.side),
            };
            render_vertical_tab_item(tab, state, is_right, palette, cx).into_any_element()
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
                                        if cx.has_active_drag() {
                                            return;
                                        }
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
                .p(px(VERTICAL_LIST_PADDING_PX))
                .gap(px(VERTICAL_TAB_GAP_PX))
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
                .on_drag_move(
                    cx.listener(|ws, event: &DragMoveEvent<DraggedTab>, _window, cx| {
                        let dragged_id = event.drag(cx).doc_id.clone();
                        let pos = event.event.position;
                        if !event.bounds.contains(&pos) {
                            ws.clear_tab_drag_target(&dragged_id, cx);
                            return;
                        }
                        let tab_count = ws.tab_count(cx);
                        if tab_count <= 1 {
                            ws.clear_tab_drag_target(&dragged_id, cx);
                            return;
                        }
                        let dir = drag_autoscroll_direction(
                            f32::from(pos.y),
                            f32::from(event.bounds.top()),
                            f32::from(event.bounds.size.height),
                        );
                        if dir != 0 {
                            ws.nudge_vertical_tab_scroll(dir, cx);
                        }
                        let offset_y = ws.vertical_tab_scroll_offset_y();
                        let content_top =
                            f32::from(event.bounds.top()) + VERTICAL_LIST_PADDING_PX + offset_y;
                        let total_tabs_height = (tab_count as f32) * VERTICAL_TAB_HEIGHT_PX
                            + (tab_count.saturating_sub(1) as f32) * VERTICAL_TAB_GAP_PX;
                        let content_bottom = content_top + total_tabs_height;
                        let pointer_y = f32::from(pos.y);
                        if pointer_y < content_top {
                            ws.set_tab_drag_target(
                                &dragged_id,
                                TabDropTarget {
                                    tab_index: 0,
                                    side: DropSide::Before,
                                },
                                cx,
                            );
                        } else if pointer_y >= content_bottom {
                            ws.set_tab_drag_target(
                                &dragged_id,
                                TabDropTarget {
                                    tab_index: tab_count - 1,
                                    side: DropSide::After,
                                },
                                cx,
                            );
                        }
                    }),
                )
                .on_drop(cx.listener(|ws, dragged: &DraggedTab, window, cx| {
                    ws.finish_tab_drag_drop(&dragged.doc_id, window, cx);
                }))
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
    state: TabItemRenderState<'_>,
    is_right: bool,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let TabItemRenderState {
        can_drag,
        rename_input,
        is_being_dragged,
        drop_indicator,
    } = state;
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
        .id(SharedString::from(format!("vtab-{}", tab.doc_id)))
        .relative()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .h(px(VERTICAL_TAB_HEIGHT_PX))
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
        .when(is_being_dragged, |el| el.opacity(0.45))
        .hover(move |s| {
            s.bg(if is_active {
                palette.tab_active_bg
            } else {
                palette.tab_hover_bg
            })
        })
        .when(!is_renaming && can_drag, |el| {
            let drag_payload = DraggedTab {
                doc_id: tab.doc_id.clone(),
                title: tab.title.clone(),
                is_dirty: tab.is_dirty,
            };
            el.on_drag(drag_payload, move |dragged, _offset, _window, cx| {
                let title = dragged.title.clone();
                let is_dirty = dragged.is_dirty;
                cx.new(move |_| DraggedTabPreview {
                    title,
                    is_dirty,
                    palette,
                })
            })
        })
        .on_drag_move(
            cx.listener(move |ws, event: &DragMoveEvent<DraggedTab>, _window, cx| {
                let pos = event.event.position;
                let list_bounds = ws.vertical_tab_scroll_bounds();
                if !list_bounds.contains(&pos) {
                    return;
                }
                if pos.y >= event.bounds.top() && pos.y <= event.bounds.bottom() {
                    let dragged_id = event.drag(cx).doc_id.clone();
                    let side = drop_side_for_axis(
                        f32::from(pos.y),
                        f32::from(event.bounds.top()),
                        f32::from(event.bounds.size.height),
                    );
                    ws.set_tab_drag_target(
                        &dragged_id,
                        TabDropTarget {
                            tab_index: idx,
                            side,
                        },
                        cx,
                    );
                }
            }),
        )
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
                if cx.has_active_drag() {
                    return;
                }
                ws.close_tab_at(idx, window, cx);
            }),
        )
        .when(drop_indicator == Some(DropSide::Before), |el| {
            el.child(
                div()
                    .absolute()
                    .top(px(0.0))
                    .left(px(6.0))
                    .right(px(6.0))
                    .h(px(2.0))
                    .rounded(px(1.0))
                    .bg(palette.accent),
            )
        })
        .when(drop_indicator == Some(DropSide::After), |el| {
            el.child(
                div()
                    .absolute()
                    .bottom(px(0.0))
                    .left(px(6.0))
                    .right(px(6.0))
                    .h(px(2.0))
                    .rounded(px(1.0))
                    .bg(palette.accent),
            )
        })
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap(px(7.0))
                .overflow_hidden()
                .when(tab.is_loading, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded(px(3.0))
                            .bg(palette.accent),
                    )
                })
                .when(!tab.is_loading && tab.is_dirty, |el| {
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
                .id(SharedString::from(format!("vtab-close-{}", tab.doc_id)))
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
                        // Never close a tab when releasing a dragged tab over its close button.
                        if cx.has_active_drag() {
                            return;
                        }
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

    #[test]
    fn drop_side_splits_tab_at_midpoint_for_horizontal_and_vertical_axes() {
        assert_eq!(drop_side_for_axis(100.0, 100.0, 120.0), DropSide::Before);
        assert_eq!(drop_side_for_axis(159.9, 100.0, 120.0), DropSide::Before);
        assert_eq!(drop_side_for_axis(160.0, 100.0, 120.0), DropSide::After);
        assert_eq!(drop_side_for_axis(220.0, 100.0, 120.0), DropSide::After);

        // Vertical tab (30px tall starting at y=50, midpoint at y=65).
        assert_eq!(drop_side_for_axis(64.5, 50.0, 30.0), DropSide::Before);
        assert_eq!(drop_side_for_axis(65.0, 50.0, 30.0), DropSide::After);
    }

    #[test]
    fn target_index_after_removal_filters_noops_and_computes_destinations() {
        // Tabs [A(0), B(1), C(2), D(3)], dragging A(0):
        assert_eq!(target_index_after_removal(0, 0, 4), None);
        assert_eq!(target_index_after_removal(0, 1, 4), None);
        assert_eq!(target_index_after_removal(0, 2, 4), Some(1));
        assert_eq!(target_index_after_removal(0, 3, 4), Some(2));
        assert_eq!(target_index_after_removal(0, 4, 4), Some(3));

        // Dragging C(2):
        assert_eq!(target_index_after_removal(2, 0, 4), Some(0));
        assert_eq!(target_index_after_removal(2, 1, 4), Some(1));
        assert_eq!(target_index_after_removal(2, 2, 4), None);
        assert_eq!(target_index_after_removal(2, 3, 4), None);
        assert_eq!(target_index_after_removal(2, 4, 4), Some(3));

        // Invalid or single-tab inputs never produce a move.
        assert_eq!(target_index_after_removal(0, 1, 1), None);
        assert_eq!(target_index_after_removal(5, 1, 4), None);
        assert_eq!(target_index_after_removal(1, 5, 4), None);
    }

    #[test]
    fn effective_drop_indicator_hides_noop_edges_and_shows_valid_targets() {
        let tabs: Vec<TabSummary> = (0..3)
            .map(|i| TabSummary {
                index: i,
                doc_id: format!("tab-{i}"),
                title: format!("Tab {i}"),
                is_dirty: false,
                is_loading: false,
                is_active: i == 0,
                is_untitled: true,
            })
            .collect();

        // Dragging tab-0 over left half of tab-1 is a no-op (insert_index = 1).
        let noop_state = TabDragState {
            dragged_doc_id: "tab-0".to_owned(),
            target: Some(TabDropTarget {
                tab_index: 1,
                side: DropSide::Before,
            }),
        };
        assert_eq!(effective_drop_indicator(Some(&noop_state), &tabs), None);

        // Dragging tab-0 over right half of tab-1 moves it after tab-1 (insert_index = 2).
        let valid_target = TabDropTarget {
            tab_index: 1,
            side: DropSide::After,
        };
        let valid_state = TabDragState {
            dragged_doc_id: "tab-0".to_owned(),
            target: Some(valid_target),
        };
        assert_eq!(
            effective_drop_indicator(Some(&valid_state), &tabs),
            Some(valid_target)
        );
    }

    #[test]
    fn drag_autoscroll_direction_triggers_only_near_viewport_edges() {
        assert_eq!(drag_autoscroll_direction(105.0, 100.0, 400.0), -1);
        assert_eq!(drag_autoscroll_direction(250.0, 100.0, 400.0), 0);
        assert_eq!(drag_autoscroll_direction(490.0, 100.0, 400.0), 1);
        assert_eq!(drag_autoscroll_direction(50.0, 50.0, 0.0), 0);
    }
}

