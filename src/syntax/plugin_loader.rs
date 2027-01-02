use std::fs;
use std::path::Path;

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use crate::editor::{DEFAULT_INDENT_SPACES, IndentStyle, MAX_INDENT_SPACES, MIN_INDENT_SPACES};
use crate::syntax::{CompiledRule, RegexSyntaxModule, TokenKind};

/// Maximum plugin manifest file size (256 KiB) to prevent memory exhaustion from malformed files.
const MAX_PLUGIN_FILE_BYTES: u64 = 256 * 1024;
/// Maximum regex rules allowed per external plugin.
const MAX_RULES_PER_PLUGIN: usize = 64;
/// Maximum number of syntax plugins loaded from a single directory.
const MAX_PLUGINS_PER_DIR: usize = 64;
/// Manifest field length and count caps to bound untrusted plugin memory and CPU usage.
const MAX_ID_LEN: usize = 64;
const MAX_NAME_LEN: usize = 128;
const MAX_EXTENSIONS_PER_PLUGIN: usize = 32;
const MAX_LINE_COMMENTS: usize = 8;
const MAX_PATTERN_LEN: usize = 2048;
const MAX_DELIMITER_LEN: usize = 16;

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
    #[serde(default, alias = "indent_type")]
    pub indent_style: Option<IndentStyle>,
    #[serde(default, alias = "indent_size")]
    pub indent_spaces: Option<usize>,
    #[serde(default)]
    pub auto_close_tags: bool,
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
        if trimmed_id.len() > MAX_ID_LEN {
            bail!(
                "syntax plugin id '{}' exceeds max length ({} bytes)",
                trimmed_id,
                MAX_ID_LEN
            );
        }
        if trimmed_name.len() > MAX_NAME_LEN {
            bail!(
                "syntax plugin '{}' name exceeds max length ({} bytes)",
                trimmed_id,
                MAX_NAME_LEN
            );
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
            if rule.pattern.len() > MAX_PATTERN_LEN {
                bail!(
                    "rule #{} in syntax plugin '{}' exceeds max pattern length ({} bytes)",
                    idx + 1,
                    trimmed_id,
                    MAX_PATTERN_LEN
                );
            }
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
            (Some(start), Some(end)) if !start.is_empty() && !end.is_empty() => {
                if start.len() > MAX_DELIMITER_LEN || end.len() > MAX_DELIMITER_LEN {
                    bail!(
                        "syntax plugin '{}' block comment delimiter exceeds max length ({} bytes)",
                        trimmed_id,
                        MAX_DELIMITER_LEN
                    );
                }
                Some((start, end))
            }
            _ => None,
        };

        let mut line_comments: Vec<String> = Vec::new();
        for prefix in self.line_comments {
            if prefix.trim().is_empty() {
                continue;
            }
            if prefix.len() > MAX_DELIMITER_LEN {
                bail!(
                    "syntax plugin '{}' line comment '{}' exceeds max length ({} bytes)",
                    trimmed_id,
                    prefix,
                    MAX_DELIMITER_LEN
                );
            }
            if !line_comments.contains(&prefix) {
                line_comments.push(prefix);
            }
        }
        if line_comments.len() > MAX_LINE_COMMENTS {
            bail!(
                "syntax plugin '{}' defines {} line comment prefixes (max {})",
                trimmed_id,
                line_comments.len(),
                MAX_LINE_COMMENTS
            );
        }

        let mut extensions: Vec<String> = Vec::new();
        for ext in self.extensions {
            let cleaned = ext.trim().trim_start_matches('.').to_ascii_lowercase();
            if cleaned.is_empty() {
                continue;
            }
            if !extensions.contains(&cleaned) {
                extensions.push(cleaned);
            }
        }
        if extensions.len() > MAX_EXTENSIONS_PER_PLUGIN {
            bail!(
                "syntax plugin '{}' defines {} extensions (max {})",
                trimmed_id,
                extensions.len(),
                MAX_EXTENSIONS_PER_PLUGIN
            );
        }

        let indent_style = self.indent_style.unwrap_or(IndentStyle::Tabs);
        let indent_spaces = match self.indent_spaces {
            Some(spaces) if (MIN_INDENT_SPACES..=MAX_INDENT_SPACES).contains(&spaces) => spaces,
            Some(spaces) => bail!(
                "syntax plugin '{}' indent_spaces ({}) must be between {} and {}",
                trimmed_id,
                spaces,
                MIN_INDENT_SPACES,
                MAX_INDENT_SPACES
            ),
            None => DEFAULT_INDENT_SPACES,
        };

        let normalized_id = trimmed_id.to_ascii_lowercase();
        Ok(RegexSyntaxModule {
            icon_name: normalized_id.clone(),
            id: normalized_id,
            name: trimmed_name.to_owned(),
            extensions,
            indent_style,
            indent_spaces,
            auto_close_tags: self.auto_close_tags,
            line_comments,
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
        .filter_map(|entry| {
            let entry = entry.ok()?;
            // Skip symlinks and subdirectories before opening to avoid TOCTOU / UNC leaks.
            entry.file_type().ok()?.is_file().then(|| entry.path())
        })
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

