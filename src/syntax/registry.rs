use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crate::editor::{DEFAULT_INDENT_SPACES, Document, IndentStyle};
use crate::syntax::{
    HighlightSpan, RegexSyntaxModule, SyntaxModule, load_plugins_from_dir,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxInfo {
    pub id: String,
    pub name: String,
    pub is_plugin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTypeFilter {
    pub name: String,
    pub extensions: Vec<String>,
}

/// Groups a loaded syntax language's ID, display name, icon stem, and file extensions for OS registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxFileTypeGroup {
    pub syntax_id: String,
    pub display_name: String,
    /// Stem (without `.ico`) matching the plugin file name in `plugins/syntax/` (or `"plain"`).
    pub icon_name: String,
    pub extensions: Vec<String>,
}

pub struct SyntaxRegistry {
    modules_by_id: HashMap<String, Arc<dyn SyntaxModule>>,
    ordered_ids: Vec<String>,
    extension_map: HashMap<String, String>,
    pub load_warnings: Vec<String>,
}

impl Default for SyntaxRegistry {
    fn default() -> Self {
        Self::new_plain_only()
    }
}

impl SyntaxRegistry {
    pub fn empty() -> Self {
        Self {
            modules_by_id: HashMap::new(),
            ordered_ids: Vec::new(),
            extension_map: HashMap::new(),
            load_warnings: Vec::new(),
        }
    }

    /// Creates a registry containing only unhighlighted Plain Text.
    /// All language syntaxes are loaded externally from `plugins/syntax/*.toml`.
    pub fn new_plain_only() -> Self {
        let mut reg = Self::empty();
        reg.register_module(Box::new(RegexSyntaxModule::plain_text()));
        reg
    }

    pub fn register_module(&mut self, module: Box<dyn SyntaxModule>) -> bool {
        let id = module.id().to_ascii_lowercase();
        if id == "plain" && module.is_external_plugin() {
            self.load_warnings.push(
                "ignoring external syntax plugin attempting to override built-in 'plain'"
                    .to_owned(),
            );
            return false;
        }
        // Prune stale extension bindings if this syntax ID is being overridden by a user plugin.
        self.extension_map.retain(|_, owner| owner != &id);
        for ext in module.extensions() {
            self.extension_map
                .insert(ext.to_ascii_lowercase(), id.clone());
        }
        if !self.modules_by_id.contains_key(&id) {
            self.ordered_ids.push(id.clone());
        }
        self.modules_by_id.insert(id, Arc::from(module));
        true
    }

    pub fn load_plugins_dir(&mut self, dir: &Path) -> usize {
        let (modules, warnings) = load_plugins_from_dir(dir);
        let mut count = 0usize;
        for module in modules {
            if self.register_module(Box::new(module)) {
                count += 1;
            }
        }
        self.load_warnings.extend(warnings);
        count
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn SyntaxModule>> {
        self.modules_by_id.get(&id.to_ascii_lowercase()).cloned()
    }

    pub fn detect_syntax_id(&self, path: Option<&Path>) -> String {
        let Some(path) = path else {
            return "plain".to_owned();
        };
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            let lowered = ext.to_ascii_lowercase();
            if let Some(id) = self.extension_map.get(&lowered) {
                return id.clone();
            }
        }
        if let Some(filename) = path.file_name().and_then(|n| n.to_str()) {
            let lowered = filename.to_ascii_lowercase();
            if let Some(id) = self.extension_map.get(&lowered) {
                return id.clone();
            }
        }
        "plain".to_owned()
    }

    pub fn display_name(&self, id: &str) -> String {
        self.get(id)
            .map(|m| m.name().to_owned())
            .unwrap_or_else(|| "Plain Text".to_owned())
    }

    /// Returns `(indent_style, indent_spaces)` configured for `syntax_id`, falling back
    /// to `(IndentStyle::Tabs, DEFAULT_INDENT_SPACES)` when missing or unknown.
    pub fn default_indent_for(&self, syntax_id: &str) -> (IndentStyle, usize) {
        self.get(syntax_id)
            .map(|m| (m.default_indent_style(), m.default_indent_spaces()))
            .unwrap_or((IndentStyle::Tabs, DEFAULT_INDENT_SPACES))
    }

    /// Returns whether automatic HTML/XML tag closing is enabled for `syntax_id`.
    pub fn auto_close_tags_for(&self, syntax_id: &str) -> bool {
        self.get(syntax_id).is_some_and(|m| m.auto_close_tags())
    }

    pub fn available_syntaxes(&self) -> Vec<SyntaxInfo> {
        self.ordered_ids
            .iter()
            .filter_map(|id| {
                let m = self.modules_by_id.get(id)?;
                Some(SyntaxInfo {
                    id: m.id().to_owned(),
                    name: m.name().to_owned(),
                    is_plugin: m.is_external_plugin(),
                })
            })
            .collect()
    }

    /// Returns all loaded syntax modules (built-in Plain Text plus bundled/user plugins)
    /// that declare at least one file extension, in registration order.
    pub fn supported_file_type_groups(&self) -> Vec<SyntaxFileTypeGroup> {
        self.ordered_ids
            .iter()
            .filter_map(|id| {
                let m = self.modules_by_id.get(id)?;
                if m.extensions().is_empty() {
                    return None;
                }
                Some(SyntaxFileTypeGroup {
                    syntax_id: m.id().to_owned(),
                    display_name: m.name().to_owned(),
                    icon_name: m.icon_name().to_owned(),
                    extensions: m.extensions().to_vec(),
                })
            })
            .collect()
    }

    pub fn primary_extension(&self, syntax_id: &str) -> Option<String> {
        let module = self.get(syntax_id).or_else(|| self.get("plain"))?;
        module.extensions().first().cloned()
    }

    /// Builds a safe default filename from an untitled tab name and selected syntax.
    /// Keeps the name as-is when it already carries a matching extension (or exact filename
    /// such as `Dockerfile`); otherwise appends `.{primary_extension}`.
    pub fn suggested_save_filename(&self, tab_title: &str, syntax_id: &str) -> String {
        let sanitized = sanitize_filename_stem(tab_title);
        let Some(module) = self.get(syntax_id).or_else(|| self.get("plain")) else {
            return sanitized;
        };
        let extensions = module.extensions();
        let Some(primary_ext) = extensions.first() else {
            return sanitized;
        };

        let existing_ext = Path::new(&sanitized)
            .extension()
            .and_then(|e| e.to_str());
        let has_matching_ext = existing_ext
            .is_some_and(|ext| extensions.iter().any(|allowed| allowed.eq_ignore_ascii_case(ext)));
        let matches_exact_name = extensions
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(&sanitized));

        if has_matching_ext || matches_exact_name {
            sanitized
        } else {
            format!("{}.{}", sanitized, primary_ext)
        }
    }

    /// Builds Save / Save As dialog file-type filters with `preferred_syntax_id` listed first
    /// (making it the default selection in native dialogs), followed by every other loaded
    /// syntax language and a trailing `"All Files"` entry.
    pub fn save_dialog_filters(&self, preferred_syntax_id: &str) -> Vec<FileTypeFilter> {
        let mut filters = Vec::with_capacity(self.ordered_ids.len() + 1);
        let preferred_id = self
            .get(preferred_syntax_id)
            .or_else(|| self.get("plain"))
            .map(|m| m.id().to_ascii_lowercase());

        if let Some(ref pref_id) = preferred_id
            && let Some(module) = self.modules_by_id.get(pref_id)
            && !module.extensions().is_empty()
        {
            filters.push(FileTypeFilter {
                name: module.name().to_owned(),
                extensions: module.extensions().to_vec(),
            });
        }

        for id in &self.ordered_ids {
            if preferred_id.as_deref() == Some(id.as_str()) {
                continue;
            }
            if let Some(module) = self.modules_by_id.get(id)
                && !module.extensions().is_empty()
            {
                filters.push(FileTypeFilter {
                    name: module.name().to_owned(),
                    extensions: module.extensions().to_vec(),
                });
            }
        }

        filters.push(FileTypeFilter {
            name: "All Files".to_owned(),
            extensions: vec!["*".to_owned()],
        });
        filters
    }

    pub fn next_syntax_id(&self, current_id: &str) -> String {
        if self.ordered_ids.is_empty() {
            return "plain".to_owned();
        }
        let pos = self
            .ordered_ids
            .iter()
            .position(|id| id.eq_ignore_ascii_case(current_id))
            .unwrap_or(0);
        self.ordered_ids[(pos + 1) % self.ordered_ids.len()].clone()
    }

    /// Highlights a range of visible lines in `doc`, scanning block-comment state cleanly
    /// from the top of the document up to `end_line_exclusive`.
    pub fn highlight_document_lines(
        &self,
        doc: &Document,
        start_line: usize,
        end_line_exclusive: usize,
    ) -> Vec<Vec<HighlightSpan>> {
        let total = doc.line_count();
        let clamped_start = start_line.min(total);
        let clamped_end = end_line_exclusive.min(total).max(clamped_start);
        let Some(module) = self.get(&doc.syntax_id).or_else(|| self.get("plain")) else {
            return Vec::new();
        };

        let mut in_block_comment = false;
        if module.has_block_comment() {
            let state_scan_start = clamped_start.saturating_sub(2_000);
            in_block_comment = self.advance_document_block_comment_state(
                doc,
                state_scan_start,
                clamped_start,
                false,
            );
        }

        let (spans, _) = self.highlight_document_lines_from_state(
            doc,
            clamped_start,
            clamped_end,
            in_block_comment,
        );
        spans
    }

    /// Advances block-comment state across `from_line..to_line_exclusive` without allocating
    /// highlight spans, enabling checkpointed incremental syntax caches.
    pub fn advance_document_block_comment_state(
        &self,
        doc: &Document,
        from_line: usize,
        to_line_exclusive: usize,
        mut in_block_comment: bool,
    ) -> bool {
        let Some(module) = self.get(&doc.syntax_id).or_else(|| self.get("plain")) else {
            return false;
        };
        if !module.has_block_comment() {
            return false;
        }
        let total = doc.line_count();
        let start = from_line.min(total);
        let end = to_line_exclusive.min(total).max(start);
        for line_idx in start..end {
            let line = doc.line_text(line_idx);
            in_block_comment = module.advance_block_comment_state(&line, in_block_comment);
        }
        in_block_comment
    }

    /// Highlights `start_line..end_line_exclusive` starting from a known `start_in_block_comment`
    /// state and returns both the per-line highlight spans and each line's ending block-comment
    /// state so callers can cache and extend windows incrementally across 1-line scrolls.
    pub fn highlight_document_lines_from_state(
        &self,
        doc: &Document,
        start_line: usize,
        end_line_exclusive: usize,
        mut in_block_comment: bool,
    ) -> (Vec<Vec<HighlightSpan>>, Vec<bool>) {
        let total = doc.line_count();
        let clamped_start = start_line.min(total);
        let clamped_end = end_line_exclusive.min(total).max(clamped_start);
        let Some(module) = self.get(&doc.syntax_id).or_else(|| self.get("plain")) else {
            return (Vec::new(), Vec::new());
        };

        let len = clamped_end - clamped_start;
        let mut result = Vec::with_capacity(len);
        let mut end_states = Vec::with_capacity(len);
        for line_idx in clamped_start..clamped_end {
            let line = doc.line_text(line_idx);
            let (spans, next_state) = module.highlight_line(&line, in_block_comment);
            in_block_comment = next_state;
            result.push(spans);
            end_states.push(in_block_comment);
        }
        (result, end_states)
    }
}

/// Strips path separators and characters disallowed in Windows/POSIX filenames while
/// keeping user-chosen tab titles readable.
fn sanitize_filename_stem(raw: &str) -> String {
    let replaced: String = raw
        .chars()
        .map(|c| {
            if c.is_control()
                || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = replaced.trim().trim_end_matches(['.', ' ']).trim();
    if trimmed.is_empty() || trimmed.chars().all(|c| c == '_' || c == '.') {
        "Untitled".to_owned()
    } else if is_windows_reserved_device_name(trimmed) {
        format!("_{}", trimmed)
    } else {
        trimmed.to_owned()
    }
}

fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

