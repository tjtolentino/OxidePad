use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{
    AnyElement, AppContext, Context, ElementId, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Pixels, Render, SharedString, Size, StatefulInteractiveElement, Styled, Window,
    div, px, svg,
};

use crate::editor::IndentStyle;
use crate::storage::{AppSettings, TabPosition, is_recent_file_starred};
use crate::theme::{ThemeInfo, ThemePalette};
use crate::ui::find_bar::OverlayMode;
use crate::ui::indent_popover::PRESET_INDENT_SPACES;
use crate::ui::workspace::OxideWorkspace;

const NOTEPAD_GLYPH_SVG: &[u8] = include_bytes!("../../assets/oxidepad_glyph.svg");
const PIN_GLYPH_SVG: &[u8] = include_bytes!("../../assets/pin_glyph.svg");
const PRESET_FONT_SIZES: &[u32] = &[10, 11, 12, 13, 14, 15, 16, 18, 20, 22, 24, 28, 32];
const PRESET_ZOOM_LEVELS: &[u16] = &[50, 75, 100, 125, 150, 200, 250, 300];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveMenu {
    File,
    Edit,
    View,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveSubmenu {
    RecentFiles,
    TabPosition,
    Themes,
    FontFamily,
    FontSize,
    Zoom,
    Indentation,
}

impl ActiveSubmenu {
    pub fn belongs_to(self, menu: ActiveMenu) -> bool {
        matches!(
            (menu, self),
            (ActiveMenu::File, Self::RecentFiles)
                | (
                    ActiveMenu::View,
                    Self::TabPosition
                        | Self::Themes
                        | Self::FontFamily
                        | Self::FontSize
                        | Self::Zoom
                        | Self::Indentation
                )
        )
    }
}

struct MenuBarTooltip {
    text: SharedString,
    palette: ThemePalette,
}

impl Render for MenuBarTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .bg(self.palette.elevated_bg)
            .border_1()
            .border_color(self.palette.border)
            .text_size(px(11.0))
            .text_color(self.palette.text_primary)
            .shadow_md()
            .whitespace_nowrap()
            .child(self.text.clone())
    }
}

pub fn render_menu_bar(
    open_menu: Option<ActiveMenu>,
    always_on_top: bool,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let pin_tooltip: SharedString = if always_on_top {
        "Unpin window (Always on top)".into()
    } else {
        "Pin window on top".into()
    };

    div()
        .flex()
        .items_center()
        .h(px(32.0))
        .px(px(8.0))
        .gap(px(2.0))
        .bg(palette.toolbar_bg)
        .border_b_1()
        .border_color(palette.border_subtle)
        .text_size(px(12.0))
        .text_color(palette.text_secondary)
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(
            div()
                .flex()
                .items_center()
                .px(px(6.0))
                .mr(px(2.0))
                .child(
                    svg()
                        .data(NOTEPAD_GLYPH_SVG)
                        .size(px(15.0))
                        .text_color(palette.accent),
                ),
        )
        .child(menu_trigger("File", ActiveMenu::File, open_menu, palette, cx))
        .child(menu_trigger("Edit", ActiveMenu::Edit, open_menu, palette, cx))
        .child(menu_trigger("View", ActiveMenu::View, open_menu, palette, cx))
        .child(menu_trigger("Help", ActiveMenu::Help, open_menu, palette, cx))
        .child(div().flex_1())
        .child(
            div()
                .id("pin-window-button")
                .group("pin-window-button")
                .flex()
                .items_center()
                .justify_center()
                .w(px(26.0))
                .h(px(24.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(if always_on_top {
                    palette.accent
                } else {
                    gpui::transparent_black().into()
                })
                .bg(if always_on_top {
                    palette.accent_soft
                } else {
                    gpui::transparent_black().into()
                })
                .cursor_pointer()
                .hover(move |s| {
                    s.bg(if always_on_top {
                        palette.accent_soft
                    } else {
                        palette.tab_hover_bg
                    })
                })
                .tooltip_show_delay(Duration::from_millis(250))
                .tooltip(move |_window, cx| {
                    let text = pin_tooltip.clone();
                    cx.new(move |_| MenuBarTooltip { text, palette }).into()
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, _, _window, cx| {
                        cx.stop_propagation();
                        ws.close_menus(cx);
                        ws.toggle_always_on_top(cx);
                    }),
                )
                .child(
                    svg()
                        .data(PIN_GLYPH_SVG)
                        .size(px(14.0))
                        .text_color(if always_on_top {
                            palette.accent
                        } else {
                            palette.text_secondary
                        })
                        .group_hover("pin-window-button", move |s| {
                            s.text_color(if always_on_top {
                                palette.accent
                            } else {
                                palette.text_primary
                            })
                        }),
                ),
        )
}

fn menu_trigger(
    label: &'static str,
    target: ActiveMenu,
    open_menu: Option<ActiveMenu>,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let is_open = open_menu == Some(target);
    let any_open = open_menu.is_some();
    let bg = if is_open {
        palette.accent_soft
    } else {
        gpui::transparent_black().into()
    };
    let fg = if is_open {
        palette.text_primary
    } else {
        palette.text_secondary
    };

    div()
        .id(SharedString::from(format!("menu-trigger-{}", label)))
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(4.0))
        .bg(bg)
        .text_color(fg)
        .cursor_pointer()
        .hover(move |s| {
            s.bg(if is_open {
                palette.accent_soft
            } else {
                palette.tab_hover_bg
            })
            .text_color(palette.text_primary)
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, _, _window, cx| {
                cx.stop_propagation();
                ws.toggle_menu(target, cx);
            }),
        )
        .on_mouse_move(cx.listener(move |ws, _, _window, cx| {
            if any_open && !is_open {
                ws.set_open_menu(Some(target), cx);
            }
        }))
        .child(label)
}

pub struct MenuDropdownProps<'a> {
    pub menu: ActiveMenu,
    pub settings: &'a AppSettings,
    pub open_submenu: Option<ActiveSubmenu>,
    pub active_tab_is_untitled: bool,
    pub palette: ThemePalette,
}

pub fn render_menu_dropdown(
    props: MenuDropdownProps<'_>,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let MenuDropdownProps {
        menu,
        settings,
        open_submenu,
        active_tab_is_untitled,
        palette,
    } = props;

    let (left_offset, width) = match menu {
        ActiveMenu::File => (px(34.0), px(244.0)),
        ActiveMenu::Edit => (px(78.0), px(252.0)),
        ActiveMenu::View => (px(124.0), px(266.0)),
        ActiveMenu::Help => (px(172.0), px(262.0)),
    };

    let items: Vec<AnyElement> = match menu {
        ActiveMenu::File => {
            build_file_menu_items(settings, open_submenu, active_tab_is_untitled, palette, cx)
        }
        ActiveMenu::Edit => build_edit_menu_items(palette, cx),
        ActiveMenu::View => build_view_menu_items(settings, open_submenu, palette, cx),
        ActiveMenu::Help => build_help_menu_items(settings, palette, cx),
    };

    div()
        .id("active-menu-dropdown")
        .occlude()
        .absolute()
        .top(px(31.0))
        .left(left_offset)
        .w(width)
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
        .children(items)
}

fn build_file_menu_items(
    settings: &AppSettings,
    open_submenu: Option<ActiveSubmenu>,
    active_tab_is_untitled: bool,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> Vec<AnyElement> {
    vec![
        parent_menu_item(
            "New Tab",
            Some("Ctrl+N"),
            None,
            palette,
            cx,
            |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.create_new_tab(window, cx);
            },
        ),
        parent_menu_item(
            "Open...",
            Some("Ctrl+O"),
            None,
            palette,
            cx,
            |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.open_file_dialog(window, cx);
            },
        ),
        parent_menu_item(
            "Auto-Reload Changed Files",
            None,
            Some(settings.auto_reload_changed_files),
            palette,
            cx,
            |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.toggle_auto_reload_changed_files(window, cx);
            },
        ),
        submenu_trigger(
            "recent-files-submenu-trigger",
            "Recent Files",
            ActiveSubmenu::RecentFiles,
            open_submenu,
            palette,
            cx,
        ),
        menu_separator(palette),
        parent_menu_item(
            "Save",
            Some("Ctrl+S"),
            None,
            palette,
            cx,
            |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.save_active_tab(false, window, cx);
            },
        ),
        parent_menu_item(
            "Save As...",
            Some("Ctrl+Shift+S"),
            None,
            palette,
            cx,
            |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.save_active_tab(true, window, cx);
            },
        ),
        parent_menu_item(
            "Autosave",
            None,
            Some(settings.autosave_enabled),
            palette,
            cx,
            |ws, _, _window, cx| {
                ws.close_menus(cx);
                ws.toggle_autosave(cx);
            },
        ),
        menu_separator(palette),
        if active_tab_is_untitled {
            parent_menu_item(
                "Rename Tab",
                Some("F2"),
                None,
                palette,
                cx,
                |ws, _, window, cx| {
                    ws.close_menus(cx);
                    let idx = ws.editor.read(cx).active_index;
                    ws.begin_rename_tab(idx, window, cx);
                },
            )
        } else {
            disabled_parent_menu_item("Rename Tab", Some("F2"), palette, cx)
        },
        parent_menu_item(
            "Close Tab",
            Some("Ctrl+W"),
            None,
            palette,
            cx,
            |ws, _, window, cx| {
                ws.close_menus(cx);
                let idx = ws.editor.read(cx).active_index;
                ws.close_tab_at(idx, window, cx);
            },
        ),
        parent_menu_item(
            "Reopen Closed Tab",
            Some("Ctrl+Shift+W"),
            None,
            palette,
            cx,
            |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.reopen_closed_tab(window, cx);
            },
        ),
        menu_separator(palette),
        parent_menu_item(
            "Exit",
            Some("Ctrl+Q"),
            None,
            palette,
            cx,
            |ws, _, _window, cx| {
                ws.prepare_for_app_close(cx);
                cx.quit();
            },
        ),
    ]
}

fn build_edit_menu_items(
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> Vec<AnyElement> {
    vec![
        menu_item(
            "Undo",
            Some("Ctrl+Z"),
            None,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_undo(window, cx);
            }),
        ),
        menu_item(
            "Redo",
            Some("Ctrl+Y"),
            None,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_redo(window, cx);
            }),
        ),
        menu_separator(palette),
        menu_item(
            "Cut",
            Some("Ctrl+X"),
            None,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_cut(window, cx);
            }),
        ),
        menu_item(
            "Copy",
            Some("Ctrl+C"),
            None,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_copy(window, cx);
            }),
        ),
        menu_item(
            "Paste",
            Some("Ctrl+V"),
            None,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_paste(window, cx);
            }),
        ),
        menu_item(
            "Select All",
            Some("Ctrl+A"),
            None,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_select_all(window, cx);
            }),
        ),
        menu_item(
            "Duplicate Line",
            Some("Ctrl+D"),
            None,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_duplicate_line(window, cx);
            }),
        ),
        menu_item(
            "Delete Line",
            Some("Ctrl+Shift+K"),
            None,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.editor_delete_line(window, cx);
            }),
        ),
        menu_separator(palette),
        menu_item(
            "Find...",
            Some("Ctrl+F"),
            None,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.open_overlay(OverlayMode::Find, window, cx);
            }),
        ),
        menu_item(
            "Replace...",
            Some("Ctrl+H"),
            None,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.open_overlay(OverlayMode::Replace, window, cx);
            }),
        ),
        menu_item(
            "Go to Line...",
            Some("Ctrl+G"),
            None,
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.open_overlay(OverlayMode::GoToLine, window, cx);
            }),
        ),
    ]
}

fn build_view_menu_items(
    settings: &AppSettings,
    open_submenu: Option<ActiveSubmenu>,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> Vec<AnyElement> {
    vec![
        parent_menu_item(
            "Word Wrap",
            Some("Alt+Z"),
            Some(settings.word_wrap),
            palette,
            cx,
            |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.toggle_word_wrap(window, cx);
            },
        ),
        parent_menu_item(
            "Line Numbers",
            None,
            Some(settings.show_line_numbers),
            palette,
            cx,
            |ws, _, _window, cx| {
                ws.close_menus(cx);
                ws.toggle_line_numbers(cx);
            },
        ),
        parent_menu_item(
            "Show Hidden Characters",
            Some("Ctrl+Shift+8"),
            Some(settings.show_whitespace),
            palette,
            cx,
            |ws, _, _window, cx| {
                ws.close_menus(cx);
                ws.toggle_show_whitespace(cx);
            },
        ),
        menu_separator(palette),
        submenu_trigger(
            "tab-position-submenu-trigger",
            "Tab Position",
            ActiveSubmenu::TabPosition,
            open_submenu,
            palette,
            cx,
        ),
        submenu_trigger(
            "themes-submenu-trigger",
            "Themes",
            ActiveSubmenu::Themes,
            open_submenu,
            palette,
            cx,
        ),
        submenu_trigger(
            "font-family-submenu-trigger",
            "Font Family",
            ActiveSubmenu::FontFamily,
            open_submenu,
            palette,
            cx,
        ),
        submenu_trigger(
            "font-size-submenu-trigger",
            "Font Size",
            ActiveSubmenu::FontSize,
            open_submenu,
            palette,
            cx,
        ),
        submenu_trigger(
            "zoom-submenu-trigger",
            "Zoom",
            ActiveSubmenu::Zoom,
            open_submenu,
            palette,
            cx,
        ),
        submenu_trigger(
            "indentation-submenu-trigger",
            "Indentation",
            ActiveSubmenu::Indentation,
            open_submenu,
            palette,
            cx,
        ),
        menu_separator(palette),
        parent_menu_item(
            "Reload Plugins",
            None,
            None,
            palette,
            cx,
            |ws, _, _window, cx| {
                ws.close_menus(cx);
                ws.reload_all_plugins(cx);
            },
        ),
    ]
}

fn build_help_menu_items(
    settings: &AppSettings,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> Vec<AnyElement> {
    let mut items = vec![
        menu_item(
            "Check for Updates on Startup",
            None,
            Some(settings.check_updates_on_startup),
            palette,
            cx.listener(|ws, _, _window, cx| {
                ws.close_menus(cx);
                ws.toggle_check_updates_on_startup(cx);
            }),
        ),
        menu_item(
            "Verify Hashes...",
            None,
            None,
            palette,
            cx.listener(|ws, _, _window, cx| {
                ws.open_verify_hashes(cx);
            }),
        ),
    ];

    #[cfg(target_os = "windows")]
    items.push(menu_item(
        "Set as Default File Handler...",
        None,
        None,
        palette,
        cx.listener(|ws, _, _window, cx| {
            ws.close_menus(cx);
            ws.register_default_file_handler(cx);
        }),
    ));

    items.push(menu_separator(palette));
    items.push(menu_item(
        "About OxidePad",
        Some("F1"),
        None,
        palette,
        cx.listener(|ws, _, _window, cx| {
            ws.open_about(cx);
        }),
    ));
    items
}

pub struct SubmenuFlyoutProps<'a> {
    pub submenu: ActiveSubmenu,
    pub viewport_size: Size<Pixels>,
    pub settings: &'a AppSettings,
    pub active_indent_style: IndentStyle,
    pub active_indent_spaces: usize,
    pub themes: &'a [ThemeInfo],
    pub resolved_theme_id: &'a str,
    pub recent_files: &'a [PathBuf],
    pub starred_recent_files: &'a [PathBuf],
    pub preferred_fonts: &'a [String],
    pub other_fonts: &'a [String],
    pub palette: ThemePalette,
}

/// Renders the cascading flyout panel for `File` and `View` submenus.
pub fn render_active_submenu(
    props: SubmenuFlyoutProps<'_>,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let SubmenuFlyoutProps {
        submenu,
        viewport_size,
        settings,
        active_indent_style,
        active_indent_spaces,
        themes,
        resolved_theme_id,
        recent_files,
        starred_recent_files,
        preferred_fonts,
        other_fonts,
        palette,
    } = props;

    let (raw_top, raw_left, raw_width, raw_max_height, items) = match submenu {
        ActiveSubmenu::RecentFiles => (
            88.0_f32,
            276.0_f32,
            420.0_f32,
            480.0_f32,
            build_recent_files_submenu_items(recent_files, starred_recent_files, palette, cx),
        ),
        ActiveSubmenu::TabPosition => (
            124.0_f32,
            388.0_f32,
            214.0_f32,
            360.0_f32,
            build_tab_position_submenu_items(settings, palette, cx),
        ),
        ActiveSubmenu::Themes => (
            152.0_f32,
            388.0_f32,
            224.0_f32,
            360.0_f32,
            build_themes_submenu_items(themes, resolved_theme_id, palette, cx),
        ),
        ActiveSubmenu::FontFamily => (
            180.0_f32,
            388.0_f32,
            244.0_f32,
            360.0_f32,
            build_font_family_submenu_items(settings, preferred_fonts, other_fonts, palette, cx),
        ),
        ActiveSubmenu::FontSize => (
            208.0_f32,
            388.0_f32,
            180.0_f32,
            360.0_f32,
            build_font_size_submenu_items(settings, palette, cx),
        ),
        ActiveSubmenu::Zoom => (
            236.0_f32,
            388.0_f32,
            220.0_f32,
            360.0_f32,
            build_zoom_submenu_items(settings, palette, cx),
        ),
        ActiveSubmenu::Indentation => (
            264.0_f32,
            388.0_f32,
            220.0_f32,
            360.0_f32,
            build_indentation_submenu_items(
                active_indent_style,
                active_indent_spaces,
                palette,
                cx,
            ),
        ),
    };

    const EDGE_MARGIN: f32 = 8.0;
    let viewport_w = f32::from(viewport_size.width);
    let viewport_h = f32::from(viewport_size.height);
    let clamped_width = raw_width.min((viewport_w - EDGE_MARGIN * 2.0).max(160.0));
    let max_left = (viewport_w - clamped_width - EDGE_MARGIN).max(EDGE_MARGIN);
    let max_height = raw_max_height.min((viewport_h - 48.0).max(120.0));
    let max_top = (viewport_h - max_height - EDGE_MARGIN).max(32.0);
    let left_px = px(raw_left.clamp(EDGE_MARGIN, max_left));
    let top_px = px(raw_top.clamp(32.0, max_top));
    let is_recent_files = submenu == ActiveSubmenu::RecentFiles;

    div()
        .id("active-flyout-submenu")
        .occlude()
        .absolute()
        .top(top_px)
        .left(left_px)
        .w(px(clamped_width))
        .max_h(px(max_height))
        .overflow_scroll()
        .rounded(px(6.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.elevated_bg)
        .p(px(if is_recent_files { 6.0 } else { 5.0 }))
        .flex()
        .flex_col()
        .gap(px(if is_recent_files { 2.0 } else { 1.0 }))
        .text_size(px(12.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .children(items)
}

fn build_recent_files_submenu_items(
    recent_files: &[PathBuf],
    starred_recent_files: &[PathBuf],
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> Vec<AnyElement> {
    let unstarred_recent: Vec<&PathBuf> = recent_files
        .iter()
        .filter(|path| !is_recent_file_starred(starred_recent_files, path))
        .collect();

    if starred_recent_files.is_empty() && unstarred_recent.is_empty() {
        return vec![
            div()
                .px(px(12.0))
                .py(px(6.0))
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child("No recent files")
                .into_any_element(),
        ];
    }

    let mut items: Vec<AnyElement> = Vec::new();

    for (idx, path) in starred_recent_files.iter().enumerate() {
        items.push(render_recent_file_row(
            SharedString::from(format!("recent-starred-{}", idx)),
            SharedString::from(format!("recent-starred-btn-{}", idx)),
            path,
            true,
            palette,
            cx,
        ));
    }

    if !starred_recent_files.is_empty() && !unstarred_recent.is_empty() {
        items.push(menu_separator(palette));
    }

    for (idx, path) in unstarred_recent.iter().enumerate() {
        items.push(render_recent_file_row(
            SharedString::from(format!("recent-item-{}", idx)),
            SharedString::from(format!("recent-star-btn-{}", idx)),
            path,
            false,
            palette,
            cx,
        ));
    }

    items.push(menu_separator(palette));
    if unstarred_recent.is_empty() {
        items.push(
            div()
                .id("menu-item-clear-recent-disabled")
                .flex()
                .items_center()
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(4.0))
                .text_color(palette.text_muted)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(div().w(px(14.0)))
                        .child("Clear Recent Files"),
                )
                .into_any_element(),
        );
    } else {
        items.push(menu_item(
            "Clear Recent Files",
            None,
            None,
            palette,
            cx.listener(|ws, _, _window, cx| {
                ws.close_menus(cx);
                ws.clear_recent_files(cx);
            }),
        ));
    }
    items
}

fn render_recent_file_row(
    row_id: SharedString,
    star_btn_id: SharedString,
    path: &Path,
    is_starred: bool,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> AnyElement {
    let path_for_open = path.to_path_buf();
    let path_for_star = path.to_path_buf();
    let (name, parent_hint) = format_recent_file_label(path);
    let star_glyph = if is_starred { "★" } else { "☆" };
    let star_color = if is_starred {
        palette.dirty_dot
    } else {
        palette.text_muted
    };

    div()
        .id(row_id)
        .flex()
        .items_center()
        .justify_between()
        .min_h(px(28.0))
        .gap(px(12.0))
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(4.0))
        .overflow_hidden()
        .text_color(palette.text_primary)
        .cursor_pointer()
        .hover(move |s| s.bg(palette.tab_hover_bg))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.open_path(path_for_open.clone(), window, cx);
            }),
        )
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap(px(8.0))
                .overflow_hidden()
                .child(
                    div()
                        .id(star_btn_id)
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .w(px(22.0))
                        .h(px(22.0))
                        .rounded(px(4.0))
                        .text_size(px(13.0))
                        .text_color(star_color)
                        .cursor_pointer()
                        .hover(move |s| s.bg(palette.border_subtle).text_color(palette.dirty_dot))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |ws, _, _window, cx| {
                                cx.stop_propagation();
                                ws.toggle_recent_file_star(path_for_star.clone(), cx);
                            }),
                        )
                        .child(star_glyph),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .child(SharedString::from(name)),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child(SharedString::from(parent_hint)),
        )
        .into_any_element()
}

fn build_tab_position_submenu_items(
    settings: &AppSettings,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> Vec<AnyElement> {
    vec![
        menu_item(
            "Top",
            Some("Ctrl+Shift+T"),
            Some(settings.tab_position == TabPosition::Top),
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.set_tab_position(TabPosition::Top, window, cx);
            }),
        ),
        menu_item(
            "Left",
            None,
            Some(settings.tab_position == TabPosition::Left),
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.set_tab_position(TabPosition::Left, window, cx);
            }),
        ),
        menu_item(
            "Right",
            None,
            Some(settings.tab_position == TabPosition::Right),
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.set_tab_position(TabPosition::Right, window, cx);
            }),
        ),
    ]
}

fn build_themes_submenu_items(
    themes: &[ThemeInfo],
    resolved_theme_id: &str,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> Vec<AnyElement> {
    if themes.is_empty() {
        return vec![
            div()
                .px(px(12.0))
                .py(px(6.0))
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child("No theme plugins found")
                .into_any_element(),
        ];
    }

    themes
        .iter()
        .map(|theme| {
            let theme_id = theme.id.clone();
            let item_id = SharedString::from(format!("theme-item-{}", theme.id));
            let is_active = theme.id.eq_ignore_ascii_case(resolved_theme_id);
            let shortcut = if is_active { Some("Ctrl+Shift+L") } else { None };
            menu_item_with_id(
                item_id,
                theme.name.clone(),
                shortcut,
                Some(is_active),
                palette,
                cx.listener(move |ws, _, window, cx| {
                    ws.close_menus(cx);
                    ws.select_theme(theme_id.clone(), window, cx);
                }),
            )
        })
        .collect()
}

fn build_font_family_submenu_items(
    settings: &AppSettings,
    preferred_fonts: &[String],
    other_fonts: &[String],
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> Vec<AnyElement> {
    let mut items = Vec::with_capacity(preferred_fonts.len() + other_fonts.len() + 2);

    for (idx, font_name) in preferred_fonts.iter().enumerate() {
        let chosen = font_name.clone();
        let is_selected = font_name.eq_ignore_ascii_case(&settings.font_family);
        items.push(menu_item_with_id(
            SharedString::from(format!("font-pref-{}", idx)),
            font_name.clone(),
            None,
            Some(is_selected),
            palette,
            cx.listener(move |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.set_font_family(chosen.clone(), window, cx);
            }),
        ));
    }

    if !preferred_fonts.is_empty() && !other_fonts.is_empty() {
        items.push(menu_separator(palette));
    }

    for (idx, font_name) in other_fonts.iter().enumerate() {
        let chosen = font_name.clone();
        let is_selected = font_name.eq_ignore_ascii_case(&settings.font_family);
        items.push(menu_item_with_id(
            SharedString::from(format!("font-other-{}", idx)),
            font_name.clone(),
            None,
            Some(is_selected),
            palette,
            cx.listener(move |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.set_font_family(chosen.clone(), window, cx);
            }),
        ));
    }

    items
}

fn build_font_size_submenu_items(
    settings: &AppSettings,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> Vec<AnyElement> {
    let active_size = settings.clamped_font_size().round() as u32;
    PRESET_FONT_SIZES
        .iter()
        .map(|&pt| {
            let is_active = pt == active_size;
            let label = format!("{} pt", pt);
            menu_item(
                label,
                None,
                Some(is_active),
                palette,
                cx.listener(move |ws, _, window, cx| {
                    ws.close_menus(cx);
                    ws.set_font_size(pt as f32, window, cx);
                }),
            )
        })
        .collect()
}

fn build_zoom_submenu_items(
    settings: &AppSettings,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> Vec<AnyElement> {
    let active_zoom = settings.clamped_zoom_percent();
    let mut items = vec![
        menu_item(
            "Zoom In",
            Some("Ctrl+="),
            None,
            palette,
            cx.listener(|ws, _, _window, cx| {
                ws.close_menus(cx);
                ws.adjust_zoom_percent(crate::storage::ZOOM_STEP_PERCENT, cx);
            }),
        ),
        menu_item(
            "Zoom Out",
            Some("Ctrl+-"),
            None,
            palette,
            cx.listener(|ws, _, _window, cx| {
                ws.close_menus(cx);
                ws.adjust_zoom_percent(-crate::storage::ZOOM_STEP_PERCENT, cx);
            }),
        ),
        menu_item(
            "Reset Zoom (100%)",
            Some("Ctrl+0"),
            None,
            palette,
            cx.listener(|ws, _, _window, cx| {
                ws.close_menus(cx);
                ws.reset_zoom(cx);
            }),
        ),
        menu_separator(palette),
    ];

    for &percent in PRESET_ZOOM_LEVELS {
        let is_active = percent == active_zoom;
        let label = format!("{}%", percent);
        items.push(menu_item(
            label,
            None,
            Some(is_active),
            palette,
            cx.listener(move |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.set_zoom_percent(percent, window, cx);
            }),
        ));
    }

    items
}

fn build_indentation_submenu_items(
    indent_style: IndentStyle,
    active_spaces: usize,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> Vec<AnyElement> {
    let is_tabs = indent_style == IndentStyle::Tabs;
    let is_spaces = indent_style == IndentStyle::Spaces;
    let is_custom = is_spaces && !PRESET_INDENT_SPACES.contains(&active_spaces);

    let mut items = vec![
        menu_item(
            "Indent with Tabs",
            None,
            Some(is_tabs),
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.set_indent_style(IndentStyle::Tabs, window, cx);
            }),
        ),
        menu_item(
            "Indent with Spaces",
            None,
            Some(is_spaces),
            palette,
            cx.listener(|ws, _, window, cx| {
                ws.close_menus(cx);
                ws.set_indent_style(IndentStyle::Spaces, window, cx);
            }),
        ),
        menu_separator(palette),
    ];

    for &count in PRESET_INDENT_SPACES {
        let is_selected = is_spaces && active_spaces == count;
        items.push(menu_item(
            format!("{} Spaces", count),
            None,
            Some(is_selected),
            palette,
            cx.listener(move |ws, _, window, cx| {
                ws.close_menus(cx);
                ws.set_indent_spaces(count, window, cx);
            }),
        ));
    }

    items.push(menu_separator(palette));
    let custom_label = if is_custom {
        format!("Custom ({} Spaces)...", active_spaces)
    } else {
        "Custom Spaces...".to_owned()
    };
    items.push(menu_item(
        custom_label,
        None,
        Some(is_custom),
        palette,
        cx.listener(|ws, _, window, cx| {
            ws.close_menus(cx);
            ws.open_custom_indent_picker(window, cx);
        }),
    ));

    items
}

fn format_recent_file_label(path: &Path) -> (String, String) {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_else(|| path.to_str().unwrap_or("file"))
        .to_owned();

    let parent_str = path
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    let max_parent_chars = 28usize;
    let char_count = parent_str.chars().count();
    let compact_parent = if char_count <= max_parent_chars {
        parent_str
    } else {
        let tail: String = parent_str
            .chars()
            .skip(char_count - (max_parent_chars - 1))
            .collect();
        format!("…{}", tail)
    };

    (file_name, compact_parent)
}

fn submenu_trigger(
    id: &'static str,
    label: &'static str,
    target: ActiveSubmenu,
    open_submenu: Option<ActiveSubmenu>,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> AnyElement {
    let is_open = open_submenu == Some(target);
    let bg = if is_open {
        palette.tab_hover_bg
    } else {
        gpui::transparent_black().into()
    };

    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(4.0))
        .bg(bg)
        .text_color(palette.text_primary)
        .cursor_pointer()
        .hover(move |s| s.bg(palette.tab_hover_bg))
        .on_mouse_move(cx.listener(move |ws, _, _window, cx| {
            ws.set_open_submenu(Some(target), cx);
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, _, _window, cx| {
                cx.stop_propagation();
                let next = if is_open { None } else { Some(target) };
                ws.set_open_submenu(next, cx);
            }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(div().w(px(14.0)))
                .child(label),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child("▸"),
        )
        .into_any_element()
}

fn parent_menu_item<F>(
    label: impl Into<SharedString>,
    shortcut: Option<&'static str>,
    checked: Option<bool>,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
    on_click: F,
) -> AnyElement
where
    F: Fn(&mut OxideWorkspace, &gpui::MouseUpEvent, &mut gpui::Window, &mut Context<OxideWorkspace>)
        + 'static,
{
    let label: SharedString = label.into();
    let is_checked = checked.unwrap_or(false);
    let check_glyph = if is_checked { "✓" } else { "" };

    div()
        .id(SharedString::from(format!("parent-menu-item-{}", label)))
        .flex()
        .items_center()
        .justify_between()
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(4.0))
        .text_color(if is_checked {
            palette.accent
        } else {
            palette.text_primary
        })
        .cursor_pointer()
        .hover(move |s| s.bg(palette.tab_hover_bg))
        .on_mouse_move(cx.listener(|ws, _, _window, cx| {
            ws.set_open_submenu(None, cx);
        }))
        .on_mouse_up(MouseButton::Left, cx.listener(on_click))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .w(px(14.0))
                        .text_size(px(11.5))
                        .text_color(palette.accent)
                        .child(check_glyph),
                )
                .child(label),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child(shortcut.unwrap_or("")),
        )
        .into_any_element()
}

fn disabled_parent_menu_item(
    label: &'static str,
    shortcut: Option<&'static str>,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> AnyElement {
    div()
        .id(SharedString::from(format!("parent-menu-item-{}", label)))
        .flex()
        .items_center()
        .justify_between()
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(4.0))
        .text_color(palette.text_muted)
        .on_mouse_move(cx.listener(|ws, _, _window, cx| {
            ws.set_open_submenu(None, cx);
        }))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(div().w(px(14.0)))
                .child(label),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child(shortcut.unwrap_or("")),
        )
        .into_any_element()
}

fn menu_item<F>(
    label: impl Into<SharedString>,
    shortcut: Option<&'static str>,
    checked: Option<bool>,
    palette: ThemePalette,
    on_click: F,
) -> AnyElement
where
    F: Fn(&gpui::MouseUpEvent, &mut gpui::Window, &mut gpui::App) + 'static,
{
    let label: SharedString = label.into();
    let id = SharedString::from(format!("menu-item-{}", label));
    menu_item_with_id(id, label, shortcut, checked, palette, on_click)
}

fn menu_item_with_id<F>(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    shortcut: Option<&'static str>,
    checked: Option<bool>,
    palette: ThemePalette,
    on_click: F,
) -> AnyElement
where
    F: Fn(&gpui::MouseUpEvent, &mut gpui::Window, &mut gpui::App) + 'static,
{
    let is_checked = checked.unwrap_or(false);
    let check_glyph = if is_checked { "✓" } else { "" };

    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(4.0))
        .text_color(if is_checked {
            palette.accent
        } else {
            palette.text_primary
        })
        .cursor_pointer()
        .hover(move |s| s.bg(palette.tab_hover_bg))
        .on_mouse_up(MouseButton::Left, on_click)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .w(px(14.0))
                        .text_size(px(11.5))
                        .text_color(palette.accent)
                        .child(check_glyph),
                )
                .child(label.into()),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child(shortcut.unwrap_or("")),
        )
        .into_any_element()
}

fn menu_separator(palette: ThemePalette) -> AnyElement {
    div()
        .h(px(1.0))
        .my(px(4.0))
        .mx(px(4.0))
        .bg(palette.border_subtle)
        .into_any_element()
}
