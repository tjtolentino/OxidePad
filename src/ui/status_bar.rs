use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString, Styled,
    div, prelude::FluentBuilder, px,
};

use crate::editor::LineEnding;
use crate::theme::ThemePalette;
use crate::ui::workspace::OxideWorkspace;

#[derive(Debug, Clone)]
pub struct StatusSnapshot {
    pub line: usize,
    pub col: usize,
    pub selected_chars: usize,
    pub total_chars: usize,
    pub total_words: usize,
    pub line_ending: LineEnding,
    pub indent_label: String,
    pub zoom_percent: usize,
    pub autosave_enabled: bool,
    pub syntax_name: String,
    pub status_notice: String,
    pub is_loading: bool,
    pub loading_notice: Option<String>,
}

pub fn render_status_bar(
    snap: &StatusSnapshot,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let cursor_info = if snap.is_loading {
        "Loading...".to_owned()
    } else if snap.selected_chars > 0 {
        format!(
            "Ln {}, Col {} ({} selected)",
            snap.line, snap.col, snap.selected_chars
        )
    } else {
        format!("Ln {}, Col {}", snap.line, snap.col)
    };
    let counts_info = (!snap.is_loading)
        .then(|| format!("{} words  {} chars", snap.total_words, snap.total_chars));
    let zoom_label = format!("{}%", snap.zoom_percent);
    let autosave_label = if snap.autosave_enabled {
        "Autosave: On"
    } else {
        "Autosave: Off"
    };
    let (notice_text, notice_color) = if let Some(loading) = snap.loading_notice.as_ref() {
        (loading.clone(), palette.accent)
    } else {
        (snap.status_notice.clone(), palette.saved_badge)
    };

    div()
        .flex()
        .items_center()
        .justify_between()
        .h(px(26.0))
        .px(px(12.0))
        .bg(palette.status_bar_bg)
        .border_t_1()
        .border_color(palette.border)
        .text_size(px(11.5))
        .text_color(palette.text_secondary)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(14.0))
                .child(SharedString::from(cursor_info))
                .when_some(counts_info, |row, counts| {
                    row.child(
                        div()
                            .text_color(palette.text_muted)
                            .child(SharedString::from(counts)),
                    )
                })
                .child(
                    div()
                        .id("status-notice")
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(3.0))
                        .cursor_pointer()
                        .text_color(notice_color)
                        .hover(move |s| s.bg(palette.tab_hover_bg))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|ws, _, window, cx| {
                                ws.open_status_log(window, cx);
                            }),
                        )
                        .child(SharedString::from(notice_text)),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(status_pill(
                    "status-autosave",
                    SharedString::from(autosave_label),
                    true,
                    palette,
                    cx.listener(|ws, _, _window, cx| {
                        ws.toggle_autosave(cx);
                    }),
                ))
                .child(status_pill(
                    "status-zoom",
                    SharedString::from(zoom_label),
                    true,
                    palette,
                    cx.listener(|ws, _, _window, cx| {
                        ws.reset_zoom(cx);
                    }),
                ))
                .child(status_pill(
                    "status-indent",
                    SharedString::from(snap.indent_label.clone()),
                    !snap.is_loading,
                    palette,
                    cx.listener(|ws, _, window, cx| {
                        ws.toggle_indent_picker(window, cx);
                    }),
                ))
                .child(status_pill(
                    "status-line-ending",
                    SharedString::from(snap.line_ending.label()),
                    !snap.is_loading,
                    palette,
                    cx.listener(|ws, _, _window, cx| {
                        ws.toggle_active_line_ending(cx);
                    }),
                ))
                .child(
                    div()
                        .text_color(palette.text_muted)
                        .px(px(4.0))
                        .child("UTF-8"),
                )
                .child(status_pill(
                    "status-syntax",
                    SharedString::from(snap.syntax_name.clone()),
                    !snap.is_loading,
                    palette,
                    cx.listener(|ws, _, _window, cx| {
                        ws.toggle_syntax_picker(cx);
                    }),
                )),
        )
}

fn status_pill<F>(
    id: &'static str,
    label: SharedString,
    enabled: bool,
    palette: ThemePalette,
    on_click: F,
) -> impl IntoElement
where
    F: Fn(&gpui::MouseUpEvent, &mut gpui::Window, &mut gpui::App) + 'static,
{
    div()
        .id(id)
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(3.0))
        .when(!enabled, |el| el.opacity(0.5))
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(move |s| {
                    s.bg(palette.tab_hover_bg)
                        .text_color(palette.text_primary)
                })
                .on_mouse_up(MouseButton::Left, on_click)
        })
        .child(label)
}

