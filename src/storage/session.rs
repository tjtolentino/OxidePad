use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use crate::editor::{Document, LineEnding};
use crate::syntax::SyntaxRegistry;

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
    pub tab_spaces: usize,
    pub autosave_enabled: bool,
    pub autosave_interval_secs: u64,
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
            tab_spaces: 4,
            autosave_enabled: true,
            autosave_interval_secs: 3,
        }
    }
}

impl AppSettings {
    pub fn clamped_font_size(&self) -> f32 {
        self.font_size.clamp(10.0, 32.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabSessionEntry {
    pub id: String,
    pub title: String,
    pub file_path: Option<PathBuf>,
    pub syntax_id: String,
    pub line_ending: LineEnding,
    pub cursor_offset: usize,
    pub has_unsaved_buffer: bool,
}

pub const MAX_RECENT_FILES: usize = 15;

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

fn paths_match(a: &Path, b: &Path) -> bool {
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

#[derive(Debug, Clone)]
pub struct SessionStore {
    root_dir: PathBuf,
}

impl SessionStore {
    pub fn default_app_dir() -> PathBuf {
        dirs::data_local_dir()
            .or_else(dirs::config_dir)
            .unwrap_or_else(|| PathBuf::from("."))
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

    pub fn manifest_path(&self) -> PathBuf {
        self.root_dir.join("session.json")
    }

    fn buffer_path_for_id(&self, id: &str) -> anyhow::Result<PathBuf> {
        let safe_id = validate_buffer_id(id)?;
        Ok(self.autosave_dir().join(format!("{}.buffer", safe_id)))
    }

    pub fn ensure_dirs(&self) -> anyhow::Result<()> {
        fs::create_dir_all(self.autosave_dir())?;
        fs::create_dir_all(self.user_plugins_syntax_dir())?;
        fs::create_dir_all(self.user_plugins_themes_dir())?;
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
        self.ensure_dirs()?;
        let mut saved_count = 0usize;
        let mut entries = Vec::with_capacity(documents.len());
        let mut active_ids = Vec::with_capacity(documents.len());

        for doc in documents.iter_mut() {
            let safe_id = validate_buffer_id(&doc.id)?;
            active_ids.push(safe_id.to_owned());

            // When autosave is enabled and the tab is backed by a file on disk, write directly
            // using atomic temp-file replacement.
            if settings.autosave_enabled
                && doc.is_dirty()
                && let Some(path) = doc.file_path.clone()
                && write_file_atomic(&path, doc.encoded_for_disk().as_bytes()).is_ok()
            {
                doc.mark_saved();
                let _ = self.remove_recovery_buffer(&doc.id);
                saved_count += 1;
            }

            // Persist a recovery buffer for untitled tabs or file-backed tabs that still have
            // unsaved edits (e.g. when direct autosave is disabled or target path is read-only).
            let keep_recovery_buffer = doc.file_path.is_none() || doc.is_dirty();
            if keep_recovery_buffer {
                if doc.needs_autosave() || !self.buffer_path_for_id(&doc.id)?.exists() {
                    let buf_path = self.buffer_path_for_id(&doc.id)?;
                    write_file_atomic(&buf_path, doc.text().as_bytes())?;
                    doc.mark_autosaved();
                    saved_count += 1;
                }
            } else {
                let _ = self.remove_recovery_buffer(&doc.id);
            }

            entries.push(TabSessionEntry {
                id: doc.id.clone(),
                title: doc.title.clone(),
                file_path: doc.file_path.clone(),
                syntax_id: doc.syntax_id.clone(),
                line_ending: doc.line_ending,
                cursor_offset: doc.cursor_offset(),
                has_unsaved_buffer: keep_recovery_buffer,
            });
        }

        self.prune_stale_buffers(&active_ids);

        let manifest = SessionManifest {
            settings: settings.clone(),
            active_tab_index: active_tab_index.min(entries.len().saturating_sub(1)),
            next_untitled_index,
            tabs: entries,
            recent_files: recent_files.to_vec(),
        };
        let json = serde_json::to_vec_pretty(&manifest)?;
        write_file_atomic(&self.manifest_path(), &json)?;
        Ok(saved_count)
    }

    pub fn load_session(
        &self,
        syntax_registry: &SyntaxRegistry,
    ) -> Option<(SessionManifest, Vec<RestoredTab>)> {
        let raw = fs::read_to_string(self.manifest_path()).ok()?;
        let manifest: SessionManifest = serde_json::from_str(&raw).ok()?;
        let mut restored = Vec::new();

        for entry in &manifest.tabs {
            if validate_buffer_id(&entry.id).is_err() {
                continue;
            }
            let buf_path = self.buffer_path_for_id(&entry.id).ok();
            let recovery_text = buf_path
                .as_ref()
                .and_then(|p| fs::read_to_string(p).ok());

            let (content, is_recovered_dirty) = match (&entry.file_path, recovery_text) {
                (Some(_), Some(buf)) if entry.has_unsaved_buffer => (buf, true),
                (Some(file_path), _) => match fs::read_to_string(file_path) {
                    Ok(disk_text) => (disk_text, false),
                    Err(_) => continue,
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

            let mut doc = Document::from_raw_text(
                entry.id.clone(),
                entry.title.clone(),
                entry.file_path.clone(),
                &content,
                syntax_id,
            );
            doc.line_ending = entry.line_ending;
            doc.set_cursor(entry.cursor_offset);
            if is_recovered_dirty {
                doc.mark_dirty_recovered();
            } else {
                doc.mark_saved();
            }
            restored.push(RestoredTab { document: doc });
        }

        Some((manifest, restored))
    }

    pub fn remove_recovery_buffer(&self, id: &str) -> anyhow::Result<()> {
        let path = self.buffer_path_for_id(id)?;
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        Ok(())
    }

    fn prune_stale_buffers(&self, active_ids: &[String]) {
        let Ok(entries) = fs::read_dir(self.autosave_dir()) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("buffer") {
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

/// Writes `bytes` to a sibling temporary file before renaming over `target` so an interrupted
/// write cannot leave a truncated file on disk.
pub fn write_file_atomic(target: &Path, bytes: &[u8]) -> anyhow::Result<()> {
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
    let tmp_path = target.with_file_name(format!(".{}.oxidepad.tmp", file_name));
    fs::write(&tmp_path, bytes)
        .with_context(|| format!("failed writing temp file '{}'", tmp_path.display()))?;
    if let Err(rename_err) = fs::rename(&tmp_path, target) {
        // Fallback on Windows filesystems/shares (e.g. network or synced folders) that reject atomic overwrite rename.
        fs::write(target, bytes).with_context(|| {
            format!(
                "failed writing '{}' after rename error ({})",
                target.display(),
                rename_err
            )
        })?;
        let _ = fs::remove_file(&tmp_path);
    }
    Ok(())
}

