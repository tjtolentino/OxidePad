use gpui::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, Styled, div, prelude::FluentBuilder, px,
};

use crate::editor::{IndentStyle, MAX_INDENT_SPACES, MIN_INDENT_SPACES};
use crate::theme::ThemePalette;
use crate::ui::mini_input::MiniTextInput;
use crate::ui::workspace::OxideWorkspace;

pub const PRESET_INDENT_SPACES: &[usize] = &[2, 4, 8];

/// Parses a user-entered custom indentation width, accepting integers in `1..=16`.
pub fn parse_custom_indent_spaces(raw: &str) -> Option<usize> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let value = trimmed.parse::<usize>().ok()?;
    (MIN_INDENT_SPACES..=MAX_INDENT_SPACES).contains(&value).then_some(value)
}

pub struct IndentPopoverProps<'a> {
    pub indent_style: IndentStyle,
    pub indent_spaces: usize,
    pub spaces_input: &'a Entity<MiniTextInput>,
    pub error_message: Option<&'a str>,
    pub palette: ThemePalette,
}

pub fn render_indent_popover(
    props: IndentPopoverProps<'_>,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let IndentPopoverProps {
        indent_style,
        indent_spaces,
        spaces_input,
        error_message,
        palette,
    } = props;

    let is_tabs = indent_style == IndentStyle::Tabs;
    let is_spaces = indent_style == IndentStyle::Spaces;
    let active_spaces = indent_spaces.clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES);

    div()
        .id("indent-picker-popover")
        .occlude()
        .absolute()
        .bottom(px(30.0))
        .right(px(110.0))
        .w(px(236.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.elevated_bg)
        .p(px(8.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .text_size(px(12.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(
            div()
                .px(px(6.0))
                .pb(px(2.0))
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child("Indentation"),
        )
        .child(mode_row(
            "indent-mode-tabs",
            "Indent with Tabs",
            is_tabs,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.set_indent_style(IndentStyle::Tabs, window, cx);
            }),
        ))
        .child(mode_row(
            "indent-mode-spaces",
            "Indent with Spaces",
            is_spaces,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.select_spaces_in_popover(window, cx);
            }),
        ))
        .when(is_spaces, |col| {
            let hint_text: SharedString = match error_message {
                Some(err) => SharedString::from(err.to_owned()),
                None => SharedString::from(format!(
                    "Allowed range: {}–{} spaces",
                    MIN_INDENT_SPACES, MAX_INDENT_SPACES
                )),
            };
            let hint_color = if error_message.is_some() {
                palette.dirty_dot
            } else {
                palette.text_muted
            };

            col.child(
                div()
                    .h(px(1.0))
                    .my(px(4.0))
                    .bg(palette.border_subtle),
            )
            .child(
                div()
                    .px(px(6.0))
                    .text_size(px(11.0))
                    .text_color(palette.text_muted)
                    .child("Spaces per indent"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(4.0))
                    .py(px(2.0))
                    .children(PRESET_INDENT_SPACES.iter().map(|&count| {
                        preset_chip(count, active_spaces == count, palette, cx)
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(4.0))
                    .pt(px(2.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(palette.text_secondary)
                            .child("Custom:"),
                    )
                    .child(div().w(px(72.0)).child(spaces_input.clone()))
                    .child(
                        div()
                            .id("indent-custom-apply-btn")
                            .px(px(10.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(palette.accent)
                            .bg(palette.accent_soft)
                            .text_size(px(11.5))
                            .text_color(palette.accent)
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.selection_bg))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|ws, _, window, cx| {
                                    ws.apply_custom_indent_spaces(window, cx);
                                }),
                            )
                            .child("Apply"),
                    ),
            )
            .child(
                div()
                    .px(px(6.0))
                    .pt(px(2.0))
                    .text_size(px(10.5))
                    .text_color(hint_color)
                    .child(hint_text),
            )
        })
}

fn mode_row<F>(
    id: &'static str,
    label: &'static str,
    selected: bool,
    palette: ThemePalette,
    on_click: F,
) -> AnyElement
where
    F: Fn(&gpui::MouseUpEvent, &mut gpui::Window, &mut gpui::App) + 'static,
{
    let bg = if selected {
        palette.accent_soft
    } else {
        gpui::transparent_black().into()
    };
    let fg = if selected {
        palette.accent
    } else {
        palette.text_primary
    };
    let check_glyph = if selected { "✓" } else { "" };

    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.0))
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(4.0))
        .bg(bg)
        .text_color(fg)
        .cursor_pointer()
        .hover(move |s| s.bg(palette.tab_hover_bg))
        .on_mouse_up(MouseButton::Left, on_click)
        .child(
            div()
                .w(px(14.0))
                .text_size(px(11.5))
                .text_color(palette.accent)
                .child(check_glyph),
        )
        .child(label)
        .into_any_element()
}

fn preset_chip(
    count: usize,
    active: bool,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> AnyElement {
    let bg = if active {
        palette.accent_soft
    } else {
        palette.tab_bar_bg
    };
    let border = if active {
        palette.accent
    } else {
        palette.border
    };
    let fg = if active {
        palette.accent
    } else {
        palette.text_primary
    };

    div()
        .id(SharedString::from(format!("indent-preset-{}", count)))
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .py(px(4.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_size(px(11.5))
        .text_color(fg)
        .cursor_pointer()
        .hover(move |s| s.bg(palette.tab_hover_bg))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |ws, _, window, cx| {
                ws.set_indent_spaces(count, window, cx);
            }),
        )
        .child(SharedString::from(count.to_string()))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::parse_custom_indent_spaces;

    #[test]
    fn custom_indent_spaces_parser_validates_bounds_and_format() {
        assert_eq!(parse_custom_indent_spaces("1"), Some(1));
        assert_eq!(parse_custom_indent_spaces(" 3 "), Some(3));
        assert_eq!(parse_custom_indent_spaces("16"), Some(16));

        assert_eq!(parse_custom_indent_spaces(""), None);
        assert_eq!(parse_custom_indent_spaces("   "), None);
        assert_eq!(parse_custom_indent_spaces("0"), None);
        assert_eq!(parse_custom_indent_spaces("17"), None);
        assert_eq!(parse_custom_indent_spaces("-4"), None);
        assert_eq!(parse_custom_indent_spaces("4px"), None);
    }
}
