mod builtins;
mod plugin_loader;
mod registry;

use std::ops::Range;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

pub use builtins::register_builtin_syntaxes;
pub use plugin_loader::{PluginSyntaxManifest, SyntaxRuleSpec, load_plugins_from_dir};
pub use registry::{SyntaxInfo, SyntaxRegistry};

/// Compiled regex DFA size cap (2 MiB) to keep untrusted user syntax plugins bounded.
const MAX_COMPILED_REGEX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    Plain,
    Keyword,
    TypeName,
    Function,
    String,
    Number,
    Comment,
    Operator,
    Attribute,
    Heading,
    Constant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightSpan {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

/// Trait implemented by both built-in language modules and dynamically loaded syntax plugins.
pub trait SyntaxModule: Send + Sync {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    fn extensions(&self) -> &[String];
    fn is_external_plugin(&self) -> bool {
        false
    }

    /// Highlights a single LF-normalized line and returns `(spans, next_in_block_comment)`.
    fn highlight_line(&self, line: &str, in_block_comment: bool) -> (Vec<HighlightSpan>, bool);
}

#[derive(Debug, Clone)]
pub struct CompiledRule {
    pub regex: Regex,
    pub kind: TokenKind,
    pub line_start_only: bool,
}

impl CompiledRule {
    pub fn compile(pattern: &str, kind: TokenKind) -> anyhow::Result<Self> {
        let (line_start_only, body) = if let Some(stripped) = pattern.strip_prefix('^') {
            (true, stripped)
        } else {
            (false, pattern)
        };
        let anchored = format!(r"\A(?:{})", body);
        let regex = RegexBuilder::new(&anchored)
            .size_limit(MAX_COMPILED_REGEX_BYTES)
            .dfa_size_limit(MAX_COMPILED_REGEX_BYTES)
            .build()?;
        Ok(Self {
            regex,
            kind,
            line_start_only,
        })
    }
}

#[derive(Debug, Clone)]
pub struct RegexSyntaxModule {
    pub id: String,
    pub name: String,
    pub extensions: Vec<String>,
    pub line_comments: Vec<String>,
    pub block_comment: Option<(String, String)>,
    pub rules: Vec<CompiledRule>,
    pub external_plugin: bool,
}

impl RegexSyntaxModule {
    pub fn plain_text() -> Self {
        Self {
            id: "plain".to_owned(),
            name: "Plain Text".to_owned(),
            extensions: vec!["txt".to_owned(), "text".to_owned(), "log".to_owned()],
            line_comments: Vec::new(),
            block_comment: None,
            rules: Vec::new(),
            external_plugin: false,
        }
    }
}

impl SyntaxModule for RegexSyntaxModule {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn extensions(&self) -> &[String] {
        &self.extensions
    }

    fn is_external_plugin(&self) -> bool {
        self.external_plugin
    }

    fn highlight_line(&self, line: &str, mut in_block_comment: bool) -> (Vec<HighlightSpan>, bool) {
        if line.is_empty() {
            return (Vec::new(), in_block_comment);
        }
        if self.rules.is_empty() && self.line_comments.is_empty() && self.block_comment.is_none() {
            return (
                vec![HighlightSpan {
                    range: 0..line.len(),
                    kind: TokenKind::Plain,
                }],
                false,
            );
        }

        let mut spans: Vec<HighlightSpan> = Vec::new();
        let mut pos = 0usize;

        while pos < line.len() {
            let rest = &line[pos..];

            if in_block_comment {
                if let Some((_, ref end_delim)) = self.block_comment
                    && let Some(rel_end) = rest.find(end_delim.as_str())
                {
                    let end_pos = pos + rel_end + end_delim.len();
                    push_coalesced(&mut spans, pos..end_pos, TokenKind::Comment);
                    pos = end_pos;
                    in_block_comment = false;
                    continue;
                }
                push_coalesced(&mut spans, pos..line.len(), TokenKind::Comment);
                break;
            }

            if let Some((ref start_delim, ref end_delim)) = self.block_comment
                && !start_delim.is_empty()
                && rest.starts_with(start_delim.as_str())
            {
                let after_open = pos + start_delim.len();
                if let Some(rel_close) = line[after_open..].find(end_delim.as_str()) {
                    let end_pos = after_open + rel_close + end_delim.len();
                    push_coalesced(&mut spans, pos..end_pos, TokenKind::Comment);
                    pos = end_pos;
                } else {
                    push_coalesced(&mut spans, pos..line.len(), TokenKind::Comment);
                    in_block_comment = true;
                    break;
                }
                continue;
            }

            if self
                .line_comments
                .iter()
                .any(|prefix| !prefix.is_empty() && rest.starts_with(prefix.as_str()))
            {
                push_coalesced(&mut spans, pos..line.len(), TokenKind::Comment);
                break;
            }

            let mut matched_rule: Option<(usize, TokenKind)> = None;
            for rule in &self.rules {
                if rule.line_start_only && pos != 0 {
                    continue;
                }
                if let Some(m) = rule.regex.find(rest)
                    && m.start() == 0
                    && m.end() > 0
                {
                    matched_rule = Some((m.end(), rule.kind));
                    break;
                }
            }

            if let Some((len, kind)) = matched_rule {
                push_coalesced(&mut spans, pos..(pos + len), kind);
                pos += len;
                continue;
            }

            // Consume an entire identifier run when no rule matched at its start so keywords
            // never match mid-identifier (e.g. `if` inside `notify`).
            let first_ch = rest.chars().next().expect("pos < line.len()");
            let step = if first_ch.is_alphanumeric() || first_ch == '_' {
                rest.chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .map(char::len_utf8)
                    .sum::<usize>()
                    .max(first_ch.len_utf8())
            } else {
                first_ch.len_utf8()
            };

            push_coalesced(&mut spans, pos..(pos + step), TokenKind::Plain);
            pos += step;
        }

        (spans, in_block_comment)
    }
}

fn push_coalesced(spans: &mut Vec<HighlightSpan>, range: Range<usize>, kind: TokenKind) {
    if range.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.kind == kind
        && last.range.end == range.start
    {
        last.range.end = range.end;
        return;
    }
    spans.push(HighlightSpan { range, kind });
}

