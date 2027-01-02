#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod ui;

pub use oxidepad::{editor, storage, syntax, theme, updater};

use std::path::PathBuf;

use gpui::{
    App, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds, WindowOptions,
    prelude::*, px, size,
};
use gpui_platform::application;

use crate::actions::*;
use crate::storage::{SessionStore, StartupAction, coordinate_startup, resolve_cli_paths};
use crate::ui::OxideWorkspace;

#[cfg(target_os = "macos")]
macro_rules! bind_mod {
    ($suffix:literal, $action:expr, $ctx:expr) => {
        KeyBinding::new(concat!("cmd-", $suffix), $action, $ctx)
    };
}

#[cfg(not(target_os = "macos"))]
macro_rules! bind_mod {
    ($suffix:literal, $action:expr, $ctx:expr) => {
        KeyBinding::new(concat!("ctrl-", $suffix), $action, $ctx)
    };
}

fn register_keybindings(cx: &mut App) {
    cx.bind_keys([
        // Workspace & file shortcuts
        bind_mod!("n", NewTab, None),
        bind_mod!("t", NewTab, None),
        bind_mod!("o", OpenFile, None),
        bind_mod!("s", SaveFile, None),
        bind_mod!("shift-s", SaveFileAs, None),
        bind_mod!("w", CloseActiveTab, None),
        bind_mod!("shift-t", CycleTabPosition, None),
        bind_mod!("shift-w", ReopenClosedTab, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, None),
        KeyBinding::new("ctrl-shift-pageup", MoveTabBackward, None),
        KeyBinding::new("ctrl-shift-pagedown", MoveTabForward, None),
        bind_mod!("shift-l", CycleTheme, None),
        KeyBinding::new("alt-z", ToggleWordWrap, None),
        bind_mod!("shift-8", ToggleShowWhitespace, None),
        bind_mod!("=", ZoomIn, None),
        bind_mod!("-", ZoomOut, None),
        bind_mod!("0", ZoomReset, None),
        bind_mod!("f", ShowFind, None),
        bind_mod!("h", ShowReplace, None),
        bind_mod!("g", ShowGoToLine, None),
        KeyBinding::new("escape", DismissOverlay, None),
        KeyBinding::new("f1", ShowAbout, None),
        KeyBinding::new("f2", RenameTab, None),
        KeyBinding::new("f3", FindNextAction, None),
        KeyBinding::new("shift-f3", FindPreviousAction, None),
        bind_mod!("q", QuitApp, None),
        // Main code editor navigation & editing
        KeyBinding::new("backspace", EditorBackspace, Some("EditorView")),
        KeyBinding::new("shift-backspace", EditorBackspace, Some("EditorView")),
        bind_mod!("backspace", EditorDeleteWordBackward, Some("EditorView")),
        KeyBinding::new("delete", EditorDelete, Some("EditorView")),
        KeyBinding::new("enter", EditorEnter, Some("EditorView")),
        KeyBinding::new("tab", EditorTab, Some("EditorView")),
        KeyBinding::new("shift-tab", EditorBacktab, Some("EditorView")),
        KeyBinding::new("left", EditorLeft, Some("EditorView")),
        KeyBinding::new("right", EditorRight, Some("EditorView")),
        KeyBinding::new("up", EditorUp, Some("EditorView")),
        KeyBinding::new("down", EditorDown, Some("EditorView")),
        bind_mod!("left", EditorWordLeft, Some("EditorView")),
        bind_mod!("right", EditorWordRight, Some("EditorView")),
        KeyBinding::new("home", EditorHome, Some("EditorView")),
        KeyBinding::new("end", EditorEnd, Some("EditorView")),
        bind_mod!("home", EditorDocStart, Some("EditorView")),
        bind_mod!("end", EditorDocEnd, Some("EditorView")),
        KeyBinding::new("pageup", EditorPageUp, Some("EditorView")),
        KeyBinding::new("pagedown", EditorPageDown, Some("EditorView")),
        KeyBinding::new("shift-left", EditorSelectLeft, Some("EditorView")),
        KeyBinding::new("shift-right", EditorSelectRight, Some("EditorView")),
        KeyBinding::new("shift-up", EditorSelectUp, Some("EditorView")),
        KeyBinding::new("shift-down", EditorSelectDown, Some("EditorView")),
        bind_mod!("shift-left", EditorSelectWordLeft, Some("EditorView")),
        bind_mod!("shift-right", EditorSelectWordRight, Some("EditorView")),
        KeyBinding::new("shift-home", EditorSelectHome, Some("EditorView")),
        KeyBinding::new("shift-end", EditorSelectEnd, Some("EditorView")),
        bind_mod!("shift-home", EditorSelectDocStart, Some("EditorView")),
        bind_mod!("shift-end", EditorSelectDocEnd, Some("EditorView")),
        bind_mod!("a", EditorSelectAll, Some("EditorView")),
        bind_mod!("c", EditorCopy, Some("EditorView")),
        bind_mod!("x", EditorCut, Some("EditorView")),
        bind_mod!("v", EditorPaste, Some("EditorView")),
        bind_mod!("z", EditorUndo, Some("EditorView")),
        bind_mod!("y", EditorRedo, Some("EditorView")),
        bind_mod!("shift-z", EditorRedo, Some("EditorView")),
        bind_mod!("d", EditorDuplicateLine, Some("EditorView")),
        bind_mod!("shift-k", EditorDeleteLine, Some("EditorView")),
        // Single-line overlay inputs (Find / Replace / Go to Line)
        KeyBinding::new("backspace", MiniBackspace, Some("MiniTextInput")),
        bind_mod!("backspace", MiniDeleteWordBackward, Some("MiniTextInput")),
        KeyBinding::new("delete", MiniDelete, Some("MiniTextInput")),
        KeyBinding::new("left", MiniLeft, Some("MiniTextInput")),
        KeyBinding::new("right", MiniRight, Some("MiniTextInput")),
        KeyBinding::new("home", MiniHome, Some("MiniTextInput")),
        KeyBinding::new("end", MiniEnd, Some("MiniTextInput")),
        KeyBinding::new("shift-left", MiniSelectLeft, Some("MiniTextInput")),
        KeyBinding::new("shift-right", MiniSelectRight, Some("MiniTextInput")),
        KeyBinding::new("enter", MiniSubmit, Some("MiniTextInput")),
        bind_mod!("a", MiniSelectAll, Some("MiniTextInput")),
        bind_mod!("c", MiniCopy, Some("MiniTextInput")),
        bind_mod!("x", MiniCut, Some("MiniTextInput")),
        bind_mod!("v", MiniPaste, Some("MiniTextInput")),
    ]);
}

/// Registers OS system menus (used on platforms with a global menu bar such as macOS).
fn register_system_menus(cx: &mut App) {
    cx.set_menus([
        Menu::new("File").items([
            MenuItem::action("New Tab", NewTab),
            MenuItem::action("Open...", OpenFile),
            MenuItem::separator(),
            MenuItem::action("Save", SaveFile),
            MenuItem::action("Save As...", SaveFileAs),
            MenuItem::action("Toggle Autosave", ToggleAutosave),
            MenuItem::separator(),
            MenuItem::action("Rename Tab", RenameTab),
            MenuItem::action("Close Tab", CloseActiveTab),
            MenuItem::action("Reopen Closed Tab", ReopenClosedTab),
            MenuItem::separator(),
            MenuItem::action("Exit", QuitApp),
        ]),
        Menu::new("Edit").items([
            MenuItem::action("Undo", EditorUndo),
            MenuItem::action("Redo", EditorRedo),
            MenuItem::separator(),
            MenuItem::action("Cut", EditorCut),
            MenuItem::action("Copy", EditorCopy),
            MenuItem::action("Paste", EditorPaste),
            MenuItem::action("Select All", EditorSelectAll),
            MenuItem::action("Duplicate Line", EditorDuplicateLine),
            MenuItem::action("Delete Line", EditorDeleteLine),
            MenuItem::separator(),
            MenuItem::action("Find...", ShowFind),
            MenuItem::action("Replace...", ShowReplace),
            MenuItem::action("Go to Line...", ShowGoToLine),
        ]),
        Menu::new("View").items([
            MenuItem::action("Tabs on Top", SetTabsTop),
            MenuItem::action("Tabs on Left", SetTabsLeft),
            MenuItem::action("Tabs on Right", SetTabsRight),
            MenuItem::separator(),
            MenuItem::action("Cycle Theme", CycleTheme),
            MenuItem::action("Toggle Word Wrap", ToggleWordWrap),
            MenuItem::action("Toggle Line Numbers", ToggleLineNumbers),
            MenuItem::action("Show Hidden Characters", ToggleShowWhitespace),
            MenuItem::separator(),
            MenuItem::action("Indent with Tabs", UseTabsIndentation),
            MenuItem::action("Indent with Spaces", UseSpacesIndentation),
            MenuItem::separator(),
            MenuItem::action("Reload Plugins", ReloadPlugins),
            MenuItem::separator(),
            MenuItem::action("Zoom In", ZoomIn),
            MenuItem::action("Zoom Out", ZoomOut),
            MenuItem::action("Reset Zoom", ZoomReset),
        ]),
        Menu::new("Help").items([
            MenuItem::action(
                "Check for Updates on Startup",
                ToggleCheckUpdatesOnStartup,
            ),
            MenuItem::separator(),
            MenuItem::action("About OxidePad", ShowAbout),
        ]),
    ]);
}

fn main() {
    let cli_files = resolve_cli_paths(std::env::args_os().skip(1).map(PathBuf::from).collect());

    // When opening document(s) (e.g. from Windows Explorer), hand them off to an already-running
    // OxidePad instance instead of spawning a duplicate window whenever possible.
    let single_instance = match coordinate_startup(&SessionStore::default_app_dir(), &cli_files) {
        StartupAction::ForwardedToExisting => return,
        StartupAction::RunApp(handle) => handle,
    };
    let mut single_instance = Some(single_instance);

    application().run(move |cx: &mut App| {
        // Fallback when no workspace window handles QuitApp (OxideWorkspace flushes autosave first).
        cx.on_action(|_: &QuitApp, cx| cx.quit());
        register_keybindings(cx);
        register_system_menus(cx);

        let bounds = Bounds::centered(None, size(px(1080.0), px(720.0)), cx);
        let cli_files_for_window = cli_files.clone();
        let single_instance_for_window = single_instance.take();

        cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("OxidePad".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    OxideWorkspace::new(
                        cli_files_for_window,
                        single_instance_for_window,
                        window,
                        cx,
                    )
                })
            },
        )
        .detach_and_log_err(cx);

        cx.on_window_closed(|cx, _window_id| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}
