use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use ropey::Rope;
use serde::{Deserialize, Serialize};

use crate::editor::{
    DEFAULT_INDENT_SPACES, Document, IndentStyle, LineEnding, MAX_INDENT_SPACES, MIN_INDENT_SPACES,
    PreparedDocumentContent, normalize_line_endings,
};
use crate::storage::os_fs::{
    InstanceLock, atomic_replace_file, open_regular_file_no_follow, restrict_dir_permissions,
    restrict_file_permissions,
};
use crate::syntax::SyntaxRegistry;

pub const MAX_RECENT_FILES: usize = 15;
pub const MAX_STARRED_RECENT_FILES: usize = 50;
pub const MIN_ZOOM_PERCENT: u16 = 50;
pub const MAX_ZOOM_PERCENT: u16 = 300;
pub const DEFAULT_ZOOM_PERCENT: u16 = 100;
pub const ZOOM_STEP_PERCENT: i16 = 10;
pub const MAX_DOCUMENT_FILE_BYTES: u64 = 50 * 1024 * 1024;
pub const MAX_SESSION_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_RESTORED_TABS: usize = 200;
const MAX_SECONDARY_INSTANCE_SLOTS: usize = 64;
const SESSION_LOCK_FILENAME: &str = "session.lock";
const SECONDARY_SESSIONS_DIRNAME: &str = "sessions";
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

fn default_zoom_percent() -> u16 {
    DEFAULT_ZOOM_PERCENT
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
    #[serde(default)]
    pub show_whitespace: bool,
    pub font_size: f32,
    #[serde(default = "default_zoom_percent")]
    pub zoom_percent: u16,
    #[serde(default = "default_tab_spaces")]
    pub tab_spaces: usize,
    pub autosave_enabled: bool,
    pub autosave_interval_secs: u64,
    #[serde(default = "default_check_updates_on_startup")]
    pub check_updates_on_startup: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_update_check_date: Option<String>,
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
            show_whitespace: false,
            font_size: 14.0,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
            tab_spaces: default_tab_spaces(),
            autosave_enabled: true,
            autosave_interval_secs: 3,
            check_updates_on_startup: true,
            last_update_check_date: None,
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

    pub fn clamped_zoom_percent(&self) -> u16 {
        self.zoom_percent.clamp(MIN_ZOOM_PERCENT, MAX_ZOOM_PERCENT)
    }

    /// Returns the rendered editor font size in points after applying the zoom multiplier.
    pub fn effective_font_size(&self) -> f32 {
        let base = self.clamped_font_size();
        let scale = f32::from(self.clamped_zoom_percent()) / 100.0;
        (base * scale).clamp(6.0, 96.0)
    }

    pub fn clamped_tab_spaces(&self) -> usize {
        self.tab_spaces.clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES)
    }

    pub fn clamped_autosave_interval_secs(&self) -> u64 {
        self.autosave_interval_secs.clamp(1, 3600)
    }

    pub fn sanitize(&mut self) {
        self.font_size = self.clamped_font_size();
        self.zoom_percent = self.clamped_zoom_percent();
        self.tab_spaces = self.clamped_tab_spaces();
        self.autosave_interval_secs = self.clamped_autosave_interval_secs();
        if self
            .last_update_check_date
            .as_deref()
            .is_some_and(|date| !crate::storage::is_valid_calendar_date(date))
        {
            self.last_update_check_date = None;
        }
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
    pub indent_style: Option<IndentStyle>,
    #[serde(default)]
    pub indent_spaces: Option<usize>,
    #[serde(default)]
    pub indent_customized: bool,
    pub cursor_offset: usize,
    pub has_unsaved_buffer: bool,
    #[serde(default)]
    pub disk_len: Option<u64>,
    #[serde(default)]
    pub disk_mtime_nanos: Option<u128>,
}

/// Detailed result of an autosave pass so the UI can distinguish direct file saves,
/// private recovery buffer writes, and failed/blocked direct writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AutosaveOutcome {
    pub direct_saved: usize,
    pub recovery_saved: usize,
    pub direct_save_failed: usize,
}

impl AutosaveOutcome {
    pub fn total_written(self) -> usize {
        self.direct_saved + self.recovery_saved
    }
}

/// Outcome of toggling a file's starred/favorite status in the Recent Files menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StarToggleOutcome {
    Starred,
    Unstarred,
    LimitReached,
}

/// Borrowed view of both unstarred recent history and starred favorite files for persistence.
#[derive(Debug, Clone, Copy, Default)]
pub struct RecentFilesRef<'a> {
    pub recent: &'a [PathBuf],
    pub starred: &'a [PathBuf],
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionManifest {
    pub settings: AppSettings,
    pub active_tab_index: usize,
    pub next_untitled_index: usize,
    pub tabs: Vec<TabSessionEntry>,
    #[serde(default)]
    pub recent_files: Vec<PathBuf>,
    #[serde(default)]
    pub starred_recent_files: Vec<PathBuf>,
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

/// Returns `true` when `path` is present in `starred_files` (using platform path comparison).
pub fn is_recent_file_starred(starred_files: &[PathBuf], path: &Path) -> bool {
    starred_files
        .iter()
        .any(|existing| paths_match(existing, path))
}

/// Toggles `path` in `starred_files`. Removes it if already starred; otherwise inserts it at
/// the front unless `MAX_STARRED_RECENT_FILES` has been reached (never silently evicting
/// existing favorites).
pub fn toggle_starred_recent_file(
    starred_files: &mut Vec<PathBuf>,
    path: PathBuf,
) -> StarToggleOutcome {
    if path.as_os_str().is_empty() {
        return StarToggleOutcome::Unstarred;
    }
    let before = starred_files.len();
    starred_files.retain(|existing| !paths_match(existing, &path));
    if starred_files.len() < before {
        return StarToggleOutcome::Unstarred;
    }
    if starred_files.len() >= MAX_STARRED_RECENT_FILES {
        return StarToggleOutcome::LimitReached;
    }
    starred_files.insert(0, path);
    StarToggleOutcome::Starred
}

/// Removes empty paths, deduplicates preserving first occurrence, and caps `paths` at `max_len`.
pub fn sanitize_recent_file_list(paths: &mut Vec<PathBuf>, max_len: usize) {
    let mut cleaned: Vec<PathBuf> = Vec::with_capacity(paths.len().min(max_len));
    for path in paths.drain(..) {
        if path.as_os_str().is_empty() {
            continue;
        }
        if cleaned.iter().any(|existing| paths_match(existing, &path)) {
            continue;
        }
        cleaned.push(path);
        if cleaned.len() >= max_len {
            break;
        }
    }
    *paths = cleaned;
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
        && !documents[0].is_loading()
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
        normalize_win_path_for_compare(a) == normalize_win_path_for_compare(b)
    } else {
        a == b
    }
}

fn normalize_win_path_for_compare(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.into_owned()
    };
    stripped
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

pub struct RestoredTab {
    pub document: Document,
}

/// Descriptor for asynchronously loading a single restored session tab off the UI thread.
#[derive(Debug, Clone)]
pub struct DeferredTabLoad {
    pub doc_id: String,
    pub file_path: Option<PathBuf>,
    pub line_ending: LineEnding,
    pub cursor_offset: usize,
    pub has_unsaved_buffer: bool,
    pub persisted_fingerprint: Option<FileFingerprint>,
}

/// Metadata-only startup restore result (reads only `session.json` / `.bak`).
/// Document contents, recovery buffers, and incident scans are deferred to background tasks.
pub struct LoadedSessionMetadata {
    pub manifest: SessionManifest,
    pub placeholder_documents: Vec<Document>,
    pub deferred_loads: Vec<DeferredTabLoad>,
    pub recovered_from_backup_manifest: bool,
    pub needs_incident_scan: bool,
}

/// Content loaded on a background thread for one deferred session tab.
pub struct RestoredTabContent {
    pub prepared: PreparedDocumentContent,
    pub line_ending: LineEnding,
    pub disk_fingerprint: Option<FileFingerprint>,
    pub cursor_offset: usize,
    pub is_recovered_dirty: bool,
    pub recovered_from_incident: bool,
    pub snapshot_already_current: bool,
}

/// Orphan recovery buffers and crashed secondary instance tabs discovered off the UI thread.
pub struct BackgroundIncidentRecovery {
    pub recovered_tabs: Vec<RestoredTab>,
    pub recovered_secondary_slots: Vec<PathBuf>,
}

/// Result of restoring a persisted session, including whether backup manifests,
/// missing-file snapshots, orphan recovery buffers, or crashed secondary instances
/// were recovered after an incident.
pub struct LoadedSession {
    pub manifest: SessionManifest,
    pub tabs: Vec<RestoredTab>,
    pub recovered_from_incident: bool,
    /// Crashed/abandoned secondary instance directories whose tabs were merged into
    /// this session. Clean them up via [`SessionStore::cleanup_recovered_secondary_slots`]
    /// only after the merged session has been durably flushed to disk.
    pub recovered_secondary_slots: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct SessionStore {
    /// Shared per-user application root (hosts `plugins/`, `pending_update_notes.md`, `sessions/`).
    app_root_dir: PathBuf,
    /// Active instance session directory (`app_root_dir` for primary; `app_root_dir/sessions/instance-<N>` for secondary).
    session_dir: PathBuf,
    is_secondary: bool,
    _instance_lock: Option<Arc<InstanceLock>>,
}

impl SessionStore {
    /// Returns the legacy per-user local app-data directory (`%LOCALAPPDATA%\OxidePad` on
    /// Windows), used as a fallback for read-only install directories and as a one-time
    /// migration source.
    pub fn legacy_local_app_dir() -> PathBuf {
        dirs::data_local_dir()
            .or_else(dirs::config_dir)
            .unwrap_or_else(|| {
                std::env::temp_dir().join(format!("OxidePad-{}", std::process::id()))
            })
            .join("OxidePad")
    }

    /// Returns the application data root directory, preferring the running executable's
    /// folder so settings, sessions, recovery buffers, logs, and plugins stay alongside
    /// `oxidepad.exe`. Falls back to [`Self::legacy_local_app_dir`] if the app folder is read-only.
    pub fn default_app_dir() -> PathBuf {
        let exe_dir = std::env::current_exe()
            .ok()
            .map(|exe| fs::canonicalize(&exe).unwrap_or(exe))
            .map(strip_windows_verbatim_prefix_local)
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        resolve_app_data_dir(exe_dir.as_deref(), Self::legacy_local_app_dir())
    }

    /// Creates an unlocked `SessionStore` rooted at `root_dir` (used by unit tests and
    /// internal recovery helpers).
    pub fn new(root_dir: PathBuf) -> Self {
        Self {
            app_root_dir: root_dir.clone(),
            session_dir: root_dir,
            is_secondary: false,
            _instance_lock: None,
        }
    }

    pub fn with_default_dir() -> Self {
        Self::new(Self::default_app_dir())
    }

    /// Acquires an exclusive OS-locked session slot under `app_root_dir`:
    /// - First running instance locks `app_root_dir/session.lock` (primary session).
    /// - Concurrent instances lock `app_root_dir/sessions/instance-<N>/session.lock` so
    ///   multiple OxidePad windows never clobber each other's `session.json` or `.buffer` files.
    pub fn acquire_instance_slot(app_root_dir: PathBuf) -> anyhow::Result<Self> {
        fs::create_dir_all(&app_root_dir)?;

        let primary_lock_path = app_root_dir.join(SESSION_LOCK_FILENAME);
        if let Some(lock) = InstanceLock::try_acquire(&primary_lock_path)? {
            return Ok(Self {
                session_dir: app_root_dir.clone(),
                app_root_dir,
                is_secondary: false,
                _instance_lock: Some(Arc::new(lock)),
            });
        }

        let sessions_root = app_root_dir.join(SECONDARY_SESSIONS_DIRNAME);
        fs::create_dir_all(&sessions_root)?;
        restrict_dir_permissions(&sessions_root);

        for slot_idx in 1..=MAX_SECONDARY_INSTANCE_SLOTS {
            let slot_dir = sessions_root.join(format!("instance-{slot_idx}"));
            fs::create_dir_all(&slot_dir)?;
            restrict_dir_permissions(&slot_dir);
            let slot_lock_path = slot_dir.join(SESSION_LOCK_FILENAME);
            if let Some(lock) = InstanceLock::try_acquire(&slot_lock_path)? {
                return Ok(Self {
                    app_root_dir,
                    session_dir: slot_dir,
                    is_secondary: true,
                    _instance_lock: Some(Arc::new(lock)),
                });
            }
        }

        bail!(
            "exceeded maximum concurrent OxidePad instances ({MAX_SECONDARY_INSTANCE_SLOTS})"
        )
    }

    /// Acquires an exclusive instance slot under the default application directory,
    /// performing a one-time non-destructive migration from the legacy `%LOCALAPPDATA%\OxidePad`
    /// folder on first primary launch in a portable app folder.
    pub fn with_default_instance_slot() -> Self {
        let app_root = Self::default_app_dir();
        let store = Self::acquire_instance_slot(app_root.clone())
            .unwrap_or_else(|_| Self::new(app_root.clone()));
        if !store.is_secondary {
            let legacy_dir = Self::legacy_local_app_dir();
            let _ = migrate_legacy_session_dir_if_needed(&legacy_dir, &app_root);
        }
        store
    }

    pub fn is_secondary_instance(&self) -> bool {
        self.is_secondary
    }

    pub fn root_dir(&self) -> &Path {
        &self.app_root_dir
    }

    pub fn session_dir(&self) -> &Path {
        &self.session_dir
    }

    pub fn autosave_dir(&self) -> PathBuf {
        self.session_dir.join("autosave")
    }

    pub fn user_plugins_syntax_dir(&self) -> PathBuf {
        self.app_root_dir.join("plugins").join("syntax")
    }

    pub fn user_plugins_themes_dir(&self) -> PathBuf {
        self.app_root_dir.join("plugins").join("themes")
    }

    pub fn user_plugins_icons_dir(&self) -> PathBuf {
        self.app_root_dir.join("plugins").join("icons")
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.session_dir.join("session.json")
    }

    pub fn backup_manifest_path(&self) -> PathBuf {
        self.session_dir.join("session.json.bak")
    }

    pub fn pending_update_notes_path(&self) -> PathBuf {
        self.app_root_dir.join("pending_update_notes.md")
    }

    /// Reads and deletes any release notes left by a completed self-update so the `"New Updates"`
    /// tab opens once on relaunch. Refuses symlinks via `read_file_to_string_limited`.
    pub fn take_pending_update_notes(&self) -> Option<String> {
        let path = self.pending_update_notes_path();
        let content = read_file_to_string_limited(&path, MAX_SESSION_FILE_BYTES).ok()?;
        let _ = fs::remove_file(&path);
        (!content.trim().is_empty()).then_some(content)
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
        fs::create_dir_all(&self.app_root_dir)?;
        fs::create_dir_all(&self.session_dir)?;
        fs::create_dir_all(self.autosave_dir())?;
        fs::create_dir_all(self.user_plugins_syntax_dir())?;
        fs::create_dir_all(self.user_plugins_themes_dir())?;
        fs::create_dir_all(self.user_plugins_icons_dir())?;
        if self.session_dir != self.app_root_dir {
            restrict_dir_permissions(&self.session_dir);
        }
        restrict_dir_permissions(&self.autosave_dir());
        Ok(())
    }

    /// Removes secondary slot directories whose crashed tabs have already been durably
    /// merged and flushed into the primary session.
    pub fn cleanup_recovered_secondary_slots(&self, slots: &[PathBuf]) {
        let sessions_root = self.app_root_dir.join(SECONDARY_SESSIONS_DIRNAME);
        for slot in slots {
            if !slot.starts_with(&sessions_root) {
                continue;
            }
            let lock_path = slot.join(SESSION_LOCK_FILENAME);
            if let Ok(Some(lock)) = InstanceLock::try_acquire(&lock_path) {
                let _ = fs::remove_file(slot.join("session.json"));
                let _ = fs::remove_file(slot.join("session.json.bak"));
                let _ = fs::remove_dir_all(slot.join("autosave"));
                drop(lock);
                let _ = fs::remove_file(&lock_path);
                let _ = fs::remove_dir(slot);
            }
        }
    }

    /// Called when a secondary instance exits cleanly: if it has no dirty or non-empty/custom
    /// scratch tabs left, clears its slot files so idle secondary slots don't linger on disk.
    /// If unsaved work remains, files are kept so the next launch recovers them.
    pub fn cleanup_empty_secondary_slot(&self, documents: &[Document]) {
        if !self.is_secondary {
            return;
        }
        let has_recoverable_work = documents.iter().any(Document::needs_close_confirmation);
        if has_recoverable_work {
            return;
        }
        let _ = fs::remove_file(self.manifest_path());
        let _ = fs::remove_file(self.backup_manifest_path());
        let _ = fs::remove_dir_all(self.autosave_dir());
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
        Ok(self
            .perform_autosave_detailed_cached(
                settings,
                documents,
                active_tab_index,
                next_untitled_index,
                recent_files,
                last_manifest_json,
            )?
            .total_written())
    }

    /// Like `perform_autosave_cached`, returning a detailed [`AutosaveOutcome`] separating
    /// direct user-file saves, private recovery buffer writes, and failed direct writes.
    pub fn perform_autosave_detailed_cached(
        &self,
        settings: &AppSettings,
        documents: &mut [Document],
        active_tab_index: usize,
        next_untitled_index: usize,
        recent_files: &[PathBuf],
        last_manifest_json: &mut Option<Vec<u8>>,
    ) -> anyhow::Result<AutosaveOutcome> {
        self.perform_autosave_detailed_cached_with_recent(
            settings,
            documents,
            active_tab_index,
            next_untitled_index,
            RecentFilesRef {
                recent: recent_files,
                starred: &[],
            },
            last_manifest_json,
        )
    }

    /// Like `perform_autosave_detailed_cached`, persisting both unstarred and starred recent files.
    pub fn perform_autosave_detailed_cached_with_recent(
        &self,
        settings: &AppSettings,
        documents: &mut [Document],
        active_tab_index: usize,
        next_untitled_index: usize,
        recent: RecentFilesRef<'_>,
        last_manifest_json: &mut Option<Vec<u8>>,
    ) -> anyhow::Result<AutosaveOutcome> {
        self.persist_session_internal(
            settings,
            documents,
            active_tab_index,
            next_untitled_index,
            recent,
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
        self.perform_recovery_flush_cached_with_recent(
            settings,
            documents,
            active_tab_index,
            next_untitled_index,
            RecentFilesRef {
                recent: recent_files,
                starred: &[],
            },
            last_manifest_json,
        )
    }

    /// Like `perform_recovery_flush_cached`, persisting both unstarred and starred recent files.
    pub fn perform_recovery_flush_cached_with_recent(
        &self,
        settings: &AppSettings,
        documents: &mut [Document],
        active_tab_index: usize,
        next_untitled_index: usize,
        recent: RecentFilesRef<'_>,
        last_manifest_json: &mut Option<Vec<u8>>,
    ) -> anyhow::Result<usize> {
        Ok(self
            .persist_session_internal(
                settings,
                documents,
                active_tab_index,
                next_untitled_index,
                recent,
                last_manifest_json,
                false,
            )?
            .total_written())
    }

    #[allow(clippy::too_many_arguments)]
    fn persist_session_internal(
        &self,
        settings: &AppSettings,
        documents: &mut [Document],
        active_tab_index: usize,
        next_untitled_index: usize,
        recent: RecentFilesRef<'_>,
        last_manifest_json: &mut Option<Vec<u8>>,
        allow_direct_file_save: bool,
    ) -> anyhow::Result<AutosaveOutcome> {
        let any_doc_pending = documents.iter().any(|doc| {
            if doc.is_loading() {
                return false;
            }
            let needs_direct = allow_direct_file_save
                && settings.autosave_enabled
                && doc.is_dirty()
                && doc.file_path.is_some()
                && doc.should_attempt_direct_autosave();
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
                recent,
            )?;
            if candidate == *prev_json {
                return Ok(AutosaveOutcome::default());
            }
        }

        self.ensure_dirs()?;
        let mut outcome = AutosaveOutcome::default();
        let mut entries = Vec::with_capacity(documents.len());
        let mut active_ids = Vec::with_capacity(documents.len());

        for doc in documents.iter_mut() {
            let safe_id = validate_buffer_id(&doc.id)?;
            active_ids.push(safe_id.to_owned());

            // Never overwrite or prune recovery files for a tab whose content has not finished
            // loading yet; preserve its manifest metadata intact for crash safety.
            if doc.is_loading() {
                entries.push(build_tab_session_entry(doc));
                continue;
            }

            // When direct autosave is enabled and allowed for this pass, atomically update
            // file-backed tabs on disk unless read-only, symlinked, or changed externally.
            if allow_direct_file_save
                && settings.autosave_enabled
                && doc.is_dirty()
                && doc.should_attempt_direct_autosave()
                && let Some(path) = doc.file_path.clone()
            {
                if can_safely_autosave_to_path(&path, doc.disk_fingerprint) {
                    match write_file_atomic(&path, doc.encoded_for_disk().as_bytes()) {
                        Ok(()) => {
                            doc.disk_fingerprint = file_fingerprint(&path);
                            doc.mark_saved();
                            let _ = self.remove_recovery_buffer(&doc.id);
                            outcome.direct_saved += 1;
                        }
                        Err(_) => {
                            doc.mark_direct_save_failed();
                            outcome.direct_save_failed += 1;
                        }
                    }
                } else {
                    // Back off direct save attempts until the user edits or resolves external change.
                    doc.mark_direct_save_failed();
                }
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
                    outcome.recovery_saved += 1;
                }
            } else {
                let _ = self.remove_recovery_buffer(&doc.id);
                // Keep a private fallback snapshot for clean file-backed tabs so their contents
                // remain recoverable even if the external file disappears or goes offline later.
                let snap_path = self.snapshot_path_for_id(&doc.id)?;
                if doc.needs_snapshot() || !snap_path.exists() {
                    write_private_file_atomic(&snap_path, doc.text().as_bytes())?;
                    doc.mark_snapshotted();
                }
            }

            entries.push(build_tab_session_entry(doc));
        }

        let manifest = SessionManifest {
            settings: settings.clone(),
            active_tab_index: active_tab_index.min(entries.len().saturating_sub(1)),
            next_untitled_index,
            tabs: entries,
            recent_files: recent.recent.to_vec(),
            starred_recent_files: recent.starred.to_vec(),
        };
        let json = serde_json::to_vec_pretty(&manifest)?;
        let backup_missing = !self.backup_manifest_path().exists();
        if last_manifest_json.as_deref() != Some(json.as_slice()) || backup_missing {
            // Write primary manifest first, then update the backup manifest so a crash
            // mid-write always leaves at least one valid manifest intact.
            write_private_file_atomic(&self.manifest_path(), &json)?;
            let _ = write_private_file_atomic(&self.backup_manifest_path(), &json);
            *last_manifest_json = Some(json);
        }

        // Prune stale recovery files only after the updated manifest is safely durable on disk.
        self.prune_stale_buffers(&active_ids);
        Ok(outcome)
    }

    pub fn load_session(
        &self,
        syntax_registry: &SyntaxRegistry,
    ) -> Option<(SessionManifest, Vec<RestoredTab>)> {
        let loaded = self.load_session_with_report(syntax_registry)?;
        Some((loaded.manifest, loaded.tabs))
    }

    /// Reads only `session.json` (or `session.json.bak`) and constructs lightweight loading
    /// placeholder documents so startup renders immediately without blocking on large files.
    pub fn load_session_metadata(
        &self,
        syntax_registry: &SyntaxRegistry,
    ) -> Option<LoadedSessionMetadata> {
        let primary_manifest = self.read_manifest_file(&self.manifest_path());
        let (mut manifest, manifest_loaded, recovered_from_backup_manifest) = match primary_manifest
        {
            Some(m) => (m, true, false),
            None => match self.read_manifest_file(&self.backup_manifest_path()) {
                Some(backup) => (backup, true, true),
                None => (SessionManifest::default(), false, false),
            },
        };

        manifest.settings.sanitize();
        sanitize_recent_file_list(&mut manifest.recent_files, MAX_RECENT_FILES);
        sanitize_recent_file_list(&mut manifest.starred_recent_files, MAX_STARRED_RECENT_FILES);
        manifest.next_untitled_index = manifest.next_untitled_index.clamp(1, usize::MAX - 10_000);

        let mut placeholder_documents = Vec::new();
        let mut deferred_loads = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut adjusted_active_index = manifest.active_tab_index;
        let single_manifest_tab = manifest.tabs.len() == 1;

        for (entry_idx, entry) in manifest.tabs.iter().take(MAX_RESTORED_TABS).enumerate() {
            if validate_buffer_id(&entry.id).is_err() || !seen_ids.insert(entry.id.clone()) {
                if entry_idx < manifest.active_tab_index {
                    adjusted_active_index = adjusted_active_index.saturating_sub(1);
                }
                continue;
            }

            let syntax_id = if syntax_registry.get(&entry.syntax_id).is_some() {
                entry.syntax_id.clone()
            } else {
                syntax_registry.detect_syntax_id(entry.file_path.as_deref())
            };
            let clean_title = sanitize_restored_title(&entry.title);
            let persisted_fp = fingerprint_from_parts(entry.disk_len, entry.disk_mtime_nanos);
            let (default_indent_style, default_indent_spaces) =
                syntax_registry.default_indent_for(&syntax_id);
            let restored_style = entry.indent_style.unwrap_or(default_indent_style);
            let restored_spaces = entry
                .indent_spaces
                .unwrap_or(default_indent_spaces)
                .clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES);
            let indent_customized = entry.indent_customized
                || (entry.indent_style.is_some()
                    && (restored_style != default_indent_style
                        || restored_spaces != default_indent_spaces));

            // Fast path for a single empty default untitled tab with no `.buffer` file:
            // mark it immediately ready so launching with a blank scratchpad has zero loading flash
            // and opening a CLI file can cleanly replace it.
            let is_immediately_ready_blank_untitled = single_manifest_tab
                && entry.file_path.is_none()
                && !entry.has_unsaved_buffer
                && crate::editor::is_default_untitled_title(&clean_title)
                && self
                    .buffer_path_for_id(&entry.id)
                    .ok()
                    .is_none_or(|p| !p.exists());

            let mut doc = if is_immediately_ready_blank_untitled {
                let mut ready = Document::from_raw_text(
                    entry.id.clone(),
                    clean_title,
                    None,
                    "",
                    syntax_id,
                );
                ready.line_ending = entry.line_ending;
                ready.mark_saved();
                ready
            } else {
                deferred_loads.push(DeferredTabLoad {
                    doc_id: entry.id.clone(),
                    file_path: entry.file_path.clone(),
                    line_ending: entry.line_ending,
                    cursor_offset: entry.cursor_offset,
                    has_unsaved_buffer: entry.has_unsaved_buffer,
                    persisted_fingerprint: persisted_fp,
                });
                Document::new_loading(
                    entry.id.clone(),
                    clean_title,
                    entry.file_path.clone(),
                    syntax_id,
                    entry.line_ending,
                    persisted_fp,
                    entry.cursor_offset,
                    entry.has_unsaved_buffer,
                )
            };

            doc.apply_indent_config(restored_style, restored_spaces);
            doc.indent_customized = indent_customized;
            placeholder_documents.push(doc);
        }

        manifest.active_tab_index = if placeholder_documents.is_empty() {
            0
        } else {
            adjusted_active_index.min(placeholder_documents.len() - 1)
        };

        if !manifest_loaded && placeholder_documents.is_empty() {
            if self.is_secondary {
                let primary_manifest = self
                    .read_manifest_file(&self.app_root_dir.join("session.json"))
                    .or_else(|| {
                        self.read_manifest_file(&self.app_root_dir.join("session.json.bak"))
                    });
                if let Some(mut inherited) = primary_manifest {
                    inherited.settings.sanitize();
                    sanitize_recent_file_list(&mut inherited.recent_files, MAX_RECENT_FILES);
                    sanitize_recent_file_list(
                        &mut inherited.starred_recent_files,
                        MAX_STARRED_RECENT_FILES,
                    );
                    inherited.tabs.clear();
                    inherited.active_tab_index = 0;
                    inherited.next_untitled_index = 1;
                    return Some(LoadedSessionMetadata {
                        manifest: inherited,
                        placeholder_documents: Vec::new(),
                        deferred_loads: Vec::new(),
                        recovered_from_backup_manifest: false,
                        needs_incident_scan: false,
                    });
                }
            }
            return None;
        }

        Some(LoadedSessionMetadata {
            manifest,
            placeholder_documents,
            deferred_loads,
            recovered_from_backup_manifest,
            needs_incident_scan: true,
        })
    }

    /// Loads one deferred session tab's content (disk file, recovery `.buffer`, or `.snapshot`
    /// fallback) and builds its `Rope` + word count off the UI thread.
    /// Returns `None` if a file-backed tab is unreadable and has neither buffer nor snapshot.
    pub fn load_restored_tab_content(&self, spec: &DeferredTabLoad) -> Option<RestoredTabContent> {
        let buf_path = self.buffer_path_for_id(&spec.doc_id).ok();
        let recovery_text = buf_path
            .as_ref()
            .and_then(|p| read_file_to_string_limited(p, MAX_DOCUMENT_FILE_BYTES).ok());
        let snap_path = self.snapshot_path_for_id(&spec.doc_id).ok();
        let persisted_fp = spec.persisted_fingerprint;
        let mut disk_fp = None;
        let mut recovered_from_incident = false;

        let (content, is_recovered_dirty) = match (&spec.file_path, recovery_text) {
            (Some(file_path), Some(buf)) if spec.has_unsaved_buffer => {
                disk_fp = persisted_fp.or_else(|| file_fingerprint(file_path));
                (buf, true)
            }
            (Some(file_path), Some(buf)) => match read_regular_file_with_fingerprint(file_path) {
                Ok((disk_text, current_fp)) => {
                    if normalize_line_endings(&disk_text) != normalize_line_endings(&buf) {
                        disk_fp = persisted_fp.or(current_fp);
                        recovered_from_incident = true;
                        (buf, true)
                    } else {
                        disk_fp = current_fp;
                        (disk_text, false)
                    }
                }
                Err(_) => {
                    disk_fp = persisted_fp;
                    recovered_from_incident = true;
                    (buf, true)
                }
            },
            (Some(file_path), None) => match read_regular_file_with_fingerprint(file_path) {
                Ok((disk_text, current_fp)) => {
                    disk_fp = current_fp;
                    (disk_text, false)
                }
                Err(_) => {
                    let snap = snap_path.as_ref().and_then(|p| {
                        read_file_to_string_limited(p, MAX_DOCUMENT_FILE_BYTES).ok()
                    })?;
                    disk_fp = persisted_fp;
                    recovered_from_incident = true;
                    (snap, true)
                }
            },
            (None, Some(buf)) => {
                let non_empty = !buf.is_empty();
                (buf, non_empty)
            }
            (None, None) => (String::new(), false),
        };

        let prepared = PreparedDocumentContent::from_raw_text(&content);
        let snapshot_already_current = !is_recovered_dirty
            && persisted_fp.is_some()
            && persisted_fp == disk_fp
            && snap_path.as_ref().is_some_and(|p| p.exists());

        Some(RestoredTabContent {
            prepared,
            line_ending: spec.line_ending,
            disk_fingerprint: disk_fp,
            cursor_offset: spec.cursor_offset,
            is_recovered_dirty,
            recovered_from_incident,
            snapshot_already_current,
        })
    }

    /// Scans for orphan `.buffer` files and crashed secondary instance slots off the UI thread.
    pub fn recover_background_incidents(
        &self,
        syntax_registry: &SyntaxRegistry,
        mut seen_ids: HashSet<String>,
        mut next_untitled_index: usize,
    ) -> BackgroundIncidentRecovery {
        let mut recovered_tabs = Vec::new();
        let _ = self.recover_orphan_buffers(&mut seen_ids, &mut recovered_tabs);
        let mut recovered_secondary_slots = Vec::new();
        if !self.is_secondary {
            let (_, slots) = self.recover_abandoned_secondary_slots(
                syntax_registry,
                &mut seen_ids,
                &mut recovered_tabs,
                &mut next_untitled_index,
            );
            recovered_secondary_slots = slots;
        }
        BackgroundIncidentRecovery {
            recovered_tabs,
            recovered_secondary_slots,
        }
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
        sanitize_recent_file_list(&mut manifest.recent_files, MAX_RECENT_FILES);
        sanitize_recent_file_list(&mut manifest.starred_recent_files, MAX_STARRED_RECENT_FILES);
        manifest.next_untitled_index = manifest.next_untitled_index.clamp(1, usize::MAX - 10_000);

        let mut restored = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut adjusted_active_index = manifest.active_tab_index;

        for (entry_idx, entry) in manifest.tabs.iter().take(MAX_RESTORED_TABS).enumerate() {
            if validate_buffer_id(&entry.id).is_err() || !seen_ids.insert(entry.id.clone()) {
                if entry_idx < manifest.active_tab_index {
                    adjusted_active_index = adjusted_active_index.saturating_sub(1);
                }
                continue;
            }
            let buf_path = self.buffer_path_for_id(&entry.id).ok();
            let recovery_text = buf_path
                .as_ref()
                .and_then(|p| read_file_to_string_limited(p, MAX_DOCUMENT_FILE_BYTES).ok());
            let snap_path = self.snapshot_path_for_id(&entry.id).ok();
            let persisted_fp = fingerprint_from_parts(entry.disk_len, entry.disk_mtime_nanos);
            let mut disk_fp = None;

            let (content, is_recovered_dirty) = match (&entry.file_path, recovery_text) {
                (Some(file_path), Some(buf)) if entry.has_unsaved_buffer => {
                    // Preserve the original disk fingerprint saved with the dirty buffer so
                    // external edits made while OxidePad was closed are detected instead of overwritten.
                    disk_fp = persisted_fp.or_else(|| file_fingerprint(file_path));
                    (buf, true)
                }
                (Some(file_path), Some(buf)) => {
                    // A `.buffer` file exists even though the manifest still said clean: a crash
                    // likely occurred after writing the buffer and before updating `session.json`.
                    match read_regular_file_with_fingerprint(file_path) {
                        Ok((disk_text, current_fp)) => {
                            if normalize_line_endings(&disk_text) != normalize_line_endings(&buf) {
                                disk_fp = persisted_fp.or(current_fp);
                                recovered_from_incident = true;
                                (buf, true)
                            } else {
                                disk_fp = current_fp;
                                (disk_text, false)
                            }
                        }
                        Err(_) => {
                            disk_fp = persisted_fp;
                            recovered_from_incident = true;
                            (buf, true)
                        }
                    }
                }
                (Some(file_path), None) => match read_regular_file_with_fingerprint(file_path) {
                    Ok((disk_text, current_fp)) => {
                        disk_fp = current_fp;
                        (disk_text, false)
                    }
                    Err(_) => {
                        // Disk file is missing/offline: lazily read the fallback snapshot rather
                        // than dropping the user's open tab and its contents.
                        let snapshot_text = snap_path.as_ref().and_then(|p| {
                            read_file_to_string_limited(p, MAX_DOCUMENT_FILE_BYTES).ok()
                        });
                        if let Some(snap) = snapshot_text {
                            disk_fp = persisted_fp;
                            recovered_from_incident = true;
                            (snap, true)
                        } else {
                            if entry_idx < manifest.active_tab_index {
                                adjusted_active_index = adjusted_active_index.saturating_sub(1);
                            }
                            continue;
                        }
                    }
                },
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
            let (default_indent_style, default_indent_spaces) =
                syntax_registry.default_indent_for(&doc.syntax_id);
            let restored_style = entry.indent_style.unwrap_or(default_indent_style);
            let restored_spaces = entry
                .indent_spaces
                .unwrap_or(default_indent_spaces)
                .clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES);
            doc.apply_indent_config(restored_style, restored_spaces);
            doc.indent_customized = entry.indent_customized
                || (entry.indent_style.is_some()
                    && (restored_style != default_indent_style
                        || restored_spaces != default_indent_spaces));
            doc.set_cursor(entry.cursor_offset);
            if is_recovered_dirty {
                doc.mark_dirty_recovered();
            } else {
                doc.mark_saved();
                // Keep snapshot_revision unset if the file changed on disk since the last snapshot,
                // so clean tabs refresh stale fallback snapshots on next flush.
                if persisted_fp.is_some()
                    && persisted_fp == disk_fp
                    && snap_path.as_ref().is_some_and(|p| p.exists())
                {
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

        // Primary instances also scan unlocked secondary instance slots (`sessions/instance-*`)
        // to recover any unsaved tabs left behind by crashed secondary windows without losing data.
        let mut recovered_secondary_slots = Vec::new();
        if !self.is_secondary {
            let (merged_count, merged_slots) = self.recover_abandoned_secondary_slots(
                syntax_registry,
                &mut seen_ids,
                &mut restored,
                &mut manifest.next_untitled_index,
            );
            if merged_count > 0 {
                recovered_from_incident = true;
            }
            recovered_secondary_slots = merged_slots;
        }

        manifest.active_tab_index = if restored.is_empty() {
            0
        } else {
            adjusted_active_index.min(restored.len() - 1)
        };

        if !manifest_loaded && restored.is_empty() {
            // A fresh secondary instance inherits read-only user settings & recent files from the
            // primary manifest so theme/font/indent preferences match across windows.
            if self.is_secondary {
                let primary_manifest = self
                    .read_manifest_file(&self.app_root_dir.join("session.json"))
                    .or_else(|| self.read_manifest_file(&self.app_root_dir.join("session.json.bak")));
                if let Some(mut inherited) = primary_manifest {
                    inherited.settings.sanitize();
                    sanitize_recent_file_list(&mut inherited.recent_files, MAX_RECENT_FILES);
                    sanitize_recent_file_list(
                        &mut inherited.starred_recent_files,
                        MAX_STARRED_RECENT_FILES,
                    );
                    inherited.tabs.clear();
                    inherited.active_tab_index = 0;
                    inherited.next_untitled_index = 1;
                    return Some(LoadedSession {
                        manifest: inherited,
                        tabs: Vec::new(),
                        recovered_from_incident: false,
                        recovered_secondary_slots: Vec::new(),
                    });
                }
            }
            return None;
        }

        Some(LoadedSession {
            manifest,
            tabs: restored,
            recovered_from_incident,
            recovered_secondary_slots,
        })
    }

    fn recover_abandoned_secondary_slots(
        &self,
        syntax_registry: &SyntaxRegistry,
        seen_ids: &mut HashSet<String>,
        restored: &mut Vec<RestoredTab>,
        next_untitled_index: &mut usize,
    ) -> (usize, Vec<PathBuf>) {
        let sessions_root = self.app_root_dir.join(SECONDARY_SESSIONS_DIRNAME);
        let Ok(entries) = fs::read_dir(&sessions_root) else {
            return (0, Vec::new());
        };

        let mut slot_dirs: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|entry| {
                let ft = entry.file_type().ok()?;
                if !ft.is_dir() {
                    return None;
                }
                let name = entry.file_name();
                let name_str = name.to_str()?;
                name_str.starts_with("instance-").then(|| entry.path())
            })
            .collect();
        slot_dirs.sort();

        let mut merged_tabs = 0usize;
        let mut recovered_slots = Vec::new();

        for slot_dir in slot_dirs {
            // Skip any secondary slot currently locked by another live OxidePad instance.
            let lock_path = slot_dir.join(SESSION_LOCK_FILENAME);
            let Ok(Some(_slot_lock)) = InstanceLock::try_acquire(&lock_path) else {
                continue;
            };

            let slot_store = SessionStore::new(slot_dir.clone());
            let Some(slot_loaded) = slot_store.load_session_with_report(syntax_registry) else {
                // Empty abandoned slot — clean up immediately.
                drop(_slot_lock);
                let _ = fs::remove_file(&lock_path);
                let _ = fs::remove_dir(&slot_dir);
                continue;
            };

            let mut slot_contributed = false;
            for mut tab in slot_loaded.tabs {
                if restored.len() >= MAX_RESTORED_TABS {
                    break;
                }
                // Merge any tab with unsaved edits, scratch content, or custom title so
                // crashed secondary work is never lost while ignoring blank default windows.
                if !tab.document.needs_close_confirmation() {
                    continue;
                }
                // Mint a fresh unique tab ID that cannot collide with primary tabs.
                if seen_ids.contains(&tab.document.id) {
                    let new_id = loop {
                        let candidate = format!("tab-{}", *next_untitled_index);
                        *next_untitled_index = next_untitled_index.saturating_add(1);
                        if !seen_ids.contains(&candidate) {
                            break candidate;
                        }
                    };
                    tab.document.id = new_id;
                }
                seen_ids.insert(tab.document.id.clone());
                tab.document.mark_dirty_recovered();
                restored.push(tab);
                merged_tabs += 1;
                slot_contributed = true;
            }

            if slot_contributed {
                recovered_slots.push(slot_dir);
            } else {
                // No unsaved tabs remained in this unlocked secondary slot; clean it up.
                let _ = fs::remove_file(slot_dir.join("session.json"));
                let _ = fs::remove_file(slot_dir.join("session.json.bak"));
                let _ = fs::remove_dir_all(slot_dir.join("autosave"));
                drop(_slot_lock);
                let _ = fs::remove_file(&lock_path);
                let _ = fs::remove_dir(&slot_dir);
            }
        }

        (merged_tabs, recovered_slots)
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

/// Reads a regular (non-symlink) UTF-8 file up to `max_bytes` using a single TOCTOU-safe
/// no-follow handle.
pub fn read_file_to_string_limited(path: &Path, max_bytes: u64) -> anyhow::Result<String> {
    let (text, _) = read_file_to_string_with_handle_fingerprint(path, max_bytes)?;
    Ok(text)
}

fn read_file_to_string_with_handle_fingerprint(
    path: &Path,
    max_bytes: u64,
) -> anyhow::Result<(String, Option<FileFingerprint>)> {
    let file = open_regular_file_no_follow(path)?;
    let meta_before = file
        .metadata()
        .with_context(|| format!("cannot stat '{}'", path.display()))?;
    if !meta_before.is_file() {
        bail!("'{}' is not a regular file", path.display());
    }
    if meta_before.len() > max_bytes {
        bail!("'{}' exceeds {} byte limit", path.display(), max_bytes);
    }

    let initial_cap = usize::try_from(meta_before.len()).unwrap_or(0).min(64 * 1024);
    let mut bytes = Vec::with_capacity(initial_cap);
    (&file)
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .with_context(|| format!("failed reading '{}'", path.display()))?;
    if bytes.len() as u64 > max_bytes {
        bail!("'{}' exceeds {} byte limit", path.display(), max_bytes);
    }

    // Capture post-read metadata from the exact same open handle (eliminates path TOCTOU race).
    let meta_after = file.metadata().unwrap_or(meta_before);
    let fp = Some((meta_after.len(), meta_after.modified().ok()));
    let text = String::from_utf8(bytes)
        .with_context(|| format!("'{}' is not valid UTF-8", path.display()))?;
    Ok((text, fp))
}

pub type FileFingerprint = (u64, Option<SystemTime>);

fn fingerprint_to_parts(fp: Option<FileFingerprint>) -> (Option<u64>, Option<u128>) {
    let Some((len, mtime)) = fp else {
        return (None, None);
    };
    let nanos = mtime.and_then(|t| t.duration_since(UNIX_EPOCH).ok().map(|d| d.as_nanos()));
    (Some(len), nanos)
}

fn fingerprint_from_parts(
    len: Option<u64>,
    mtime_nanos: Option<u128>,
) -> Option<FileFingerprint> {
    let len = len?;
    let mtime = mtime_nanos.and_then(|ns| {
        let secs = u64::try_from(ns / 1_000_000_000).ok()?;
        let subsec_nanos = (ns % 1_000_000_000) as u32;
        UNIX_EPOCH.checked_add(Duration::new(secs, subsec_nanos))
    });
    Some((len, mtime))
}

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

/// Captures `(len, mtime)` for a regular (non-symlink) file to detect external edits before autosaving.
pub fn file_fingerprint(path: &Path) -> Option<FileFingerprint> {
    let meta = fs::symlink_metadata(path).ok()?;
    (!meta.file_type().is_symlink() && meta.is_file())
        .then(|| (meta.len(), meta.modified().ok()))
}

/// Reads a regular (non-symlink) UTF-8 file bounded by `MAX_DOCUMENT_FILE_BYTES`
/// and returns its text alongside the fingerprint captured on the same open handle.
pub fn read_regular_file_with_fingerprint(
    path: &Path,
) -> anyhow::Result<(String, Option<FileFingerprint>)> {
    read_file_to_string_with_handle_fingerprint(path, MAX_DOCUMENT_FILE_BYTES)
}

/// Reads a regular file and builds its normalized `Rope` + word count on the caller's
/// (background) thread so applying the result on the UI thread is O(1).
pub fn load_file_content(
    path: &Path,
) -> anyhow::Result<(PreparedDocumentContent, Option<FileFingerprint>)> {
    let (raw, fp) = read_regular_file_with_fingerprint(path)?;
    let prepared = PreparedDocumentContent::from_raw_text(&raw);
    Ok((prepared, fp))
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

    match read_file_to_string_with_handle_fingerprint(path, MAX_DOCUMENT_FILE_BYTES) {
        Ok((text, handle_fp)) => ExternalFileChange::Modified {
            fingerprint: handle_fp.unwrap_or(current_fp),
            reloaded_text: Some(text),
            read_error: None,
        },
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
            if meta.file_type().is_symlink() || !meta.is_file() || meta.permissions().readonly() {
                return false;
            }
            if let Some((expected_len, expected_mtime)) = expected_fp {
                let current_mtime = meta.modified().ok();
                // Treat missing filesystem mtime conservatively to avoid blind overwrites.
                if expected_mtime.is_none() || current_mtime.is_none() {
                    return false;
                }
                meta.len() == expected_len && current_mtime == expected_mtime
            } else {
                true
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => expected_fp.is_none(),
        Err(_) => false,
    }
}

fn build_tab_session_entry(doc: &Document) -> TabSessionEntry {
    let (disk_len, disk_mtime_nanos) = fingerprint_to_parts(doc.disk_fingerprint);
    let (cursor_offset, has_unsaved_buffer) = if doc.is_loading() {
        (
            doc.pending_cursor_offset(),
            doc.pending_has_unsaved_buffer(),
        )
    } else {
        (doc.cursor_offset(), doc.file_path.is_none() || doc.is_dirty())
    };
    TabSessionEntry {
        id: doc.id.clone(),
        title: doc.title.clone(),
        file_path: doc.file_path.clone(),
        syntax_id: doc.syntax_id.clone(),
        line_ending: doc.line_ending,
        indent_style: Some(doc.indent_style),
        indent_spaces: Some(doc.clamped_indent_spaces()),
        indent_customized: doc.indent_customized,
        cursor_offset,
        has_unsaved_buffer,
        disk_len,
        disk_mtime_nanos,
    }
}

fn build_manifest_json(
    settings: &AppSettings,
    documents: &[Document],
    active_tab_index: usize,
    next_untitled_index: usize,
    recent: RecentFilesRef<'_>,
) -> anyhow::Result<Vec<u8>> {
    let entries: Vec<TabSessionEntry> = documents.iter().map(build_tab_session_entry).collect();
    let manifest = SessionManifest {
        settings: settings.clone(),
        active_tab_index: active_tab_index.min(entries.len().saturating_sub(1)),
        next_untitled_index,
        tabs: entries,
        recent_files: recent.recent.to_vec(),
        starred_recent_files: recent.starred.to_vec(),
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

/// Lightweight, O(1)-cloned snapshot of open tabs captured on the UI thread and written
/// to private crash-recovery buffers/manifests on a background thread.
pub struct BackgroundRecoveryTask {
    pub buffers_to_write: Vec<(String, Rope)>,
    pub buffers_to_remove: Vec<String>,
    pub snapshots_to_write: Vec<(String, Rope)>,
    pub active_ids: Vec<String>,
    pub manifest: SessionManifest,
}

impl SessionStore {
    /// Captures an O(1) `Rope::clone()` snapshot on the UI thread for non-blocking background
    /// recovery persistence (marking documents autosaved/snapshotted immediately so redundant
    /// flushes are skipped while disk writes proceed off the UI thread).
    pub fn prepare_background_recovery_task(
        &self,
        settings: &AppSettings,
        documents: &mut [Document],
        active_tab_index: usize,
        next_untitled_index: usize,
        recent_files: &[PathBuf],
    ) -> anyhow::Result<BackgroundRecoveryTask> {
        self.prepare_background_recovery_task_with_recent(
            settings,
            documents,
            active_tab_index,
            next_untitled_index,
            RecentFilesRef {
                recent: recent_files,
                starred: &[],
            },
        )
    }

    /// Like `prepare_background_recovery_task`, persisting both unstarred and starred recent files.
    pub fn prepare_background_recovery_task_with_recent(
        &self,
        settings: &AppSettings,
        documents: &mut [Document],
        active_tab_index: usize,
        next_untitled_index: usize,
        recent: RecentFilesRef<'_>,
    ) -> anyhow::Result<BackgroundRecoveryTask> {
        let mut buffers_to_write = Vec::new();
        let mut buffers_to_remove = Vec::new();
        let mut snapshots_to_write = Vec::new();
        let mut active_ids = Vec::with_capacity(documents.len());
        let mut entries = Vec::with_capacity(documents.len());

        for doc in documents.iter_mut() {
            let safe_id = validate_buffer_id(&doc.id)?.to_owned();
            active_ids.push(safe_id.clone());

            // Leave recovery files untouched while a tab's content is still loading.
            if doc.is_loading() {
                entries.push(build_tab_session_entry(doc));
                continue;
            }

            let keep_recovery_buffer = doc.file_path.is_none() || doc.is_dirty();
            if keep_recovery_buffer {
                if doc.needs_autosave() {
                    buffers_to_write.push((safe_id, doc.clone_rope()));
                    doc.mark_autosaved();
                }
            } else {
                buffers_to_remove.push(safe_id.clone());
                if doc.needs_snapshot() {
                    snapshots_to_write.push((safe_id, doc.clone_rope()));
                    doc.mark_snapshotted();
                }
            }

            entries.push(build_tab_session_entry(doc));
        }

        let manifest = SessionManifest {
            settings: settings.clone(),
            active_tab_index: active_tab_index.min(entries.len().saturating_sub(1)),
            next_untitled_index,
            tabs: entries,
            recent_files: recent.recent.to_vec(),
            starred_recent_files: recent.starred.to_vec(),
        };

        Ok(BackgroundRecoveryTask {
            buffers_to_write,
            buffers_to_remove,
            snapshots_to_write,
            active_ids,
            manifest,
        })
    }

    /// Executes a [`BackgroundRecoveryTask`] off the UI thread by streaming `Rope` chunks
    /// directly into buffered atomic temp files (avoiding 50 MiB contiguous String clones).
    pub fn execute_background_recovery_task(
        &self,
        task: BackgroundRecoveryTask,
        prev_manifest_json: Option<&[u8]>,
    ) -> anyhow::Result<Option<Vec<u8>>> {
        let json = serde_json::to_vec_pretty(&task.manifest)?;
        let manifest_unchanged = prev_manifest_json == Some(json.as_slice());
        let backup_exists = self.backup_manifest_path().exists();

        if task.buffers_to_write.is_empty()
            && task.snapshots_to_write.is_empty()
            && manifest_unchanged
            && backup_exists
        {
            return Ok(None);
        }

        self.ensure_dirs()?;

        for (id, rope) in &task.buffers_to_write {
            let buf_path = self.buffer_path_for_id(id)?;
            write_private_rope_atomic(&buf_path, rope)?;
        }
        for id in &task.buffers_to_remove {
            let _ = self.remove_recovery_buffer(id);
        }
        for (id, rope) in &task.snapshots_to_write {
            let snap_path = self.snapshot_path_for_id(id)?;
            write_private_rope_atomic(&snap_path, rope)?;
        }

        let updated_json = if !manifest_unchanged || !backup_exists {
            write_private_file_atomic(&self.manifest_path(), &json)?;
            let _ = write_private_file_atomic(&self.backup_manifest_path(), &json);
            Some(json)
        } else {
            None
        };

        self.prune_stale_buffers(&task.active_ids);
        Ok(updated_json)
    }
}

fn write_private_rope_atomic(target: &Path, rope: &Rope) -> anyhow::Result<()> {
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed creating directory '{}'", parent.display()))?;
    }

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("oxidepad");
    let pid = std::process::id();
    let (tmp_path, tmp_file) = create_unique_temp_file(target, file_name, pid, true)?;

    let write_res: anyhow::Result<()> = (|| {
        let mut writer = BufWriter::with_capacity(64 * 1024, tmp_file);
        for chunk in rope.chunks() {
            writer
                .write_all(chunk.as_bytes())
                .with_context(|| format!("failed writing temp file '{}'", tmp_path.display()))?;
        }
        writer
            .flush()
            .with_context(|| format!("failed flushing temp file '{}'", tmp_path.display()))?;
        let inner = writer
            .into_inner()
            .map_err(|e| anyhow::anyhow!("failed flushing buffered temp file: {}", e.error()))?;
        inner
            .sync_all()
            .with_context(|| format!("failed syncing temp file '{}'", tmp_path.display()))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    restrict_file_permissions(&tmp_path);
    if let Err(err) = atomic_replace_file(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    restrict_file_permissions(target);
    Ok(())
}

/// Writes `bytes` to a uniquely named, exclusively created sibling temporary file (`create_new`)
/// with `sync_all()` before atomically replacing `target` (preserving ACLs/metadata via
/// `ReplaceFileW` on Windows, refusing symlinks, and never falling back to destructive truncation).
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

    if private_mode {
        restrict_file_permissions(&tmp_path);
    }

    if let Err(err) = atomic_replace_file(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if private_mode {
        restrict_file_permissions(target);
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

fn strip_windows_verbatim_prefix_local(path: PathBuf) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(raw) = path.to_str()
            && let Some(stripped) = raw.strip_prefix(r"\\?\")
        {
            if let Some(unc) = stripped.strip_prefix("UNC\\") {
                return PathBuf::from(format!(r"\\{unc}"));
            }
            return PathBuf::from(stripped);
        }
    }
    path
}

fn is_dir_writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let probe = dir.join(format!(
        ".oxidepad_dir_probe.{}.{}.tmp",
        std::process::id(),
        seq
    ));
    match OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Resolves the app data root directory: prefers `exe_dir` when it exists and is writable,
/// otherwise falls back to `fallback_dir` (e.g. for read-only `Program Files` installs).
pub fn resolve_app_data_dir(exe_dir: Option<&Path>, fallback_dir: PathBuf) -> PathBuf {
    if let Some(dir) = exe_dir
        && is_dir_writable(dir)
    {
        return strip_windows_verbatim_prefix_local(dir.to_path_buf());
    }
    fallback_dir
}

/// Performs a one-time, non-destructive copy of legacy settings, sessions, recovery buffers,
/// and non-conflicting custom plugins from `legacy_dir` into `target_dir` when `target_dir`
/// has no session manifest yet. Skips symlinks and never overwrites existing files.
pub fn migrate_legacy_session_dir_if_needed(legacy_dir: &Path, target_dir: &Path) -> bool {
    if paths_match(legacy_dir, target_dir) || !legacy_dir.is_dir() || !target_dir.is_dir() {
        return false;
    }
    if target_dir.join("session.json").exists() || target_dir.join("session.json.bak").exists() {
        return false;
    }

    let mut migrated_any = false;

    for manifest_name in ["session.json", "session.json.bak"] {
        let src = legacy_dir.join(manifest_name);
        let dst = target_dir.join(manifest_name);
        if copy_regular_file_if_missing(&src, &dst, true) {
            migrated_any = true;
        }
    }

    if copy_regular_files_in_dir(
        &legacy_dir.join("autosave"),
        &target_dir.join("autosave"),
        true,
        |name| name.ends_with(".buffer") || name.ends_with(".snapshot"),
    ) {
        migrated_any = true;
    }

    let legacy_sessions = legacy_dir.join(SECONDARY_SESSIONS_DIRNAME);
    if let Ok(entries) = fs::read_dir(&legacy_sessions) {
        let target_sessions = target_dir.join(SECONDARY_SESSIONS_DIRNAME);
        for entry in entries.flatten() {
            let slot_src = entry.path();
            let Ok(meta) = fs::symlink_metadata(&slot_src) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            let Some(slot_name) = slot_src.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !slot_name.starts_with("instance-") {
                continue;
            }
            let slot_dst = target_sessions.join(slot_name);
            let mut slot_copied = false;
            for manifest_name in ["session.json", "session.json.bak"] {
                if copy_regular_file_if_missing(
                    &slot_src.join(manifest_name),
                    &slot_dst.join(manifest_name),
                    true,
                ) {
                    slot_copied = true;
                }
            }
            if copy_regular_files_in_dir(
                &slot_src.join("autosave"),
                &slot_dst.join("autosave"),
                true,
                |name| name.ends_with(".buffer") || name.ends_with(".snapshot"),
            ) {
                slot_copied = true;
            }
            if slot_copied {
                restrict_dir_permissions(&target_sessions);
                restrict_dir_permissions(&slot_dst);
                migrated_any = true;
            }
        }
    }

    for plugin_sub in ["syntax", "themes", "icons"] {
        let src_dir = legacy_dir.join("plugins").join(plugin_sub);
        let dst_dir = target_dir.join("plugins").join(plugin_sub);
        if copy_regular_files_in_dir(&src_dir, &dst_dir, false, |name| {
            name.ends_with(".toml") || name.ends_with(".ico")
        }) {
            migrated_any = true;
        }
    }

    migrated_any
}

fn copy_regular_file_if_missing(src: &Path, dst: &Path, private_mode: bool) -> bool {
    if dst.exists() {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(src) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_DOCUMENT_FILE_BYTES {
        return false;
    }
    if let Some(parent) = dst.parent()
        && !parent.as_os_str().is_empty()
        && fs::create_dir_all(parent).is_err()
    {
        return false;
    }
    if fs::copy(src, dst).is_ok() {
        if private_mode {
            restrict_file_permissions(dst);
        }
        return true;
    }
    false
}

fn copy_regular_files_in_dir<F>(
    src_dir: &Path,
    dst_dir: &Path,
    private_mode: bool,
    allow_name: F,
) -> bool
where
    F: Fn(&str) -> bool,
{
    let Ok(src_meta) = fs::symlink_metadata(src_dir) else {
        return false;
    };
    if src_meta.file_type().is_symlink() || !src_meta.is_dir() {
        return false;
    }
    let Ok(entries) = fs::read_dir(src_dir) else {
        return false;
    };
    let mut copied_any = false;
    for entry in entries.flatten() {
        let src_path = entry.path();
        let Some(name) = src_path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !allow_name(name) {
            continue;
        }
        let dst_path = dst_dir.join(name);
        if copy_regular_file_if_missing(&src_path, &dst_path, private_mode) {
            copied_any = true;
        }
    }
    if copied_any && private_mode {
        restrict_dir_permissions(dst_dir);
    }
    copied_any
}

