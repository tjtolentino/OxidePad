use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder, px,
};

use crate::actions::{
    CloseActiveTab, DismissOverlay, FindNextAction, FindPreviousAction, NewTab, NextTab, OpenFile,
    PreviousTab, ReloadSyntaxPlugins, ReopenClosedTab, SaveFile, SaveFileAs, ShowFind,
    ShowGoToLine, ShowReplace, ToggleAutosave, ToggleLineNumbers, ToggleTabOrientation,
    ToggleTheme, ToggleWordWrap, ZoomIn, ZoomOut, ZoomReset,
};
use crate::editor::Document;
use crate::storage::{
    AppSettings, SessionStore, TabOrientation, write_file_atomic,
};
use crate::syntax::{SyntaxInfo, SyntaxRegistry};
use crate::theme::ThemePalette;
use crate::ui::editor_view::EditorView;
use crate::ui::find_bar::{OverlayBarProps, OverlayMode, render_overlay_bar};
use crate::ui::mini_input::MiniTextInput;
use crate::ui::status_bar::{StatusSnapshot, render_status_bar};
use crate::ui::tab_bar::{TabSummary, render_horizontal_tabs, render_vertical_tabs};
use crate::ui::toolbar::render_toolbar;

pub struct OxideWorkspace {
    focus_handle: FocusHandle,
    pub editor: Entity<EditorView>,
    find_input: Entity<MiniTextInput>,
    replace_input: Entity<MiniTextInput>,
    goto_input: Entity<MiniTextInput>,
    overlay_mode: Option<OverlayMode>,
    show_syntax_picker: bool,
    session_store: SessionStore,
    bundled_plugins_dir: PathBuf,
    status_notice: String,
}

impl OxideWorkspace {
    pub fn new(cli_files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let session_store = SessionStore::with_default_dir();
        let _ = session_store.ensure_dirs();
        let bundled_plugins_dir = locate_bundled_plugins_dir();

        let syntax_registry = Arc::new(build_syntax_registry(
            &bundled_plugins_dir,
            &session_store.user_plugins_syntaxes_dir(),
        ));

        let (settings, mut docs, mut active_idx, mut next_untitled) =
            if let Some((manifest, restored_tabs)) = session_store.load_session(&syntax_registry) {
                let docs: Vec<Document> = restored_tabs.into_iter().map(|t| t.document).collect();
                (
                    manifest.settings,
                    docs,
                    manifest.active_tab_index,
                    manifest.next_untitled_index.max(1),
                )
            } else {
                (AppSettings::default(), Vec::new(), 0, 1)
            };

        for path in cli_files {
            if let Some(existing) = docs
                .iter()
                .position(|d| d.file_path.as_deref() == Some(path.as_path()))
            {
                active_idx = existing;
                continue;
            }
            if let Ok(raw) = fs::read_to_string(&path) {
                let id = format!("tab-{}", next_untitled);
                next_untitled += 1;
                let title = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Untitled")
                    .to_owned();
                let syntax = syntax_registry.detect_syntax_id(Some(&path));
                let mut doc = Document::from_raw_text(id, title, Some(path), &raw, syntax);
                doc.mark_saved();
                docs.push(doc);
                active_idx = docs.len() - 1;
            }
        }

        let palette = ThemePalette::for_mode(settings.theme);

        let editor = cx.new(|cx| {
            EditorView::new(
                docs,
                active_idx,
                next_untitled,
                syntax_registry.clone(),
                settings,
                cx,
            )
        });
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();

        let find_input = cx.new(|cx| MiniTextInput::new("Find text...", palette, cx));
        let replace_input = cx.new(|cx| MiniTextInput::new("Replace with...", palette, cx));
        let goto_input = cx.new(|cx| MiniTextInput::new("Line number...", palette, cx));

        let weak_ws = cx.weak_entity();
        find_input.update(cx, |input, _cx| {
            let ws_change = weak_ws.clone();
            input.set_on_change(move |query, _window, cx| {
                let q = query.to_owned();
                let _ = ws_change.update(cx, |ws, cx| {
                    ws.editor.update(cx, |ed, cx| {
                        ed.find_query = q;
                        cx.notify();
                    });
                    cx.notify();
                });
            });
            let ws_submit = weak_ws.clone();
            input.set_on_submit(move |_, window, cx| {
                let _ = ws_submit.update(cx, |ws, cx| {
                    ws.find_next(window, cx);
                });
            });
        });

        replace_input.update(cx, |input, _cx| {
            let ws_submit = weak_ws.clone();
            input.set_on_submit(move |_, window, cx| {
                let _ = ws_submit.update(cx, |ws, cx| {
                    ws.replace_next(window, cx);
                });
            });
        });

        goto_input.update(cx, |input, _cx| {
            let ws_submit = weak_ws.clone();
            input.set_on_submit(move |_, window, cx| {
                let _ = ws_submit.update(cx, |ws, cx| {
                    ws.execute_go_to_line(window, cx);
                });
            });
        });

        let focus_handle = cx.focus_handle();
        let editor_fh = editor.focus_handle(cx);
        window.focus(&editor_fh, cx);

        let workspace = Self {
            focus_handle,
            editor,
            find_input,
            replace_input,
            goto_input,
            overlay_mode: None,
            show_syntax_picker: false,
            session_store,
            bundled_plugins_dir,
            status_notice: "Ready".to_owned(),
        };

        workspace.start_autosave_loop(cx);
        workspace
    }

    fn start_autosave_loop(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |weak_ws, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(3))
                    .await;
                let keep_running = cx.update(|cx| {
                    weak_ws
                        .update(cx, |ws, cx| {
                            ws.run_autosave_pass(false, cx);
                        })
                        .is_ok()
                });
                if !keep_running {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn run_autosave_pass(&mut self, force_notice: bool, cx: &mut Context<Self>) {
        let store = self.session_store.clone();
        let mut saved_count = 0usize;
        self.editor.update(cx, |ed, cx| {
            if let Ok(count) = store.perform_autosave(
                &ed.settings,
                &mut ed.documents,
                ed.active_index,
                ed.next_untitled_counter,
            ) {
                saved_count = count;
                if count > 0 {
                    cx.notify();
                }
            }
        });
        if saved_count > 0 {
            self.status_notice = "Autosaved".to_owned();
            cx.notify();
        } else if force_notice {
            cx.notify();
        }
    }

    pub fn create_new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            let idx = ed.next_untitled_counter;
            ed.next_untitled_counter += 1;
            let doc = Document::new_untitled(format!("tab-{}", idx), idx);
            ed.documents.push(doc);
            ed.active_index = ed.documents.len() - 1;
            cx.notify();
        });
        self.show_syntax_picker = false;
        self.focus_editor(window, cx);
        self.run_autosave_pass(false, cx);
    }

    pub fn activate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            if index < ed.documents.len() {
                ed.active_index = index;
                cx.notify();
            }
        });
        self.show_syntax_picker = false;
        self.focus_editor(window, cx);
    }

    pub fn close_tab_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let mut removed_id: Option<String> = None;
        self.editor.update(cx, |ed, cx| {
            if index >= ed.documents.len() {
                return;
            }
            let removed = ed.documents.remove(index);
            removed_id = Some(removed.id.clone());
            if !removed.is_empty() || removed.file_path.is_some() {
                ed.closed_documents.push(removed);
                if ed.closed_documents.len() > 20 {
                    ed.closed_documents.remove(0);
                }
            }
            if ed.documents.is_empty() {
                let n = ed.next_untitled_counter;
                ed.next_untitled_counter += 1;
                ed.documents
                    .push(Document::new_untitled(format!("tab-{}", n), n));
                ed.active_index = 0;
            } else if ed.active_index >= ed.documents.len() {
                ed.active_index = ed.documents.len() - 1;
            } else if index < ed.active_index {
                ed.active_index = ed.active_index.saturating_sub(1);
            }
            cx.notify();
        });

        if let Some(id) = removed_id {
            let _ = self.session_store.remove_recovery_buffer(&id);
        }
        self.focus_editor(window, cx);
        self.run_autosave_pass(false, cx);
    }

    pub fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut reopened_title: Option<String> = None;
        self.editor.update(cx, |ed, cx| {
            if let Some(doc) = ed.closed_documents.pop() {
                reopened_title = Some(doc.display_title());
                ed.documents.push(doc);
                ed.active_index = ed.documents.len() - 1;
                cx.notify();
            }
        });
        if let Some(title) = reopened_title {
            self.status_notice = format!("Reopened {}", title);
            self.focus_editor(window, cx);
            self.run_autosave_pass(false, cx);
        }
    }

    pub fn cycle_tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            let count = ed.documents.len();
            if count <= 1 {
                return;
            }
            ed.active_index = if forward {
                (ed.active_index + 1) % count
            } else {
                (ed.active_index + count - 1) % count
            };
            cx.notify();
        });
        self.focus_editor(window, cx);
    }

    pub fn open_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx
            .background_executor()
            .spawn(async move { rfd::FileDialog::new().pick_files() });

        cx.spawn_in(window, async move |weak_ws, cx| {
            let Some(paths) = task.await else {
                return;
            };
            let _ = weak_ws.update_in(cx, |ws, window, cx| {
                for path in paths {
                    ws.open_path(path, window, cx);
                }
            });
        })
        .detach();
    }

    pub fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let raw = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) => {
                self.status_notice = format!("Open failed: {}", err);
                cx.notify();
                return;
            }
        };

        let display_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled")
            .to_owned();

        self.editor.update(cx, |ed, cx| {
            if let Some(existing) = ed
                .documents
                .iter()
                .position(|d| d.file_path.as_deref() == Some(path.as_path()))
            {
                ed.active_index = existing;
                cx.notify();
                return;
            }

            let replace_blank_untitled = ed.documents.len() == 1
                && ed.documents[0].file_path.is_none()
                && !ed.documents[0].is_dirty()
                && ed.documents[0].is_empty();

            let id = format!("tab-{}", ed.next_untitled_counter);
            ed.next_untitled_counter += 1;
            let syntax = ed.syntax_registry.detect_syntax_id(Some(&path));
            let mut doc =
                Document::from_raw_text(id, display_name.clone(), Some(path), &raw, syntax);
            doc.mark_saved();

            if replace_blank_untitled {
                ed.documents[0] = doc;
                ed.active_index = 0;
            } else {
                ed.documents.push(doc);
                ed.active_index = ed.documents.len() - 1;
            }
            cx.notify();
        });

        self.status_notice = format!("Opened {}", display_name);
        self.focus_editor(window, cx);
        self.run_autosave_pass(false, cx);
    }

    pub fn save_active_tab(
        &mut self,
        force_save_as: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (existing_path, suggested_name) = {
            let ed = self.editor.read(cx);
            let doc = ed.active_doc();
            (doc.file_path.clone(), doc.display_title())
        };

        if !force_save_as && let Some(target_path) = existing_path {
            self.write_active_doc_to_path(target_path, cx);
            self.focus_editor(window, cx);
            return;
        }

        let task = cx.background_executor().spawn(async move {
            rfd::FileDialog::new()
                .set_file_name(suggested_name)
                .save_file()
        });

        cx.spawn_in(window, async move |weak_ws, cx| {
            let Some(chosen_path) = task.await else {
                return;
            };
            let _ = weak_ws.update_in(cx, |ws, window, cx| {
                ws.write_active_doc_to_path(chosen_path, cx);
                ws.focus_editor(window, cx);
            });
        })
        .detach();
    }

    fn write_active_doc_to_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let mut save_result: anyhow::Result<(String, String)> = Ok((String::new(), String::new()));
        self.editor.update(cx, |ed, cx| {
            let detected = ed.syntax_registry.detect_syntax_id(Some(&path));
            let doc = ed.active_doc_mut();
            let encoded = doc.encoded_for_disk();
            match write_file_atomic(&path, encoded.as_bytes()) {
                Ok(()) => {
                    let should_update_syntax = doc.syntax_id == "plain" && detected != "plain";
                    doc.set_file_path(path.clone(), should_update_syntax.then_some(detected));
                    doc.mark_saved();
                    save_result = Ok((doc.id.clone(), doc.display_title()));
                }
                Err(err) => {
                    save_result = Err(err);
                }
            }
            cx.notify();
        });

        match save_result {
            Ok((doc_id, name)) => {
                let _ = self.session_store.remove_recovery_buffer(&doc_id);
                self.status_notice = format!("Saved {}", name);
                self.run_autosave_pass(true, cx);
            }
            Err(err) => {
                self.status_notice = format!("Save failed: {}", err);
                cx.notify();
            }
        }
    }

    pub fn toggle_tab_orientation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            ed.settings.tab_orientation = ed.settings.tab_orientation.toggled();
            cx.notify();
        });
        self.focus_editor(window, cx);
        self.run_autosave_pass(false, cx);
    }

    pub fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let new_palette = self.editor.update(cx, |ed, cx| {
            ed.settings.theme = ed.settings.theme.toggled();
            cx.notify();
            ed.palette()
        });
        self.find_input
            .update(cx, |i, cx| i.set_palette(new_palette, cx));
        self.replace_input
            .update(cx, |i, cx| i.set_palette(new_palette, cx));
        self.goto_input
            .update(cx, |i, cx| i.set_palette(new_palette, cx));
        self.focus_editor(window, cx);
        self.run_autosave_pass(false, cx);
    }

    pub fn toggle_word_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            ed.settings.word_wrap = !ed.settings.word_wrap;
            cx.notify();
        });
        self.focus_editor(window, cx);
        self.run_autosave_pass(false, cx);
    }

    pub fn toggle_line_numbers(&mut self, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            ed.settings.show_line_numbers = !ed.settings.show_line_numbers;
            cx.notify();
        });
        self.run_autosave_pass(false, cx);
    }

    pub fn toggle_autosave(&mut self, cx: &mut Context<Self>) {
        let enabled = self.editor.update(cx, |ed, cx| {
            ed.settings.autosave_enabled = !ed.settings.autosave_enabled;
            cx.notify();
            ed.settings.autosave_enabled
        });
        self.status_notice = if enabled {
            "Autosave enabled".to_owned()
        } else {
            "Autosave paused".to_owned()
        };
        self.run_autosave_pass(true, cx);
    }

    pub fn toggle_active_line_ending(&mut self, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            let doc = ed.active_doc_mut();
            doc.line_ending = doc.line_ending.toggled();
            cx.notify();
        });
        cx.notify();
    }

    pub fn adjust_zoom(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            ed.settings.font_size = (ed.settings.font_size + delta).clamp(10.0, 32.0);
            cx.notify();
        });
        self.run_autosave_pass(false, cx);
    }

    pub fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            ed.settings.font_size = 14.0;
            cx.notify();
        });
        self.run_autosave_pass(false, cx);
    }

    pub fn toggle_syntax_picker(&mut self, cx: &mut Context<Self>) {
        self.show_syntax_picker = !self.show_syntax_picker;
        cx.notify();
    }

    pub fn select_syntax(&mut self, syntax_id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            ed.active_doc_mut().syntax_id = syntax_id;
            cx.notify();
        });
        self.show_syntax_picker = false;
        self.focus_editor(window, cx);
        self.run_autosave_pass(false, cx);
    }

    pub fn reload_syntax_plugins(&mut self, cx: &mut Context<Self>) {
        let reg = Arc::new(build_syntax_registry(
            &self.bundled_plugins_dir,
            &self.session_store.user_plugins_syntaxes_dir(),
        ));
        let count = reg
            .available_syntaxes()
            .iter()
            .filter(|s| s.is_plugin)
            .count();
        self.editor.update(cx, |ed, cx| {
            ed.syntax_registry = reg;
            cx.notify();
        });
        self.status_notice = format!("Loaded {} syntax plugins", count);
        cx.notify();
    }

    pub fn toggle_find_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay_mode == Some(OverlayMode::Find) {
            self.dismiss_overlay(window, cx);
        } else {
            self.open_overlay(OverlayMode::Find, window, cx);
        }
    }

    pub fn open_overlay(
        &mut self,
        mode: OverlayMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overlay_mode = Some(mode);
        self.show_syntax_picker = false;

        match mode {
            OverlayMode::Find | OverlayMode::Replace => {
                let selected = {
                    let ed = self.editor.read(cx);
                    let sel = ed.active_doc().selected_text();
                    (!sel.is_empty() && !sel.contains('\n')).then_some(sel)
                };
                if let Some(seed) = selected {
                    self.find_input
                        .update(cx, |input, cx| input.set_text(seed.clone(), window, cx));
                    self.editor.update(cx, |ed, cx| {
                        ed.find_query = seed;
                        cx.notify();
                    });
                }
                let fh = self.find_input.focus_handle(cx);
                window.focus(&fh, cx);
            }
            OverlayMode::GoToLine => {
                let (line, _) = self.editor.read(cx).active_doc().cursor_line_col_1based();
                self.goto_input
                    .update(cx, |input, cx| input.set_text(line.to_string(), window, cx));
                let fh = self.goto_input.focus_handle(cx);
                window.focus(&fh, cx);
            }
        }
        cx.notify();
    }

    pub fn dismiss_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay_mode = None;
        self.show_syntax_picker = false;
        self.editor.update(cx, |ed, cx| {
            ed.find_query.clear();
            cx.notify();
        });
        self.focus_editor(window, cx);
        cx.notify();
    }

    pub fn toggle_find_case_sensitive(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            ed.find_case_sensitive = !ed.find_case_sensitive;
            cx.notify();
        });
        cx.notify();
    }

    pub fn find_next(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let query = self.find_input.read(cx).text().to_owned();
        self.editor.update(cx, |ed, cx| {
            ed.find_query = query.clone();
            let cs = ed.find_case_sensitive;
            let _ = ed.active_doc_mut().find_next(&query, cs);
            ed.ensure_cursor_visible();
            cx.notify();
        });
        cx.notify();
    }

    pub fn find_previous(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let query = self.find_input.read(cx).text().to_owned();
        self.editor.update(cx, |ed, cx| {
            ed.find_query = query.clone();
            let cs = ed.find_case_sensitive;
            let _ = ed.active_doc_mut().find_previous(&query, cs);
            ed.ensure_cursor_visible();
            cx.notify();
        });
        cx.notify();
    }

    pub fn replace_next(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let query = self.find_input.read(cx).text().to_owned();
        let replacement = self.replace_input.read(cx).text().to_owned();
        self.editor.update(cx, |ed, cx| {
            let cs = ed.find_case_sensitive;
            let _ = ed
                .active_doc_mut()
                .replace_current_or_next(&query, &replacement, cs);
            ed.ensure_cursor_visible();
            cx.notify();
        });
        cx.notify();
    }

    pub fn replace_all(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let query = self.find_input.read(cx).text().to_owned();
        let replacement = self.replace_input.read(cx).text().to_owned();
        let replaced = self.editor.update(cx, |ed, cx| {
            let cs = ed.find_case_sensitive;
            let count = ed.active_doc_mut().replace_all(&query, &replacement, cs);
            ed.ensure_cursor_visible();
            cx.notify();
            count
        });
        self.status_notice = format!("Replaced {} occurrences", replaced);
        cx.notify();
    }

    pub fn execute_go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.goto_input.read(cx).text().trim().to_owned();
        if let Ok(target_line) = raw.parse::<usize>() {
            self.editor.update(cx, |ed, cx| {
                ed.active_doc_mut().go_to_line(target_line.max(1));
                ed.ensure_cursor_visible();
                cx.notify();
            });
            self.dismiss_overlay(window, cx);
        }
    }

    fn focus_editor(&self, window: &mut Window, cx: &mut App) {
        let fh = self.editor.focus_handle(cx);
        window.focus(&fh, cx);
    }

    fn render_syntax_popover(
        &self,
        syntaxes: &[SyntaxInfo],
        active_syntax_id: &str,
        palette: ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("syntax-picker-popover")
            .absolute()
            .bottom(px(30.0))
            .right(px(12.0))
            .w(px(220.0))
            .max_h(px(320.0))
            .overflow_scroll()
            .rounded(px(6.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.elevated_bg)
            .p(px(5.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .text_size(px(12.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(
                div()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(4.0))
                    .text_size(px(11.5))
                    .text_color(palette.accent)
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .hover(move |s| s.bg(palette.tab_hover_bg).cursor_pointer())
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|ws, _, _window, cx| {
                            ws.reload_syntax_plugins(cx);
                        }),
                    )
                    .child("Reload Syntax Plugins"),
            )
            .children(syntaxes.iter().map(|syn| {
                let id_clone = syn.id.clone();
                let is_selected = syn.id.eq_ignore_ascii_case(active_syntax_id);
                let row_bg = if is_selected {
                    palette.accent_soft
                } else {
                    gpui::transparent_black().into()
                };
                let label = if syn.is_plugin {
                    format!("{}  (plugin)", syn.name)
                } else {
                    syn.name.clone()
                };

                div()
                    .id(SharedString::from(format!("syn-opt-{}", syn.id)))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(4.0))
                    .bg(row_bg)
                    .text_color(if is_selected {
                        palette.accent
                    } else {
                        palette.text_primary
                    })
                    .hover(move |s| s.bg(palette.tab_hover_bg).cursor_pointer())
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |ws, _, window, cx| {
                            ws.select_syntax(id_clone.clone(), window, cx);
                        }),
                    )
                    .child(SharedString::from(label))
            }))
    }
}

impl Focusable for OxideWorkspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for OxideWorkspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            settings,
            palette,
            tabs,
            is_active_dirty,
            status_snap,
            match_count,
            case_sensitive,
            syntaxes,
            active_syntax_id,
        ) = {
            let ed = self.editor.read(cx);
            let palette = ed.palette();
            let tabs: Vec<TabSummary> = ed
                .documents
                .iter()
                .enumerate()
                .map(|(idx, d)| TabSummary {
                    index: idx,
                    title: d.display_title(),
                    is_dirty: d.is_dirty(),
                    is_active: idx == ed.active_index,
                })
                .collect();

            let active = ed.active_doc();
            let (line, col) = active.cursor_line_col_1based();
            let sel_chars = if active.has_selection() {
                active.selected_text().chars().count()
            } else {
                0
            };
            let zoom_percent = ((ed.settings.clamped_font_size() / 14.0) * 100.0).round() as usize;
            let syntax_name = ed.syntax_registry.display_name(&active.syntax_id);
            let match_count = if ed.find_query.is_empty() {
                0
            } else {
                active
                    .find_all(&ed.find_query, ed.find_case_sensitive)
                    .len()
            };

            let snap = StatusSnapshot {
                line,
                col,
                selected_chars: sel_chars,
                total_chars: active.len_chars(),
                total_words: active.word_count(),
                line_ending: active.line_ending,
                zoom_percent,
                autosave_enabled: ed.settings.autosave_enabled,
                syntax_name,
                status_notice: self.status_notice.clone(),
            };

            (
                ed.settings.clone(),
                palette,
                tabs,
                active.is_dirty(),
                snap,
                match_count,
                ed.find_case_sensitive,
                ed.syntax_registry.available_syntaxes(),
                active.syntax_id.clone(),
            )
        };

        let find_open = self.overlay_mode.is_some();
        let is_horizontal_tabs = settings.tab_orientation == TabOrientation::Horizontal;

        div()
            .key_context("OxideWorkspace")
            .track_focus(&self.focus_handle(cx))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(palette.app_bg)
            .text_color(palette.text_primary)
            .on_action(cx.listener(|ws, _: &NewTab, window, cx| {
                ws.create_new_tab(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &OpenFile, window, cx| {
                ws.open_file_dialog(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &SaveFile, window, cx| {
                ws.save_active_tab(false, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &SaveFileAs, window, cx| {
                ws.save_active_tab(true, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &CloseActiveTab, window, cx| {
                let idx = ws.editor.read(cx).active_index;
                ws.close_tab_at(idx, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ReopenClosedTab, window, cx| {
                ws.reopen_closed_tab(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &NextTab, window, cx| {
                ws.cycle_tab(true, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &PreviousTab, window, cx| {
                ws.cycle_tab(false, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ToggleTabOrientation, window, cx| {
                ws.toggle_tab_orientation(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ToggleTheme, window, cx| {
                ws.toggle_theme(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ToggleWordWrap, window, cx| {
                ws.toggle_word_wrap(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ToggleLineNumbers, _window, cx| {
                ws.toggle_line_numbers(cx);
            }))
            .on_action(cx.listener(|ws, _: &ToggleAutosave, _window, cx| {
                ws.toggle_autosave(cx);
            }))
            .on_action(cx.listener(|ws, _: &ReloadSyntaxPlugins, _window, cx| {
                ws.reload_syntax_plugins(cx);
            }))
            .on_action(cx.listener(|ws, _: &ZoomIn, _window, cx| {
                ws.adjust_zoom(1.0, cx);
            }))
            .on_action(cx.listener(|ws, _: &ZoomOut, _window, cx| {
                ws.adjust_zoom(-1.0, cx);
            }))
            .on_action(cx.listener(|ws, _: &ZoomReset, _window, cx| {
                ws.reset_zoom(cx);
            }))
            .on_action(cx.listener(|ws, _: &ShowFind, window, cx| {
                ws.open_overlay(OverlayMode::Find, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ShowReplace, window, cx| {
                ws.open_overlay(OverlayMode::Replace, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ShowGoToLine, window, cx| {
                ws.open_overlay(OverlayMode::GoToLine, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &DismissOverlay, window, cx| {
                ws.dismiss_overlay(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &FindNextAction, window, cx| {
                ws.find_next(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &FindPreviousAction, window, cx| {
                ws.find_previous(window, cx);
            }))
            .child(render_toolbar(
                &settings,
                palette,
                is_active_dirty,
                find_open,
                cx,
            ))
            .when(is_horizontal_tabs, |root| {
                root.child(render_horizontal_tabs(&tabs, palette, cx))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .overflow_hidden()
                    .when(!is_horizontal_tabs, |body| {
                        body.child(render_vertical_tabs(&tabs, palette, cx))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .size_full()
                            .overflow_hidden()
                            .when_some(self.overlay_mode, |pane, mode| {
                                pane.child(render_overlay_bar(
                                    OverlayBarProps {
                                        mode,
                                        find_input: &self.find_input,
                                        replace_input: &self.replace_input,
                                        goto_input: &self.goto_input,
                                        case_sensitive,
                                        match_count,
                                        palette,
                                    },
                                    cx,
                                ))
                            })
                            .child(self.editor.clone()),
                    ),
            )
            .child(render_status_bar(&status_snap, palette, cx))
            .when(self.show_syntax_picker, |root| {
                root.child(self.render_syntax_popover(
                    &syntaxes,
                    &active_syntax_id,
                    palette,
                    cx,
                ))
            })
    }
}

fn build_syntax_registry(bundled_dir: &Path, user_dir: &Path) -> SyntaxRegistry {
    let mut reg = SyntaxRegistry::with_builtins();
    reg.load_plugins_dir(bundled_dir);
    if user_dir != bundled_dir {
        reg.load_plugins_dir(user_dir);
    }
    reg
}

fn locate_bundled_plugins_dir() -> PathBuf {
    let cwd_plugins = PathBuf::from("plugins").join("syntaxes");
    if cwd_plugins.is_dir() {
        return cwd_plugins;
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let adjacent = dir.join("plugins").join("syntaxes");
        if adjacent.is_dir() {
            return adjacent;
        }
    }
    cwd_plugins
}

