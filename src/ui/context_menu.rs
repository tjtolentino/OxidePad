use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels,
    Point, SharedString, Size, Styled, div, px,
};

use crate::storage::TabPosition;
use crate::theme::ThemePalette;
use crate::ui::workspace::OxideWorkspace;

const MENU_WIDTH: f32 = 228.0;
const MENU_ESTIMATED_HEIGHT: f32 = 430.0;

pub fn render_editor_context_menu(
    anchor_pos: Point<Pixels>,
    viewport_size: Size<Pixels>,
    has_selection: bool,
    has_multiple_lines: bool,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let max_x = (f32::from(viewport_size.width) - MENU_WIDTH - 8.0).max(6.0);
    let max_y = (f32::from(viewport_size.height) - MENU_ESTIMATED_HEIGHT - 8.0).max(34.0);
    let left_px = px(f32::from(anchor_pos.x).clamp(6.0, max_x));
    let top_px = px(f32::from(anchor_pos.y).clamp(34.0, max_y));

    let items: Vec<AnyElement> = vec![
        ctx_item(
            "Cut",
            Some("Ctrl+X"),
            has_selection,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_cut(window, cx);
            }),
        ),
        ctx_item(
            "Copy",
            Some("Ctrl+C"),
            true,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_copy(window, cx);
            }),
        ),
        ctx_item(
            "Paste",
            Some("Ctrl+V"),
            true,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_paste(window, cx);
            }),
        ),
        ctx_item(
            "Delete",
            Some("Del"),
            true,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_delete(window, cx);
            }),
        ),
        ctx_separator(palette),
        ctx_item(
            "Delete Line",
            Some("Ctrl+Shift+K"),
            true,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_delete_line(window, cx);
            }),
        ),
        ctx_item(
            "Duplicate Line",
            Some("Ctrl+D"),
            true,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_duplicate_line(window, cx);
            }),
        ),
        ctx_separator(palette),
        ctx_item(
            "UPPERCASE",
            None,
            has_selection,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_uppercase(window, cx);
            }),
        ),
        ctx_item(
            "lowercase",
            None,
            has_selection,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_lowercase(window, cx);
            }),
        ),
        ctx_item(
            "Sort Lines",
            None,
            has_multiple_lines,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_sort_lines(window, cx);
            }),
        ),
        ctx_item(
            "Trim Trailing Whitespace",
            None,
            true,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_trim_whitespace(window, cx);
            }),
        ),
        ctx_separator(palette),
        ctx_item(
            "Undo",
            Some("Ctrl+Z"),
            true,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_undo(window, cx);
            }),
        ),
        ctx_item(
            "Redo",
            Some("Ctrl+Y"),
            true,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_redo(window, cx);
            }),
        ),
        ctx_item(
            "Select All",
            Some("Ctrl+A"),
            true,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_select_all(window, cx);
            }),
        ),
    ];

    div()
        .id("editor-right-click-menu")
        .occlude()
        .absolute()
        .top(top_px)
        .left(left_px)
        .w(px(MENU_WIDTH))
        .rounded(px(6.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.elevated_bg)
        .p(px(5.0))
        .flex()
        .flex_col()
        .gap(px(1.0))
        .text_size(px(12.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Right, |_, _, cx| {
            cx.stop_propagation();
        })
        .children(items)
}

pub struct TabContextMenuProps {
    pub tab_index: usize,
    pub tab_count: usize,
    pub tab_position: TabPosition,
    pub is_untitled: bool,
    pub anchor_pos: Point<Pixels>,
    pub viewport_size: Size<Pixels>,
    pub palette: ThemePalette,
}

pub fn render_tab_context_menu(
    props: TabContextMenuProps,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let TabContextMenuProps {
        tab_index,
        tab_count,
        tab_position,
        is_untitled,
        anchor_pos,
        viewport_size,
        palette,
    } = props;
    const TAB_MENU_WIDTH: f32 = 236.0;
    const TAB_MENU_ESTIMATED_HEIGHT: f32 = 148.0;

    let max_x = (f32::from(viewport_size.width) - TAB_MENU_WIDTH - 8.0).max(6.0);
    let max_y = (f32::from(viewport_size.height) - TAB_MENU_ESTIMATED_HEIGHT - 8.0).max(34.0);
    let left_px = px(f32::from(anchor_pos.x).clamp(6.0, max_x));
    let top_px = px(f32::from(anchor_pos.y).clamp(34.0, max_y));

    let (move_prev_label, move_next_label) = match tab_position {
        TabPosition::Top => ("Move Tab Left", "Move Tab Right"),
        TabPosition::Left | TabPosition::Right => ("Move Tab Up", "Move Tab Down"),
    };
    let can_move_prev = tab_index > 0;
    let can_move_next = tab_index + 1 < tab_count;

    let items: Vec<AnyElement> = vec![
        ctx_item(
            "Rename Tab",
            Some("F2"),
            is_untitled,
            palette,
            cx.listener(move |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.begin_rename_tab(tab_index, window, cx);
            }),
        ),
        ctx_separator(palette),
        ctx_item(
            move_prev_label,
            Some("Ctrl+Shift+PgUp"),
            can_move_prev,
            palette,
            cx.listener(move |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.move_tab_by_offset(tab_index, -1, window, cx);
            }),
        ),
        ctx_item(
            move_next_label,
            Some("Ctrl+Shift+PgDn"),
            can_move_next,
            palette,
            cx.listener(move |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.move_tab_by_offset(tab_index, 1, window, cx);
            }),
        ),
        ctx_separator(palette),
        ctx_item(
            "Close Tab",
            None,
            true,
            palette,
            cx.listener(move |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.close_tab_at(tab_index, window, cx);
            }),
        ),
    ];

    div()
        .id("tab-right-click-menu")
        .occlude()
        .absolute()
        .top(top_px)
        .left(left_px)
        .w(px(TAB_MENU_WIDTH))
        .rounded(px(6.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.elevated_bg)
        .p(px(5.0))
        .flex()
        .flex_col()
        .gap(px(1.0))
        .text_size(px(12.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Right, |_, _, cx| {
            cx.stop_propagation();
        })
        .children(items)
}

fn ctx_item<F>(
    label: &'static str,
    shortcut: Option<&'static str>,
    enabled: bool,
    palette: ThemePalette,
    on_click: F,
) -> AnyElement
where
    F: Fn(&gpui::MouseUpEvent, &mut gpui::Window, &mut gpui::App) + 'static,
{
    let text_col = if enabled {
        palette.text_primary
    } else {
        palette.text_muted
    };

    let row = div()
        .id(SharedString::from(format!("ctx-item-{}", label)))
        .flex()
        .items_center()
        .justify_between()
        .px(px(10.0))
        .py(px(5.0))
        .rounded(px(4.0))
        .text_color(text_col)
        .child(label)
        .child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child(shortcut.unwrap_or("")),
        );

    if enabled {
        row.cursor_pointer()
            .hover(move |s| s.bg(palette.tab_hover_bg))
            .on_mouse_up(MouseButton::Left, on_click)
            .into_any_element()
    } else {
        row.into_any_element()
    }
}

fn ctx_separator(palette: ThemePalette) -> AnyElement {
    div()
        .h(px(1.0))
        .my(px(4.0))
        .mx(px(4.0))
        .bg(palette.border_subtle)
        .into_any_element()
}

