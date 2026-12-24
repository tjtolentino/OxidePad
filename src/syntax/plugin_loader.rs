use std::fs;
use std::path::Path;

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use crate::syntax::{CompiledRule, RegexSyntaxModule, TokenKind};

/// Maximum plugin manifest file size (256 KiB) to prevent memory exhaustion from malformed files.
const MAX_PLUGIN_FILE_BYTES: u64 = 256 * 1024;
/// Maximum regex rules allowed per external plugin.
const MAX_RULES_PER_PLUGIN: usize = 64;
/// Maximum number of syntax plugins loaded from a single directory.
const MAX_PLUGINS_PER_DIR: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyntaxRuleSpec {
    pub pattern: String,
    pub token: TokenKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginSyntaxManifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub line_comments: Vec<String>,
    #[serde(default)]
    pub block_comment_start: Option<String>,
    #[serde(default)]
    pub block_comment_end: Option<String>,
    #[serde(default)]
    pub rules: Vec<SyntaxRuleSpec>,
}

impl PluginSyntaxManifest {
    pub fn compile_into_module(self) -> anyhow::Result<RegexSyntaxModule> {
        let trimmed_id = self.id.trim();
        let trimmed_name = self.name.trim();
        if trimmed_id.is_empty() || trimmed_name.is_empty() {
            bail!("syntax plugin id and name must not be empty");
        }
        if !trimmed_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            bail!(
                "syntax plugin id '{}' must contain only ASCII letters, digits, '-' or '_'",
                trimmed_id
            );
        }
        if self.rules.len() > MAX_RULES_PER_PLUGIN {
            bail!(
                "syntax plugin '{}' defines {} rules (max {})",
                trimmed_id,
                self.rules.len(),
                MAX_RULES_PER_PLUGIN
            );
        }

        let mut compiled_rules = Vec::with_capacity(self.rules.len());
        for (idx, rule) in self.rules.iter().enumerate() {
            let compiled = CompiledRule::compile(&rule.pattern, rule.token).with_context(|| {
                format!(
                    "failed to compile rule #{} in syntax plugin '{}'",
                    idx + 1,
                    trimmed_id
                )
            })?;
            compiled_rules.push(compiled);
        }

        let block_comment = match (self.block_comment_start, self.block_comment_end) {
            (Some(start), Some(end)) if !start.is_empty() && !end.is_empty() => Some((start, end)),
            _ => None,
        };

        let extensions = self
            .extensions
            .into_iter()
            .map(|ext| ext.trim().trim_start_matches('.').to_ascii_lowercase())
            .filter(|ext| !ext.is_empty())
            .collect();

        let normalized_id = trimmed_id.to_ascii_lowercase();
        Ok(RegexSyntaxModule {
            icon_name: normalized_id.clone(),
            id: normalized_id,
            name: trimmed_name.to_owned(),
            extensions,
            line_comments: self.line_comments,
            block_comment,
            rules: compiled_rules,
            external_plugin: true,
        })
    }
}

pub fn load_plugin_file(path: &Path) -> anyhow::Result<RegexSyntaxModule> {
    let raw = crate::storage::read_file_to_string_limited(path, MAX_PLUGIN_FILE_BYTES)
        .with_context(|| format!("failed reading syntax plugin '{}'", path.display()))?;
    let manifest: PluginSyntaxManifest = toml::from_str(&raw)
        .with_context(|| format!("invalid TOML in syntax plugin '{}'", path.display()))?;
    let mut module = manifest.compile_into_module()?;
    // Match `plugins/syntax/<name>.toml` -> `plugins/icons/<name>.ico` by default.
    if let Some(stem) = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        module.icon_name = stem.to_ascii_lowercase();
    }
    Ok(module)
}

/// Scans `dir` for `*.toml` syntax plugin manifests. Invalid plugin files are reported
/// in the returned warning list rather than aborting startup.
pub fn load_plugins_from_dir(dir: &Path) -> (Vec<RegexSyntaxModule>, Vec<String>) {
    let mut loaded = Vec::new();
    let mut warnings = Vec::new();

    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return (loaded, warnings),
    };

    let mut paths: Vec<_> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
        })
        .collect();
    paths.sort();

    for path in paths.into_iter().take(MAX_PLUGINS_PER_DIR) {
        match load_plugin_file(&path) {
            Ok(module) => loaded.push(module),
            Err(err) => warnings.push(format!("{}: {:#}", path.display(), err)),
        }
    }

    (loaded, warnings)
}

