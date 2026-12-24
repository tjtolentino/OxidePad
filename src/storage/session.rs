use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use crate::editor::{
    DEFAULT_INDENT_SPACES, Document, IndentStyle, LineEnding, MAX_INDENT_SPACES, MIN_INDENT_SPACES,
    normalize_line_endings,
};
use crate::syntax::SyntaxRegistry;

pub const MAX_RECENT_FILES: usize = 15;
pub const MAX_DOCUMENT_FILE_BYTES: u64 = 50 * 1024 * 1024;
pub const MAX_SESSION_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_RESTORED_TABS: usize = 200;
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TabPosition {
    #[default]
    #[serde(alias = "horizontal")]
    Top,
    #[serde(alias = "vertical")]
    Left,
    Right,
}

impl TabPosition {
    pub fn cycled(self) -> Self {
        match self {
            Self::Top => Self::Left,
            Self::Left => Self::Right,
            Self::Right => Self::Top,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Top => "Top",
            Self::Left => "Left",
            Self::Right => "Right",
        }
    }
}

fn default_theme_id() -> String {
    "oxide-dark".to_owned()
}

fn default_tab_spaces() -> usize {
    DEFAULT_INDENT_SPACES
}

fn default_check_updates_on_startup() -> bool {
    true
}

fn default_auto_reload_changed_files() -> bool {
    true
}

pub fn default_editor_font_family() -> String {
    if cfg!(target_os = "windows") {
        "Consolas".to_owned()
    } else if cfg!(target_os = "macos") {
        "Menlo".to_owned()
    } else {
        "DejaVu Sans Mono".to_owned()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_theme_id", alias = "theme")]
    pub theme_id: String,
    #[serde(default, alias = "tab_orientation")]
    pub tab_position: TabPosition,
    #[serde(default = "default_editor_font_family")]
    pub font_family: String,
    pub word_wrap: bool,
    pub show_line_numbers: bool,
    pub font_size: f32,
    #[serde(default = "default_tab_spaces")]
    pub tab_spaces: usize,
    pub autosave_enabled: bool,
    pub autosave_interval_secs: u64,
    #[serde(default = "default_check_updates_on_startup")]
    pub check_updates_on_startup: bool,
    #[serde(default = "default_auto_reload_changed_files")]
    pub auto_reload_changed_files: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme_id: default_theme_id(),
            tab_position: TabPosition::Top,
            font_family: default_editor_font_family(),
            word_wrap: false,
            show_line_numbers: true,
            font_size: 14.0,
            tab_spaces: default_tab_spaces(),
            autosave_enabled: true,
            autosave_interval_secs: 3,
            check_updates_on_startup: true,
            auto_reload_changed_files: true,
        }
    }
}

impl AppSettings {
    pub fn clamped_font_size(&self) -> f32 {
        if self.font_size.is_finite() {
            self.font_size.clamp(10.0, 32.0)
        } else {
            14.0
        }
    }

    pub fn clamped_tab_spaces(&self) -> usize {
        self.tab_spaces.clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES)
    }

    pub fn clamped_autosave_interval_secs(&self) -> u64 {
        self.autosave_interval_secs.clamp(1, 3600)
    }

    pub fn sanitize(&mut self) {
        self.font_size = self.clamped_font_size();
        self.tab_spaces = self.clamped_tab_spaces();
        self.autosave_interval_secs = self.clamped_autosave_interval_secs();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabSessionEntry {
    pub id: String,
    pub title: String,
    pub file_path: Option<PathBuf>,
    pub syntax_id: String,
    pub line_ending: LineEnding,
    #[serde(default)]
    pub indent_style: IndentStyle,
    #[serde(default = "default_tab_spaces")]
    pub indent_spaces: usize,
    pub cursor_offset: usize,
    pub has_unsaved_buffer: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionManifest {
    pub settings: AppSettings,
    pub active_tab_index: usize,
    pub next_untitled_index: usize,
    pub tabs: Vec<TabSessionEntry>,
    #[serde(default)]
    pub recent_files: Vec<PathBuf>,
}

/// Inserts `path` at the front (most-recent-first) of `recent_files`, deduplicating
/// existing entries and capping the list at `MAX_RECENT_FILES`.
pub fn record_recent_file(recent_files: &mut Vec<PathBuf>, path: PathBuf) {
    if path.as_os_str().is_empty() {
        return;
    }
    recent_files.retain(|existing| !paths_match(existing, &path));
    recent_files.insert(0, path);
    if recent_files.len() > MAX_RECENT_FILES {
        recent_files.truncate(MAX_RECENT_FILES);
    }
}

/// Resets untitled numbering back to 1 when the app opens with no tabs or only a single
/// empty default-named untitled tab open. Non-empty or custom-renamed untitled scratch tabs
/// keep their existing title and numbering.
pub fn normalize_startup_untitled(
    documents: &mut [Document],
    next_untitled_index: &mut usize,
) -> bool {
    if documents.is_empty() {
        let changed = *next_untitled_index != 1;
        *next_untitled_index = 1;
        return changed;
    }
    if documents.len() == 1
        && documents[0].file_path.is_none()
        && documents[0].is_empty()
        && crate::editor::is_default_untitled_title(&documents[0].title)
    {
        let doc = &mut documents[0];
        let changed = doc.id != "tab-1" || doc.title != "Untitled 1" || *next_untitled_index != 2;
        doc.id = "tab-1".to_owned();
        doc.title = "Untitled 1".to_owned();
        *next_untitled_index = 2;
        return changed;
    }
    false
}

/// Returns `true` when `path` refers to `oxidepad.log` (either the active status log path
/// or any file named `oxidepad.log`).
pub fn is_status_log_path(path: &Path, status_log_path: &Path) -> bool {
    paths_match(path, status_log_path)
        || path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case(crate::storage::STATUS_LOG_FILENAME))
}

/// Removes any documents backed by `oxidepad.log`, adjusts `active_index` to keep the same
/// tab active when possible, and returns the removed document IDs.
pub fn strip_status_log_documents(
    documents: &mut Vec<Document>,
    active_index: &mut usize,
    status_log_path: &Path,
) -> Vec<String> {
    let mut removed_ids = Vec::new();
    let mut new_active = *active_index;
    let mut original_idx = 0usize;

    documents.retain(|doc| {
        let is_log = doc
            .file_path
            .as_deref()
            .is_some_and(|p| is_status_log_path(p, status_log_path));
        if is_log {
            removed_ids.push(doc.id.clone());
            if original_idx < *active_index {
                new_active = new_active.saturating_sub(1);
            }
        }
        original_idx += 1;
        !is_log
    });

    *active_index = if documents.is_empty() {
        0
    } else {
        new_active.min(documents.len() - 1)
    };
    removed_ids
}

pub fn paths_match(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

pub struct RestoredTab {
    pub document: Document,
}

/// Result of restoring a persisted session, including whether backup manifests,
/// missing-file snapshots, or orphan recovery buffers were needed after an incident.
pub struct LoadedSession {
    pub manifest: SessionManifest,
    pub tabs: Vec<RestoredTab>,
    pub recovered_from_incident: bool,
}

#[derive(Debug, Clone)]
pub struct SessionStore {
    root_dir: PathBuf,
}

impl SessionStore {
    pub fn default_app_dir() -> PathBuf {
        dirs::data_local_dir()
            .or_else(dirs::config_dir)
            .unwrap_or_else(std::env::temp_dir)
            .join("OxidePad")
    }

    pub fn new(root_dir: PathBuf) -> Self {
        Self { root_dir }
    }

    pub fn with_default_dir() -> Self {
        Self::new(Self::default_app_dir())
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn autosave_dir(&self) -> PathBuf {
        self.root_dir.join("autosave")
    }

    pub fn user_plugins_syntax_dir(&self) -> PathBuf {
        self.root_dir.join("plugins").join("syntax")
    }

    pub fn user_plugins_themes_dir(&self) -> PathBuf {
        self.root_dir.join("plugins").join("themes")
    }

    pub fn user_plugins_icons_dir(&self) -> PathBuf {
        self.root_dir.join("plugins").join("icons")
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.root_dir.join("session.json")
    }

    pub fn backup_manifest_path(&self) -> PathBuf {
        self.root_dir.join("session.json.bak")
    }

    pub fn pending_update_notes_path(&self) -> PathBuf {
        self.root_dir.join("pending_update_notes.md")
    }

    /// Reads and deletes any release notes left by a completed self-update so the `"New Updates"`
    /// tab opens once on relaunch.
    pub fn take_pending_update_notes(&self) -> Option<String> {
        let path = self.pending_update_notes_path();
        if !path.is_file() {
            return None;
        }
        let content = read_file_to_string_limited(&path, MAX_SESSION_FILE_BYTES).ok();
        let _ = fs::remove_file(&path);
        content.filter(|text| !text.trim().is_empty())
    }

    fn buffer_path_for_id(&self, id: &str) -> anyhow::Result<PathBuf> {
        let safe_id = validate_buffer_id(id)?;
        Ok(self.autosave_dir().join(format!("{}.buffer", safe_id)))
    }

    fn snapshot_path_for_id(&self, id: &str) -> anyhow::Result<PathBuf> {
        let safe_id = validate_buffer_id(id)?;
        Ok(self.autosave_dir().join(format!("{}.snapshot", safe_id)))
    }

    pub fn ensure_dirs(&self) -> anyhow::Result<()> {
        fs::create_dir_all(&self.root_dir)?;
        fs::create_dir_all(self.autosave_dir())?;
        fs::create_dir_all(self.user_plugins_syntax_dir())?;
        fs::create_dir_all(self.user_plugins_themes_dir())?;
        fs::create_dir_all(self.user_plugins_icons_dir())?;
        restrict_dir_permissions(&self.root_dir);
        restrict_dir_permissions(&self.autosave_dir());
        Ok(())
    }

    /// Saves dirty documents according to `settings.autosave_enabled` and writes the
    /// crash-safe session manifest + scratch buffers.
    /// Returns the number of documents written during this pass.
    pub fn perform_autosave(
        &self,
        settings: &AppSettings,
        documents: &mut [Document],
        active_tab_index: usize,
        next_untitled_index: usize,
        recent_files: &[PathBuf],
    ) -> anyhow::Result<usize> {
        let mut unused_cache = None;
        self.perform_autosave_cached(
            settings,
            documents,
            active_tab_index,
            next_untitled_index,
            recent_files,
            &mut unused_cache,
        )
    }

    /// Like `perform_autosave`, but skips all disk I/O when no document needs writing and
    /// the serialized session manifest matches `last_manifest_json`.
    pub fn perform_autosave_cached(
        &self,
        settings: &AppSettings,
        documents: &mut [Document],
        active_tab_index: usize,
        next_untitled_index: usize,
        recent_files: &[PathBuf],
        last_manifest_json: &mut Option<Vec<u8>>,
    ) -> anyhow::Result<usize> {
        self.persist_session_internal(
            settings,
            documents,
            active_tab_index,
            next_untitled_index,
            recent_files,
            last_manifest_json,
            true,
        )
    }

    /// Flushes private crash-recovery buffers, fallback snapshots, and manifests without
    /// directly overwriting user files on disk. Safe to call frequently (e.g. 500ms after edits).
    pub fn perform_recovery_flush_cached(
        &self,
        settings: &AppSettings,
        documents: &mut [Document],
        active_tab_index: usize,
        next_untitled_index: usize,
        recent_files: &[PathBuf],
        last_manifest_json: &mut Option<Vec<u8>>,
    ) -> anyhow::Result<usize> {
        self.persist_session_internal(
            settings,
            documents,
            active_tab_index,
            next_untitled_index,
            recent_files,
            last_manifest_json,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn persist_session_internal(
        &self,
        settings: &AppSettings,
        documents: &mut [Document],
        active_tab_index: usize,
        next_untitled_index: usize,
        recent_files: &[PathBuf],
        last_manifest_json: &mut Option<Vec<u8>>,
        allow_direct_file_save: bool,
    ) -> anyhow::Result<usize> {
        let any_doc_pending = documents.iter().any(|doc| {
            let needs_direct = allow_direct_file_save
                && settings.autosave_enabled
                && doc.is_dirty()
                && doc.file_path.is_some();
            let needs_recovery = (doc.file_path.is_none() || doc.is_dirty()) && doc.needs_autosave();
            let needs_snapshot = doc.file_path.is_some() && !doc.is_dirty() && doc.needs_snapshot();
            needs_direct || needs_recovery || needs_snapshot
        });

        if !any_doc_pending && let Some(prev_json) = last_manifest_json.as_ref() {
            let candidate = build_manifest_json(
                settings,
                documents,
                active_tab_index,
                next_untitled_index,
                recent_files,
            )?;
            if candidate == *prev_json {
                return Ok(0);
            }
        }

        self.ensure_dirs()?;
        let mut saved_count = 0usize;
        let mut entries = Vec::with_capacity(documents.len());
        let mut active_ids = Vec::with_capacity(documents.len());

        for doc in documents.iter_mut() {
            let safe_id = validate_buffer_id(&doc.id)?;
            active_ids.push(safe_id.to_owned());

            // When direct autosave is enabled and allowed for this pass, atomically update
            // file-backed tabs on disk unless the file became a symlink or changed externally.
            if allow_direct_file_save
                && settings.autosave_enabled
                && doc.is_dirty()
                && let Some(path) = doc.file_path.clone()
                && can_safely_autosave_to_path(&path, doc.disk_fingerprint)
                && write_file_atomic(&path, doc.encoded_for_disk().as_bytes()).is_ok()
            {
                doc.disk_fingerprint = file_fingerprint(&path);
                doc.mark_saved();
                let _ = self.remove_recovery_buffer(&doc.id);
                saved_count += 1;
            }

            // Persist a recovery buffer for untitled tabs or file-backed tabs that still have
            // unsaved edits (e.g. during fast edit flushes, when direct autosave is paused,
            // when a path is read-only, or when the file changed externally).
            let keep_recovery_buffer = doc.file_path.is_none() || doc.is_dirty();
            if keep_recovery_buffer {
                let buf_path = self.buffer_path_for_id(&doc.id)?;
                if doc.needs_autosave() || !buf_path.exists() {
                    write_private_file_atomic(&buf_path, doc.text().as_bytes())?;
                    doc.mark_autosaved();
                    saved_count += 1;
                }
            } else {
                let _ = self.remove_recovery_buffer(&doc.id);
                // Keep a fallback snapshot for clean file-backed tabs so their contents remain
                // recoverable even if the external file disappears or becomes offline later.
                let snap_path = self.snapshot_path_for_id(&doc.id)?;
                if doc.needs_snapshot() || !snap_path.exists() {
                    write_private_file_atomic(&snap_path, doc.text().as_bytes())?;
                    doc.mark_snapshotted();
                }
            }

            entries.push(TabSessionEntry {
                id: doc.id.clone(),
                title: doc.title.clone(),
                file_path: doc.file_path.clone(),
                syntax_id: doc.syntax_id.clone(),
                line_ending: doc.line_ending,
                indent_style: doc.indent_style,
                indent_spaces: doc.clamped_indent_spaces(),
                cursor_offset: doc.cursor_offset(),
                has_unsaved_buffer: keep_recovery_buffer,
            });
        }

        let manifest = SessionManifest {
            settings: settings.clone(),
            active_tab_index: active_tab_index.min(entries.len().saturating_sub(1)),
            next_untitled_index,
            tabs: entries,
            recent_files: recent_files.to_vec(),
        };
        let json = serde_json::to_vec_pretty(&manifest)?;
        let backup_missing = !self.backup_manifest_path().exists();
        if last_manifest_json.as_deref() != Some(json.as_slice()) || backup_missing {
            // Write primary manifest first, then rotate/update the backup manifest so a crash
            // mid-write always leaves at least one valid manifest intact.
            write_private_file_atomic(&self.manifest_path(), &json)?;
            let _ = write_private_file_atomic(&self.backup_manifest_path(), &json);
            *last_manifest_json = Some(json);
        }

        // Prune stale recovery files only after the updated manifest is safely durable on disk.
        self.prune_stale_buffers(&active_ids);
        Ok(saved_count)
    }

    pub fn load_session(
        &self,
        syntax_registry: &SyntaxRegistry,
    ) -> Option<(SessionManifest, Vec<RestoredTab>)> {
        let loaded = self.load_session_with_report(syntax_registry)?;
        Some((loaded.manifest, loaded.tabs))
    }

    /// Loads the saved session with full crash-recovery fallbacks:
    /// 1. Falls back to `session.json.bak` if `session.json` is missing or corrupt.
    /// 2. Recovers unsaved `.buffer` files even if a crash happened before `session.json` updated.
    /// 3. Falls back to `.snapshot` if a file-backed tab's disk file is missing or unreadable.
    /// 4. Recovers any non-empty orphan `.buffer` files in `autosave/` not listed in the manifest.
    pub fn load_session_with_report(
        &self,
        syntax_registry: &SyntaxRegistry,
    ) -> Option<LoadedSession> {
        let primary_manifest = self.read_manifest_file(&self.manifest_path());
        let (mut manifest, manifest_loaded, mut recovered_from_incident) = match primary_manifest {
            Some(m) => (m, true, false),
            None => match self.read_manifest_file(&self.backup_manifest_path()) {
                Some(backup) => (backup, true, true),
                None => (SessionManifest::default(), false, false),
            },
        };

        manifest.settings.sanitize();
        if manifest.recent_files.len() > MAX_RECENT_FILES {
            manifest.recent_files.truncate(MAX_RECENT_FILES);
        }
        manifest.next_untitled_index = manifest.next_untitled_index.clamp(1, usize::MAX - 10_000);

        let mut restored = Vec::new();
        let mut seen_ids = HashSet::new();

        for entry in manifest.tabs.iter().take(MAX_RESTORED_TABS) {
            if validate_buffer_id(&entry.id).is_err() {
                continue;
            }
            if !seen_ids.insert(entry.id.clone()) {
                continue;
            }
            let buf_path = self.buffer_path_for_id(&entry.id).ok();
            let recovery_text = buf_path
                .as_ref()
                .and_then(|p| read_file_to_string_limited(p, MAX_DOCUMENT_FILE_BYTES).ok());
            let snap_path = self.snapshot_path_for_id(&entry.id).ok();
            let snapshot_text = snap_path
                .as_ref()
                .and_then(|p| read_file_to_string_limited(p, MAX_DOCUMENT_FILE_BYTES).ok());
            let mut disk_fp = None;

            let (content, is_recovered_dirty) = match (&entry.file_path, recovery_text) {
                (Some(file_path), Some(buf)) if entry.has_unsaved_buffer => {
                    disk_fp = file_fingerprint(file_path);
                    (buf, true)
                }
                (Some(file_path), Some(buf)) => {
                    // A `.buffer` file exists even though the manifest still said clean: a crash
                    // likely occurred after writing the buffer and before updating `session.json`.
                    match read_file_to_string_limited(file_path, MAX_DOCUMENT_FILE_BYTES) {
                        Ok(disk_text) => {
                            disk_fp = file_fingerprint(file_path);
                            if normalize_line_endings(&disk_text) != normalize_line_endings(&buf) {
                                recovered_from_incident = true;
                                (buf, true)
                            } else {
                                (disk_text, false)
                            }
                        }
                        Err(_) => {
                            recovered_from_incident = true;
                            (buf, true)
                        }
                    }
                }
                (Some(file_path), None) => {
                    match read_file_to_string_limited(file_path, MAX_DOCUMENT_FILE_BYTES) {
                        Ok(disk_text) => {
                            disk_fp = file_fingerprint(file_path);
                            (disk_text, false)
                        }
                        Err(_) => {
                            // Disk file is missing/offline: fall back to the clean snapshot rather
                            // than dropping the user's open tab and its contents.
                            if let Some(snap) = snapshot_text {
                                recovered_from_incident = true;
                                (snap, true)
                            } else {
                                continue;
                            }
                        }
                    }
                }
                (None, Some(buf)) => {
                    let non_empty = !buf.is_empty();
                    (buf, non_empty)
                }
                (None, None) => (String::new(), false),
            };

            let syntax_id = if syntax_registry.get(&entry.syntax_id).is_some() {
                entry.syntax_id.clone()
            } else {
                syntax_registry.detect_syntax_id(entry.file_path.as_deref())
            };

            let clean_title = sanitize_restored_title(&entry.title);
            let mut doc = Document::from_raw_text(
                entry.id.clone(),
                clean_title,
                entry.file_path.clone(),
                &content,
                syntax_id,
            );
            doc.disk_fingerprint = disk_fp;
            doc.line_ending = entry.line_ending;
            doc.indent_style = entry.indent_style;
            doc.indent_spaces = entry
                .indent_spaces
                .clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES);
            doc.set_cursor(entry.cursor_offset);
            if is_recovered_dirty {
                doc.mark_dirty_recovered();
            } else {
                doc.mark_saved();
                if snap_path.as_ref().is_some_and(|p| p.exists()) {
                    doc.mark_snapshotted();
                }
            }
            restored.push(RestoredTab { document: doc });
        }

        // Recover any non-empty orphan `.buffer` files left on disk (for instance when both
        // manifests were lost/corrupted, or a crash happened right after writing a new tab's buffer).
        let recovered_orphans = self.recover_orphan_buffers(&mut seen_ids, &mut restored);
        if recovered_orphans > 0 {
            recovered_from_incident = true;
        }

        if !manifest_loaded && restored.is_empty() {
            return None;
        }

        Some(LoadedSession {
            manifest,
            tabs: restored,
            recovered_from_incident,
        })
    }

    fn read_manifest_file(&self, path: &Path) -> Option<SessionManifest> {
        let raw = read_file_to_string_limited(path, MAX_SESSION_FILE_BYTES).ok()?;
        serde_json::from_str::<SessionManifest>(&raw).ok()
    }

    fn recover_orphan_buffers(
        &self,
        seen_ids: &mut HashSet<String>,
        restored: &mut Vec<RestoredTab>,
    ) -> usize {
        let Ok(entries) = fs::read_dir(self.autosave_dir()) else {
            return 0;
        };
        let mut candidates: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("buffer") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if validate_buffer_id(stem).is_err() || seen_ids.contains(stem) {
                continue;
            }
            candidates.push((stem.to_owned(), path));
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0));

        let mut recovered_count = 0usize;
        for (id, path) in candidates {
            if restored.len() >= MAX_RESTORED_TABS {
                break;
            }
            let Ok(content) = read_file_to_string_limited(&path, MAX_DOCUMENT_FILE_BYTES) else {
                continue;
            };
            if content.is_empty() {
                continue;
            }
            seen_ids.insert(id.clone());
            recovered_count += 1;
            let title = format!("Recovered {}", recovered_count);
            let mut doc = Document::from_raw_text(id, title, None, &content, "plain");
            doc.mark_dirty_recovered();
            restored.push(RestoredTab { document: doc });
        }
        recovered_count
    }

    /// Removes the dirty recovery `.buffer` file for `id` (e.g. after a clean save to disk).
    pub fn remove_recovery_buffer(&self, id: &str) -> anyhow::Result<()> {
        let path = self.buffer_path_for_id(id)?;
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        Ok(())
    }

    /// Removes both `.buffer` and `.snapshot` recovery files for a tab that was explicitly closed.
    pub fn remove_tab_recovery_files(&self, id: &str) -> anyhow::Result<()> {
        self.remove_recovery_buffer(id)?;
        let snap_path = self.snapshot_path_for_id(id)?;
        if snap_path.exists() {
            let _ = fs::remove_file(snap_path);
        }
        Ok(())
    }

    fn prune_stale_buffers(&self, active_ids: &[String]) {
        let Ok(entries) = fs::read_dir(self.autosave_dir()) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let ext = path.extension().and_then(|e| e.to_str());
            if !matches!(ext, Some("buffer" | "snapshot")) {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if !active_ids.iter().any(|active| active == stem) {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// Ensures buffer IDs cannot escape the autosave directory via `..` or path separators.
fn validate_buffer_id(id: &str) -> anyhow::Result<&str> {
    if id.is_empty() || id.len() > 64 {
        bail!("invalid buffer id length");
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("buffer id contains disallowed characters");
    }
    Ok(id)
}

/// Reads a regular UTF-8 file up to `max_bytes` using a single opened handle (TOCTOU-safe).
pub fn read_file_to_string_limited(path: &Path, max_bytes: u64) -> anyhow::Result<String> {
    let file =
        File::open(path).with_context(|| format!("failed opening '{}'", path.display()))?;
    let meta = file
        .metadata()
        .with_context(|| format!("cannot stat '{}'", path.display()))?;
    if !meta.is_file() {
        bail!("'{}' is not a regular file", path.display());
    }
    if meta.len() > max_bytes {
        bail!("'{}' exceeds {} byte limit", path.display(), max_bytes);
    }

    let initial_cap = usize::try_from(meta.len()).unwrap_or(0).min(64 * 1024);
    let mut bytes = Vec::with_capacity(initial_cap);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .with_context(|| format!("failed reading '{}'", path.display()))?;
    if bytes.len() as u64 > max_bytes {
        bail!("'{}' exceeds {} byte limit", path.display(), max_bytes);
    }
    String::from_utf8(bytes).with_context(|| format!("'{}' is not valid UTF-8", path.display()))
}

pub type FileFingerprint = (u64, Option<SystemTime>);

/// Result of checking whether a regular file on disk changed relative to an open tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalFileChange {
    Unchanged,
    Modified {
        fingerprint: FileFingerprint,
        reloaded_text: Option<String>,
        read_error: Option<String>,
    },
    Missing,
}

/// Captures `(len, mtime)` for a regular file to detect external edits before autosaving.
pub fn file_fingerprint(path: &Path) -> Option<FileFingerprint> {
    let meta = fs::metadata(path).ok()?;
    meta.is_file().then(|| (meta.len(), meta.modified().ok()))
}

/// Reads a regular (non-symlink) UTF-8 file bounded by `MAX_DOCUMENT_FILE_BYTES`
/// and returns its text alongside the post-read disk fingerprint.
pub fn read_regular_file_with_fingerprint(
    path: &Path,
) -> anyhow::Result<(String, Option<FileFingerprint>)> {
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("failed to inspect '{}'", path.display()))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        anyhow::bail!("'{}' is not a regular file", path.display());
    }
    let fallback_fp = Some((meta.len(), meta.modified().ok()));
    let text = read_file_to_string_limited(path, MAX_DOCUMENT_FILE_BYTES)?;
    // Re-capture fingerprint after reading so subsequent watch checks align with loaded text.
    let post_read_fp = file_fingerprint(path).or(fallback_fp);
    Ok((text, post_read_fp))
}

/// Checks whether `path` changed or disappeared on disk compared to `expected_fp`.
/// Refuses symlinks and optionally reads the updated text when `should_read_if_changed` is true.
pub fn inspect_external_file_change(
    path: &Path,
    expected_fp: Option<FileFingerprint>,
    should_read_if_changed: bool,
) -> ExternalFileChange {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return if expected_fp.is_some() {
                ExternalFileChange::Missing
            } else {
                ExternalFileChange::Unchanged
            };
        }
        Err(_) => return ExternalFileChange::Unchanged,
    };

    if meta.file_type().is_symlink() || !meta.is_file() {
        return ExternalFileChange::Unchanged;
    }

    let current_fp = (meta.len(), meta.modified().ok());
    let Some(expected) = expected_fp else {
        return ExternalFileChange::Unchanged;
    };
    if current_fp == expected {
        return ExternalFileChange::Unchanged;
    }

    if !should_read_if_changed {
        return ExternalFileChange::Modified {
            fingerprint: current_fp,
            reloaded_text: None,
            read_error: None,
        };
    }

    match read_file_to_string_limited(path, MAX_DOCUMENT_FILE_BYTES) {
        Ok(text) => {
            // Re-capture fingerprint after reading so subsequent checks align with what was loaded.
            let post_read_fp = file_fingerprint(path).unwrap_or(current_fp);
            ExternalFileChange::Modified {
                fingerprint: post_read_fp,
                reloaded_text: Some(text),
                read_error: None,
            }
        }
        Err(err) => ExternalFileChange::Modified {
            fingerprint: current_fp,
            reloaded_text: None,
            read_error: Some(err.to_string()),
        },
    }
}

fn can_safely_autosave_to_path(
    path: &Path,
    expected_fp: Option<(u64, Option<SystemTime>)>,
) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return false;
            }
            if let Some((expected_len, expected_mtime)) = expected_fp {
                meta.len() == expected_len && meta.modified().ok() == expected_mtime
            } else {
                true
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => expected_fp.is_none(),
        Err(_) => false,
    }
}

fn build_manifest_json(
    settings: &AppSettings,
    documents: &[Document],
    active_tab_index: usize,
    next_untitled_index: usize,
    recent_files: &[PathBuf],
) -> anyhow::Result<Vec<u8>> {
    let entries: Vec<TabSessionEntry> = documents
        .iter()
        .map(|doc| TabSessionEntry {
            id: doc.id.clone(),
            title: doc.title.clone(),
            file_path: doc.file_path.clone(),
            syntax_id: doc.syntax_id.clone(),
            line_ending: doc.line_ending,
            indent_style: doc.indent_style,
            indent_spaces: doc.clamped_indent_spaces(),
            cursor_offset: doc.cursor_offset(),
            has_unsaved_buffer: doc.file_path.is_none() || doc.is_dirty(),
        })
        .collect();
    let manifest = SessionManifest {
        settings: settings.clone(),
        active_tab_index: active_tab_index.min(entries.len().saturating_sub(1)),
        next_untitled_index,
        tabs: entries,
        recent_files: recent_files.to_vec(),
    };
    Ok(serde_json::to_vec_pretty(&manifest)?)
}

fn sanitize_restored_title(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "Untitled".to_owned()
    } else {
        trimmed.chars().take(120).collect()
    }
}

#[cfg(unix)]
fn restrict_dir_permissions(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn restrict_dir_permissions(_dir: &Path) {}

/// Writes `bytes` to a uniquely named, exclusively created sibling temporary file (`create_new`)
/// with `sync_all()` before renaming over `target` so an interrupted write cannot leave a
/// truncated file and pre-planted symlinks cannot be followed.
pub fn write_file_atomic(target: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    write_file_atomic_impl(target, bytes, false)
}

fn write_private_file_atomic(target: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    write_file_atomic_impl(target, bytes, true)
}

fn write_file_atomic_impl(target: &Path, bytes: &[u8], private_mode: bool) -> anyhow::Result<()> {
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed creating directory '{}'", parent.display()))?;
    }

    #[cfg(unix)]
    let existing_perms = if !private_mode {
        fs::metadata(target).ok().map(|m| m.permissions())
    } else {
        None
    };

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("oxidepad");
    let pid = std::process::id();

    let (tmp_path, mut tmp_file) = create_unique_temp_file(target, file_name, pid, private_mode)?;

    let write_res: anyhow::Result<()> = (|| {
        tmp_file
            .write_all(bytes)
            .with_context(|| format!("failed writing temp file '{}'", tmp_path.display()))?;
        tmp_file
            .sync_all()
            .with_context(|| format!("failed syncing temp file '{}'", tmp_path.display()))?;
        #[cfg(unix)]
        if let Some(perms) = existing_perms {
            let _ = tmp_file.set_permissions(perms);
        }
        Ok(())
    })();

    drop(tmp_file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    let mut rename_res = fs::rename(&tmp_path, target);
    #[cfg(windows)]
    if let Err(ref err) = rename_res
        && err.kind() == ErrorKind::PermissionDenied
    {
        // Brief retry handles transient Windows antivirus or cloud-sync locks atomically.
        for _ in 0..3 {
            std::thread::sleep(std::time::Duration::from_millis(15));
            rename_res = fs::rename(&tmp_path, target);
            if rename_res.is_ok() {
                break;
            }
        }
    }

    if let Err(rename_err) = rename_res {
        // Fallback on Windows filesystems/shares (e.g. network or synced folders) that reject
        // atomic overwrite rename, refusing to follow symlinks on fallback.
        let is_symlink = fs::symlink_metadata(target)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        if is_symlink {
            let _ = fs::remove_file(&tmp_path);
            bail!(
                "refusing fallback overwrite of symlink '{}' after rename error ({})",
                target.display(),
                rename_err
            );
        }

        let fallback_res = (|| -> anyhow::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(target)
                .with_context(|| {
                    format!(
                        "failed opening '{}' after rename error ({})",
                        target.display(),
                        rename_err
                    )
                })?;
            file.write_all(bytes).with_context(|| {
                format!(
                    "failed writing '{}' after rename error ({})",
                    target.display(),
                    rename_err
                )
            })?;
            let _ = file.sync_all();
            Ok(())
        })();
        let _ = fs::remove_file(&tmp_path);
        fallback_res?;
    }
    Ok(())
}

fn create_unique_temp_file(
    target: &Path,
    file_name: &str,
    pid: u32,
    private_mode: bool,
) -> anyhow::Result<(PathBuf, File)> {
    for _ in 0..32 {
        let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_name = format!(".{}.{}.{}.{}.oxidepad.tmp", file_name, pid, nanos, seq);
        let tmp_path = target.with_file_name(tmp_name);

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if private_mode {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private_mode;

        match opts.open(&tmp_path) {
            Ok(file) => return Ok((tmp_path, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed creating temp file '{}'", tmp_path.display())
                });
            }
        }
    }
    bail!(
        "could not allocate unique temp file for '{}'",
        target.display()
    )
}

