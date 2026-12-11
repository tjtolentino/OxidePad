use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crate::editor::Document;
use crate::syntax::{
    HighlightSpan, RegexSyntaxModule, SyntaxModule, load_plugins_from_dir,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxInfo {
    pub id: String,
    pub name: String,
    pub is_plugin: bool,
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

    pub fn register_module(&mut self, module: Box<dyn SyntaxModule>) {
        let id = module.id().to_ascii_lowercase();
        for ext in module.extensions() {
            self.extension_map
                .insert(ext.to_ascii_lowercase(), id.clone());
        }
        if !self.modules_by_id.contains_key(&id) {
            self.ordered_ids.push(id.clone());
        }
        self.modules_by_id.insert(id, Arc::from(module));
    }

    pub fn load_plugins_dir(&mut self, dir: &Path) -> usize {
        let (modules, warnings) = load_plugins_from_dir(dir);
        let count = modules.len();
        for module in modules {
            self.register_module(Box::new(module));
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
        // Advance block-comment state through preceding lines (capped for responsiveness on huge files).
        let state_scan_start = clamped_start.saturating_sub(2_000);
        for line_idx in state_scan_start..clamped_start {
            let line = doc.line_text(line_idx);
            let (_, next_state) = module.highlight_line(&line, in_block_comment);
            in_block_comment = next_state;
        }

        let mut result = Vec::with_capacity(clamped_end - clamped_start);
        for line_idx in clamped_start..clamped_end {
            let line = doc.line_text(line_idx);
            let (spans, next_state) = module.highlight_line(&line, in_block_comment);
            in_block_comment = next_state;
            result.push(spans);
        }
        result
    }
}

