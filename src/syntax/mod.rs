mod plugin_loader;
mod registry;

use std::ops::Range;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::editor::{DEFAULT_INDENT_SPACES, IndentStyle};

pub use plugin_loader::{PluginSyntaxManifest, SyntaxRuleSpec, load_plugins_from_dir};
pub use registry::{FileTypeFilter, SyntaxFileTypeGroup, SyntaxInfo, SyntaxRegistry};

/// Compiled regex DFA size cap (256 KiB) to keep untrusted user syntax plugins bounded.
const MAX_COMPILED_REGEX_BYTES: usize = 256 * 1024;
/// Lines longer than 8 KiB skip per-token regex scanning to prevent quadratic UI stalls.
const MAX_HIGHLIGHT_LINE_BYTES: usize = 8 * 1024;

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
    /// Filename stem (without `.ico`) used to look up this syntax's icon under `plugins/icons/`.
    /// Defaults to the syntax `id` and is populated from the `.toml` filename for external plugins.
    fn icon_name(&self) -> &str {
        self.id()
    }
    fn extensions(&self) -> &[String];
    fn default_indent_style(&self) -> IndentStyle {
        IndentStyle::Tabs
    }
    fn default_indent_spaces(&self) -> usize {
        DEFAULT_INDENT_SPACES
    }
    fn auto_close_tags(&self) -> bool {
        false
    }
    fn is_external_plugin(&self) -> bool {
        false
    }

    /// Highlights a single LF-normalized line and returns `(spans, next_in_block_comment)`.
    fn highlight_line(&self, line: &str, in_block_comment: bool) -> (Vec<HighlightSpan>, bool);

    fn has_block_comment(&self) -> bool {
        true
    }

    /// Advances multiline block-comment state without allocating token spans when possible.
    fn advance_block_comment_state(&self, line: &str, in_block_comment: bool) -> bool {
        self.highlight_line(line, in_block_comment).1
    }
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
        // Line-start rules stay anchored with `\A` (evaluated only at byte 0).
        // General rules stay unanchored so `highlight_line` can cache each rule's next
        // match across the whole line via `find_at`, avoiding O(L^2 * R) stalls.
        let compiled_pattern = if line_start_only {
            format!(r"\A(?:{})", body)
        } else {
            format!(r"(?:{})", body)
        };
        let regex = RegexBuilder::new(&compiled_pattern)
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

#[derive(Debug, Clone, Copy)]
enum RuleSearchState {
    Unsearched,
    NextMatch { start: usize, end: usize },
    Exhausted,
}

#[derive(Debug, Clone)]
pub struct RegexSyntaxModule {
    pub id: String,
    pub name: String,
    pub icon_name: String,
    pub extensions: Vec<String>,
    pub indent_style: IndentStyle,
    pub indent_spaces: usize,
    pub auto_close_tags: bool,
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
            icon_name: "plain".to_owned(),
            extensions: vec!["txt".to_owned(), "text".to_owned(), "log".to_owned()],
            indent_style: IndentStyle::Tabs,
            indent_spaces: DEFAULT_INDENT_SPACES,
            auto_close_tags: false,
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

    fn icon_name(&self) -> &str {
        &self.icon_name
    }

    fn extensions(&self) -> &[String] {
        &self.extensions
    }

    fn default_indent_style(&self) -> IndentStyle {
        self.indent_style
    }

    fn default_indent_spaces(&self) -> usize {
        self.indent_spaces
    }

    fn auto_close_tags(&self) -> bool {
        self.auto_close_tags
    }

    fn is_external_plugin(&self) -> bool {
        self.external_plugin
    }

    fn has_block_comment(&self) -> bool {
        self.block_comment.is_some()
    }

    fn advance_block_comment_state(&self, line: &str, in_block_comment: bool) -> bool {
        let Some((ref start_delim, ref end_delim)) = self.block_comment else {
            return false;
        };
        if start_delim.is_empty() || end_delim.is_empty() {
            return false;
        }
        // Fast path: if the relevant delimiter does not appear on this line, state cannot change.
        if in_block_comment {
            if !line.contains(end_delim.as_str()) {
                return true;
            }
        } else if !line.contains(start_delim.as_str()) {
            return false;
        }
        // Span-free O(L) scanner avoids executing all regex rules and allocating Vec<HighlightSpan>
        // when scanning preceding lines for block-comment state.
        scan_block_comment_state_only(
            line,
            in_block_comment,
            start_delim,
            end_delim,
            &self.line_comments,
        )
    }

    fn highlight_line(&self, line: &str, mut in_block_comment: bool) -> (Vec<HighlightSpan>, bool) {
        if line.is_empty() {
            return (Vec::new(), in_block_comment);
        }
        if line.len() > MAX_HIGHLIGHT_LINE_BYTES {
            let next_state = fast_scan_block_comment_only(
                line,
                in_block_comment,
                self.block_comment.as_ref(),
            );
            return (
                vec![HighlightSpan {
                    range: 0..line.len(),
                    kind: if in_block_comment {
                        TokenKind::Comment
                    } else {
                        TokenKind::Plain
                    },
                }],
                next_state,
            );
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
        let mut rule_states = vec![RuleSearchState::Unsearched; self.rules.len()];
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
            for (rule_idx, rule) in self.rules.iter().enumerate() {
                if rule.line_start_only {
                    if pos != 0 {
                        continue;
                    }
                    if let Some(m) = rule.regex.find(line)
                        && m.start() == 0
                        && m.end() > 0
                    {
                        matched_rule = Some((m.end(), rule.kind));
                        break;
                    }
                    continue;
                }

                match rule_states[rule_idx] {
                    RuleSearchState::Exhausted => continue,
                    RuleSearchState::NextMatch { start, .. } if start > pos => continue,
                    RuleSearchState::NextMatch { start, end } if start == pos => {
                        matched_rule = Some((end - start, rule.kind));
                        break;
                    }
                    RuleSearchState::Unsearched | RuleSearchState::NextMatch { .. } => {
                        match rule.regex.find_at(line, pos) {
                            Some(m) if m.end() > m.start() => {
                                rule_states[rule_idx] = RuleSearchState::NextMatch {
                                    start: m.start(),
                                    end: m.end(),
                                };
                                if m.start() == pos {
                                    matched_rule = Some((m.end() - pos, rule.kind));
                                    break;
                                }
                            }
                            _ => {
                                rule_states[rule_idx] = RuleSearchState::Exhausted;
                            }
                        }
                    }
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

/// Span-free O(L) block-comment state scanner that respects line comments and quoted strings
/// without executing regex rules or allocating `HighlightSpan` vectors.
fn scan_block_comment_state_only(
    line: &str,
    mut in_block_comment: bool,
    start_delim: &str,
    end_delim: &str,
    line_comments: &[String],
) -> bool {
    let bytes = line.as_bytes();
    let mut pos = 0usize;
    let mut active_quote: Option<u8> = None;

    while pos < bytes.len() {
        if in_block_comment {
            let Some(rel) = line[pos..].find(end_delim) else {
                return true;
            };
            pos += rel + end_delim.len();
            in_block_comment = false;
            continue;
        }

        if let Some(quote) = active_quote {
            let b = bytes[pos];
            if b == b'\\' && pos + 1 < bytes.len() {
                // Skip escaped character inside string literal.
                pos += 1;
                if let Some(ch) = line[pos..].chars().next() {
                    pos += ch.len_utf8();
                }
                continue;
            }
            if b == quote {
                active_quote = None;
            }
            pos += 1;
            continue;
        }

        if line[pos..].starts_with(start_delim) {
            in_block_comment = true;
            pos += start_delim.len();
            continue;
        }

        if line_comments
            .iter()
            .any(|lc| !lc.is_empty() && line[pos..].starts_with(lc.as_str()))
        {
            // Remainder of line is a line comment, so block-comment state cannot change.
            return false;
        }

        let b = bytes[pos];
        if matches!(b, b'"' | b'\'' | b'`') {
            active_quote = Some(b);
            pos += 1;
            continue;
        }

        if let Some(ch) = line[pos..].chars().next() {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }

    in_block_comment
}

fn fast_scan_block_comment_only(
    line: &str,
    mut in_block_comment: bool,
    block_comment: Option<&(String, String)>,
) -> bool {
    let Some((start_delim, end_delim)) = block_comment else {
        return false;
    };
    if start_delim.is_empty() || end_delim.is_empty() {
        return false;
    }
    let mut pos = 0usize;
    while pos < line.len() {
        if in_block_comment {
            let Some(rel) = line[pos..].find(end_delim.as_str()) else {
                break;
            };
            pos += rel + end_delim.len();
            in_block_comment = false;
        } else {
            let Some(rel) = line[pos..].find(start_delim.as_str()) else {
                break;
            };
            pos += rel + start_delim.len();
            in_block_comment = true;
        }
    }
    in_block_comment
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

