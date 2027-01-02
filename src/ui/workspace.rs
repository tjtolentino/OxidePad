use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, AppContext, Bounds, ClipboardItem, Context, Entity, ExternalPaths, FocusHandle, Focusable,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Point, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window, div, point,
    prelude::FluentBuilder, px,
};

use crate::actions::{
    ClearRecentFiles, CloseActiveTab, CycleTabPosition, CycleTheme, DismissOverlay, FindNextAction,
    FindPreviousAction, MoveTabBackward, MoveTabForward, NewTab, NextTab, OpenFile, PreviousTab,
    QuitApp, ReloadPlugins, RenameTab, ReopenClosedTab, SaveFile, SaveFileAs,
    SetDefaultFileHandler, SetTabsLeft, SetTabsRight, SetTabsTop, ShowAbout, ShowFind,
    ShowGoToLine, ShowReplace, ToggleAlwaysOnTop, ToggleAutoReloadChangedFiles, ToggleAutosave,
    ToggleCheckUpdatesOnStartup, ToggleLineNumbers, ToggleShowWhitespace, ToggleWordWrap,
    UseSpacesIndentation, UseTabsIndentation, VerifyHashes, ZoomIn, ZoomOut, ZoomReset,
};
use crate::editor::{
    Document, IndentStyle, LineEnding, MAX_INDENT_SPACES, MIN_INDENT_SPACES,
    PreparedDocumentContent, is_default_untitled_title,
};
use crate::storage::{
    AppSettings, DEFAULT_ZOOM_PERCENT, DeferredTabLoad, ExternalFileChange, FileFingerprint,
    MAX_STARRED_RECENT_FILES, MAX_ZOOM_PERCENT, MIN_ZOOM_PERCENT, OpenRequestReceiver,
    RecentFilesRef, RestoredTabContent, SessionStore, SingleInstanceHandle, StarToggleOutcome,
    StatusLog, TabPosition, ZOOM_STEP_PERCENT, bring_current_process_window_to_foreground,
    current_local_date, file_fingerprint, inspect_external_file_change, is_recent_file_starred,
    is_status_log_path, load_file_content, normalize_startup_untitled, paths_match,
    record_recent_file, register_as_windows_default_handler,
    set_current_process_window_always_on_top, should_run_startup_update_check,
    strip_status_log_documents, toggle_starred_recent_file, write_file_atomic,
};
use crate::syntax::{SyntaxInfo, SyntaxRegistry};
use crate::theme::{ThemePalette, ThemeRegistry};
use crate::ui::about_modal::{APP_VERSION, AboutUpdateCheckState, render_about_modal};
use crate::ui::close_confirm_modal::render_close_confirm_modal;
use crate::ui::context_menu::{
    TabContextMenuProps, render_editor_context_menu, render_tab_context_menu,
};
use crate::ui::editor_view::{EditorView, EditorViewEvent};
use crate::ui::find_bar::{OverlayBarProps, OverlayMode, render_overlay_bar};
use crate::ui::hash_verify_modal::{HashVerifyState, render_hash_verify_modal};
use crate::ui::indent_popover::{
    IndentPopoverProps, parse_custom_indent_spaces, render_indent_popover,
};
use crate::ui::menu_bar::{
    ActiveMenu, ActiveSubmenu, MenuDropdownProps, SubmenuFlyoutProps, render_active_submenu,
    render_menu_bar, render_menu_dropdown,
};
use crate::ui::mini_input::MiniTextInput;
use crate::ui::reload_conflict_modal::{
    ExternalReloadConflict, ReloadConflictQueue, render_reload_conflict_modal,
};
use crate::ui::status_bar::{StatusSnapshot, render_status_bar};
use crate::ui::tab_bar::{
    DRAG_AUTOSCROLL_STEP_PX, TabBarProps, TabDragState, TabDropTarget, TabScrollState, TabSummary,
    compute_horizontal_scroll_step, compute_vertical_scroll_step, insert_index_for_target,
    next_scroll_offset, render_horizontal_tabs, render_vertical_tabs, target_index_after_removal,
};
use crate::ui::update_modal::{UpdateModalProps, UpdatePromptState, render_update_modal};
use crate::updater::{UpdateCheckOutcome, read_updater_log_tail, resolve_updater_log_path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileDialogKind {
    Open,
    Save,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ExternalNoticeState {
    Modified(FileFingerprint),
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum FileLoadPriority {
    /// Inactive session tabs or non-active tabs from multi-file opens.
    Background = 0,
    /// Explicitly opened files (CLI, File -> Open, Recent Files, Drag & Drop, Explorer).
    Opening = 1,
    /// Currently visible active tab (highest priority).
    ActiveTab = 2,
}

#[derive(Debug, Clone)]
enum FileLoadSource {
    RestoredSession(DeferredTabLoad),
    OpenNewFile {
        path: PathBuf,
        is_status_log: bool,
    },
    ReloadExisting {
        path: PathBuf,
        is_status_log: bool,
        from_conflict_modal: bool,
    },
}

#[derive(Debug, Clone)]
struct FileLoadRequest {
    doc_id: String,
    display_name: String,
    generation: u64,
    priority: FileLoadPriority,
    source: FileLoadSource,
    seq: u64,
}

enum FileLoadOutcome {
    Restored(Option<RestoredTabContent>),
    File(anyhow::Result<(PreparedDocumentContent, Option<FileFingerprint>)>),
}

/// Two-lane priority queue for asynchronous file loading:
/// - Priority lane (`Opening` / `ActiveTab`) always runs first and exclusively so opening a
///   large file or switching to an unloaded tab never contends with background session tabs.
/// - Background lane drains inactive restored tabs sequentially once no priority loads remain.
#[derive(Debug, Default)]
struct FileLoadQueue {
    pending: Vec<FileLoadRequest>,
    in_flight_priority: Option<(String, u64, String)>,
    in_flight_background: Option<(String, u64, String)>,
    next_seq: u64,
}

impl FileLoadQueue {
    fn enqueue(
        &mut self,
        doc_id: String,
        display_name: String,
        generation: u64,
        priority: FileLoadPriority,
        source: FileLoadSource,
    ) {
        self.pending.retain(|req| req.doc_id != doc_id);
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.pending.push(FileLoadRequest {
            doc_id,
            display_name,
            generation,
            priority,
            source,
            seq,
        });
    }

    /// Promotes a queued load to `new_priority` (e.g. when the user activates an unloaded tab).
    fn promote(&mut self, doc_id: &str, new_priority: FileLoadPriority) -> bool {
        if let Some(req) = self.pending.iter_mut().find(|r| r.doc_id == doc_id) {
            let bumped = req.priority < new_priority || new_priority == FileLoadPriority::ActiveTab;
            if req.priority < new_priority {
                req.priority = new_priority;
            }
            if bumped {
                req.seq = self.next_seq;
                self.next_seq = self.next_seq.wrapping_add(1);
            }
            return bumped;
        }
        false
    }

    fn cancel(&mut self, doc_id: &str) {
        self.pending.retain(|req| req.doc_id != doc_id);
        if self
            .in_flight_priority
            .as_ref()
            .is_some_and(|(id, _, _)| id == doc_id)
        {
            self.in_flight_priority = None;
        }
        if self
            .in_flight_background
            .as_ref()
            .is_some_and(|(id, _, _)| id == doc_id)
        {
            self.in_flight_background = None;
        }
    }

    fn has_pending_priority(&self) -> bool {
        self.pending
            .iter()
            .any(|req| req.priority >= FileLoadPriority::Opening)
    }

    /// Pops the highest-priority `Opening`/`ActiveTab` request (preferring the most recently
    /// focused or opened tab within the same tier).
    fn pop_next_priority(&mut self) -> Option<FileLoadRequest> {
        if self.in_flight_priority.is_some() {
            return None;
        }
        let best_idx = self
            .pending
            .iter()
            .enumerate()
            .filter(|(_, r)| r.priority >= FileLoadPriority::Opening)
            .max_by_key(|(_, r)| (r.priority, r.seq))
            .map(|(idx, _)| idx)?;
        let req = self.pending.remove(best_idx);
        self.in_flight_priority =
            Some((req.doc_id.clone(), req.generation, req.display_name.clone()));
        Some(req)
    }

    /// Pops the next `Background` request (FIFO) only when no priority loads are pending or
    /// currently running, guaranteeing full I/O and CPU bandwidth for the active/opened file.
    fn pop_next_background(&mut self) -> Option<FileLoadRequest> {
        if self.in_flight_priority.is_some()
            || self.in_flight_background.is_some()
            || self.has_pending_priority()
        {
            return None;
        }
        let best_idx = self
            .pending
            .iter()
            .enumerate()
            .min_by_key(|(_, r)| r.seq)
            .map(|(idx, _)| idx)?;
        let req = self.pending.remove(best_idx);
        self.in_flight_background =
            Some((req.doc_id.clone(), req.generation, req.display_name.clone()));
        Some(req)
    }

    fn finish_in_flight(&mut self, doc_id: &str, generation: u64) {
        if self
            .in_flight_priority
            .as_ref()
            .is_some_and(|(id, gen_id, _)| id == doc_id && *gen_id == generation)
        {
            self.in_flight_priority = None;
        }
        if self
            .in_flight_background
            .as_ref()
            .is_some_and(|(id, gen_id, _)| id == doc_id && *gen_id == generation)
        {
            self.in_flight_background = None;
        }
    }

    fn is_empty(&self) -> bool {
        self.pending.is_empty()
            && self.in_flight_priority.is_none()
            && self.in_flight_background.is_none()
    }

    fn total_loading_count(&self) -> usize {
        self.pending.len()
            + usize::from(self.in_flight_priority.is_some())
            + usize::from(self.in_flight_background.is_some())
    }

    /// Formats the status bar loading indicator prioritizing the active tab when loading,
    /// or reporting remaining background loads once the active tab is interactive.
    fn status_message(
        &self,
        active_doc_title: &str,
        active_is_loading: bool,
    ) -> Option<String> {
        if active_is_loading {
            let other = self.total_loading_count().saturating_sub(1);
            if other == 0 {
                return Some(format!("Loading {active_doc_title}..."));
            }
            return Some(format!("Loading {active_doc_title}... (+{other} queued)"));
        }
        if self.is_empty() {
            return None;
        }
        let total = self.total_loading_count();
        let current_name = self
            .in_flight_priority
            .as_ref()
            .or(self.in_flight_background.as_ref())
            .map(|(_, _, name)| name.as_str())
            .or_else(|| self.pending.first().map(|r| r.display_name.as_str()))
            .unwrap_or("file");
        if total == 1 {
            Some(format!("Loading {current_name}..."))
        } else {
            Some(format!("Loading {current_name} ({total} remaining)..."))
        }
    }
}

const EXTERNAL_CHANGE_POLL_INTERVAL_SECS: u64 = 2;
/// Maximum simultaneously open tabs (matches `MAX_RESTORED_TABS` in session storage).
const MAX_OPEN_TABS: usize = 200;

/// Ensures only one native modal file dialog (Open or Save) can be active at a time.
#[derive(Debug, Default)]
struct FileDialogGuard {
    active: Option<FileDialogKind>,
}

impl FileDialogGuard {
    fn try_acquire(&mut self, kind: FileDialogKind) -> bool {
        if self.active.is_some() {
            return false;
        }
        self.active = Some(kind);
        true
    }

    fn release(&mut self, kind: FileDialogKind) {
        if self.active == Some(kind) {
            self.active = None;
        }
    }

    #[cfg(test)]
    fn active(&self) -> Option<FileDialogKind> {
        self.active
    }
}

pub struct OxideWorkspace {
    focus_handle: FocusHandle,
    pub editor: Entity<EditorView>,
    find_input: Entity<MiniTextInput>,
    replace_input: Entity<MiniTextInput>,
    goto_input: Entity<MiniTextInput>,
    rename_input: Entity<MiniTextInput>,
    indent_spaces_input: Entity<MiniTextInput>,
    renaming_tab_doc_id: Option<String>,
    tab_drag_state: Option<TabDragState>,
    horizontal_tab_scroll: ScrollHandle,
    vertical_tab_scroll: ScrollHandle,
    horizontal_tab_scroll_state: TabScrollState,
    vertical_tab_scroll_state: TabScrollState,
    overlay_mode: Option<OverlayMode>,
    open_menu: Option<ActiveMenu>,
    open_submenu: Option<ActiveSubmenu>,
    context_menu_pos: Option<Point<Pixels>>,
    tab_context_menu: Option<(String, Point<Pixels>)>,
    show_syntax_picker: bool,
    show_indent_picker: bool,
    indent_input_error: Option<String>,
    show_about: bool,
    about_update_state: AboutUpdateCheckState,
    about_update_check_request_id: u64,
    hash_verify_state: Option<HashVerifyState>,
    hash_verify_request_id: u64,
    pending_close_doc_id: Option<String>,
    pending_reload_conflicts: ReloadConflictQueue,
    update_prompt: Option<UpdatePromptState>,
    show_update_logs: bool,
    confirm_force_replace: bool,
    update_log_lines: Vec<String>,
    update_log_start_offset: u64,
    update_log_scroll: ScrollHandle,
    update_log_watcher_active: bool,
    file_dialog_guard: FileDialogGuard,
    registering_default_handler: bool,
    is_window_active: bool,
    always_on_top: bool,
    recent_files: Vec<PathBuf>,
    starred_recent_files: Vec<PathBuf>,
    preferred_fonts: Vec<String>,
    other_fonts: Vec<String>,
    session_store: SessionStore,
    single_instance: Option<SingleInstanceHandle>,
    last_manifest_json: Option<Vec<u8>>,
    recovery_flush_scheduled: bool,
    bundled_syntax_dir: PathBuf,
    bundled_themes_dir: PathBuf,
    status_log: StatusLog,
    external_change_notices: HashMap<String, ExternalNoticeState>,
    external_check_in_flight: bool,
    file_load_queue: FileLoadQueue,
    pending_incident_scan: bool,
    startup_incident_recovered: bool,
    status_notice: String,
}

impl OxideWorkspace {
    pub fn new(
        cli_files: Vec<PathBuf>,
        mut single_instance: Option<SingleInstanceHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let external_open_rx = single_instance
            .as_mut()
            .and_then(SingleInstanceHandle::take_receiver);
        let session_store = SessionStore::with_default_instance_slot();
        let _ = session_store.ensure_dirs();
        let status_log = StatusLog::with_default_path();
        let bundled_syntax_dir = locate_bundled_plugin_subdir("syntax");
        let bundled_themes_dir = locate_bundled_plugin_subdir("themes");

        let syntax_registry = Arc::new(build_syntax_registry(
            &bundled_syntax_dir,
            &session_store.user_plugins_syntax_dir(),
        ));
        let theme_registry = Arc::new(build_theme_registry(
            &bundled_themes_dir,
            &session_store.user_plugins_themes_dir(),
        ));

        let (
            mut settings,
            mut docs,
            mut deferred_loads,
            mut active_idx,
            mut next_untitled,
            mut recent_files,
            starred_recent_files,
            recovered_from_backup_manifest,
            needs_incident_scan,
        ) = if let Some(meta) = session_store.load_session_metadata(&syntax_registry) {
            (
                meta.manifest.settings,
                meta.placeholder_documents,
                meta.deferred_loads,
                meta.manifest.active_tab_index,
                meta.manifest.next_untitled_index.max(1),
                meta.manifest.recent_files,
                meta.manifest.starred_recent_files,
                meta.recovered_from_backup_manifest,
                meta.needs_incident_scan,
            )
        } else {
            (
                AppSettings::default(),
                Vec::new(),
                Vec::new(),
                0,
                1,
                Vec::new(),
                Vec::new(),
                false,
                true,
            )
        };

        // Never carry over an open `oxidepad.log` tab when launching the app.
        let removed_startup_logs =
            strip_status_log_documents(&mut docs, &mut active_idx, status_log.path());
        let closed_status_log_on_startup = !removed_startup_logs.is_empty();
        if !removed_startup_logs.is_empty() {
            let removed_set: HashSet<&str> =
                removed_startup_logs.iter().map(String::as_str).collect();
            deferred_loads.retain(|spec| !removed_set.contains(spec.doc_id.as_str()));
            for id in &removed_startup_logs {
                let _ = session_store.remove_tab_recovery_files(id);
            }
        }

        if recent_files.is_empty() && starred_recent_files.is_empty() {
            for doc in &docs {
                if let Some(path) = doc.file_path.clone() {
                    record_recent_file(&mut recent_files, path);
                }
            }
        }

        if let Some(resolved_theme) = theme_registry.resolve_id(&settings.theme_id) {
            settings.theme_id = resolved_theme;
        }

        let mut file_load_queue = FileLoadQueue::default();
        let mut cli_doc_ids: Vec<(String, String, u64, PathBuf)> = Vec::new();
        let mut cli_existing_doc_ids: HashSet<String> = HashSet::new();
        let mut opened_cli_files = false;
        let mut first_cli_open_error: Option<String> = None;

        for path in cli_files {
            if let Some(existing) = docs
                .iter()
                .position(|d| d.file_path.as_deref().is_some_and(|p| paths_match(p, &path)))
            {
                active_idx = existing;
                cli_existing_doc_ids.insert(docs[existing].id.clone());
                record_recent_file(&mut recent_files, path);
                opened_cli_files = true;
                continue;
            }
            let replace_blank_untitled = docs.len() == 1
                && !docs[0].is_loading()
                && docs[0].file_path.is_none()
                && !docs[0].is_dirty()
                && docs[0].is_empty()
                && is_default_untitled_title(&docs[0].title);
            if !replace_blank_untitled && docs.len() >= MAX_OPEN_TABS {
                if first_cli_open_error.is_none() {
                    first_cli_open_error = Some(format!(
                        "Tab limit ({MAX_OPEN_TABS}) reached — skipped remaining files"
                    ));
                }
                break;
            }

            let id = loop {
                let candidate = format!("tab-{}", next_untitled);
                next_untitled = next_untitled.saturating_add(1);
                if !docs.iter().any(|d| d.id == candidate) {
                    break candidate;
                }
            };
            let title = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Untitled")
                .to_owned();
            let syntax = syntax_registry.detect_syntax_id(Some(&path));
            let (indent_style, indent_spaces) = syntax_registry.default_indent_for(&syntax);
            record_recent_file(&mut recent_files, path.clone());

            let mut doc = Document::new_loading(
                id.clone(),
                title.clone(),
                Some(path.clone()),
                syntax,
                LineEnding::default(),
                None,
                0,
                false,
            );
            doc.apply_indent_config(indent_style, indent_spaces);
            let generation = doc.load_generation();
            if replace_blank_untitled {
                docs[0] = doc;
                active_idx = 0;
            } else {
                docs.push(doc);
                active_idx = docs.len() - 1;
            }
            cli_doc_ids.push((id, title, generation, path));
            opened_cli_files = true;
        }

        let did_reset_untitled = normalize_startup_untitled(&mut docs, &mut next_untitled);

        // If a self-update just completed, display the GitHub release notes in a new "New Updates" tab.
        let mut opened_update_notes = false;
        if let Some(update_notes) = session_store.take_pending_update_notes() {
            let id = loop {
                let candidate = format!("tab-{}", next_untitled);
                next_untitled = next_untitled.saturating_add(1);
                if !docs.iter().any(|d| d.id == candidate) {
                    break candidate;
                }
            };
            let syntax = syntax_registry.detect_syntax_id(Some(Path::new("New Updates.md")));
            let (indent_style, indent_spaces) = syntax_registry.default_indent_for(&syntax);
            let mut doc = Document::from_raw_text(id, "New Updates", None, &update_notes, syntax);
            doc.apply_indent_config(indent_style, indent_spaces);
            docs.push(doc);
            active_idx = docs.len() - 1;
            opened_update_notes = true;
        }

        let active_doc_id = docs.get(active_idx).map(|d| d.id.clone());

        // Enqueue restored session tabs with highest priority on the active tab or any
        // already-open tab explicitly targeted on the command line.
        for spec in deferred_loads {
            let Some(doc) = docs.iter().find(|d| d.id == spec.doc_id) else {
                continue;
            };
            let priority = if active_doc_id.as_deref() == Some(spec.doc_id.as_str()) {
                FileLoadPriority::ActiveTab
            } else if cli_existing_doc_ids.contains(&spec.doc_id) {
                FileLoadPriority::Opening
            } else {
                FileLoadPriority::Background
            };
            file_load_queue.enqueue(
                spec.doc_id.clone(),
                doc.display_title(),
                doc.load_generation(),
                priority,
                FileLoadSource::RestoredSession(spec),
            );
        }

        // Enqueue newly opened CLI files with priority on the active file being opened.
        for (doc_id, title, generation, path) in cli_doc_ids {
            let priority = if active_doc_id.as_deref() == Some(doc_id.as_str()) {
                FileLoadPriority::ActiveTab
            } else {
                FileLoadPriority::Opening
            };
            let is_status_log = paths_match(&path, status_log.path());
            file_load_queue.enqueue(
                doc_id,
                title,
                generation,
                priority,
                FileLoadSource::OpenNewFile {
                    path,
                    is_status_log,
                },
            );
        }

        let palette = theme_registry.get_or_fallback(&settings.theme_id);
        let (preferred_fonts, other_fonts) = discover_editor_fonts(cx);

        let editor = cx.new(|cx| {
            EditorView::new(
                docs,
                active_idx,
                next_untitled,
                syntax_registry.clone(),
                theme_registry.clone(),
                settings,
                cx,
            )
        });
        cx.subscribe(&editor, |ws, _editor, event: &EditorViewEvent, cx| match event {
            EditorViewEvent::ContentChanged => {
                ws.schedule_recovery_flush(cx);
                cx.notify();
            }
            EditorViewEvent::SelectionChanged => {
                cx.notify();
            }
            EditorViewEvent::ContextMenuRequested(pos) => {
                ws.open_menu = None;
                ws.open_submenu = None;
                ws.show_syntax_picker = false;
                ws.show_indent_picker = false;
                ws.indent_input_error = None;
                ws.tab_context_menu = None;
                ws.context_menu_pos = Some(*pos);
                cx.notify();
            }
            EditorViewEvent::StatusNotice(msg) => {
                ws.set_status_notice(msg.clone());
                cx.notify();
            }
            EditorViewEvent::ZoomScroll(direction) => {
                ws.adjust_zoom_percent_from_scroll(i16::from(*direction) * ZOOM_STEP_PERCENT, cx);
            }
        })
        .detach();

        let find_input = cx.new(|cx| MiniTextInput::new("Find text...", palette, cx));
        let replace_input = cx.new(|cx| MiniTextInput::new("Replace with...", palette, cx));
        let goto_input = cx.new(|cx| MiniTextInput::new("Line number...", palette, cx));
        let rename_input = cx.new(|cx| MiniTextInput::new_compact("Tab name...", palette, cx));
        let indent_spaces_input = cx.new(|cx| MiniTextInput::new_compact("1-16", palette, cx));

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

        rename_input.update(cx, |input, _cx| {
            let ws_submit = weak_ws.clone();
            input.set_on_submit(move |_, window, cx| {
                let _ = ws_submit.update(cx, |ws, cx| {
                    ws.commit_rename_tab(window, cx);
                });
            });
        });

        indent_spaces_input.update(cx, |input, _cx| {
            let ws_change = weak_ws.clone();
            input.set_on_change(move |_, _window, cx| {
                let _ = ws_change.update(cx, |ws, cx| {
                    if ws.indent_input_error.take().is_some() {
                        cx.notify();
                    }
                });
            });
            let ws_submit = weak_ws.clone();
            input.set_on_submit(move |_, window, cx| {
                let _ = ws_submit.update(cx, |ws, cx| {
                    ws.apply_custom_indent_spaces(window, cx);
                });
            });
        });

        let rename_fh = rename_input.focus_handle(cx);
        cx.on_blur(&rename_fh, window, |ws, window, cx| {
            if ws.renaming_tab_doc_id.is_some() {
                ws.commit_rename_tab(window, cx);
            }
        })
        .detach();

        let focus_handle = cx.focus_handle();
        let editor_fh = editor.focus_handle(cx);
        window.focus(&editor_fh, cx);

        let mut workspace = Self {
            focus_handle,
            editor,
            find_input,
            replace_input,
            goto_input,
            rename_input,
            indent_spaces_input,
            renaming_tab_doc_id: None,
            tab_drag_state: None,
            horizontal_tab_scroll: ScrollHandle::new(),
            vertical_tab_scroll: ScrollHandle::new(),
            horizontal_tab_scroll_state: TabScrollState::default(),
            vertical_tab_scroll_state: TabScrollState::default(),
            overlay_mode: None,
            open_menu: None,
            open_submenu: None,
            context_menu_pos: None,
            tab_context_menu: None,
            show_syntax_picker: false,
            show_indent_picker: false,
            indent_input_error: None,
            show_about: false,
            about_update_state: AboutUpdateCheckState::Idle,
            about_update_check_request_id: 0,
            hash_verify_state: None,
            hash_verify_request_id: 0,
            pending_close_doc_id: None,
            pending_reload_conflicts: ReloadConflictQueue::default(),
            update_prompt: None,
            show_update_logs: false,
            confirm_force_replace: false,
            update_log_lines: Vec::new(),
            update_log_start_offset: 0,
            update_log_scroll: ScrollHandle::new(),
            update_log_watcher_active: false,
            file_dialog_guard: FileDialogGuard::default(),
            registering_default_handler: false,
            is_window_active: window.is_window_active(),
            always_on_top: false,
            recent_files,
            starred_recent_files,
            preferred_fonts,
            other_fonts,
            session_store,
            single_instance,
            last_manifest_json: None,
            recovery_flush_scheduled: false,
            bundled_syntax_dir,
            bundled_themes_dir,
            status_log,
            external_change_notices: HashMap::new(),
            external_check_in_flight: false,
            file_load_queue,
            pending_incident_scan: needs_incident_scan,
            startup_incident_recovered: recovered_from_backup_manifest,
            status_notice: String::new(),
        };

        let initial_notice = if recovered_from_backup_manifest {
            "Recovered tabs after unexpected close".to_owned()
        } else if opened_update_notes {
            "Updated successfully".to_owned()
        } else if let Some(err) = first_cli_open_error {
            err
        } else {
            "Ready".to_owned()
        };
        workspace.set_status_notice(initial_notice);

        let weak_for_close = cx.weak_entity();
        window.on_window_should_close(cx, move |_window, cx| {
            let _ = weak_for_close.update(cx, |ws, cx| {
                ws.prepare_for_app_close(cx);
            });
            true
        });

        // Persist private recovery buffers on blur, and check for external disk changes on focus.
        cx.observe_window_activation(window, |ws, window, cx| {
            ws.is_window_active = window.is_window_active();
            if ws.is_window_active {
                ws.check_external_file_changes(cx);
            } else {
                ws.run_recovery_flush(cx);
            }
        })
        .detach();
        cx.on_app_quit(|ws, cx| {
            ws.prepare_for_app_close(cx);
            async {}
        })
        .detach();

        if did_reset_untitled
            || closed_status_log_on_startup
            || opened_cli_files
            || recovered_from_backup_manifest
            || opened_update_notes
        {
            workspace.schedule_recovery_flush(cx);
        }
        workspace.scroll_active_tab_into_view(cx);
        workspace.pump_file_load_queue(window, cx);
        prewarm_file_dialogs();
        if let Some(rx) = external_open_rx {
            workspace.start_external_open_listener(rx, window, cx);
        }
        workspace.start_autosave_loop(cx);
        workspace.start_external_change_watch_loop(cx);
        if workspace.editor.read(cx).settings.check_updates_on_startup {
            workspace.start_startup_update_check(cx);
        }
        workspace
    }

    fn is_active_tab_loading(&self, cx: &App) -> bool {
        self.editor.read(cx).is_disabled()
    }

    fn dismiss_editor_overlays_for_loading(&mut self, cx: &mut Context<Self>) {
        self.show_syntax_picker = false;
        self.show_indent_picker = false;
        self.indent_input_error = None;
        self.context_menu_pos = None;
        if self.overlay_mode.take().is_some() {
            self.editor.update(cx, |ed, _| {
                ed.find_query.clear();
            });
        }
    }

    /// Promotes the active tab's queued load (if still pending) to highest priority and
    /// immediately dispatches it in the priority lane.
    fn prioritize_active_tab_load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active_loading = {
            let ed = self.editor.read(cx);
            let doc = ed.active_doc();
            doc.is_loading().then(|| doc.id.clone())
        };
        if let Some(doc_id) = active_loading {
            self.dismiss_editor_overlays_for_loading(cx);
            self.file_load_queue
                .promote(&doc_id, FileLoadPriority::ActiveTab);
            self.pump_file_load_queue(window, cx);
        }
    }

    /// Drives the two-lane async file loader: starts priority loads immediately (never
    /// blocked by a background load), and drains background loads sequentially once idle.
    fn pump_file_load_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(req) = self.file_load_queue.pop_next_priority() {
            self.spawn_file_load_task(req, window, cx);
        }
        if let Some(req) = self.file_load_queue.pop_next_background() {
            self.spawn_file_load_task(req, window, cx);
        }
        if self.file_load_queue.is_empty() && self.pending_incident_scan {
            self.pending_incident_scan = false;
            self.start_background_incident_recovery(window, cx);
        }
    }

    fn spawn_file_load_task(
        &mut self,
        req: FileLoadRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.session_store.clone();
        let req_for_bg = req.clone();
        cx.spawn_in(window, async move |weak_ws, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    match &req_for_bg.source {
                        FileLoadSource::RestoredSession(spec) => {
                            FileLoadOutcome::Restored(store.load_restored_tab_content(spec))
                        }
                        FileLoadSource::OpenNewFile { path, .. }
                        | FileLoadSource::ReloadExisting { path, .. } => {
                            FileLoadOutcome::File(load_file_content(path))
                        }
                    }
                })
                .await;

            let _ = weak_ws.update_in(cx, |ws, window, cx| {
                ws.finish_file_load(req, outcome, window, cx);
            });
        })
        .detach();
    }

    fn finish_file_load(
        &mut self,
        req: FileLoadRequest,
        outcome: FileLoadOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_load_queue
            .finish_in_flight(&req.doc_id, req.generation);

        // Verify the target tab still exists and matches this load generation (not closed/restarted).
        let target_still_valid = self.editor.read(cx).documents.iter().any(|d| {
            d.id == req.doc_id && d.is_loading() && d.load_generation() == req.generation
        });
        if !target_still_valid {
            self.pump_file_load_queue(window, cx);
            cx.notify();
            return;
        }

        let mut loaded_is_active = false;
        let mut should_flush_recovery = false;
        let mut status_override: Option<String> = None;
        let mut check_next_reload_conflict = false;

        match (&req.source, outcome) {
            (FileLoadSource::RestoredSession(_), FileLoadOutcome::Restored(Some(content))) => {
                if content.recovered_from_incident {
                    self.startup_incident_recovered = true;
                }
                self.editor.update(cx, |ed, cx| {
                    if let Some(idx) = ed.documents.iter().position(|d| d.id == req.doc_id) {
                        let doc = &mut ed.documents[idx];
                        doc.finish_loading_prepared(
                            content.prepared,
                            Some(content.line_ending),
                            content.disk_fingerprint,
                            content.cursor_offset,
                            content.is_recovered_dirty,
                        );
                        if content.snapshot_already_current {
                            doc.mark_snapshotted();
                        } else {
                            should_flush_recovery = true;
                        }
                        if idx == ed.active_index {
                            loaded_is_active = true;
                            ed.ensure_cursor_visible();
                        }
                        cx.notify();
                    }
                });
                if self.startup_incident_recovered
                    && self.status_notice == "Ready"
                {
                    status_override = Some("Recovered tabs after unexpected close".to_owned());
                }
            }
            (FileLoadSource::RestoredSession(_), FileLoadOutcome::Restored(None)) => {
                // Restored file disappeared with no backup buffer or snapshot: drop placeholder.
                self.remove_failed_loading_tab(&req.doc_id, cx);
                loaded_is_active = !self.is_active_tab_loading(cx);
                should_flush_recovery = true;
            }
            (
                FileLoadSource::OpenNewFile {
                    path,
                    is_status_log,
                },
                FileLoadOutcome::File(Ok((prepared, fp))),
            ) => {
                self.editor.update(cx, |ed, cx| {
                    if let Some(idx) = ed.documents.iter().position(|d| d.id == req.doc_id) {
                        let doc = &mut ed.documents[idx];
                        doc.finish_loading_prepared(prepared, None, fp, 0, false);
                        if idx == ed.active_index {
                            loaded_is_active = true;
                            ed.ensure_cursor_visible();
                        }
                        cx.notify();
                    }
                });
                record_recent_file(&mut self.recent_files, path.clone());
                if !is_status_log {
                    status_override = Some(format!("Opened {}", req.display_name));
                }
                should_flush_recovery = true;
            }
            (FileLoadSource::OpenNewFile { .. }, FileLoadOutcome::File(Err(err))) => {
                self.remove_failed_loading_tab(&req.doc_id, cx);
                loaded_is_active = !self.is_active_tab_loading(cx);
                status_override = Some(format!("Open failed: {err}"));
                should_flush_recovery = true;
            }
            (
                FileLoadSource::ReloadExisting {
                    is_status_log,
                    from_conflict_modal,
                    ..
                },
                FileLoadOutcome::File(Ok((prepared, fp))),
            ) => {
                self.editor.update(cx, |ed, cx| {
                    if let Some(idx) = ed.documents.iter().position(|d| d.id == req.doc_id) {
                        let doc = &mut ed.documents[idx];
                        doc.finish_reload_prepared(prepared, fp);
                        if idx == ed.active_index {
                            loaded_is_active = true;
                            ed.ensure_cursor_visible();
                        }
                        cx.notify();
                    }
                });
                let _ = self.session_store.remove_recovery_buffer(&req.doc_id);
                self.external_change_notices.remove(&req.doc_id);
                self.pending_reload_conflicts.remove_doc(&req.doc_id);
                if *from_conflict_modal {
                    status_override = Some(format!(
                        "Reloaded {} (overwrote unsaved session)",
                        req.display_name
                    ));
                    check_next_reload_conflict = true;
                } else if !is_status_log {
                    status_override =
                        Some(format!("Reloaded {} (changed on disk)", req.display_name));
                }
                should_flush_recovery = true;
            }
            (
                FileLoadSource::ReloadExisting {
                    from_conflict_modal,
                    ..
                },
                FileLoadOutcome::File(Err(err)),
            ) => {
                self.editor.update(cx, |ed, cx| {
                    if let Some(idx) = ed.documents.iter().position(|d| d.id == req.doc_id) {
                        ed.documents[idx].cancel_loading();
                        if idx == ed.active_index {
                            loaded_is_active = true;
                        }
                        cx.notify();
                    }
                });
                status_override = Some(if *from_conflict_modal {
                    format!("Reload failed for {}: {err}", req.display_name)
                } else {
                    format!("Open failed: {err}")
                });
            }
            _ => {}
        }

        if let Some(msg) = status_override {
            self.set_status_notice(msg);
        }

        if check_next_reload_conflict {
            self.prune_stale_reload_conflicts(cx);
            if !self.pending_reload_conflicts.is_empty() {
                self.activate_front_reload_conflict_tab(cx);
            }
        }

        if loaded_is_active
            && !self.is_active_tab_loading(cx)
            && !self.has_active_modal()
            && self.overlay_mode.is_none()
            && self.renaming_tab_doc_id.is_none()
        {
            self.focus_editor(window, cx);
        }

        if should_flush_recovery {
            self.schedule_recovery_flush(cx);
        }

        self.scroll_active_tab_into_view(cx);
        self.pump_file_load_queue(window, cx);
        cx.notify();
    }

    /// Removes a placeholder tab whose initial load failed, ensuring at least one ready
    /// untitled tab remains open.
    fn remove_failed_loading_tab(&mut self, doc_id: &str, cx: &mut Context<Self>) {
        self.file_load_queue.cancel(doc_id);
        self.external_change_notices.remove(doc_id);
        self.pending_reload_conflicts.remove_doc(doc_id);
        if self.pending_close_doc_id.as_deref() == Some(doc_id) {
            self.pending_close_doc_id = None;
        }
        if self.renaming_tab_doc_id.as_deref() == Some(doc_id) {
            self.renaming_tab_doc_id = None;
        }
        if self
            .tab_context_menu
            .as_ref()
            .is_some_and(|(menu_id, _)| menu_id == doc_id)
        {
            self.tab_context_menu = None;
        }

        self.editor.update(cx, |ed, cx| {
            let Some(index) = ed.documents.iter().position(|d| d.id == doc_id) else {
                return;
            };
            ed.documents.remove(index);
            if ed.documents.is_empty() {
                let doc = ed.new_untitled_document();
                ed.documents.push(doc);
                ed.active_index = 0;
            } else if ed.active_index >= ed.documents.len() {
                ed.active_index = ed.documents.len() - 1;
            } else if index < ed.active_index {
                ed.active_index = ed.active_index.saturating_sub(1);
            }
            cx.notify();
        });
    }

    /// Scans for orphan `.buffer` files and crashed secondary instance slots off the UI thread
    /// after all priority startup loads complete, merging any recovered unsaved tabs cleanly.
    fn start_background_incident_recovery(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.session_store.clone();
        let (syntax_registry, seen_ids, next_counter) = {
            let ed = self.editor.read(cx);
            let ids: HashSet<String> = ed.documents.iter().map(|d| d.id.clone()).collect();
            (ed.syntax_registry.clone(), ids, ed.next_untitled_counter)
        };

        cx.spawn_in(window, async move |weak_ws, cx| {
            let recovery = cx
                .background_executor()
                .spawn(async move {
                    store.recover_background_incidents(&syntax_registry, seen_ids, next_counter)
                })
                .await;

            if recovery.recovered_tabs.is_empty() && recovery.recovered_secondary_slots.is_empty() {
                return;
            }

            let _ = weak_ws.update_in(cx, |ws, _window, cx| {
                let mut merged_any = false;
                ws.editor.update(cx, |ed, cx| {
                    for mut tab in recovery.recovered_tabs {
                        if ed.documents.len() >= MAX_OPEN_TABS {
                            break;
                        }
                        if ed.documents.iter().any(|d| d.id == tab.document.id) {
                            tab.document.id = ed.allocate_tab_id();
                        }
                        ed.documents.push(tab.document);
                        merged_any = true;
                    }
                    if merged_any {
                        cx.notify();
                    }
                });

                if merged_any {
                    ws.startup_incident_recovered = true;
                    ws.set_status_notice("Recovered tabs after unexpected close");
                }
                if merged_any || !recovery.recovered_secondary_slots.is_empty() {
                    // Durably flush merged tabs before removing recovered secondary slot directories.
                    ws.run_recovery_flush(cx);
                    if !recovery.recovered_secondary_slots.is_empty() {
                        ws.session_store
                            .cleanup_recovered_secondary_slots(&recovery.recovered_secondary_slots);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Updates the status bar notice (without timestamp) and queues a timestamped entry
    /// to `oxidepad.log` on a background thread so UI updates never stall on disk I/O.
    fn set_status_notice(&mut self, message: impl Into<String>) {
        let text = message.into();
        self.status_log.record_async(&text);
        self.status_notice = text;
    }

    /// Returns `true` when any blocking modal dialog is currently active.
    pub fn has_active_modal(&self) -> bool {
        self.show_about
            || self.hash_verify_state.is_some()
            || self.pending_close_doc_id.is_some()
            || !self.pending_reload_conflicts.is_empty()
            || self.update_prompt.is_some()
    }

    /// Stops accepting forwarded open requests, closes any open `oxidepad.log` tabs (and removes
    /// their recovery files/notices), then saves the remaining session before the app exits.
    pub fn prepare_for_app_close(&mut self, cx: &mut Context<Self>) {
        // Release IPC leadership first so a closing window never swallows incoming Explorer opens
        // and any other open OxidePad window can take over immediately.
        if let Some(single_instance) = self.single_instance.as_mut() {
            single_instance.shutdown();
        }
        self.close_status_log_tabs(cx);
        self.run_autosave_pass(false, cx);
        let store = self.session_store.clone();
        self.editor.read_with(cx, |ed, _| {
            store.cleanup_empty_secondary_slot(&ed.documents);
        });
    }

    /// Removes all open or recently closed tabs pointing to `oxidepad.log`, keeping at least
    /// one untitled tab open if `oxidepad.log` was the only tab.
    fn close_status_log_tabs(&mut self, cx: &mut Context<Self>) {
        let log_path = self.status_log.path().to_path_buf();
        let removed_ids = self.editor.update(cx, |ed, cx| {
            let removed =
                strip_status_log_documents(&mut ed.documents, &mut ed.active_index, &log_path);
            ed.closed_documents.retain(|doc| {
                !doc.file_path
                    .as_deref()
                    .is_some_and(|p| is_status_log_path(p, &log_path))
            });
            if ed.documents.is_empty() {
                ed.next_untitled_counter = 1;
                let doc = ed.new_untitled_document();
                ed.documents.push(doc);
                ed.active_index = 0;
            }
            if !removed.is_empty() {
                cx.notify();
            }
            removed
        });

        for id in removed_ids {
            self.file_load_queue.cancel(&id);
            if self.pending_close_doc_id.as_deref() == Some(id.as_str()) {
                self.pending_close_doc_id = None;
            }
            self.external_change_notices.remove(&id);
            self.pending_reload_conflicts.remove_doc(&id);
            let _ = self.session_store.remove_tab_recovery_files(&id);
        }
    }

    /// Opens the status message log file (`oxidepad.log`) inside OxidePad when the user
    /// clicks the status notice area in the status bar.
    pub fn open_status_log(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(err) = self.status_log.ensure_exists() {
            self.set_status_notice(format!("Open log failed: {err}"));
            cx.notify();
            return;
        }
        let log_path = self.status_log.path().to_path_buf();
        self.open_path_internal(log_path, true, window, cx);
    }

    /// Checks GitHub's latest release endpoint strictly once at startup on a background thread.
    /// Opens the update modal when a newer package is available and reports descriptive status
    /// feedback in the status bar without overwriting recovery or post-update notices.
    fn start_startup_update_check(&self, cx: &mut Context<Self>) {
        static STARTUP_UPDATE_CHECK_ONCE: std::sync::Once = std::sync::Once::new();
        let mut should_run = false;
        STARTUP_UPDATE_CHECK_ONCE.call_once(|| {
            should_run = true;
        });
        if !should_run {
            return;
        }

        // Remove any leftover `oxidepadupdater.exe.old` renamed aside during a previous update.
        crate::updater::cleanup_old_updater_binary();

        // Limit automatic startup update checks to at most once per local calendar day.
        let today = current_local_date();
        let already_checked_today = !should_run_startup_update_check(
            self.editor
                .read(cx)
                .settings
                .last_update_check_date
                .as_deref(),
            &today,
        );
        if already_checked_today {
            return;
        }

        cx.spawn(async move |weak_ws, cx| {
            let check_result = cx
                .background_executor()
                .spawn(async move { crate::updater::check_for_update_detailed(APP_VERSION) })
                .await;

            cx.update(|cx| {
                let _ = weak_ws.update(cx, |ws, cx| {
                    // Respect the user's setting in case they disabled startup checks while
                    // the background request was still in flight.
                    if !ws.editor.read(cx).settings.check_updates_on_startup {
                        return;
                    }
                    // Record today's date only after a completed remote check so transient
                    // offline/network failures can still retry on a later launch the same day.
                    if check_result.is_ok() {
                        ws.editor.update(cx, |ed, _| {
                            ed.settings.last_update_check_date = Some(today.clone());
                        });
                        ws.schedule_recovery_flush(cx);
                    }
                    match check_result {
                        Ok(UpdateCheckOutcome::UpdateAvailable(update_info)) => {
                            ws.set_status_notice(format!(
                                "Update v{} available",
                                update_info.latest_version
                            ));
                            ws.update_prompt = Some(UpdatePromptState::Available(update_info));
                            cx.notify();
                        }
                        Ok(UpdateCheckOutcome::UpToDate { latest_version }) => {
                            if ws.status_notice == "Ready" {
                                let msg = if latest_version == APP_VERSION {
                                    format!("Up to date (v{APP_VERSION})")
                                } else {
                                    format!(
                                        "Up to date (v{APP_VERSION}; latest: v{latest_version})"
                                    )
                                };
                                ws.set_status_notice(msg);
                                cx.notify();
                            }
                        }
                        Ok(UpdateCheckOutcome::MissingReleaseAsset { latest_version, .. }) => {
                            if ws.status_notice == "Ready" {
                                ws.set_status_notice(format!(
                                    "Release v{latest_version} found on GitHub, but no .zip asset is attached"
                                ));
                                cx.notify();
                            }
                        }
                        Ok(UpdateCheckOutcome::Unavailable) => {}
                        Err(err) => {
                            if ws.status_notice == "Ready" {
                                ws.set_status_notice(format!("Update check failed: {err}"));
                                cx.notify();
                            }
                        }
                    }
                });
            });
        })
        .detach();
    }

    fn start_autosave_loop(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |weak_ws, cx| {
            loop {
                let interval_secs = cx.update(|cx| {
                    weak_ws
                        .read_with(cx, |ws, cx| {
                            ws.editor.read(cx).settings.clamped_autosave_interval_secs()
                        })
                        .ok()
                });
                let Some(secs) = interval_secs else {
                    break;
                };
                cx.background_executor()
                    .timer(Duration::from_secs(secs))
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

    /// Periodically polls open file-backed tabs on a background thread for external changes.
    fn start_external_change_watch_loop(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |weak_ws, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(EXTERNAL_CHANGE_POLL_INTERVAL_SECS))
                    .await;
                let keep_running = cx.update(|cx| {
                    weak_ws
                        .update(cx, |ws, cx| {
                            // Pause background disk polling while the window is unfocused;
                            // `observe_window_activation` performs an immediate check on refocus.
                            if ws.is_window_active {
                                ws.check_external_file_changes(cx);
                            }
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

    /// Checks open file-backed tabs for external disk modifications or removals on a
    /// background thread. Reloads clean tabs when `auto_reload_changed_files` is enabled,
    /// preserves unsaved edits, and informs the user via the status notice.
    pub fn check_external_file_changes(&mut self, cx: &mut Context<Self>) {
        if self.external_check_in_flight {
            return;
        }

        let log_path = self.status_log.path().to_path_buf();
        let (auto_reload, snapshots) = {
            let ed = self.editor.read(cx);
            let auto_reload = ed.settings.auto_reload_changed_files;
            let snaps: Vec<(String, PathBuf, Option<FileFingerprint>, bool, bool)> = ed
                .documents
                .iter()
                .filter_map(|doc| {
                    if doc.is_loading() {
                        return None;
                    }
                    let path = doc.file_path.clone()?;
                    doc.disk_fingerprint?;
                    let is_status_log = paths_match(&path, &log_path);
                    Some((
                        doc.id.clone(),
                        path,
                        doc.disk_fingerprint,
                        doc.is_dirty(),
                        is_status_log,
                    ))
                })
                .collect();
            (auto_reload, snaps)
        };

        if snapshots.is_empty() {
            return;
        }

        self.external_check_in_flight = true;
        cx.spawn(async move |weak_ws, cx| {
            let results = cx
                .background_executor()
                .spawn(async move {
                    snapshots
                        .into_iter()
                        .map(|(doc_id, path, expected_fp, is_dirty, is_status_log)| {
                            let should_read = auto_reload && !is_dirty;
                            let change =
                                inspect_external_file_change(&path, expected_fp, should_read);
                            (doc_id, path, expected_fp, is_status_log, change)
                        })
                        .collect::<Vec<_>>()
                })
                .await;

            cx.update(|cx| {
                let _ = weak_ws.update(cx, |ws, cx| {
                    ws.external_check_in_flight = false;
                    let auto_reload_now = ws.editor.read(cx).settings.auto_reload_changed_files;
                    let had_conflicts_before = !ws.pending_reload_conflicts.is_empty();
                    let mut reloaded_names: Vec<String> = Vec::new();
                    let mut changed_names: Vec<String> = Vec::new();
                    let mut dirty_changed_names: Vec<String> = Vec::new();
                    let mut missing_names: Vec<String> = Vec::new();
                    let mut first_read_error: Option<String> = None;
                    let mut editor_changed = false;
                    let mut conflict_queued = false;

                    ws.editor.update(cx, |ed, cx| {
                        for (doc_id, path, expected_fp, is_status_log, change) in results {
                            let Some(doc) = ed.documents.iter_mut().find(|d| d.id == doc_id) else {
                                ws.external_change_notices.remove(&doc_id);
                                ws.pending_reload_conflicts.remove_doc(&doc_id);
                                continue;
                            };
                            let same_path = doc
                                .file_path
                                .as_deref()
                                .is_some_and(|p| paths_match(p, &path));
                            if !same_path || doc.disk_fingerprint != expected_fp {
                                continue;
                            }

                            let display_name = doc.display_title();
                            match change {
                                ExternalFileChange::Unchanged => {
                                    ws.external_change_notices.remove(&doc_id);
                                    ws.pending_reload_conflicts.remove_doc(&doc_id);
                                }
                                ExternalFileChange::Missing => {
                                    if is_status_log {
                                        continue;
                                    }
                                    if ws.external_change_notices.get(&doc_id)
                                        != Some(&ExternalNoticeState::Missing)
                                    {
                                        ws.external_change_notices
                                            .insert(doc_id, ExternalNoticeState::Missing);
                                        missing_names.push(display_name);
                                    }
                                }
                                ExternalFileChange::Modified {
                                    fingerprint,
                                    reloaded_text,
                                    read_error,
                                } => {
                                    if let Some(raw) = reloaded_text
                                        && auto_reload_now
                                        && !doc.is_dirty()
                                    {
                                        doc.reload_from_raw_text(&raw, Some(fingerprint));
                                        ws.external_change_notices.remove(&doc_id);
                                        ws.pending_reload_conflicts.remove_doc(&doc_id);
                                        editor_changed = true;
                                        // Avoid logging a status notice when silently refreshing
                                        // `oxidepad.log` itself, which would trigger a reload loop.
                                        if !is_status_log {
                                            reloaded_names.push(display_name);
                                        }
                                        continue;
                                    }

                                    if is_status_log {
                                        continue;
                                    }

                                    let notice_state = ExternalNoticeState::Modified(fingerprint);
                                    if ws.external_change_notices.get(&doc_id)
                                        == Some(&notice_state)
                                    {
                                        continue;
                                    }
                                    ws.external_change_notices
                                        .insert(doc_id.clone(), notice_state);

                                    if let Some(err) = read_error {
                                        if first_read_error.is_none() {
                                            first_read_error = Some(format!(
                                                "Reload failed for {display_name}: {err}"
                                            ));
                                        }
                                    } else if doc.is_dirty() && auto_reload_now {
                                        dirty_changed_names.push(display_name);
                                        ws.pending_reload_conflicts.enqueue(
                                            ExternalReloadConflict {
                                                doc_id,
                                                path,
                                                fingerprint,
                                                error_message: None,
                                            },
                                        );
                                        conflict_queued = true;
                                    } else {
                                        changed_names.push(display_name);
                                    }
                                }
                            }
                        }
                        if editor_changed {
                            cx.notify();
                        }
                    });

                    if !had_conflicts_before
                        && !ws.pending_reload_conflicts.is_empty()
                        && ws.pending_close_doc_id.is_none()
                        && ws.update_prompt.is_none()
                    {
                        ws.close_menus(cx);
                        ws.activate_front_reload_conflict_tab(cx);
                    }

                    let notice = if let Some(err_msg) = first_read_error {
                        Some(err_msg)
                    } else if !reloaded_names.is_empty() {
                        Some(format_external_change_summary(
                            &reloaded_names,
                            "Reloaded",
                            "changed on disk",
                        ))
                    } else if !dirty_changed_names.is_empty() {
                        Some(format_external_change_summary(
                            &dirty_changed_names,
                            "External change detected in",
                            "unsaved session",
                        ))
                    } else if !changed_names.is_empty() {
                        Some(format_external_change_summary(
                            &changed_names,
                            "Changed on disk:",
                            "",
                        ))
                    } else if !missing_names.is_empty() {
                        Some(format_external_change_summary(
                            &missing_names,
                            "Moved or deleted on disk:",
                            "",
                        ))
                    } else {
                        None
                    };

                    if let Some(msg) = notice {
                        ws.set_status_notice(msg);
                        cx.notify();
                    } else if editor_changed || conflict_queued {
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    /// Schedules a throttled recovery flush (~500ms) after edits so unsaved text is
    /// captured in private crash-recovery buffers off the UI thread.
    fn schedule_recovery_flush(&mut self, cx: &mut Context<Self>) {
        if self.recovery_flush_scheduled {
            return;
        }
        self.recovery_flush_scheduled = true;
        cx.spawn(async move |weak_ws, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let bg_prep = cx.update(|cx| {
                weak_ws
                    .update(cx, |ws, cx| {
                        ws.recovery_flush_scheduled = false;
                        let store = ws.session_store.clone();
                        let recent = ws.recent_files.clone();
                        let starred = ws.starred_recent_files.clone();
                        let prev_manifest = ws.last_manifest_json.clone();
                        let task = ws.editor.update(cx, |ed, _| {
                            store.prepare_background_recovery_task_with_recent(
                                &ed.settings,
                                &mut ed.documents,
                                ed.active_index,
                                ed.next_untitled_counter,
                                RecentFilesRef {
                                    recent: &recent,
                                    starred: &starred,
                                },
                            )
                        });
                        task.ok().map(|t| (store, t, prev_manifest))
                    })
                    .ok()
                    .flatten()
            });

            if let Some((store, task, prev_manifest)) = bg_prep {
                let updated = cx
                    .background_executor()
                    .spawn(async move {
                        store
                            .execute_background_recovery_task(task, prev_manifest.as_deref())
                            .ok()
                            .flatten()
                    })
                    .await;
                if let Some(new_json) = updated {
                    cx.update(|cx| {
                        let _ = weak_ws.update(cx, |ws, _| {
                            ws.last_manifest_json = Some(new_json);
                        });
                    });
                }
            }
        })
        .detach();
    }

    /// Writes private recovery buffers, clean fallback snapshots, and manifests without
    /// directly overwriting user files on disk.
    pub fn run_recovery_flush(&mut self, cx: &mut Context<Self>) {
        let store = self.session_store.clone();
        let recent = self.recent_files.clone();
        let starred = self.starred_recent_files.clone();
        let mut last_manifest = self.last_manifest_json.take();
        self.editor.update(cx, |ed, _| {
            let _ = store.perform_recovery_flush_cached_with_recent(
                &ed.settings,
                &mut ed.documents,
                ed.active_index,
                ed.next_untitled_counter,
                RecentFilesRef {
                    recent: &recent,
                    starred: &starred,
                },
                &mut last_manifest,
            );
        });
        self.last_manifest_json = last_manifest;
    }

    pub fn run_autosave_pass(&mut self, force_notice: bool, cx: &mut Context<Self>) {
        let store = self.session_store.clone();
        let recent = self.recent_files.clone();
        let starred = self.starred_recent_files.clone();
        let mut last_manifest = self.last_manifest_json.take();
        let mut outcome = crate::storage::AutosaveOutcome::default();
        self.editor.update(cx, |ed, cx| {
            if let Ok(res) = store.perform_autosave_detailed_cached_with_recent(
                &ed.settings,
                &mut ed.documents,
                ed.active_index,
                ed.next_untitled_counter,
                RecentFilesRef {
                    recent: &recent,
                    starred: &starred,
                },
                &mut last_manifest,
            ) {
                outcome = res;
                if res.total_written() > 0 {
                    cx.notify();
                }
            }
        });
        self.last_manifest_json = last_manifest;
        if outcome.direct_save_failed > 0 {
            self.set_status_notice("Autosave failed (saved to recovery buffer)");
            cx.notify();
        } else if outcome.direct_saved > 0 || outcome.recovery_saved > 0 {
            self.set_status_notice("Autosaved");
            cx.notify();
        } else if force_notice {
            cx.notify();
        }
    }

    pub fn toggle_menu(&mut self, target: ActiveMenu, cx: &mut Context<Self>) {
        if self.open_menu == Some(target) {
            self.open_menu = None;
        } else {
            self.open_menu = Some(target);
            self.show_syntax_picker = false;
            self.show_indent_picker = false;
            self.indent_input_error = None;
            self.context_menu_pos = None;
            self.tab_context_menu = None;
        }
        self.open_submenu = None;
        cx.notify();
    }

    pub fn set_open_menu(&mut self, menu: Option<ActiveMenu>, cx: &mut Context<Self>) {
        if self.open_menu != menu {
            self.open_menu = menu;
            self.open_submenu = None;
            if menu.is_some() {
                self.show_syntax_picker = false;
                self.show_indent_picker = false;
                self.indent_input_error = None;
                self.context_menu_pos = None;
                self.tab_context_menu = None;
            }
            cx.notify();
        }
    }

    pub fn set_open_submenu(&mut self, submenu: Option<ActiveSubmenu>, cx: &mut Context<Self>) {
        if self.open_submenu != submenu {
            self.open_submenu = submenu;
            cx.notify();
        }
    }

    pub fn open_tab_context_menu(
        &mut self,
        index: usize,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(doc_id) = self
            .editor
            .read(cx)
            .documents
            .get(index)
            .map(|doc| doc.id.clone())
        else {
            return;
        };
        self.open_menu = None;
        self.open_submenu = None;
        self.show_syntax_picker = false;
        self.show_indent_picker = false;
        self.indent_input_error = None;
        self.context_menu_pos = None;
        self.tab_context_menu = Some((doc_id, pos));
        cx.notify();
    }

    pub fn close_menus(&mut self, cx: &mut Context<Self>) {
        if self.open_menu.is_some()
            || self.open_submenu.is_some()
            || self.show_syntax_picker
            || self.show_indent_picker
            || self.context_menu_pos.is_some()
            || self.tab_context_menu.is_some()
        {
            self.open_menu = None;
            self.open_submenu = None;
            self.show_syntax_picker = false;
            self.show_indent_picker = false;
            self.indent_input_error = None;
            self.context_menu_pos = None;
            self.tab_context_menu = None;
            cx.notify();
        }
    }

    pub fn begin_rename_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let target = {
            let ed = self.editor.read(cx);
            ed.documents
                .get(index)
                .filter(|doc| doc.is_untitled() && !doc.is_loading())
                .map(|doc| (doc.id.clone(), doc.title.clone()))
        };
        let Some((doc_id, current_title)) = target else {
            return;
        };

        if self.renaming_tab_doc_id.is_some()
            && self.renaming_tab_doc_id.as_deref() != Some(doc_id.as_str())
        {
            self.commit_rename_tab(window, cx);
        }

        self.editor.update(cx, |ed, cx| {
            if let Some(pos) = ed.documents.iter().position(|d| d.id == doc_id) {
                ed.active_index = pos;
                cx.notify();
            }
        });
        self.scroll_active_tab_into_view(cx);
        self.close_menus(cx);
        self.renaming_tab_doc_id = Some(doc_id);
        self.rename_input
            .update(cx, |input, cx| input.set_text(current_title, window, cx));
        let fh = self.rename_input.focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    pub fn commit_rename_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc_id) = self.renaming_tab_doc_id.take() else {
            return;
        };
        let proposed = self.rename_input.read(cx).text().to_owned();
        let renamed_to = self.editor.update(cx, |ed, cx| {
            let doc = ed.documents.iter_mut().find(|d| d.id == doc_id)?;
            if !doc.rename_untitled(&proposed) {
                return None;
            }
            if doc.syntax_id == "plain" {
                let detected = ed.syntax_registry.detect_syntax_id(Some(Path::new(&doc.title)));
                if detected != "plain" {
                    let (indent_style, indent_spaces) =
                        ed.syntax_registry.default_indent_for(&detected);
                    doc.syntax_id = detected;
                    if !doc.indent_customized {
                        doc.apply_indent_config(indent_style, indent_spaces);
                    }
                }
            }
            let title = doc.display_title();
            cx.notify();
            Some(title)
        });

        if let Some(title) = renamed_to {
            self.set_status_notice(format!("Renamed tab to {}", title));
            self.run_autosave_pass(false, cx);
        }
        if self.rename_input.focus_handle(cx).is_focused(window) {
            self.focus_editor(window, cx);
        }
        cx.notify();
    }

    pub fn cancel_rename_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming_tab_doc_id.take().is_some() {
            self.focus_editor(window, cx);
            cx.notify();
        }
    }

    pub fn create_new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename_tab(window, cx);
        self.editor.update(cx, |ed, cx| {
            let doc = ed.new_untitled_document();
            ed.documents.push(doc);
            ed.active_index = ed.documents.len() - 1;
            cx.notify();
        });
        self.scroll_active_tab_into_view(cx);
        self.close_menus(cx);
        self.focus_editor(window, cx);
        self.run_autosave_pass(false, cx);
    }

    pub fn activate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename_tab(window, cx);
        self.editor.update(cx, |ed, cx| {
            if index < ed.documents.len() {
                ed.active_index = index;
                cx.notify();
            }
        });
        self.scroll_active_tab_into_view(cx);
        self.close_menus(cx);
        self.prioritize_active_tab_load(window, cx);
        if !self.is_active_tab_loading(cx) {
            self.focus_editor(window, cx);
        }
        self.schedule_recovery_flush(cx);
        self.check_external_file_changes(cx);
    }

    pub fn close_tab_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let target = {
            let ed = self.editor.read(cx);
            ed.documents
                .get(index)
                .map(|doc| (doc.id.clone(), doc.needs_close_confirmation()))
        };
        let Some((doc_id, needs_confirm)) = target else {
            return;
        };

        if self.renaming_tab_doc_id.as_deref() == Some(doc_id.as_str()) {
            self.renaming_tab_doc_id = None;
        } else {
            self.commit_rename_tab(window, cx);
        }

        if needs_confirm {
            self.editor.update(cx, |ed, cx| {
                if index < ed.documents.len() {
                    ed.active_index = index;
                    cx.notify();
                }
            });
            self.scroll_active_tab_into_view(cx);
            self.close_menus(cx);
            self.dismiss_about_overlay();
            self.pending_close_doc_id = Some(doc_id);
            cx.notify();
            return;
        }

        self.force_close_tab_by_id(&doc_id, window, cx);
    }

    pub fn cancel_close_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_close_doc_id.take().is_some() {
            if self.update_prompt.is_none() && !self.pending_reload_conflicts.is_empty() {
                self.activate_front_reload_conflict_tab(cx);
            } else {
                self.focus_editor(window, cx);
            }
            cx.notify();
        }
    }

    pub fn confirm_discard_pending_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc_id) = self.pending_close_doc_id.take() {
            self.force_close_tab_by_id(&doc_id, window, cx);
        }
    }

    pub fn confirm_save_and_close_pending_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc_id) = self.pending_close_doc_id.take() else {
            return;
        };
        self.save_doc_by_id(&doc_id, false, true, window, cx);
        cx.notify();
    }

    fn force_close_tab_by_id(&mut self, doc_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut removed_id: Option<String> = None;
        self.editor.update(cx, |ed, cx| {
            let Some(index) = ed.documents.iter().position(|d| d.id == doc_id) else {
                return;
            };
            let mut removed = ed.documents.remove(index);
            removed_id = Some(removed.id.clone());
            if !removed.is_loading()
                && (!removed.is_empty()
                    || removed.file_path.is_some()
                    || !is_default_untitled_title(&removed.title))
            {
                // Strip undo snapshots before retaining closed tabs in memory.
                removed.clear_history();
                ed.closed_documents.push_back(removed);
                if ed.closed_documents.len() > 20 {
                    ed.closed_documents.pop_front();
                }
            }
            if ed.documents.is_empty() {
                let doc = ed.new_untitled_document();
                ed.documents.push(doc);
                ed.active_index = 0;
            } else if ed.active_index >= ed.documents.len() {
                ed.active_index = ed.documents.len() - 1;
            } else if index < ed.active_index {
                ed.active_index = ed.active_index.saturating_sub(1);
            }
            cx.notify();
        });

        if let Some(id) = removed_id {
            self.file_load_queue.cancel(&id);
            if self.pending_close_doc_id.as_deref() == Some(id.as_str()) {
                self.pending_close_doc_id = None;
            }
            if self.renaming_tab_doc_id.as_deref() == Some(id.as_str()) {
                self.renaming_tab_doc_id = None;
            }
            if self
                .tab_context_menu
                .as_ref()
                .is_some_and(|(menu_id, _)| menu_id == &id)
            {
                self.tab_context_menu = None;
            }
            if self
                .tab_drag_state
                .as_ref()
                .is_some_and(|drag| drag.dragged_doc_id == id)
            {
                self.tab_drag_state = None;
            }
            self.external_change_notices.remove(&id);
            self.pending_reload_conflicts.remove_doc(&id);
            let _ = self.session_store.remove_tab_recovery_files(&id);
        }
        self.close_menus(cx);
        self.scroll_active_tab_into_view(cx);
        self.prioritize_active_tab_load(window, cx);
        if !self.is_active_tab_loading(cx) {
            self.focus_editor(window, cx);
        }
        self.schedule_recovery_flush(cx);
    }

    pub fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut reopened_title: Option<String> = None;
        self.editor.update(cx, |ed, cx| {
            if let Some(doc) = ed.closed_documents.pop_back() {
                reopened_title = Some(doc.display_title());
                ed.documents.push(doc);
                ed.active_index = ed.documents.len() - 1;
                cx.notify();
            }
        });
        if let Some(title) = reopened_title {
            self.set_status_notice(format!("Reopened {}", title));
            self.scroll_active_tab_into_view(cx);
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
        self.scroll_active_tab_into_view(cx);
        self.prioritize_active_tab_load(window, cx);
        if !self.is_active_tab_loading(cx) {
            self.focus_editor(window, cx);
        }
        self.schedule_recovery_flush(cx);
    }

    pub fn tab_count(&self, cx: &App) -> usize {
        self.editor.read(cx).documents.len()
    }

    pub fn horizontal_tab_scroll_bounds(&self) -> Bounds<Pixels> {
        self.horizontal_tab_scroll.bounds()
    }

    pub fn vertical_tab_scroll_bounds(&self) -> Bounds<Pixels> {
        self.vertical_tab_scroll.bounds()
    }

    pub fn vertical_tab_scroll_offset_y(&self) -> f32 {
        f32::from(self.vertical_tab_scroll.offset().y)
    }

    pub fn set_tab_drag_target(
        &mut self,
        doc_id: &str,
        target: TabDropTarget,
        cx: &mut Context<Self>,
    ) {
        let next = TabDragState {
            dragged_doc_id: doc_id.to_owned(),
            target: Some(target),
        };
        if self.tab_drag_state.as_ref() != Some(&next) {
            self.tab_drag_state = Some(next);
            cx.notify();
        }
    }

    pub fn clear_tab_drag_target(&mut self, doc_id: &str, cx: &mut Context<Self>) {
        let next = TabDragState {
            dragged_doc_id: doc_id.to_owned(),
            target: None,
        };
        if self.tab_drag_state.as_ref() != Some(&next) {
            self.tab_drag_state = Some(next);
            cx.notify();
        }
    }

    pub fn nudge_horizontal_tab_scroll(&mut self, direction: i8, cx: &mut Context<Self>) {
        let current_x = f32::from(self.horizontal_tab_scroll.offset().x);
        let max_x = f32::from(self.horizontal_tab_scroll.max_offset().x);
        if max_x <= 0.0 {
            return;
        }
        let next_x = next_scroll_offset(current_x, max_x, direction, DRAG_AUTOSCROLL_STEP_PX);
        if (next_x - current_x).abs() > 0.1 {
            self.horizontal_tab_scroll
                .set_offset(point(px(next_x), px(0.0)));
            self.horizontal_tab_scroll_state = self
                .horizontal_tab_scroll_state
                .with_live_edges(next_x, max_x);
            cx.notify();
        }
    }

    pub fn nudge_vertical_tab_scroll(&mut self, direction: i8, cx: &mut Context<Self>) {
        let current_y = f32::from(self.vertical_tab_scroll.offset().y);
        let max_y = f32::from(self.vertical_tab_scroll.max_offset().y);
        if max_y <= 0.0 {
            return;
        }
        let next_y = next_scroll_offset(current_y, max_y, direction, DRAG_AUTOSCROLL_STEP_PX);
        if (next_y - current_y).abs() > 0.1 {
            self.vertical_tab_scroll
                .set_offset(point(px(0.0), px(next_y)));
            self.vertical_tab_scroll_state = self
                .vertical_tab_scroll_state
                .with_live_edges(next_y, max_y);
            cx.notify();
        }
    }

    /// Completes an active drag-and-drop reorder using the last valid tab drop target.
    pub fn finish_tab_drag_drop(
        &mut self,
        dragged_doc_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.tab_drag_state.take();
        if self.has_active_modal() {
            cx.notify();
            return;
        }
        let Some(target) = state
            .filter(|s| s.dragged_doc_id == dragged_doc_id)
            .and_then(|s| s.target)
        else {
            cx.notify();
            return;
        };

        let destination = {
            let ed = self.editor.read(cx);
            let tab_count = ed.documents.len();
            ed.documents
                .iter()
                .position(|d| d.id == dragged_doc_id)
                .and_then(|from_index| {
                    let insert_index = insert_index_for_target(target, tab_count);
                    target_index_after_removal(from_index, insert_index, tab_count)
                        .map(|to_index| (from_index, to_index))
                })
        };

        if let Some((from_index, to_index)) = destination {
            self.reorder_tab(from_index, to_index, window, cx);
        } else {
            cx.notify();
        }
    }

    /// Moves the tab at `index` backward (`delta < 0`) or forward (`delta > 0`) by `delta` slots.
    pub fn move_tab_by_offset(
        &mut self,
        index: usize,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_active_modal() || delta == 0 {
            return;
        }
        let tab_count = self.tab_count(cx);
        if tab_count <= 1 || index >= tab_count {
            return;
        }
        let target = index as isize + delta;
        if target < 0 || (target as usize) >= tab_count {
            return;
        }
        self.reorder_tab(index, target as usize, window, cx);
    }

    fn reorder_tab(
        &mut self,
        from_index: usize,
        to_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_rename_tab(window, cx);
        self.tab_drag_state = None;
        let moved = self.editor.update(cx, |ed, cx| {
            let changed =
                reorder_slice_tracking_active(&mut ed.documents, &mut ed.active_index, from_index, to_index);
            if changed {
                cx.notify();
            }
            changed
        });
        if moved {
            self.scroll_tab_into_view(to_index, cx);
            self.focus_editor(window, cx);
            self.run_recovery_flush(cx);
            cx.notify();
        }
    }

    fn scroll_tab_into_view(&self, index: usize, cx: &App) {
        match self.editor.read(cx).settings.tab_position {
            TabPosition::Top => self.horizontal_tab_scroll.scroll_to_item(index),
            TabPosition::Left | TabPosition::Right => {
                self.vertical_tab_scroll.scroll_to_item(index);
            }
        }
    }

    fn scroll_active_tab_into_view(&self, cx: &App) {
        let active_index = self.editor.read(cx).active_index;
        self.scroll_tab_into_view(active_index, cx);
    }

    pub fn scroll_horizontal_tabs(&mut self, direction: i8, cx: &mut Context<Self>) {
        let current_x = f32::from(self.horizontal_tab_scroll.offset().x);
        let max_x = f32::from(self.horizontal_tab_scroll.max_offset().x);
        let viewport_w = f32::from(self.horizontal_tab_scroll.bounds().size.width);
        let step = compute_horizontal_scroll_step(viewport_w);
        let next_x = next_scroll_offset(current_x, max_x, direction, step);
        self.horizontal_tab_scroll
            .set_offset(point(px(next_x), px(0.0)));
        self.horizontal_tab_scroll_state = self
            .horizontal_tab_scroll_state
            .with_live_edges(next_x, max_x);
        cx.notify();
    }

    pub fn scroll_vertical_tabs(&mut self, direction: i8, cx: &mut Context<Self>) {
        let current_y = f32::from(self.vertical_tab_scroll.offset().y);
        let max_y = f32::from(self.vertical_tab_scroll.max_offset().y);
        let viewport_h = f32::from(self.vertical_tab_scroll.bounds().size.height);
        let step = compute_vertical_scroll_step(viewport_h);
        let next_y = next_scroll_offset(current_y, max_y, direction, step);
        self.vertical_tab_scroll
            .set_offset(point(px(0.0), px(next_y)));
        self.vertical_tab_scroll_state = self
            .vertical_tab_scroll_state
            .with_live_edges(next_y, max_y);
        cx.notify();
    }

    pub fn sync_horizontal_tab_scroll_state(
        &mut self,
        next: TabScrollState,
        cx: &mut Context<Self>,
    ) {
        if self.horizontal_tab_scroll_state == next {
            return;
        }
        let controls_appeared =
            !self.horizontal_tab_scroll_state.show_controls && next.show_controls;
        self.horizontal_tab_scroll_state = next;
        if controls_appeared {
            let active_index = self.editor.read(cx).active_index;
            self.horizontal_tab_scroll.scroll_to_item(active_index);
        } else if !next.show_controls {
            self.horizontal_tab_scroll
                .set_offset(point(px(0.0), px(0.0)));
        }
        cx.notify();
    }

    pub fn sync_vertical_tab_scroll_state(
        &mut self,
        next: TabScrollState,
        cx: &mut Context<Self>,
    ) {
        if self.vertical_tab_scroll_state == next {
            return;
        }
        self.vertical_tab_scroll_state = next;
        if !next.show_controls {
            self.vertical_tab_scroll.set_offset(point(px(0.0), px(0.0)));
        }
        cx.notify();
    }

    pub fn open_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Enforce a single active native file dialog at a time.
        if !self.file_dialog_guard.try_acquire(FileDialogKind::Open) {
            return;
        }
        self.commit_rename_tab(window, cx);
        self.close_menus(cx);

        // Launch rfd::AsyncFileDialog immediately on its dedicated STA thread (rather than
        // blocking GPUI's background executor pool) and attach the workspace as parent window
        // so the dialog stays modal and opens without COM apartment-marshaling delays.
        let pick_task = rfd::AsyncFileDialog::new().set_parent(window).pick_files();

        cx.spawn_in(window, async move |weak_ws, cx| {
            let chosen = pick_task.await;
            let _ = weak_ws.update_in(cx, |ws, window, cx| {
                ws.file_dialog_guard.release(FileDialogKind::Open);
                if let Some(handles) = chosen {
                    for handle in handles {
                        ws.open_path(handle.path().to_path_buf(), window, cx);
                    }
                }
                ws.focus_editor(window, cx);
            });
        })
        .detach();
    }

    pub fn handle_dropped_paths(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_menus(cx);
        self.dismiss_about_overlay();

        let mut opened_any = false;
        let mut skipped_dirs = 0usize;
        for path in paths {
            if path.is_dir() {
                skipped_dirs += 1;
                continue;
            }
            self.open_path(path.clone(), window, cx);
            opened_any = true;
        }

        if !opened_any && skipped_dirs > 0 {
            self.set_status_notice("Cannot open folder — drop one or more text files");
            cx.notify();
        }
    }

    /// Listens on the zero-polling single-instance IPC queue for documents opened externally
    /// (e.g. from Windows Explorer) and opens them inside this window.
    fn start_external_open_listener(
        &self,
        rx: OpenRequestReceiver,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |weak_ws, cx| {
            while let Some(paths) = rx.recv().await {
                let keep_running = weak_ws
                    .update_in(cx, |ws, window, cx| {
                        ws.handle_external_open_paths(&paths, window, cx);
                    })
                    .is_ok();
                if !keep_running {
                    break;
                }
            }
        })
        .detach();
    }

    /// Opens document paths forwarded from another OxidePad launch and brings this window to the
    /// foreground (restoring it first if minimized).
    pub fn handle_external_open_paths(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_rename_tab(window, cx);
        self.close_menus(cx);
        self.dismiss_about_overlay();

        bring_current_process_window_to_foreground();
        window.activate_window();
        cx.activate(true);

        let mut opened_any = false;
        let mut skipped_dirs = 0usize;
        for path in paths {
            if path.is_dir() {
                skipped_dirs += 1;
                continue;
            }
            self.open_path(path.clone(), window, cx);
            opened_any = true;
        }

        if !opened_any && skipped_dirs > 0 {
            self.set_status_notice("Cannot open folder — select one or more text files");
            cx.notify();
        }
    }

    pub fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_path_internal(path, false, window, cx);
    }

    fn open_path_internal(
        &mut self,
        path: PathBuf,
        force_reload_if_clean: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let display_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled")
            .to_owned();
        let is_status_log = paths_match(&path, self.status_log.path());

        // Fast path 1: if the file is already open and currently loading, activate its tab
        // and promote it to highest priority immediately.
        let existing_loading_id = self.editor.update(cx, |ed, cx| {
            let idx = ed.documents.iter().position(|d| {
                d.file_path
                    .as_deref()
                    .is_some_and(|p| paths_match(p, &path))
            })?;
            if ed.documents[idx].is_loading() {
                ed.active_index = idx;
                cx.notify();
                Some(ed.documents[idx].id.clone())
            } else {
                None
            }
        });
        if let Some(doc_id) = existing_loading_id {
            record_recent_file(&mut self.recent_files, path);
            self.dismiss_editor_overlays_for_loading(cx);
            self.file_load_queue
                .promote(&doc_id, FileLoadPriority::ActiveTab);
            self.scroll_active_tab_into_view(cx);
            self.pump_file_load_queue(window, cx);
            cx.notify();
            return;
        }

        // Fast path 2: if the file is already open and loaded, check its disk fingerprint
        // and either switch immediately, enqueue an async reload, or report a conflict.
        enum ExistingTabDecision {
            NotOpen,
            Unchanged,
            ReloadQueued { doc_id: String, generation: u64 },
            NoticeOnly(String, Option<ExternalReloadConflict>),
        }

        let current_fp = file_fingerprint(&path);
        let existing_decision = self.editor.update(cx, |ed, cx| {
            let Some(idx) = ed.documents.iter().position(|d| {
                d.file_path
                    .as_deref()
                    .is_some_and(|p| paths_match(p, &path))
            }) else {
                return ExistingTabDecision::NotOpen;
            };
            ed.active_index = idx;
            let auto_reload = ed.settings.auto_reload_changed_files;
            let doc = &mut ed.documents[idx];
            let unchanged = !is_status_log
                && doc.disk_fingerprint.is_some()
                && doc.disk_fingerprint == current_fp;
            if unchanged {
                cx.notify();
                return ExistingTabDecision::Unchanged;
            }
            if !doc.is_dirty() && (auto_reload || force_reload_if_clean || is_status_log) {
                let generation = doc.begin_loading();
                let doc_id = doc.id.clone();
                cx.notify();
                return ExistingTabDecision::ReloadQueued { doc_id, generation };
            }
            cx.notify();
            if doc.is_dirty() {
                if auto_reload
                    && !is_status_log
                    && let Some(fingerprint) = current_fp
                {
                    return ExistingTabDecision::NoticeOnly(
                        format!("External change detected in {display_name} (unsaved session)"),
                        Some(ExternalReloadConflict {
                            doc_id: doc.id.clone(),
                            path: path.clone(),
                            fingerprint,
                            error_message: None,
                        }),
                    );
                }
                return ExistingTabDecision::NoticeOnly(
                    format!("{display_name} changed on disk (unsaved edits kept)"),
                    None,
                );
            }
            ExistingTabDecision::NoticeOnly(format!("Changed on disk: {display_name}"), None)
        });

        match existing_decision {
            ExistingTabDecision::Unchanged => {
                record_recent_file(&mut self.recent_files, path);
                self.set_status_notice(format!("Switched to {display_name}"));
                self.focus_editor(window, cx);
                self.scroll_active_tab_into_view(cx);
                cx.notify();
                return;
            }
            ExistingTabDecision::ReloadQueued { doc_id, generation } => {
                if is_status_log {
                    let msg = format!("Opened {display_name}");
                    let _ = self.status_log.record(&msg);
                    self.status_notice = msg;
                }
                record_recent_file(&mut self.recent_files, path.clone());
                self.dismiss_editor_overlays_for_loading(cx);
                self.file_load_queue.enqueue(
                    doc_id,
                    display_name,
                    generation,
                    FileLoadPriority::ActiveTab,
                    FileLoadSource::ReloadExisting {
                        path,
                        is_status_log,
                        from_conflict_modal: false,
                    },
                );
                self.scroll_active_tab_into_view(cx);
                self.pump_file_load_queue(window, cx);
                cx.notify();
                return;
            }
            ExistingTabDecision::NoticeOnly(msg, conflict) => {
                if let Some(conflict) = conflict {
                    self.external_change_notices.insert(
                        conflict.doc_id.clone(),
                        ExternalNoticeState::Modified(conflict.fingerprint),
                    );
                    self.pending_reload_conflicts.enqueue(conflict);
                    self.close_menus(cx);
                }
                record_recent_file(&mut self.recent_files, path);
                self.set_status_notice(msg);
                self.scroll_active_tab_into_view(cx);
                self.focus_editor(window, cx);
                cx.notify();
                return;
            }
            ExistingTabDecision::NotOpen => {}
        }

        // When opening the status log itself, synchronously flush the open notice before
        // spawning the background read so the loaded tab includes this entry and matches its fingerprint.
        if is_status_log {
            let msg = format!("Opened {display_name}");
            let _ = self.status_log.record(&msg);
            self.status_notice = msg;
        }

        // Create a loading placeholder tab immediately (disabling the editor before loading)
        // and queue the actual disk read + Rope build on the background executor at highest priority.
        let mut tab_limit_hit = false;
        let mut queued_doc: Option<(String, u64)> = None;

        self.editor.update(cx, |ed, cx| {
            let replace_blank_untitled = ed.documents.len() == 1
                && !ed.documents[0].is_loading()
                && ed.documents[0].file_path.is_none()
                && !ed.documents[0].is_dirty()
                && ed.documents[0].is_empty()
                && is_default_untitled_title(&ed.documents[0].title);

            if !replace_blank_untitled && ed.documents.len() >= MAX_OPEN_TABS {
                tab_limit_hit = true;
                return;
            }

            let id = ed.allocate_tab_id();
            let syntax = ed.syntax_registry.detect_syntax_id(Some(&path));
            let (indent_style, indent_spaces) = ed.syntax_registry.default_indent_for(&syntax);
            let mut doc = Document::new_loading(
                id.clone(),
                display_name.clone(),
                Some(path.clone()),
                syntax,
                LineEnding::default(),
                None,
                0,
                false,
            );
            doc.apply_indent_config(indent_style, indent_spaces);
            let generation = doc.load_generation();

            if replace_blank_untitled {
                let replaced_id = ed.documents[0].id.clone();
                if self.renaming_tab_doc_id.as_deref() == Some(replaced_id.as_str()) {
                    self.renaming_tab_doc_id = None;
                }
                ed.documents[0] = doc;
                ed.active_index = 0;
            } else {
                ed.documents.push(doc);
                ed.active_index = ed.documents.len() - 1;
            }
            queued_doc = Some((id, generation));
            cx.notify();
        });

        if tab_limit_hit {
            self.set_status_notice(format!(
                "Tab limit ({MAX_OPEN_TABS}) reached — close a tab before opening more files"
            ));
            cx.notify();
            return;
        }

        if let Some((doc_id, generation)) = queued_doc {
            self.dismiss_editor_overlays_for_loading(cx);
            self.file_load_queue.enqueue(
                doc_id,
                display_name,
                generation,
                FileLoadPriority::ActiveTab,
                FileLoadSource::OpenNewFile {
                    path,
                    is_status_log,
                },
            );
            self.scroll_active_tab_into_view(cx);
            self.pump_file_load_queue(window, cx);
            cx.notify();
        }
    }

    pub fn toggle_recent_file_star(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_owned();
        match toggle_starred_recent_file(&mut self.starred_recent_files, path) {
            StarToggleOutcome::Starred => {
                self.set_status_notice(format!("Starred {file_name}"));
                self.run_recovery_flush(cx);
            }
            StarToggleOutcome::Unstarred => {
                self.set_status_notice(format!("Unstarred {file_name}"));
                self.run_recovery_flush(cx);
            }
            StarToggleOutcome::LimitReached => {
                self.set_status_notice(format!(
                    "Starred files limit ({MAX_STARRED_RECENT_FILES}) reached — unstar an item first"
                ));
            }
        }
        cx.notify();
    }

    pub fn clear_recent_files(&mut self, cx: &mut Context<Self>) {
        let had_unstarred = self
            .recent_files
            .iter()
            .any(|p| !is_recent_file_starred(&self.starred_recent_files, p));
        self.recent_files.clear();
        let starred_count = self.starred_recent_files.len();
        let notice = if !had_unstarred && starred_count > 0 {
            "No unstarred recent files to clear".to_owned()
        } else if starred_count == 0 {
            "Cleared recent file history".to_owned()
        } else if starred_count == 1 {
            "Cleared recent files (kept 1 starred)".to_owned()
        } else {
            format!("Cleared recent files (kept {starred_count} starred)")
        };
        self.set_status_notice(notice);
        self.run_autosave_pass(true, cx);
    }

    fn dismiss_about_overlay(&mut self) {
        self.show_about = false;
        self.about_update_state = AboutUpdateCheckState::Idle;
        self.about_update_check_request_id = self.about_update_check_request_id.wrapping_add(1);
    }

    pub fn open_about(&mut self, cx: &mut Context<Self>) {
        self.close_menus(cx);
        self.hash_verify_state = None;
        self.show_about = true;
        self.start_about_update_check(cx);
    }

    /// Manually triggers a GitHub update check from Help -> About OxidePad.
    ///
    /// Unlike startup checks, this always runs regardless of `last_update_check_date` or
    /// `check_updates_on_startup`, and intentionally does not modify `last_update_check_date`.
    pub fn start_about_update_check(&mut self, cx: &mut Context<Self>) {
        self.about_update_check_request_id = self.about_update_check_request_id.wrapping_add(1);
        let request_id = self.about_update_check_request_id;
        self.about_update_state = AboutUpdateCheckState::Checking;
        self.set_status_notice("Checking for updates...");
        cx.notify();

        cx.spawn(async move |weak_ws, cx| {
            let check_result = cx
                .background_executor()
                .spawn(async move { crate::updater::check_for_update_detailed(APP_VERSION) })
                .await;

            cx.update(|cx| {
                let _ = weak_ws.update(cx, |ws, cx| {
                    if ws.about_update_check_request_id != request_id || !ws.show_about {
                        return;
                    }
                    match check_result {
                        Ok(UpdateCheckOutcome::UpdateAvailable(update_info)) => {
                            let latest_version = update_info.latest_version.clone();
                            ws.set_status_notice(format!("Update v{latest_version} available"));
                            if matches!(ws.update_prompt, Some(UpdatePromptState::Installing { .. }))
                            {
                                ws.about_update_state =
                                    AboutUpdateCheckState::UpdateAvailable { latest_version };
                            } else {
                                ws.dismiss_about_overlay();
                                ws.update_prompt = Some(UpdatePromptState::Available(update_info));
                            }
                            cx.notify();
                        }
                        Ok(UpdateCheckOutcome::UpToDate { latest_version }) => {
                            let msg = if latest_version == APP_VERSION {
                                format!("Up to date (v{APP_VERSION})")
                            } else {
                                format!("Up to date (v{APP_VERSION}; latest: v{latest_version})")
                            };
                            ws.set_status_notice(msg);
                            ws.about_update_state =
                                AboutUpdateCheckState::UpToDate { latest_version };
                            cx.notify();
                        }
                        Ok(UpdateCheckOutcome::MissingReleaseAsset { latest_version, .. }) => {
                            ws.set_status_notice(format!(
                                "Release v{latest_version} found on GitHub, but no .zip asset is attached"
                            ));
                            ws.about_update_state =
                                AboutUpdateCheckState::MissingReleaseAsset { latest_version };
                            cx.notify();
                        }
                        Ok(UpdateCheckOutcome::Unavailable) => {
                            ws.set_status_notice("No publishable release found on GitHub");
                            ws.about_update_state = AboutUpdateCheckState::Unavailable;
                            cx.notify();
                        }
                        Err(err) => {
                            ws.set_status_notice(format!("Update check failed: {err}"));
                            ws.about_update_state =
                                AboutUpdateCheckState::Failed(err.to_string());
                            cx.notify();
                        }
                    }
                });
            });
        })
        .detach();
    }

    pub fn close_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_about {
            self.dismiss_about_overlay();
            self.focus_editor(window, cx);
            cx.notify();
        }
    }

    pub fn open_verify_hashes(&mut self, cx: &mut Context<Self>) {
        self.close_menus(cx);
        self.dismiss_about_overlay();
        self.hash_verify_request_id = self.hash_verify_request_id.wrapping_add(1);
        let request_id = self.hash_verify_request_id;
        self.hash_verify_state = Some(HashVerifyState::Checking);
        self.set_status_notice("Verifying binary hashes...");
        cx.notify();

        cx.spawn(async move |weak_ws, cx| {
            let verify_result = cx
                .background_executor()
                .spawn(async move { crate::updater::verify_installed_hashes(APP_VERSION) })
                .await;

            cx.update(|cx| {
                let _ = weak_ws.update(cx, |ws, cx| {
                    if ws.hash_verify_request_id != request_id || ws.hash_verify_state.is_none() {
                        return;
                    }
                    match verify_result {
                        Ok(report) => {
                            if report.all_verified() {
                                ws.set_status_notice("Binary hashes verified");
                            } else if report.has_mismatch() {
                                ws.set_status_notice("Binary hash mismatch detected");
                            } else {
                                ws.set_status_notice("Hash verification incomplete");
                            }
                            ws.hash_verify_state = Some(HashVerifyState::Completed(report));
                        }
                        Err(err) => {
                            ws.set_status_notice("Hash verification failed");
                            ws.hash_verify_state = Some(HashVerifyState::Failed(format!("{err:#}")));
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub fn close_verify_hashes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hash_verify_state.is_some() {
            self.hash_verify_state = None;
            self.hash_verify_request_id = self.hash_verify_request_id.wrapping_add(1);
            self.focus_editor(window, cx);
            cx.notify();
        }
    }

    pub fn copy_hash_verify_report(&mut self, cx: &mut Context<Self>) {
        if let Some(HashVerifyState::Completed(report)) = self.hash_verify_state.as_ref() {
            let text = report.format_clipboard_report();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.set_status_notice("Copied hash verification report to clipboard");
            cx.notify();
        }
    }

    pub fn trigger_update_check_from_hash_verify(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_verify_hashes(window, cx);
        self.set_status_notice("Checking for updates...");
        cx.notify();

        cx.spawn(async move |weak_ws, cx| {
            let check_result = cx
                .background_executor()
                .spawn(async move { crate::updater::check_for_update_detailed(APP_VERSION) })
                .await;

            cx.update(|cx| {
                let _ = weak_ws.update(cx, |ws, cx| match check_result {
                    Ok(UpdateCheckOutcome::UpdateAvailable(update_info)) => {
                        ws.set_status_notice(format!(
                            "Update v{} available",
                            update_info.latest_version
                        ));
                        ws.update_prompt = Some(UpdatePromptState::Available(update_info));
                        cx.notify();
                    }
                    Ok(UpdateCheckOutcome::UpToDate { latest_version }) => {
                        ws.set_status_notice(format!("Up to date (v{latest_version})"));
                        cx.notify();
                    }
                    Ok(UpdateCheckOutcome::MissingReleaseAsset { latest_version, .. }) => {
                        ws.set_status_notice(format!(
                            "Release v{latest_version} found on GitHub, but no .zip asset is attached"
                        ));
                        cx.notify();
                    }
                    Ok(UpdateCheckOutcome::Unavailable) => {
                        ws.set_status_notice("No publishable release found on GitHub");
                        cx.notify();
                    }
                    Err(err) => {
                        ws.set_status_notice(format!("Update check failed: {err}"));
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    pub fn save_active_tab(
        &mut self,
        force_save_as: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_rename_tab(window, cx);
        let target_doc_id = self.editor.read(cx).active_doc().id.clone();
        self.save_doc_by_id(&target_doc_id, force_save_as, false, window, cx);
    }

    fn save_doc_by_id(
        &mut self,
        target_doc_id: &str,
        force_save_as: bool,
        close_after_save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let doc_meta = {
            let ed = self.editor.read(cx);
            ed.documents.iter().find(|d| d.id == target_doc_id).map(|doc| {
                let suggested_name = if doc.is_untitled() {
                    ed.syntax_registry
                        .suggested_save_filename(&doc.title, &doc.syntax_id)
                } else {
                    doc.display_title()
                };
                let filters = ed.syntax_registry.save_dialog_filters(&doc.syntax_id);
                (
                    doc.id.clone(),
                    doc.file_path.clone(),
                    suggested_name,
                    filters,
                    doc.is_loading(),
                )
            })
        };
        let Some((target_doc_id, existing_path, suggested_name, filters, is_loading)) = doc_meta
        else {
            return;
        };
        if is_loading {
            self.set_status_notice("Wait for file to finish loading before saving");
            cx.notify();
            return;
        }

        if !force_save_as && let Some(target_path) = existing_path {
            let saved = self.write_doc_by_id_to_path(&target_doc_id, target_path, false, cx);
            if saved && close_after_save {
                self.force_close_tab_by_id(&target_doc_id, window, cx);
            } else {
                self.focus_editor(window, cx);
            }
            return;
        }

        // Enforce a single active native file dialog at a time.
        if !self.file_dialog_guard.try_acquire(FileDialogKind::Save) {
            return;
        }

        let mut dialog = rfd::AsyncFileDialog::new()
            .set_parent(window)
            .set_file_name(&suggested_name);
        if let Some(parent) = existing_path
            .as_deref()
            .and_then(Path::parent)
            .filter(|p| p.is_dir())
        {
            dialog = dialog.set_directory(parent);
        }
        for filter in &filters {
            let ext_refs: Vec<&str> = filter.extensions.iter().map(String::as_str).collect();
            dialog = dialog.add_filter(&filter.name, &ext_refs);
        }

        let save_task = dialog.save_file();

        cx.spawn_in(window, async move |weak_ws, cx| {
            let chosen = save_task.await;
            let _ = weak_ws.update_in(cx, |ws, window, cx| {
                ws.file_dialog_guard.release(FileDialogKind::Save);
                if let Some(handle) = chosen {
                    let saved = ws.write_doc_by_id_to_path(
                        &target_doc_id,
                        handle.path().to_path_buf(),
                        true,
                        cx,
                    );
                    if saved && close_after_save {
                        ws.force_close_tab_by_id(&target_doc_id, window, cx);
                        return;
                    }
                }
                ws.focus_editor(window, cx);
            });
        })
        .detach();
    }

    fn write_doc_by_id_to_path(
        &mut self,
        target_doc_id: &str,
        path: PathBuf,
        update_syntax_from_path: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        // Prevent duplicate tabs pointing to the same file on Save As:
        // block if another tab owns `path` with unsaved edits, or remove it if clean.
        let duplicate_other = {
            let ed = self.editor.read(cx);
            ed.documents
                .iter()
                .find(|d| {
                    d.id != target_doc_id
                        && d.file_path
                            .as_deref()
                            .is_some_and(|p| paths_match(p, &path))
                })
                .map(|d| (d.id.clone(), d.display_title(), d.is_dirty()))
        };
        if let Some((_, dup_title, true)) = duplicate_other {
            self.set_status_notice(format!(
                "Cannot overwrite {dup_title} — already open with unsaved edits in another tab"
            ));
            cx.notify();
            return false;
        }
        let clean_duplicate_id = duplicate_other.map(|(id, _, _)| id);

        let mut save_result: anyhow::Result<Option<(String, String)>> = Ok(None);
        self.editor.update(cx, |ed, cx| {
            let detected = ed.syntax_registry.detect_syntax_id(Some(&path));
            let Some(doc) = ed.documents.iter_mut().find(|d| d.id == target_doc_id) else {
                return;
            };
            let encoded = doc.encoded_for_disk();
            match write_file_atomic(&path, encoded.as_bytes()) {
                Ok(()) => {
                    let should_update_syntax = detected != "plain"
                        && (doc.syntax_id == "plain" || update_syntax_from_path);
                    let syntax_changed =
                        should_update_syntax && !doc.syntax_id.eq_ignore_ascii_case(&detected);
                    doc.set_file_path(path.clone(), should_update_syntax.then_some(detected));
                    if syntax_changed && !doc.indent_customized {
                        let (indent_style, indent_spaces) =
                            ed.syntax_registry.default_indent_for(&doc.syntax_id);
                        doc.apply_indent_config(indent_style, indent_spaces);
                    }
                    doc.disk_fingerprint = file_fingerprint(&path);
                    doc.mark_saved();
                    save_result = Ok(Some((doc.id.clone(), doc.display_title())));
                }
                Err(err) => {
                    save_result = Err(err);
                }
            }
            if save_result.is_ok()
                && let Some(dup_id) = clean_duplicate_id.as_deref()
                && let Some(dup_idx) = ed.documents.iter().position(|d| d.id == dup_id)
            {
                ed.documents.remove(dup_idx);
                if let Some(target_idx) = ed.documents.iter().position(|d| d.id == target_doc_id) {
                    ed.active_index = target_idx;
                } else if ed.active_index >= ed.documents.len() {
                    ed.active_index = ed.documents.len().saturating_sub(1);
                }
            }
            cx.notify();
        });

        match save_result {
            Ok(Some((doc_id, name))) => {
                if let Some(dup_id) = clean_duplicate_id {
                    if self.pending_close_doc_id.as_deref() == Some(dup_id.as_str()) {
                        self.pending_close_doc_id = None;
                    }
                    if self.renaming_tab_doc_id.as_deref() == Some(dup_id.as_str()) {
                        self.renaming_tab_doc_id = None;
                    }
                    self.external_change_notices.remove(&dup_id);
                    self.pending_reload_conflicts.remove_doc(&dup_id);
                    let _ = self.session_store.remove_tab_recovery_files(&dup_id);
                }
                record_recent_file(&mut self.recent_files, path);
                let _ = self.session_store.remove_recovery_buffer(&doc_id);
                self.external_change_notices.remove(&doc_id);
                self.pending_reload_conflicts.remove_doc(&doc_id);
                self.set_status_notice(format!("Saved {}", name));
                self.run_autosave_pass(true, cx);
                true
            }
            Ok(None) => false,
            Err(err) => {
                self.set_status_notice(format!("Save failed: {}", err));
                cx.notify();
                false
            }
        }
    }

    pub fn set_tab_position(
        &mut self,
        position: TabPosition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab_drag_state = None;
        self.editor.update(cx, |ed, cx| {
            ed.settings.tab_position = position;
            cx.notify();
        });
        self.set_status_notice(format!("Tabs moved to {}", position.label()));
        self.scroll_active_tab_into_view(cx);
        self.focus_editor(window, cx);
        self.run_autosave_pass(true, cx);
    }

    pub fn cycle_tab_position(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.editor.read(cx).settings.tab_position.cycled();
        self.set_tab_position(next, window, cx);
    }

    pub fn select_theme(
        &mut self,
        theme_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (new_palette, theme_name) = self.editor.update(cx, |ed, cx| {
            let resolved = ed
                .theme_registry
                .resolve_id(&theme_id)
                .unwrap_or(theme_id.clone());
            let name = ed.theme_registry.display_name(&resolved);
            ed.settings.theme_id = resolved;
            cx.notify();
            (ed.palette(), name)
        });
        self.sync_input_palettes(new_palette, cx);
        self.set_status_notice(format!("Theme: {}", theme_name));
        self.focus_editor(window, cx);
        self.run_autosave_pass(true, cx);
    }

    pub fn cycle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_id = {
            let ed = self.editor.read(cx);
            ed.theme_registry.next_theme_id(&ed.settings.theme_id)
        };
        self.select_theme(next_id, window, cx);
    }

    fn sync_input_palettes(&mut self, palette: ThemePalette, cx: &mut Context<Self>) {
        self.find_input
            .update(cx, |i, cx| i.set_palette(palette, cx));
        self.replace_input
            .update(cx, |i, cx| i.set_palette(palette, cx));
        self.goto_input
            .update(cx, |i, cx| i.set_palette(palette, cx));
        self.rename_input
            .update(cx, |i, cx| i.set_palette(palette, cx));
        self.indent_spaces_input
            .update(cx, |i, cx| i.set_palette(palette, cx));
    }

    pub fn toggle_word_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            ed.settings.word_wrap = !ed.settings.word_wrap;
            if ed.settings.word_wrap {
                for doc in &mut ed.documents {
                    doc.scroll_offset_x = 0.0;
                }
            } else {
                ed.ensure_cursor_visible();
            }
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

    pub fn toggle_show_whitespace(&mut self, cx: &mut Context<Self>) {
        let enabled = self.editor.update(cx, |ed, cx| {
            ed.settings.show_whitespace = !ed.settings.show_whitespace;
            cx.notify();
            ed.settings.show_whitespace
        });
        self.set_status_notice(if enabled {
            "Showing hidden characters"
        } else {
            "Hidden characters off"
        });
        self.run_autosave_pass(true, cx);
    }

    /// Toggles window always-on-top z-order for the current window session (not persisted).
    pub fn toggle_always_on_top(&mut self, cx: &mut Context<Self>) {
        let next = !self.always_on_top;
        if set_current_process_window_always_on_top(next) {
            self.always_on_top = next;
            self.set_status_notice(if next {
                "Window pinned on top"
            } else {
                "Window unpinned"
            });
        } else {
            self.set_status_notice("Unable to change always-on-top state");
        }
        cx.notify();
    }

    pub fn toggle_autosave(&mut self, cx: &mut Context<Self>) {
        let enabled = self.editor.update(cx, |ed, cx| {
            ed.settings.autosave_enabled = !ed.settings.autosave_enabled;
            cx.notify();
            ed.settings.autosave_enabled
        });
        self.set_status_notice(if enabled {
            "Autosave enabled"
        } else {
            "Autosave paused"
        });
        self.run_autosave_pass(true, cx);
    }

    pub fn toggle_auto_reload_changed_files(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let enabled = self.editor.update(cx, |ed, cx| {
            ed.settings.auto_reload_changed_files = !ed.settings.auto_reload_changed_files;
            cx.notify();
            ed.settings.auto_reload_changed_files
        });
        if !enabled {
            self.pending_reload_conflicts.clear();
        } else {
            // Re-evaluate external changes cleanly for all open tabs when re-enabled.
            self.external_change_notices.clear();
        }
        self.set_status_notice(if enabled {
            "Auto-reload changed files enabled"
        } else {
            "Auto-reload changed files disabled"
        });
        self.focus_editor(window, cx);
        self.run_autosave_pass(true, cx);
        if enabled {
            self.check_external_file_changes(cx);
        }
    }

    /// Switches to the tab matching the front queued reload conflict so the user can see
    /// which unsaved session is affected.
    fn activate_front_reload_conflict_tab(&mut self, cx: &mut Context<Self>) {
        let Some(target_id) = self
            .pending_reload_conflicts
            .front()
            .map(|c| c.doc_id.clone())
        else {
            return;
        };
        let activated = self.editor.update(cx, |ed, cx| {
            if let Some(idx) = ed.documents.iter().position(|d| d.id == target_id) {
                if ed.active_index != idx {
                    ed.active_index = idx;
                    cx.notify();
                }
                true
            } else {
                false
            }
        });
        if activated {
            self.scroll_active_tab_into_view(cx);
        }
    }

    /// Drops queued conflicts for tabs that were closed, saved, detached, or when auto-reload is off.
    fn prune_stale_reload_conflicts(&mut self, cx: &App) {
        let ed = self.editor.read(cx);
        if !ed.settings.auto_reload_changed_files {
            self.pending_reload_conflicts.clear();
            return;
        }
        let stale_ids = self.pending_reload_conflicts.retain_and_collect_removed(|c| {
            ed.documents
                .iter()
                .find(|d| d.id == c.doc_id)
                .is_some_and(|d| d.is_dirty() && d.file_path.is_some())
        });
        for id in stale_ids {
            self.external_change_notices.remove(&id);
        }
    }

    /// Disables auto-reload, clears pending conflict prompts, records the notice, and persists settings.
    fn disable_auto_reload_for_kept_session(
        &mut self,
        status_message: String,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |ed, cx| {
            ed.settings.auto_reload_changed_files = false;
            cx.notify();
        });
        self.pending_reload_conflicts.clear();
        self.set_status_notice(status_message);
        self.run_autosave_pass(true, cx);
    }

    /// Reloads the externally modified file from disk asynchronously, overwriting the
    /// current unsaved session while keeping Auto-Reload Changed Files enabled.
    pub fn reload_file_for_reload_conflict(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prune_stale_reload_conflicts(cx);
        let Some(conflict) = self.pending_reload_conflicts.front().cloned() else {
            self.focus_editor(window, cx);
            cx.notify();
            return;
        };

        let target_info = self.editor.update(cx, |ed, cx| {
            let doc = ed.documents.iter_mut().find(|d| d.id == conflict.doc_id)?;
            let target_path = doc.file_path.clone().unwrap_or_else(|| conflict.path.clone());
            let display_name = doc.display_title();
            let generation = doc.begin_loading();
            cx.notify();
            Some((target_path, display_name, generation))
        });
        let Some((target_path, display_name, generation)) = target_info else {
            self.pending_reload_conflicts.remove_doc(&conflict.doc_id);
            self.focus_editor(window, cx);
            cx.notify();
            return;
        };

        self.pending_reload_conflicts.remove_doc(&conflict.doc_id);
        self.dismiss_editor_overlays_for_loading(cx);
        self.file_load_queue.enqueue(
            conflict.doc_id,
            display_name,
            generation,
            FileLoadPriority::ActiveTab,
            FileLoadSource::ReloadExisting {
                path: target_path,
                is_status_log: false,
                from_conflict_modal: true,
            },
        );
        self.pump_file_load_queue(window, cx);
        cx.notify();
    }

    /// Saves the current unsaved session to disk (overwriting the external changes) and disables
    /// Auto-Reload Changed Files so subsequent external edits do not overwrite the saved session.
    pub fn save_session_for_reload_conflict(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prune_stale_reload_conflicts(cx);
        let Some(conflict) = self.pending_reload_conflicts.front().cloned() else {
            self.focus_editor(window, cx);
            cx.notify();
            return;
        };

        let target_info = {
            let ed = self.editor.read(cx);
            ed.documents
                .iter()
                .find(|d| d.id == conflict.doc_id)
                .map(|doc| {
                    (
                        doc.file_path.clone().unwrap_or_else(|| conflict.path.clone()),
                        doc.display_title(),
                    )
                })
        };
        let Some((target_path, display_name)) = target_info else {
            self.pending_reload_conflicts.remove_doc(&conflict.doc_id);
            self.focus_editor(window, cx);
            cx.notify();
            return;
        };

        let mut save_result: anyhow::Result<Option<(String, String)>> = Ok(None);
        self.editor.update(cx, |ed, cx| {
            let detected = ed.syntax_registry.detect_syntax_id(Some(&target_path));
            let Some(doc) = ed.documents.iter_mut().find(|d| d.id == conflict.doc_id) else {
                return;
            };
            let encoded = doc.encoded_for_disk();
            match write_file_atomic(&target_path, encoded.as_bytes()) {
                Ok(()) => {
                    let should_update_syntax = detected != "plain" && doc.syntax_id == "plain";
                    doc.set_file_path(
                        target_path.clone(),
                        should_update_syntax.then_some(detected),
                    );
                    if should_update_syntax && !doc.indent_customized {
                        let (indent_style, indent_spaces) =
                            ed.syntax_registry.default_indent_for(&doc.syntax_id);
                        doc.apply_indent_config(indent_style, indent_spaces);
                    }
                    doc.disk_fingerprint = file_fingerprint(&target_path);
                    doc.mark_saved();
                    save_result = Ok(Some((doc.id.clone(), doc.display_title())));
                }
                Err(err) => {
                    save_result = Err(err);
                }
            }
            cx.notify();
        });

        match save_result {
            Ok(Some((doc_id, saved_name))) => {
                record_recent_file(&mut self.recent_files, target_path);
                let _ = self.session_store.remove_recovery_buffer(&doc_id);
                self.external_change_notices.remove(&doc_id);
                self.disable_auto_reload_for_kept_session(
                    format!(
                        "Saved {saved_name} overwriting disk changes (auto-reload disabled)"
                    ),
                    cx,
                );
                self.focus_editor(window, cx);
            }
            Ok(None) => {
                self.pending_reload_conflicts.remove_doc(&conflict.doc_id);
                self.focus_editor(window, cx);
                cx.notify();
            }
            Err(err) => {
                let err_msg = format!("Save failed: {err}");
                if let Some(front) = self.pending_reload_conflicts.front_mut()
                    && front.doc_id == conflict.doc_id
                {
                    front.error_message = Some(err_msg.clone());
                }
                self.set_status_notice(format!("Save failed for {display_name}: {err}"));
                cx.notify();
            }
        }
    }

    /// Keeps the current unsaved session without reloading or overwriting disk, and disables
    /// Auto-Reload Changed Files.
    pub fn keep_session_for_reload_conflict(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let display_name = self.pending_reload_conflicts.front().and_then(|conflict| {
            self.editor
                .read(cx)
                .documents
                .iter()
                .find(|d| d.id == conflict.doc_id)
                .map(Document::display_title)
        });
        let msg = match display_name {
            Some(name) => format!("Kept unsaved session for {name} (auto-reload disabled)"),
            None => "Kept unsaved session (auto-reload disabled)".to_owned(),
        };
        self.disable_auto_reload_for_kept_session(msg, cx);
        self.focus_editor(window, cx);
    }

    pub fn toggle_check_updates_on_startup(&mut self, cx: &mut Context<Self>) {
        let enabled = self.editor.update(cx, |ed, cx| {
            ed.settings.check_updates_on_startup = !ed.settings.check_updates_on_startup;
            cx.notify();
            ed.settings.check_updates_on_startup
        });
        self.set_status_notice(if enabled {
            "Check for updates on startup enabled"
        } else {
            "Check for updates on startup disabled"
        });
        self.run_autosave_pass(true, cx);
    }

    /// Registers OxidePad under per-user Windows file associations for every supported
    /// syntax group (using matching icons from `plugins/icons/`) and opens Windows Default Apps.
    pub fn register_default_file_handler(&mut self, cx: &mut Context<Self>) {
        if self.registering_default_handler {
            return;
        }
        let exe_path = match std::env::current_exe() {
            Ok(path) => path,
            Err(err) => {
                self.set_status_notice(format!("Default handler setup failed: {err}"));
                cx.notify();
                return;
            }
        };
        let groups = self
            .editor
            .read(cx)
            .syntax_registry
            .supported_file_type_groups();
        let icon_dirs = self.locate_icon_search_dirs();

        self.registering_default_handler = true;
        self.set_status_notice("Registering supported file types...");
        cx.notify();

        cx.spawn(async move |weak_ws, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    register_as_windows_default_handler(&exe_path, &groups, &icon_dirs)
                })
                .await;

            cx.update(|cx| {
                let _ = weak_ws.update(cx, |ws, cx| {
                    ws.registering_default_handler = false;
                    match result {
                        Ok(count) => ws.set_status_notice(format!(
                            "Registered {count} file types — finish setting defaults in Windows Settings"
                        )),
                        Err(err) => ws.set_status_notice(format!(
                            "Default handler setup failed: {err}"
                        )),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    /// Returns icon search directories in priority order (user overrides in `%LOCALAPPDATA%`
    /// first, then bundled `<exe_dir>/plugins/icons`), resolved to absolute paths for registry use.
    fn locate_icon_search_dirs(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        for raw_dir in [
            self.session_store.user_plugins_icons_dir(),
            locate_bundled_plugin_subdir("icons"),
        ] {
            if raw_dir.as_os_str().is_empty() {
                continue;
            }
            let abs_dir = if raw_dir.is_absolute() {
                raw_dir
            } else if let Ok(cwd) = std::env::current_dir() {
                cwd.join(raw_dir)
            } else {
                continue;
            };
            if !dirs.iter().any(|existing| paths_match(existing, &abs_dir)) {
                dirs.push(abs_dir);
            }
        }
        dirs
    }

    pub fn dismiss_update_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.update_prompt.is_some() {
            self.update_prompt = None;
            self.show_update_logs = false;
            self.confirm_force_replace = false;
            self.update_log_lines.clear();
            if self.pending_close_doc_id.is_none() && !self.pending_reload_conflicts.is_empty() {
                self.activate_front_reload_conflict_tab(cx);
            } else {
                self.focus_editor(window, cx);
            }
            cx.notify();
        }
    }

    pub fn toggle_update_logs(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.update_prompt, Some(UpdatePromptState::Failed { .. })) {
            return;
        }
        self.show_update_logs = !self.show_update_logs;
        if self.show_update_logs {
            self.refresh_update_logs_now(cx);
            self.start_update_log_watcher(cx);
        }
        cx.notify();
    }

    pub fn copy_update_logs(&mut self, cx: &mut Context<Self>) {
        if self.update_log_lines.is_empty() {
            return;
        }
        let joined = self.update_log_lines.join("\n");
        cx.write_to_clipboard(ClipboardItem::new_string(joined));
        self.set_status_notice("Copied update logs to clipboard");
        cx.notify();
    }

    fn refresh_update_logs_now(&self, cx: &mut Context<Self>) {
        let Some(log_path) = resolve_updater_log_path() else {
            return;
        };
        let start_offset = self.update_log_start_offset;
        cx.spawn(async move |weak_ws, cx| {
            let lines = cx
                .background_executor()
                .spawn(async move {
                    let current = read_updater_log_tail(&log_path, start_offset);
                    if current.is_empty() && start_offset > 0 {
                        read_updater_log_tail(&log_path, 0)
                    } else {
                        current
                    }
                })
                .await;

            cx.update(|cx| {
                let _ = weak_ws.update(cx, |ws, cx| {
                    if ws.show_update_logs
                        && matches!(ws.update_prompt, Some(UpdatePromptState::Failed { .. }))
                        && ws.update_log_lines != lines
                    {
                        ws.update_log_lines = lines;
                        if let Some(last) = ws.update_log_lines.len().checked_sub(1) {
                            ws.update_log_scroll.scroll_to_item(last);
                        }
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    /// Streams `update.log` in real time every 200ms off the UI thread while the
    /// failed update modal's log viewer is expanded.
    fn start_update_log_watcher(&mut self, cx: &mut Context<Self>) {
        if self.update_log_watcher_active {
            return;
        }
        let Some(log_path) = resolve_updater_log_path() else {
            return;
        };
        self.update_log_watcher_active = true;
        cx.spawn(async move |weak_ws, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;

                let poll_config = cx.update(|cx| {
                    weak_ws
                        .read_with(cx, |ws, _| {
                            let active = ws.show_update_logs
                                && matches!(
                                    ws.update_prompt,
                                    Some(UpdatePromptState::Failed { .. })
                                );
                            active.then_some(ws.update_log_start_offset)
                        })
                        .ok()
                        .flatten()
                });

                let Some(start_offset) = poll_config else {
                    cx.update(|cx| {
                        let _ = weak_ws.update(cx, |ws, _| {
                            ws.update_log_watcher_active = false;
                        });
                    });
                    break;
                };

                let path_for_read = log_path.clone();
                let lines = cx
                    .background_executor()
                    .spawn(async move {
                        let current = read_updater_log_tail(&path_for_read, start_offset);
                        if current.is_empty() && start_offset > 0 {
                            read_updater_log_tail(&path_for_read, 0)
                        } else {
                            current
                        }
                    })
                    .await;

                let keep_running = cx.update(|cx| {
                    weak_ws
                        .update(cx, |ws, cx| {
                            if !ws.show_update_logs
                                || !matches!(
                                    ws.update_prompt,
                                    Some(UpdatePromptState::Failed { .. })
                                )
                            {
                                ws.update_log_watcher_active = false;
                                return false;
                            }
                            if ws.update_log_lines != lines {
                                ws.update_log_lines = lines;
                                if let Some(last) = ws.update_log_lines.len().checked_sub(1) {
                                    ws.update_log_scroll.scroll_to_item(last);
                                }
                                cx.notify();
                            }
                            true
                        })
                        .unwrap_or(false)
                });
                if !keep_running {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn request_force_replace_update(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.update_prompt, Some(UpdatePromptState::Failed { .. })) {
            return;
        }
        // Synchronously read the latest update.log tail so the confirmation warning can
        // specifically call out any SHA-256 hash mismatch recorded by the failed run.
        if let Some(log_path) = resolve_updater_log_path() {
            let current = read_updater_log_tail(&log_path, self.update_log_start_offset);
            self.update_log_lines = if current.is_empty() && self.update_log_start_offset > 0 {
                read_updater_log_tail(&log_path, 0)
            } else {
                current
            };
        }
        self.confirm_force_replace = true;
        cx.notify();
    }

    pub fn cancel_force_replace_update(&mut self, cx: &mut Context<Self>) {
        if self.confirm_force_replace {
            self.confirm_force_replace = false;
            cx.notify();
        }
    }

    pub fn confirm_install_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_update_install(false, window, cx);
    }

    pub fn confirm_force_replace_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_update_install(true, window, cx);
    }

    fn start_update_install(
        &mut self,
        force_replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let info = match self.update_prompt.as_ref() {
            Some(UpdatePromptState::Available(info))
            | Some(UpdatePromptState::Failed { info, .. }) => info.clone(),
            _ => return,
        };

        self.show_update_logs = false;
        self.confirm_force_replace = false;
        self.update_log_lines.clear();
        self.update_log_start_offset = resolve_updater_log_path()
            .and_then(|path| std::fs::metadata(path).ok())
            .map(|meta| meta.len())
            .unwrap_or(0);

        // Persist open tabs and scratch recovery buffers before handing off to oxidepadupdater.exe.
        self.run_autosave_pass(false, cx);
        let notes_dest = self.session_store.pending_update_notes_path();
        match crate::updater::launch_external_updater_with_options(
            APP_VERSION,
            Some(notes_dest.as_path()),
            force_replace,
        ) {
            Ok(mut child) => {
                self.update_prompt = Some(UpdatePromptState::Installing {
                    info: info.clone(),
                    force_replace,
                });
                self.set_status_notice(if force_replace {
                    format!(
                        "Force replacing to v{} via {}...",
                        info.latest_version,
                        crate::updater::UPDATER_EXE_NAME
                    )
                } else {
                    format!(
                        "Updating to v{} via {}...",
                        info.latest_version,
                        crate::updater::UPDATER_EXE_NAME
                    )
                });
                cx.notify();

                // Monitor the updater process so if it aborts before closing OxidePad (e.g.
                // offline or checksum mismatch), the modal reports the error instead of hanging.
                cx.spawn_in(window, async move |weak_ws, cx| {
                    let exit_result = cx
                        .background_executor()
                        .spawn(async move { child.wait() })
                        .await;

                    let _ = weak_ws.update_in(cx, |ws, _window, cx| {
                        let error_msg = match exit_result {
                            Ok(status) if status.success() => {
                                format!(
                                    "{} exited without applying an update. See {} for details.",
                                    crate::updater::UPDATER_EXE_NAME,
                                    crate::updater::UPDATER_LOG_FILE_NAME
                                )
                            }
                            Ok(status) => {
                                format!(
                                    "{} failed (exit code {:?}). See {} for details.",
                                    crate::updater::UPDATER_EXE_NAME,
                                    status.code(),
                                    crate::updater::UPDATER_LOG_FILE_NAME
                                )
                            }
                            Err(err) => {
                                format!(
                                    "Failed waiting for {}: {err}",
                                    crate::updater::UPDATER_EXE_NAME
                                )
                            }
                        };
                        ws.update_prompt = Some(UpdatePromptState::Failed {
                            info,
                            error: error_msg,
                        });
                        ws.set_status_notice("Update failed");
                        cx.notify();
                    });
                })
                .detach();
            }
            Err(err) if force_replace => {
                // If `oxidepadupdater.exe` is missing or cannot spawn, fall back to in-process
                // extraction and force-replacement using the same verified ZIP extractor.
                self.update_prompt = Some(UpdatePromptState::Installing {
                    info: info.clone(),
                    force_replace: true,
                });
                self.set_status_notice(format!(
                    "Force replacing to v{} directly...",
                    info.latest_version
                ));
                cx.notify();

                let notes_path = notes_dest.clone();
                let spawn_err = err.to_string();
                cx.spawn_in(window, async move |weak_ws, cx| {
                    let in_proc_result = cx
                        .background_executor()
                        .spawn(async move {
                            let (install_dir, exe_name) =
                                crate::updater::resolve_current_install_target()?;
                            let mut cfg = crate::updater::UpdateConfig::new(
                                install_dir,
                                APP_VERSION.to_owned(),
                            );
                            cfg.exe_name = exe_name;
                            cfg.release_notes_dest = Some(notes_path);
                            cfg.force_replace = true;
                            let source = crate::updater::GitHubUpdateSource;
                            crate::updater::run_update_workflow(&cfg, &source)
                        })
                        .await;

                    let _ = weak_ws.update_in(cx, |ws, _window, cx| match in_proc_result {
                        Ok(crate::updater::UpdateRunOutcome::Updated { .. }) => {
                            cx.quit();
                        }
                        Ok(crate::updater::UpdateRunOutcome::Skipped { reason }) => {
                            ws.update_prompt = Some(UpdatePromptState::Failed {
                                info,
                                error: format!(
                                    "Force replace skipped ({reason}; launcher error: {spawn_err})"
                                ),
                            });
                            ws.set_status_notice("Update failed");
                            cx.notify();
                        }
                        Err(run_err) => {
                            ws.update_prompt = Some(UpdatePromptState::Failed {
                                info,
                                error: format!("{run_err:#}"),
                            });
                            ws.set_status_notice("Update failed");
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Err(err) => {
                self.update_prompt = Some(UpdatePromptState::Failed {
                    info,
                    error: err.to_string(),
                });
                self.set_status_notice("Update failed");
                cx.notify();
            }
        }
    }

    pub fn toggle_active_line_ending(&mut self, cx: &mut Context<Self>) {
        if self.is_active_tab_loading(cx) {
            return;
        }
        self.editor.update(cx, |ed, cx| {
            let doc = ed.active_doc_mut();
            doc.toggle_line_ending();
            cx.notify();
        });
        cx.notify();
    }

    pub fn adjust_zoom_percent(&mut self, delta_percent: i16, cx: &mut Context<Self>) {
        let next = self.apply_zoom_delta(delta_percent, cx);
        self.set_status_notice(format!("Zoom: {}%", next));
        self.run_autosave_pass(true, cx);
    }

    /// Applies a `Ctrl+Mouse Scroll` zoom tick with debounced background persistence so rapid
    /// wheel/trackpad zooming stays fluid without blocking the UI thread on disk writes.
    fn adjust_zoom_percent_from_scroll(&mut self, delta_percent: i16, cx: &mut Context<Self>) {
        let next = self.apply_zoom_delta(delta_percent, cx);
        self.set_status_notice(format!("Zoom: {}%", next));
        self.schedule_recovery_flush(cx);
        cx.notify();
    }

    fn apply_zoom_delta(&mut self, delta_percent: i16, cx: &mut Context<Self>) -> u16 {
        self.editor.update(cx, |ed, cx| {
            let current = i32::from(ed.settings.clamped_zoom_percent());
            let next = (current + i32::from(delta_percent))
                .clamp(i32::from(MIN_ZOOM_PERCENT), i32::from(MAX_ZOOM_PERCENT))
                as u16;
            ed.settings.zoom_percent = next;
            cx.notify();
            next
        })
    }

    pub fn set_zoom_percent(
        &mut self,
        percent: u16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clamped = percent.clamp(MIN_ZOOM_PERCENT, MAX_ZOOM_PERCENT);
        self.editor.update(cx, |ed, cx| {
            ed.settings.zoom_percent = clamped;
            cx.notify();
        });
        self.set_status_notice(format!("Zoom: {}%", clamped));
        self.focus_editor(window, cx);
        self.run_autosave_pass(true, cx);
    }

    pub fn set_font_size(&mut self, size_pt: f32, window: &mut Window, cx: &mut Context<Self>) {
        let clamped = size_pt.clamp(10.0, 32.0);
        self.editor.update(cx, |ed, cx| {
            ed.settings.font_size = clamped;
            cx.notify();
        });
        self.set_status_notice(format!("Font size: {} pt", clamped.round() as u32));
        self.focus_editor(window, cx);
        self.run_autosave_pass(true, cx);
    }

    pub fn set_font_family(
        &mut self,
        family: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |ed, cx| {
            ed.settings.font_family = family.clone();
            cx.notify();
        });
        self.set_status_notice(format!("Font: {}", family));
        self.focus_editor(window, cx);
        self.run_autosave_pass(true, cx);
    }

    pub fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            ed.settings.zoom_percent = DEFAULT_ZOOM_PERCENT;
            cx.notify();
        });
        self.set_status_notice(format!("Zoom: {}%", DEFAULT_ZOOM_PERCENT));
        self.run_autosave_pass(true, cx);
    }

    pub fn toggle_syntax_picker(&mut self, cx: &mut Context<Self>) {
        if self.is_active_tab_loading(cx) {
            return;
        }
        self.show_syntax_picker = !self.show_syntax_picker;
        if self.show_syntax_picker {
            self.open_menu = None;
            self.open_submenu = None;
            self.show_indent_picker = false;
            self.indent_input_error = None;
            self.context_menu_pos = None;
            self.tab_context_menu = None;
        }
        cx.notify();
    }

    pub fn toggle_indent_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_active_tab_loading(cx) {
            return;
        }
        self.show_indent_picker = !self.show_indent_picker;
        self.indent_input_error = None;
        if self.show_indent_picker {
            self.open_menu = None;
            self.open_submenu = None;
            self.show_syntax_picker = false;
            self.context_menu_pos = None;
            self.tab_context_menu = None;
            let current_spaces = self.editor.read(cx).active_doc().clamped_indent_spaces();
            self.indent_spaces_input
                .update(cx, |input, cx| input.set_text(current_spaces.to_string(), window, cx));
        } else {
            self.focus_editor(window, cx);
        }
        cx.notify();
    }

    pub fn open_custom_indent_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_active_tab_loading(cx) {
            return;
        }
        let current_spaces = self.editor.update(cx, |ed, cx| {
            let doc = ed.active_doc_mut();
            doc.indent_style = IndentStyle::Spaces;
            doc.indent_customized = true;
            let count = doc.clamped_indent_spaces();
            cx.notify();
            count
        });
        self.open_menu = None;
        self.open_submenu = None;
        self.show_syntax_picker = false;
        self.context_menu_pos = None;
        self.tab_context_menu = None;
        self.show_indent_picker = true;
        self.indent_input_error = None;
        self.indent_spaces_input
            .update(cx, |input, cx| input.set_text(current_spaces.to_string(), window, cx));
        let fh = self.indent_spaces_input.focus_handle(cx);
        window.focus(&fh, cx);
        self.run_autosave_pass(false, cx);
        cx.notify();
    }

    pub fn set_indent_style(
        &mut self,
        style: IndentStyle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_active_tab_loading(cx) {
            return;
        }
        let notice = self.editor.update(cx, |ed, cx| {
            let doc = ed.active_doc_mut();
            doc.indent_style = style;
            doc.indent_customized = true;
            let spaces = doc.clamped_indent_spaces();
            cx.notify();
            format_indent_notice(style, spaces)
        });
        self.show_indent_picker = false;
        self.indent_input_error = None;
        self.set_status_notice(notice);
        self.focus_editor(window, cx);
        self.run_autosave_pass(true, cx);
    }

    pub fn select_spaces_in_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_active_tab_loading(cx) {
            return;
        }
        let (spaces, notice) = self.editor.update(cx, |ed, cx| {
            let doc = ed.active_doc_mut();
            doc.indent_style = IndentStyle::Spaces;
            doc.indent_customized = true;
            let count = doc.clamped_indent_spaces();
            cx.notify();
            (count, format_indent_notice(IndentStyle::Spaces, count))
        });
        self.indent_input_error = None;
        self.set_status_notice(notice);
        self.indent_spaces_input
            .update(cx, |input, cx| input.set_text(spaces.to_string(), window, cx));
        let fh = self.indent_spaces_input.focus_handle(cx);
        window.focus(&fh, cx);
        self.run_autosave_pass(true, cx);
        cx.notify();
    }

    pub fn set_indent_spaces(&mut self, spaces: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_active_tab_loading(cx) {
            return;
        }
        let clamped = spaces.clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES);
        self.editor.update(cx, |ed, cx| {
            let doc = ed.active_doc_mut();
            doc.indent_style = IndentStyle::Spaces;
            doc.indent_spaces = clamped;
            doc.indent_customized = true;
            cx.notify();
        });
        self.show_indent_picker = false;
        self.indent_input_error = None;
        self.set_status_notice(format_indent_notice(IndentStyle::Spaces, clamped));
        self.focus_editor(window, cx);
        self.run_autosave_pass(true, cx);
    }

    pub fn apply_custom_indent_spaces(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_active_tab_loading(cx) {
            return;
        }
        let raw = self.indent_spaces_input.read(cx).text().to_owned();
        if let Some(count) = parse_custom_indent_spaces(&raw) {
            self.set_indent_spaces(count, window, cx);
        } else {
            self.indent_input_error = Some(format!(
                "Enter a number between {} and {}",
                MIN_INDENT_SPACES, MAX_INDENT_SPACES
            ));
            let fh = self.indent_spaces_input.focus_handle(cx);
            window.focus(&fh, cx);
            cx.notify();
        }
    }

    pub fn select_syntax(&mut self, syntax_id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_active_tab_loading(cx) {
            return;
        }
        let notice = self.editor.update(cx, |ed, cx| {
            let (indent_style, indent_spaces) = ed.syntax_registry.default_indent_for(&syntax_id);
            let syntax_name = ed.syntax_registry.display_name(&syntax_id);
            let doc = ed.active_doc_mut();
            doc.syntax_id = syntax_id;
            doc.apply_indent_config(indent_style, indent_spaces);
            doc.indent_customized = false;
            cx.notify();
            format!("Syntax: {} ({})", syntax_name, doc.indent_status_label())
        });
        self.show_syntax_picker = false;
        self.set_status_notice(notice);
        self.focus_editor(window, cx);
        self.run_autosave_pass(false, cx);
    }

    pub fn reload_all_plugins(&mut self, cx: &mut Context<Self>) {
        let syn_reg = Arc::new(build_syntax_registry(
            &self.bundled_syntax_dir,
            &self.session_store.user_plugins_syntax_dir(),
        ));
        let theme_reg = Arc::new(build_theme_registry(
            &self.bundled_themes_dir,
            &self.session_store.user_plugins_themes_dir(),
        ));
        let syn_count = syn_reg
            .available_syntaxes()
            .iter()
            .filter(|s| s.is_plugin)
            .count();
        let theme_count = theme_reg.available_themes().len();

        let new_palette = self.editor.update(cx, |ed, cx| {
            ed.syntax_registry = syn_reg;
            ed.syntax_generation = ed.syntax_generation.wrapping_add(1);
            for doc in &mut ed.documents {
                if !doc.indent_customized {
                    let (indent_style, indent_spaces) =
                        ed.syntax_registry.default_indent_for(&doc.syntax_id);
                    doc.apply_indent_config(indent_style, indent_spaces);
                }
            }
            ed.theme_registry = theme_reg;
            if let Some(resolved) = ed.theme_registry.resolve_id(&ed.settings.theme_id) {
                ed.settings.theme_id = resolved;
            }
            cx.notify();
            ed.palette()
        });
        self.sync_input_palettes(new_palette, cx);
        self.set_status_notice(format!("Loaded {} syntaxes, {} themes", syn_count, theme_count));
        cx.notify();
    }

    // Direct Edit menu delegation methods
    pub fn editor_undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |ed, cx| ed.trigger_undo(window, cx));
        self.focus_editor(window, cx);
    }

    pub fn editor_redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |ed, cx| ed.trigger_redo(window, cx));
        self.focus_editor(window, cx);
    }

    pub fn editor_cut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |ed, cx| ed.trigger_cut(window, cx));
        self.focus_editor(window, cx);
    }

    pub fn editor_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |ed, cx| ed.trigger_copy(window, cx));
        self.focus_editor(window, cx);
    }

    pub fn editor_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |ed, cx| ed.trigger_paste(window, cx));
        self.focus_editor(window, cx);
    }

    pub fn editor_select_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |ed, cx| ed.trigger_select_all(window, cx));
        self.focus_editor(window, cx);
    }

    pub fn editor_duplicate_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |ed, cx| ed.trigger_duplicate_line(window, cx));
        self.focus_editor(window, cx);
    }

    pub fn editor_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |ed, cx| ed.trigger_delete(window, cx));
        self.focus_editor(window, cx);
    }

    pub fn editor_delete_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |ed, cx| ed.trigger_delete_line(window, cx));
        self.focus_editor(window, cx);
    }

    pub fn editor_uppercase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |ed, cx| ed.trigger_uppercase(window, cx));
        self.focus_editor(window, cx);
    }

    pub fn editor_lowercase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |ed, cx| ed.trigger_lowercase(window, cx));
        self.focus_editor(window, cx);
    }

    pub fn editor_sort_lines(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |ed, cx| ed.trigger_sort_lines(window, cx));
        self.focus_editor(window, cx);
    }

    pub fn editor_trim_whitespace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_active_tab_loading(cx) {
            return;
        }
        let count = self
            .editor
            .update(cx, |ed, cx| ed.trigger_trim_whitespace(window, cx));
        self.set_status_notice(format!("Trimmed trailing whitespace on {} lines", count));
        self.focus_editor(window, cx);
        cx.notify();
    }

    pub fn open_overlay(
        &mut self,
        mode: OverlayMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_active_tab_loading(cx) {
            return;
        }
        self.overlay_mode = Some(mode);
        self.close_menus(cx);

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
                } else {
                    let existing_query = self.find_input.read(cx).text().to_owned();
                    self.editor.update(cx, |ed, cx| {
                        ed.find_query = existing_query;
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
        if cx.stop_active_drag(window) || self.tab_drag_state.is_some() {
            self.tab_drag_state = None;
            cx.notify();
            return;
        }
        if self.update_prompt.is_some() {
            self.dismiss_update_prompt(window, cx);
            return;
        }
        if self.pending_close_doc_id.is_some() {
            self.cancel_close_confirmation(window, cx);
            return;
        }
        if !self.pending_reload_conflicts.is_empty() {
            self.keep_session_for_reload_conflict(window, cx);
            return;
        }
        if self.renaming_tab_doc_id.is_some() {
            self.cancel_rename_tab(window, cx);
            return;
        }
        if self.show_about {
            self.close_about(window, cx);
            return;
        }
        if let Some(state) = self.hash_verify_state.as_ref() {
            if !state.is_busy() {
                self.close_verify_hashes(window, cx);
            }
            return;
        }
        if self.open_menu.is_some()
            || self.open_submenu.is_some()
            || self.show_syntax_picker
            || self.show_indent_picker
            || self.context_menu_pos.is_some()
            || self.tab_context_menu.is_some()
        {
            self.close_menus(cx);
            self.focus_editor(window, cx);
            return;
        }
        self.overlay_mode = None;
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
        if self.is_active_tab_loading(cx) {
            return;
        }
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
        if self.is_active_tab_loading(cx) {
            return;
        }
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
        if self.is_active_tab_loading(cx) {
            return;
        }
        let query = self.find_input.read(cx).text().to_owned();
        let replacement = self.replace_input.read(cx).text().to_owned();
        self.editor.update(cx, |ed, cx| {
            ed.find_query = query.clone();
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
        if self.is_active_tab_loading(cx) {
            return;
        }
        let query = self.find_input.read(cx).text().to_owned();
        let replacement = self.replace_input.read(cx).text().to_owned();
        let replaced = self.editor.update(cx, |ed, cx| {
            ed.find_query = query.clone();
            let cs = ed.find_case_sensitive;
            let count = ed.active_doc_mut().replace_all(&query, &replacement, cs);
            ed.ensure_cursor_visible();
            cx.notify();
            count
        });
        self.set_status_notice(format!("Replaced {} occurrences", replaced));
        cx.notify();
    }

    pub fn execute_go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_active_tab_loading(cx) {
            return;
        }
        let raw = self.goto_input.read(cx).text().trim().to_owned();
        if let Ok(target_line) = raw.parse::<usize>() {
            self.editor.update(cx, |ed, cx| {
                ed.active_doc_mut().go_to_line(target_line.max(1));
                ed.ensure_cursor_visible();
                cx.notify();
            });
            self.overlay_mode = None;
            self.focus_editor(window, cx);
            cx.notify();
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
            .occlude()
            .absolute()
            .bottom(px(30.0))
            .right(px(12.0))
            .w(px(220.0))
            .max_h(px(340.0))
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
                    .id("syntax-reload-plugins")
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(4.0))
                    .text_size(px(11.5))
                    .text_color(palette.accent)
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.tab_hover_bg))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|ws, _, _window, cx| {
                            ws.reload_all_plugins(cx);
                        }),
                    )
                    .child("Reload Plugins"),
            )
            .children(syntaxes.iter().map(|syn| {
                let id_clone = syn.id.clone();
                let is_selected = syn.id.eq_ignore_ascii_case(active_syntax_id);
                let row_bg = if is_selected {
                    palette.accent_soft
                } else {
                    gpui::transparent_black().into()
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
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.tab_hover_bg))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |ws, _, window, cx| {
                            ws.select_syntax(id_clone.clone(), window, cx);
                        }),
                    )
                    .child(SharedString::from(syn.name.clone()))
            }))
    }
}

impl Focusable for OxideWorkspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for OxideWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !cx.has_active_drag() && self.tab_drag_state.is_some() {
            self.tab_drag_state = None;
        }
        let viewport_size = window.viewport_size();
        let (
            settings,
            palette,
            tabs,
            status_snap,
            match_count,
            case_sensitive,
            syntaxes,
            themes,
            resolved_theme_id,
            active_syntax_id,
            active_indent_style,
            active_indent_spaces,
            active_tab_is_untitled,
            has_selection,
            has_multiple_lines,
        ) = {
            let ed = self.editor.read(cx);
            let palette = ed.palette();
            let tabs: Vec<TabSummary> = ed
                .documents
                .iter()
                .enumerate()
                .map(|(idx, d)| TabSummary {
                    index: idx,
                    doc_id: d.id.clone(),
                    title: d.display_title(),
                    is_dirty: d.is_dirty(),
                    is_loading: d.is_loading(),
                    is_active: idx == ed.active_index,
                    is_untitled: d.is_untitled(),
                })
                .collect();

            let active = ed.active_doc();
            let active_is_loading = active.is_loading();
            let (line, col) = if active_is_loading {
                (1, 1)
            } else {
                active.cursor_line_col_1based()
            };
            let sel_chars = if active_is_loading {
                0
            } else {
                active.selected_char_count()
            };
            let zoom_percent = usize::from(ed.settings.clamped_zoom_percent());
            let syntax_name = ed.syntax_registry.display_name(&active.syntax_id);
            let match_count = if active_is_loading {
                0
            } else {
                ed.find_match_count()
            };
            let loading_notice = self
                .file_load_queue
                .status_message(&active.display_title(), active_is_loading);

            let snap = StatusSnapshot {
                line,
                col,
                selected_chars: sel_chars,
                total_chars: if active_is_loading {
                    0
                } else {
                    active.len_chars()
                },
                total_words: if active_is_loading {
                    0
                } else {
                    active.word_count()
                },
                line_ending: active.line_ending,
                indent_label: active.indent_status_label(),
                zoom_percent,
                autosave_enabled: ed.settings.autosave_enabled,
                syntax_name,
                status_notice: self.status_notice.clone(),
                is_loading: active_is_loading,
                loading_notice,
            };

            let resolved_theme = ed
                .theme_registry
                .resolve_id(&ed.settings.theme_id)
                .unwrap_or_else(|| ed.settings.theme_id.clone());

            let syntaxes = if self.show_syntax_picker {
                ed.syntax_registry.available_syntaxes()
            } else {
                Vec::new()
            };
            let themes = if self.open_menu == Some(ActiveMenu::View)
                && self.open_submenu == Some(ActiveSubmenu::Themes)
            {
                ed.theme_registry.available_themes()
            } else {
                Vec::new()
            };

            (
                ed.settings.clone(),
                palette,
                tabs,
                snap,
                match_count,
                ed.find_case_sensitive,
                syntaxes,
                themes,
                resolved_theme,
                active.syntax_id.clone(),
                active.indent_style,
                active.clamped_indent_spaces(),
                active.is_untitled(),
                active.has_selection(),
                active.line_count() > 1,
            )
        };

        let pending_close_title = self.pending_close_doc_id.as_deref().and_then(|target_id| {
            self.editor
                .read(cx)
                .documents
                .iter()
                .find(|d| d.id == target_id)
                .map(Document::display_title)
        });

        let pending_reload_conflict = if pending_close_title.is_none()
            && self.update_prompt.is_none()
            && settings.auto_reload_changed_files
        {
            self.prune_stale_reload_conflicts(cx);
            self.pending_reload_conflicts.front().and_then(|conflict| {
                let title = self
                    .editor
                    .read(cx)
                    .documents
                    .iter()
                    .find(|d| d.id == conflict.doc_id)
                    .map(Document::display_title)?;
                Some((
                    title,
                    self.pending_reload_conflicts.len(),
                    conflict.error_message.clone(),
                ))
            })
        } else {
            None
        };

        let tab_pos = settings.tab_position;
        let horizontal_scroll_state = self.horizontal_tab_scroll_state.with_live_edges(
            f32::from(self.horizontal_tab_scroll.offset().x),
            f32::from(self.horizontal_tab_scroll.max_offset().x),
        );
        let vertical_scroll_state = self.vertical_tab_scroll_state.with_live_edges(
            f32::from(self.vertical_tab_scroll.offset().y),
            f32::from(self.vertical_tab_scroll.max_offset().y),
        );
        let renaming_tab = self.renaming_tab_doc_id.as_deref().and_then(|target_id| {
            self.editor
                .read(cx)
                .documents
                .iter()
                .position(|d| d.id == target_id)
                .map(|idx| (idx, &self.rename_input))
        });
        let tab_context_menu_info = self.tab_context_menu.as_ref().and_then(|(target_id, pos)| {
            let ed = self.editor.read(cx);
            ed.documents
                .iter()
                .position(|d| d.id == *target_id)
                .and_then(|idx| tabs.get(idx).map(|tab| (idx, tab.is_untitled, *pos)))
        });
        let has_floating_popover = self.open_menu.is_some()
            || self.show_syntax_picker
            || self.show_indent_picker
            || self.context_menu_pos.is_some()
            || tab_context_menu_info.is_some();

        // Trap keyboard focus on the workspace container whenever a modal is visible so typing
        // or editor actions cannot silently modify documents behind the modal backdrop.
        if self.has_active_modal() && !self.focus_handle.is_focused(window) {
            window.focus(&self.focus_handle, cx);
        }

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
                if ws.has_active_modal() {
                    return;
                }
                ws.create_new_tab(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &OpenFile, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.open_file_dialog(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &SaveFile, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.save_active_tab(false, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &SaveFileAs, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.save_active_tab(true, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &RenameTab, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                let idx = ws.editor.read(cx).active_index;
                ws.begin_rename_tab(idx, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &CloseActiveTab, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                let idx = ws.editor.read(cx).active_index;
                ws.close_tab_at(idx, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ReopenClosedTab, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.reopen_closed_tab(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &NextTab, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.cycle_tab(true, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &PreviousTab, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.cycle_tab(false, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &MoveTabBackward, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                let idx = ws.editor.read(cx).active_index;
                ws.move_tab_by_offset(idx, -1, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &MoveTabForward, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                let idx = ws.editor.read(cx).active_index;
                ws.move_tab_by_offset(idx, 1, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &CycleTabPosition, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.cycle_tab_position(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &SetTabsTop, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.set_tab_position(TabPosition::Top, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &SetTabsLeft, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.set_tab_position(TabPosition::Left, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &SetTabsRight, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.set_tab_position(TabPosition::Right, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &CycleTheme, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.cycle_theme(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ToggleWordWrap, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.toggle_word_wrap(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ToggleLineNumbers, _window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.toggle_line_numbers(cx);
            }))
            .on_action(cx.listener(|ws, _: &ToggleShowWhitespace, _window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.toggle_show_whitespace(cx);
            }))
            .on_action(cx.listener(|ws, _: &ToggleAlwaysOnTop, _window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.toggle_always_on_top(cx);
            }))
            .on_action(cx.listener(|ws, _: &UseTabsIndentation, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.set_indent_style(IndentStyle::Tabs, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &UseSpacesIndentation, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.set_indent_style(IndentStyle::Spaces, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ToggleAutosave, _window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.toggle_autosave(cx);
            }))
            .on_action(cx.listener(|ws, _: &ToggleAutoReloadChangedFiles, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.toggle_auto_reload_changed_files(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ToggleCheckUpdatesOnStartup, _window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.toggle_check_updates_on_startup(cx);
            }))
            .on_action(cx.listener(|ws, _: &VerifyHashes, _window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.open_verify_hashes(cx);
            }))
            .on_action(cx.listener(|ws, _: &SetDefaultFileHandler, _window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.register_default_file_handler(cx);
            }))
            .on_action(cx.listener(|ws, _: &ReloadPlugins, _window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.reload_all_plugins(cx);
            }))
            .on_action(cx.listener(|ws, _: &ZoomIn, _window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.adjust_zoom_percent(ZOOM_STEP_PERCENT, cx);
            }))
            .on_action(cx.listener(|ws, _: &ZoomOut, _window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.adjust_zoom_percent(-ZOOM_STEP_PERCENT, cx);
            }))
            .on_action(cx.listener(|ws, _: &ZoomReset, _window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.reset_zoom(cx);
            }))
            .on_action(cx.listener(|ws, _: &ShowFind, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.open_overlay(OverlayMode::Find, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ShowReplace, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.open_overlay(OverlayMode::Replace, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ShowGoToLine, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.open_overlay(OverlayMode::GoToLine, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &ShowAbout, _window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.open_about(cx);
            }))
            .on_action(cx.listener(|ws, _: &ClearRecentFiles, _window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.clear_recent_files(cx);
            }))
            .on_action(cx.listener(|ws, _: &DismissOverlay, window, cx| {
                ws.dismiss_overlay(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &FindNextAction, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.find_next(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &FindPreviousAction, window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.find_previous(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &QuitApp, _window, cx| {
                if ws.has_active_modal() {
                    return;
                }
                ws.prepare_for_app_close(cx);
                cx.quit();
            }))
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.border_2().border_color(palette.accent)
            })
            .on_drop(cx.listener(|ws, external: &ExternalPaths, window, cx| {
                ws.handle_dropped_paths(external.paths(), window, cx);
            }))
            .child(render_menu_bar(
                self.open_menu,
                self.always_on_top,
                palette,
                cx,
            ))
            .when(tab_pos == TabPosition::Top, |root| {
                root.child(render_horizontal_tabs(
                    TabBarProps {
                        tabs: &tabs,
                        renaming_tab,
                        drag_state: self.tab_drag_state.as_ref(),
                        scroll_handle: &self.horizontal_tab_scroll,
                        scroll_state: horizontal_scroll_state,
                        palette,
                    },
                    cx,
                ))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .overflow_hidden()
                    .when(tab_pos == TabPosition::Left, |body| {
                        body.child(render_vertical_tabs(
                            TabBarProps {
                                tabs: &tabs,
                                renaming_tab,
                                drag_state: self.tab_drag_state.as_ref(),
                                scroll_handle: &self.vertical_tab_scroll,
                                scroll_state: vertical_scroll_state,
                                palette,
                            },
                            TabPosition::Left,
                            cx,
                        ))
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
                    )
                    .when(tab_pos == TabPosition::Right, |body| {
                        body.child(render_vertical_tabs(
                            TabBarProps {
                                tabs: &tabs,
                                renaming_tab,
                                drag_state: self.tab_drag_state.as_ref(),
                                scroll_handle: &self.vertical_tab_scroll,
                                scroll_state: vertical_scroll_state,
                                palette,
                            },
                            TabPosition::Right,
                            cx,
                        ))
                    }),
            )
            .child(render_status_bar(&status_snap, palette, cx))
            .when(has_floating_popover, |root| {
                root.child(
                    div()
                        .id("floating-popover-backdrop")
                        .occlude()
                        .absolute()
                        .top(px(32.0))
                        .left(px(0.0))
                        .right(px(0.0))
                        .bottom(px(0.0))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|ws, _, window, cx| {
                                cx.stop_propagation();
                                ws.close_menus(cx);
                                ws.focus_editor(window, cx);
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|ws, _, window, cx| {
                                cx.stop_propagation();
                                ws.close_menus(cx);
                                ws.focus_editor(window, cx);
                            }),
                        ),
                )
            })
            .when_some(self.open_menu, |root, menu| {
                root.child(render_menu_dropdown(
                    MenuDropdownProps {
                        menu,
                        settings: &settings,
                        open_submenu: self.open_submenu,
                        active_tab_is_untitled,
                        palette,
                    },
                    cx,
                ))
            })
            .when_some(
                self.open_menu.zip(self.open_submenu).and_then(|(m, sub)| {
                    sub.belongs_to(m).then_some(sub)
                }),
                |root, submenu| {
                    root.child(render_active_submenu(
                        SubmenuFlyoutProps {
                            submenu,
                            viewport_size,
                            settings: &settings,
                            active_indent_style,
                            active_indent_spaces,
                            themes: &themes,
                            resolved_theme_id: &resolved_theme_id,
                            recent_files: &self.recent_files,
                            starred_recent_files: &self.starred_recent_files,
                            preferred_fonts: &self.preferred_fonts,
                            other_fonts: &self.other_fonts,
                            palette,
                        },
                        cx,
                    ))
                },
            )
            .when_some(self.context_menu_pos, |root, pos| {
                root.child(render_editor_context_menu(
                    pos,
                    viewport_size,
                    has_selection,
                    has_multiple_lines,
                    palette,
                    cx,
                ))
            })
            .when_some(tab_context_menu_info, |root, (tab_idx, is_untitled, pos)| {
                root.child(render_tab_context_menu(
                    TabContextMenuProps {
                        tab_index: tab_idx,
                        tab_count: tabs.len(),
                        tab_position: tab_pos,
                        is_untitled,
                        anchor_pos: pos,
                        viewport_size,
                        palette,
                    },
                    cx,
                ))
            })
            .when(self.show_syntax_picker, |root| {
                root.child(self.render_syntax_popover(
                    &syntaxes,
                    &active_syntax_id,
                    palette,
                    cx,
                ))
            })
            .when(self.show_indent_picker, |root| {
                root.child(render_indent_popover(
                    IndentPopoverProps {
                        indent_style: active_indent_style,
                        indent_spaces: active_indent_spaces,
                        spaces_input: &self.indent_spaces_input,
                        error_message: self.indent_input_error.as_deref(),
                        palette,
                    },
                    cx,
                ))
            })
            .when(self.show_about, |root| {
                root.child(render_about_modal(&self.about_update_state, palette, cx))
            })
            .when_some(self.hash_verify_state.as_ref(), |root, state| {
                root.child(render_hash_verify_modal(state, palette, cx))
            })
            .when_some(
                pending_reload_conflict,
                |root, (title, queued_count, error_message)| {
                    root.child(render_reload_conflict_modal(
                        &title,
                        queued_count,
                        error_message.as_deref(),
                        palette,
                        cx,
                    ))
                },
            )
            .when_some(pending_close_title, |root, title| {
                root.child(render_close_confirm_modal(&title, palette, cx))
            })
            .when_some(self.update_prompt.as_ref(), |root, state| {
                root.child(render_update_modal(
                    UpdateModalProps {
                        state,
                        show_logs: self.show_update_logs,
                        confirm_force_replace: self.confirm_force_replace,
                        log_lines: &self.update_log_lines,
                        log_scroll_handle: &self.update_log_scroll,
                        palette,
                    },
                    cx,
                ))
            })
    }
}

/// Reorders `items` by moving the element at `from_index` to `to_index` while updating
/// `active_index` so it continues pointing to the same active element.
fn reorder_slice_tracking_active<T>(
    items: &mut Vec<T>,
    active_index: &mut usize,
    from_index: usize,
    to_index: usize,
) -> bool {
    let len = items.len();
    if len <= 1 || from_index >= len || to_index >= len || from_index == to_index {
        return false;
    }
    let moved = items.remove(from_index);
    items.insert(to_index, moved);

    if *active_index == from_index {
        *active_index = to_index;
    } else if from_index < to_index && *active_index > from_index && *active_index <= to_index {
        *active_index -= 1;
    } else if from_index > to_index && *active_index >= to_index && *active_index < from_index {
        *active_index += 1;
    }
    true
}

fn format_indent_notice(style: IndentStyle, spaces: usize) -> String {
    match style {
        IndentStyle::Tabs => "Indentation: Tabs".to_owned(),
        IndentStyle::Spaces => {
            let unit = if spaces == 1 { "space" } else { "spaces" };
            format!("Indentation: {} {}", spaces, unit)
        }
    }
}

fn build_syntax_registry(bundled_dir: &Path, user_dir: &Path) -> SyntaxRegistry {
    let mut reg = SyntaxRegistry::new_plain_only();
    reg.load_plugins_dir(bundled_dir);
    if !paths_match(user_dir, bundled_dir) {
        reg.load_plugins_dir(user_dir);
    }
    reg
}

fn build_theme_registry(bundled_dir: &Path, user_dir: &Path) -> ThemeRegistry {
    let mut reg = ThemeRegistry::empty();
    reg.load_themes_dir(bundled_dir);
    if !paths_match(user_dir, bundled_dir) {
        reg.load_themes_dir(user_dir);
    }
    reg
}

const CURATED_EDITOR_FONTS: &[&str] = &[
    "Cascadia Mono",
    "Cascadia Code",
    "Consolas",
    "JetBrains Mono",
    "Fira Code",
    "Source Code Pro",
    "IBM Plex Mono",
    "Hack",
    "Inconsolata",
    "Ubuntu Mono",
    "DejaVu Sans Mono",
    "Menlo",
    "Monaco",
    "Courier New",
    "Lucida Console",
    "Segoe UI",
    "Calibri",
    "Arial",
];

fn discover_editor_fonts(cx: &App) -> (Vec<String>, Vec<String>) {
    let installed: Vec<String> = cx
        .text_system()
        .all_font_names()
        .into_iter()
        .filter(|name| !name.trim().is_empty() && !name.starts_with('@'))
        .collect();

    let mut preferred = Vec::new();
    for &curated in CURATED_EDITOR_FONTS {
        if let Some(found) = installed
            .iter()
            .find(|f| f.eq_ignore_ascii_case(curated))
        {
            preferred.push(found.clone());
        }
    }

    let other: Vec<String> = installed
        .into_iter()
        .filter(|f| !preferred.iter().any(|p| p.eq_ignore_ascii_case(f)))
        .collect();

    if preferred.is_empty() && other.is_empty() {
        preferred.push(crate::storage::default_editor_font_family());
    }

    (preferred, other)
}

fn format_external_change_summary(names: &[String], prefix: &str, detail: &str) -> String {
    let target = if names.len() == 1 {
        names[0].clone()
    } else {
        format!("{} files", names.len())
    };
    if detail.is_empty() {
        format!("{prefix} {target}")
    } else {
        format!("{prefix} {target} ({detail})")
    }
}

fn locate_bundled_plugin_subdir(sub: &str) -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let adjacent = dir.join("plugins").join(sub);
        if adjacent.is_dir() {
            return adjacent;
        }
        // In release builds, never fall back to a relative `./plugins` directory in the
        // current working directory so launching from untrusted folders cannot load plugins.
        #[cfg(not(debug_assertions))]
        return adjacent;
    }
    #[cfg(debug_assertions)]
    {
        PathBuf::from("plugins").join(sub)
    }
    #[cfg(not(debug_assertions))]
    {
        PathBuf::new()
    }
}

#[cfg(target_os = "windows")]
mod win_dialog_warmup {
    use std::ffi::c_void;
    use std::ptr;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    // CLSID_FileOpenDialog = {DC1C5A9C-E88A-4DDE-A5A1-60F82A20AEF7}
    const CLSID_FILE_OPEN_DIALOG: Guid = Guid {
        data1: 0xDC1C_5A9C,
        data2: 0xE88A,
        data3: 0x4DDE,
        data4: [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7],
    };

    // IID_IFileOpenDialog = {D57C7288-D4AD-4768-BE02-9D969532D960}
    const IID_IFILE_OPEN_DIALOG: Guid = Guid {
        data1: 0xD57C_7288,
        data2: 0xD4AD,
        data3: 0x4768,
        data4: [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60],
    };

    // CLSID_FileSaveDialog = {C0B4E2F3-BA21-4773-8DBA-335EC946EB8B}
    const CLSID_FILE_SAVE_DIALOG: Guid = Guid {
        data1: 0xC0B4_E2F3,
        data2: 0xBA21,
        data3: 0x4773,
        data4: [0x8D, 0xBA, 0x33, 0x5E, 0xC9, 0x46, 0xEB, 0x8B],
    };

    // IID_IFileSaveDialog = {84BCCD23-5FDE-4CDB-AEA4-AF64B83D78AB}
    const IID_IFILE_SAVE_DIALOG: Guid = Guid {
        data1: 0x84BC_CD23,
        data2: 0x5FDE,
        data3: 0x4CDB,
        data4: [0xAE, 0xA4, 0xAF, 0x64, 0xB8, 0x3D, 0x78, 0xAB],
    };

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            outer: *mut c_void,
            clsctx: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(
            lib_file_name: *const u16,
            file: *mut c_void,
            flags: u32,
        ) -> *mut c_void;
    }

    #[repr(C)]
    struct IUnknownVtbl {
        _query_interface: *const c_void,
        _add_ref: *const c_void,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }

    /// Loads a Windows system DLL strictly from System32 (preventing DLL search-order hijacking)
    /// so Common Item Dialog dependencies stay resident in memory.
    unsafe fn preload_system_dll(name: &str) {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let _ = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
    }

    /// Instantiates and immediately releases a COM Common Item Dialog class to warm its server.
    unsafe fn instantiate_and_release(clsid: &Guid, iid: &Guid) -> bool {
        let mut dialog_ptr: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            CoCreateInstance(
                clsid,
                ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                iid,
                &mut dialog_ptr,
            )
        };
        if hr >= 0 && !dialog_ptr.is_null() {
            let vtbl = unsafe { *(dialog_ptr as *const *const IUnknownVtbl) };
            if !vtbl.is_null() {
                unsafe { ((*vtbl).release)(dialog_ptr) };
            }
            return true;
        }
        false
    }

    /// Runs the synchronous STA COM warmup for both Open and Save file dialogs.
    /// Returns `(open_ok, save_ok)` so tests can verify both COM classes instantiate cleanly.
    pub(super) fn warm_dialogs_on_current_thread() -> (bool, bool) {
        unsafe {
            // Pin core shell dialog DLLs from System32 so COM does not unload them
            // after the warmup thread exits.
            preload_system_dll("comdlg32.dll");
            preload_system_dll("ExplorerFrame.dll");
            preload_system_dll("propsys.dll");

            let hr_init = CoInitializeEx(
                ptr::null_mut(),
                COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
            );
            if hr_init < 0 {
                return (false, false);
            }

            let open_ok = instantiate_and_release(&CLSID_FILE_OPEN_DIALOG, &IID_IFILE_OPEN_DIALOG);
            let save_ok = instantiate_and_release(&CLSID_FILE_SAVE_DIALOG, &IID_IFILE_SAVE_DIALOG);

            CoUninitialize();
            (open_ok, save_ok)
        }
    }
}

/// Pre-warms Windows' COM Common Item Dialogs (`CLSID_FileOpenDialog` and
/// `CLSID_FileSaveDialog`) on a background STA thread during startup so heavy shell DLLs
/// (`comdlg32`, `ExplorerFrame`, `propsys`) are already loaded before the user first
/// invokes Open or Save / Save As.
#[cfg(target_os = "windows")]
fn prewarm_file_dialogs() {
    static WARMUP_ONCE: std::sync::Once = std::sync::Once::new();
    WARMUP_ONCE.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("oxidepad-dialog-warmup".to_owned())
            .spawn(|| {
                let _ = win_dialog_warmup::warm_dialogs_on_current_thread();
            });
    });
}

#[cfg(not(target_os = "windows"))]
fn prewarm_file_dialogs() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_dialog_guard_allows_only_one_dialog_at_a_time() {
        let mut guard = FileDialogGuard::default();
        assert_eq!(guard.active(), None);

        // Acquiring Open blocks both duplicate Open dialogs and concurrent Save dialogs.
        assert!(guard.try_acquire(FileDialogKind::Open));
        assert_eq!(guard.active(), Some(FileDialogKind::Open));
        assert!(!guard.try_acquire(FileDialogKind::Open));
        assert!(!guard.try_acquire(FileDialogKind::Save));

        // Releasing the wrong dialog kind does not clear the active Open lock.
        guard.release(FileDialogKind::Save);
        assert_eq!(guard.active(), Some(FileDialogKind::Open));

        // Releasing Open allows acquiring Open or Save again.
        guard.release(FileDialogKind::Open);
        assert_eq!(guard.active(), None);

        assert!(guard.try_acquire(FileDialogKind::Save));
        assert!(!guard.try_acquire(FileDialogKind::Open));
        guard.release(FileDialogKind::Save);
        assert_eq!(guard.active(), None);
        assert!(guard.try_acquire(FileDialogKind::Open));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_file_dialog_com_prewarm_creates_open_and_save_dialogs() {
        // Run on a dedicated thread so COM STA initialization never collides with the test runner.
        let (open_ok, save_ok) = std::thread::spawn(win_dialog_warmup::warm_dialogs_on_current_thread)
            .join()
            .expect("warmup thread should not panic");
        assert!(open_ok, "CLSID_FileOpenDialog COM prewarm should succeed");
        assert!(save_ok, "CLSID_FileSaveDialog COM prewarm should succeed");
    }

    #[test]
    fn reorder_slice_tracking_active_preserves_active_tab_across_moves() {
        // Move active tab forward: [A*, B, C, D] -> [B, C, A*, D].
        let mut items = vec!["A", "B", "C", "D"];
        let mut active = 0;
        assert!(reorder_slice_tracking_active(&mut items, &mut active, 0, 2));
        assert_eq!(items, vec!["B", "C", "A", "D"]);
        assert_eq!(active, 2);
        assert_eq!(items[active], "A");

        // Move active tab backward: [B, C, A*, D] -> [A*, B, C, D].
        assert!(reorder_slice_tracking_active(&mut items, &mut active, 2, 0));
        assert_eq!(items, vec!["A", "B", "C", "D"]);
        assert_eq!(active, 0);
        assert_eq!(items[active], "A");

        // Move inactive tab from before active to after active: [A, B*, C, D] -> [B*, C, A, D].
        active = 1;
        assert!(reorder_slice_tracking_active(&mut items, &mut active, 0, 2));
        assert_eq!(items, vec!["B", "C", "A", "D"]);
        assert_eq!(active, 0);
        assert_eq!(items[active], "B");

        // Move inactive tab from after active to before active: [B*, C, A, D] -> [D, B*, C, A].
        assert!(reorder_slice_tracking_active(&mut items, &mut active, 3, 0));
        assert_eq!(items, vec!["D", "B", "C", "A"]);
        assert_eq!(active, 1);
        assert_eq!(items[active], "B");

        // Move inactive tab strictly after active: [D, B*, C, A] -> [D, B*, A, C].
        assert!(reorder_slice_tracking_active(&mut items, &mut active, 3, 2));
        assert_eq!(items, vec!["D", "B", "A", "C"]);
        assert_eq!(active, 1);
        assert_eq!(items[active], "B");

        // No-op and out-of-bounds calls leave items and active untouched.
        assert!(!reorder_slice_tracking_active(&mut items, &mut active, 1, 1));
        assert!(!reorder_slice_tracking_active(&mut items, &mut active, 0, 9));
        assert!(!reorder_slice_tracking_active(&mut items, &mut active, 9, 0));
        assert_eq!(items, vec!["D", "B", "A", "C"]);
        assert_eq!(active, 1);
    }

    #[test]
    fn file_load_queue_prioritizes_active_and_opening_tabs_before_background() {
        let mut queue = FileLoadQueue::default();

        let make_source = |name: &str| FileLoadSource::OpenNewFile {
            path: PathBuf::from(name),
            is_status_log: false,
        };

        // Enqueue 2 background tabs, 1 opening file, and 1 active tab.
        queue.enqueue(
            "tab-bg-1".to_owned(),
            "bg1.txt".to_owned(),
            1,
            FileLoadPriority::Background,
            make_source("bg1.txt"),
        );
        queue.enqueue(
            "tab-bg-2".to_owned(),
            "bg2.txt".to_owned(),
            1,
            FileLoadPriority::Background,
            make_source("bg2.txt"),
        );
        queue.enqueue(
            "tab-open".to_owned(),
            "open.txt".to_owned(),
            1,
            FileLoadPriority::Opening,
            make_source("open.txt"),
        );
        queue.enqueue(
            "tab-active".to_owned(),
            "active.log".to_owned(),
            1,
            FileLoadPriority::ActiveTab,
            make_source("active.log"),
        );

        // Status message highlights the active loading tab and remaining count.
        assert_eq!(
            queue.status_message("active.log", true).as_deref(),
            Some("Loading active.log... (+3 queued)")
        );

        // Background lane must stay idle while priority loads are pending.
        assert!(queue.pop_next_background().is_none());

        // Priority lane pops ActiveTab first.
        let first = queue.pop_next_priority().expect("active tab pops first");
        assert_eq!(first.doc_id, "tab-active");
        // While priority is in-flight, neither priority nor background starts another job.
        assert!(queue.pop_next_priority().is_none());
        assert!(queue.pop_next_background().is_none());

        queue.finish_in_flight("tab-active", 1);

        // Next priority item is the Opening file.
        let second = queue.pop_next_priority().expect("opening tab pops second");
        assert_eq!(second.doc_id, "tab-open");
        assert!(queue.pop_next_background().is_none());
        queue.finish_in_flight("tab-open", 1);

        // Now background lane starts FIFO (bg1 before bg2).
        let third = queue.pop_next_background().expect("bg1 starts");
        assert_eq!(third.doc_id, "tab-bg-1");
        assert_eq!(
            queue.status_message("active.log", false).as_deref(),
            Some("Loading bg1.txt (2 remaining)...")
        );

        // Promoting bg2 while bg1 is mid-flight lets bg2 start immediately on the priority lane!
        assert!(queue.promote("tab-bg-2", FileLoadPriority::ActiveTab));
        let promoted = queue
            .pop_next_priority()
            .expect("promoted tab starts immediately without waiting for bg1");
        assert_eq!(promoted.doc_id, "tab-bg-2");

        // Cancelling an in-flight tab clears it immediately from status.
        queue.cancel("tab-bg-2");
        queue.finish_in_flight("tab-bg-1", 1);
        assert!(queue.is_empty());
        assert_eq!(queue.status_message("active.log", false), None);
    }
}
