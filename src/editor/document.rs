use std::cell::Cell;
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ropey::Rope;
use serde::{Deserialize, Serialize};

use crate::editor::history::{EditHistory, HistoryEntry};

/// Safety cap on total byte output of a single `replace_all` operation (128 MiB).
const MAX_REPLACE_ALL_OUTPUT_BYTES: usize = 128 * 1024 * 1024;
/// Maximum document byte budget enforced on clipboard pastes (matches `MAX_DOCUMENT_FILE_BYTES`).
pub const MAX_DOCUMENT_BYTES: usize = 50 * 1024 * 1024;
const MAX_FIND_MATCHES: usize = 100_000;
/// Maximum selection byte length eligible for automatic same-text occurrence highlighting.
const MAX_SELECTION_OCCURRENCE_BYTES: usize = 512;
/// Maximum viewport byte window scanned for selection occurrences (guards minified blobs).
const MAX_SELECTION_OCCURRENCE_WINDOW_BYTES: usize = 256 * 1024;
/// Maximum occurrence highlights collected in a single viewport pass.
const MAX_SELECTION_OCCURRENCES_PER_VIEW: usize = 2_048;
/// Maximum byte distance scanned in one direction when locating a matching bracket partner.
const MAX_BRACKET_SCAN_BYTES: usize = 256 * 1024;
/// Maximum byte window scanned backward to inspect an opening markup tag when typing `>`.
const MAX_OPEN_TAG_SCAN_BYTES: usize = 4 * 1024;
/// Maximum byte window scanned in each direction when resolving an unclosed ancestor tag for `</`.
const MAX_TAG_BALANCE_SCAN_BYTES: usize = 16 * 1024;

/// Allowed bounds and default width for space-based indentation.
pub const MIN_INDENT_SPACES: usize = 1;
pub const MAX_INDENT_SPACES: usize = 16;
pub const DEFAULT_INDENT_SPACES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum IndentStyle {
    #[serde(alias = "space")]
    Spaces,
    #[default]
    #[serde(alias = "tab")]
    Tabs,
}

impl IndentStyle {
    pub fn label(self) -> &'static str {
        match self {
            Self::Spaces => "Spaces",
            Self::Tabs => "Tabs",
        }
    }

    /// Returns the literal text inserted for one indentation level.
    pub fn indent_unit(self, spaces: usize) -> String {
        match self {
            Self::Spaces => " ".repeat(spaces.clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES)),
            Self::Tabs => "\t".to_owned(),
        }
    }
}

/// Returns how many spaces are needed from `visual_col` to reach the next tab stop.
pub fn spaces_to_next_tab_stop(visual_col: usize, tab_width: usize) -> usize {
    let step = tab_width.clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES);
    step - (visual_col % step)
}

/// Advances a 0-based visual column across `text`, expanding each `\t` to the next
/// multiple of `tab_width` so tab stops align across lines.
pub fn visual_column_after(text: &str, start_col: usize, tab_width: usize) -> usize {
    let step = tab_width.clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES);
    let mut col = start_col;
    for ch in text.chars() {
        if ch == '\t' {
            col += step - (col % step);
        } else {
            col += 1;
        }
    }
    col
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LineEnding {
    Lf,
    #[default]
    CrLf,
}

impl LineEnding {
    pub fn detect(raw_text: &str) -> Self {
        if raw_text.contains("\r\n") {
            Self::CrLf
        } else if raw_text.contains('\n') {
            Self::Lf
        } else if cfg!(windows) {
            Self::CrLf
        } else {
            Self::Lf
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Lf => Self::CrLf,
            Self::CrLf => Self::Lf,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::CrLf => "CRLF",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
        }
    }
}

/// Normalizes CRLF and lone CR line breaks to LF inside the in-memory Rope so cursor,
/// selection, UTF-16 IME offsets, and line regexes never split a two-byte `\r\n` pair.
/// The original or user-selected `LineEnding` is restored when encoding back to disk.
pub fn normalize_line_endings(raw_text: &str) -> String {
    if !raw_text.contains('\r') {
        return raw_text.to_owned();
    }
    let mut out = String::with_capacity(raw_text.len());
    let bytes = raw_text.as_bytes();
    let mut i = 0;
    let mut chunk_start = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            out.push_str(&raw_text[chunk_start..i]);
            out.push('\n');
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
            chunk_start = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&raw_text[chunk_start..]);
    out
}

fn count_words_str(text: &str) -> usize {
    let mut count = 0usize;
    let mut in_word = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            in_word = false;
        } else if !in_word {
            in_word = true;
            count += 1;
        }
    }
    count
}

/// Pre-normalized text, Rope buffer, and word count prepared on a background thread
/// so attaching a loaded file on the UI thread is O(1).
#[derive(Debug, Clone)]
pub struct PreparedDocumentContent {
    pub line_ending: LineEnding,
    pub rope: Rope,
    pub word_count: usize,
}

impl PreparedDocumentContent {
    pub fn from_raw_text(raw_text: &str) -> Self {
        let line_ending = LineEnding::detect(raw_text);
        let normalized = normalize_line_endings(raw_text);
        let word_count = count_words_str(&normalized);
        let rope = Rope::from_str(&normalized);
        Self {
            line_ending,
            rope,
            word_count,
        }
    }
}

/// Returns `true` when `title` matches the auto-generated `"Untitled <N>"` naming scheme.
pub fn is_default_untitled_title(title: &str) -> bool {
    title
        .strip_prefix("Untitled ")
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

/// Finds the lowest positive untitled number (starting at 1) whose `"Untitled <N>"`
/// title does not already exist among open `documents`.
pub fn next_available_untitled_number(documents: &[Document]) -> usize {
    let mut used = HashSet::with_capacity(documents.len());
    for doc in documents {
        if let Some(num) = parse_untitled_number(&doc.display_title()) {
            used.insert(num);
        }
    }
    let mut candidate = 1usize;
    while used.contains(&candidate) {
        candidate = candidate.saturating_add(1);
    }
    candidate
}

fn parse_untitled_number(title: &str) -> Option<usize> {
    let mut chars = title.chars();
    for expected in "untitled ".chars() {
        if !chars.next()?.eq_ignore_ascii_case(&expected) {
            return None;
        }
    }
    let rest = chars.as_str();
    if rest.is_empty() || rest.starts_with('0') || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<usize>().ok().filter(|&n| n >= 1)
}

fn matching_closing_bracket(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}

fn matching_opening_bracket(close: char) -> Option<char> {
    match close {
        ')' => Some('('),
        ']' => Some('['),
        '}' => Some('{'),
        _ => None,
    }
}

/// Returns `true` when an opening bracket typed immediately before `next_char`
/// should automatically insert its closing counterpart.
fn should_auto_close_before(next_char: Option<char>) -> bool {
    match next_char {
        None => true,
        Some(ch) => {
            ch.is_whitespace() || matches!(ch, ')' | ']' | '}' | ',' | ';' | ':' | '.' | '"' | '\'')
        }
    }
}

fn is_tag_name_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_tag_name_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':' | b'.')
}

/// HTML5 void elements that never take a separate closing tag.
fn is_html_void_tag(tag_name: &str) -> bool {
    matches!(
        tag_name.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn tag_names_match(a: &str, b: &str, case_insensitive: bool) -> bool {
    if case_insensitive {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// Scans `prefix` (ending immediately before a newly typed `>` or existing `>`) and returns
/// the opening tag name when the cursor sits at the end of a non-self-closing start tag
/// (such as `<div` or `<div class="a > b"`). Ignores comments, closing tags, declarations,
/// processing instructions, unclosed attribute quotes, and self-closing tags ending in `/`.
fn extract_unclosed_opening_tag_before(prefix: &str) -> Option<&str> {
    let bytes = prefix.as_bytes();
    let mut i = 0usize;
    let mut in_comment = false;
    let mut open_tag_start: Option<usize> = None;
    let mut quote: Option<u8> = None;

    while i < bytes.len() {
        if in_comment {
            if bytes[i..].starts_with(b"-->") {
                in_comment = false;
                i += 3;
            } else {
                i += 1;
            }
            continue;
        }
        if let Some(q) = quote {
            if bytes[i] == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if open_tag_start.is_none() && bytes[i..].starts_with(b"<!--") {
            in_comment = true;
            i += 4;
            continue;
        }
        match bytes[i] {
            b'<' => {
                // Only treat `<` as a markup tag start when followed by a valid tag/directive
                // opener so comparisons like `a < b` never open a fake tag context.
                let next = bytes.get(i + 1).copied();
                if next.is_some_and(|b| is_tag_name_start(b) || matches!(b, b'/' | b'!' | b'?')) {
                    open_tag_start = Some(i);
                }
                i += 1;
            }
            b'>' => {
                open_tag_start = None;
                i += 1;
            }
            b'"' | b'\'' if open_tag_start.is_some() => {
                quote = Some(bytes[i]);
                i += 1;
            }
            _ => i += 1,
        }
    }

    if in_comment || quote.is_some() {
        return None;
    }

    let start = open_tag_start?;
    let inner = &prefix[start + 1..];
    let inner_bytes = inner.as_bytes();
    let first = *inner_bytes.first()?;
    if !is_tag_name_start(first) {
        return None;
    }
    let name_len = inner_bytes
        .iter()
        .take_while(|&&b| is_tag_name_char(b))
        .count();
    let tag_name = &inner[..name_len];
    let rest = &inner[name_len..];

    if !rest.is_empty() && !rest.as_bytes()[0].is_ascii_whitespace() {
        return None;
    }
    // Since `quote` is `None`, a trailing `/` outside quotes denotes a self-closing tag.
    if rest.trim_end().ends_with('/') {
        return None;
    }

    Some(tag_name)
}

/// Returns `true` when `suffix` starts directly with `</tag_name>` (allowing optional ASCII
/// whitespace before `>`).
fn starts_with_closing_tag(suffix: &str, tag_name: &str, case_insensitive: bool) -> bool {
    let Some(after_slash) = suffix.strip_prefix("</") else {
        return false;
    };
    let bytes = after_slash.as_bytes();
    if bytes.len() < tag_name.len() + 1 {
        return false;
    }
    let candidate_len = bytes
        .iter()
        .take_while(|&&b| is_tag_name_char(b))
        .count();
    if candidate_len != tag_name.len() {
        return false;
    }
    if !tag_names_match(&after_slash[..candidate_len], tag_name, case_insensitive) {
        return false;
    }
    let rest = after_slash[candidate_len..].trim_start_matches(|c: char| c.is_ascii_whitespace());
    rest.starts_with('>')
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ScannedTag<'a> {
    Opening(&'a str),
    Closing(&'a str),
}

/// Scans complete HTML/XML opening and closing tags in `text`, skipping comments,
/// declarations, processing instructions, self-closing tags, and optional HTML5 void tags.
/// Returns `(tags, ends_in_comment)`.
fn scan_complete_tags<'a>(text: &'a str, skip_html_void_tags: bool) -> (Vec<ScannedTag<'a>>, bool) {
    let bytes = text.as_bytes();
    let mut tags = Vec::new();
    let mut i = 0usize;
    let mut in_comment = false;

    while i < bytes.len() {
        if in_comment {
            if bytes[i..].starts_with(b"-->") {
                in_comment = false;
                i += 3;
            } else {
                i += 1;
            }
            continue;
        }
        if bytes[i..].starts_with(b"<!--") {
            in_comment = true;
            i += 4;
            continue;
        }
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }

        let Some(&next_b) = bytes.get(i + 1) else {
            break;
        };
        if !(is_tag_name_start(next_b) || next_b == b'/') {
            i += 1;
            continue;
        }

        // Scan forward to the matching unquoted `>` for this tag.
        let mut j = i + 1;
        let mut quote: Option<u8> = None;
        let mut found_end = None;
        while j < bytes.len() {
            if let Some(q) = quote {
                if bytes[j] == q {
                    quote = None;
                }
            } else if matches!(bytes[j], b'"' | b'\'') {
                quote = Some(bytes[j]);
            } else if bytes[j] == b'>' {
                found_end = Some(j);
                break;
            } else if bytes[j] == b'<' {
                // Unterminated `<` followed by another `<`; abort this candidate cleanly.
                break;
            }
            j += 1;
        }

        let Some(end_idx) = found_end else {
            i += 1;
            continue;
        };

        let inner = &text[i + 1..end_idx];
        if let Some(close_rest) = inner.strip_prefix('/') {
            let close_bytes = close_rest.as_bytes();
            if close_bytes.first().copied().is_some_and(is_tag_name_start) {
                let len = close_bytes
                    .iter()
                    .take_while(|&&b| is_tag_name_char(b))
                    .count();
                let tail = &close_rest[len..];
                if tail.trim().is_empty() {
                    tags.push(ScannedTag::Closing(&close_rest[..len]));
                }
            }
        } else {
            let open_bytes = inner.as_bytes();
            let len = open_bytes
                .iter()
                .take_while(|&&b| is_tag_name_char(b))
                .count();
            let name = &inner[..len];
            let rest = &inner[len..];
            let valid_sep = rest.is_empty() || rest.as_bytes()[0].is_ascii_whitespace();
            let self_closing = rest.trim_end().ends_with('/');
            if valid_sep && !self_closing && !(skip_html_void_tags && is_html_void_tag(name)) {
                tags.push(ScannedTag::Opening(name));
            }
        }

        i = end_idx + 1;
    }

    (tags, in_comment)
}

#[derive(Debug, Clone)]
pub struct Document {
    pub id: String,
    pub title: String,
    pub file_path: Option<PathBuf>,
    pub syntax_id: String,
    pub line_ending: LineEnding,
    pub indent_style: IndentStyle,
    pub indent_spaces: usize,
    pub indent_customized: bool,
    pub disk_fingerprint: Option<(u64, Option<SystemTime>)>,
    rope: Rope,
    anchor: usize,
    head: usize,
    preferred_column: Option<usize>,
    pub marked_range: Option<Range<usize>>,
    pub scroll_offset_lines: f32,
    pub scroll_offset_x: f32,
    revision: u64,
    content_id: u64,
    next_content_id: u64,
    saved_content_id: u64,
    saved_line_ending: LineEnding,
    autosaved_revision: u64,
    last_direct_save_failed_revision: Option<u64>,
    snapshot_revision: Option<u64>,
    cached_word_count: Cell<Option<(u64, usize)>>,
    history: EditHistory,
    is_loading: bool,
    load_generation: u64,
    pending_cursor_offset: usize,
    pending_has_unsaved_buffer: bool,
}

impl Document {
    pub fn new_untitled(id: impl Into<String>, untitled_index: usize) -> Self {
        let default_line_ending = LineEnding::default();
        Self {
            id: id.into(),
            title: format!("Untitled {}", untitled_index),
            file_path: None,
            syntax_id: "plain".to_owned(),
            line_ending: default_line_ending,
            indent_style: IndentStyle::default(),
            indent_spaces: DEFAULT_INDENT_SPACES,
            indent_customized: false,
            disk_fingerprint: None,
            rope: Rope::new(),
            anchor: 0,
            head: 0,
            preferred_column: None,
            marked_range: None,
            scroll_offset_lines: 0.0,
            scroll_offset_x: 0.0,
            revision: 0,
            content_id: 0,
            next_content_id: 0,
            saved_content_id: 0,
            saved_line_ending: default_line_ending,
            autosaved_revision: 0,
            last_direct_save_failed_revision: None,
            snapshot_revision: None,
            cached_word_count: Cell::new(Some((0, 0))),
            history: EditHistory::default(),
            is_loading: false,
            load_generation: 0,
            pending_cursor_offset: 0,
            pending_has_unsaved_buffer: false,
        }
    }

    /// Creates a lightweight placeholder document whose text will be populated asynchronously
    /// from disk or crash-recovery buffers off the UI thread.
    #[allow(clippy::too_many_arguments)]
    pub fn new_loading(
        id: impl Into<String>,
        title: impl Into<String>,
        file_path: Option<PathBuf>,
        syntax_id: impl Into<String>,
        line_ending: LineEnding,
        disk_fingerprint: Option<(u64, Option<SystemTime>)>,
        pending_cursor_offset: usize,
        pending_has_unsaved_buffer: bool,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            file_path,
            syntax_id: syntax_id.into(),
            line_ending,
            indent_style: IndentStyle::default(),
            indent_spaces: DEFAULT_INDENT_SPACES,
            indent_customized: false,
            disk_fingerprint,
            rope: Rope::new(),
            anchor: 0,
            head: 0,
            preferred_column: None,
            marked_range: None,
            scroll_offset_lines: 0.0,
            scroll_offset_x: 0.0,
            revision: 0,
            content_id: 0,
            next_content_id: 0,
            saved_content_id: 0,
            saved_line_ending: line_ending,
            autosaved_revision: 0,
            last_direct_save_failed_revision: None,
            snapshot_revision: None,
            cached_word_count: Cell::new(Some((0, 0))),
            history: EditHistory::default(),
            is_loading: true,
            load_generation: 1,
            pending_cursor_offset,
            pending_has_unsaved_buffer,
        }
    }

    pub fn from_raw_text(
        id: impl Into<String>,
        title: impl Into<String>,
        file_path: Option<PathBuf>,
        raw_text: &str,
        syntax_id: impl Into<String>,
    ) -> Self {
        let prepared = PreparedDocumentContent::from_raw_text(raw_text);
        Self::from_prepared(id, title, file_path, prepared, syntax_id)
    }

    pub fn from_prepared(
        id: impl Into<String>,
        title: impl Into<String>,
        file_path: Option<PathBuf>,
        prepared: PreparedDocumentContent,
        syntax_id: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            file_path,
            syntax_id: syntax_id.into(),
            line_ending: prepared.line_ending,
            indent_style: IndentStyle::default(),
            indent_spaces: DEFAULT_INDENT_SPACES,
            indent_customized: false,
            disk_fingerprint: None,
            rope: prepared.rope,
            anchor: 0,
            head: 0,
            preferred_column: None,
            marked_range: None,
            scroll_offset_lines: 0.0,
            scroll_offset_x: 0.0,
            revision: 0,
            content_id: 0,
            next_content_id: 0,
            saved_content_id: 0,
            saved_line_ending: prepared.line_ending,
            autosaved_revision: 0,
            last_direct_save_failed_revision: None,
            snapshot_revision: None,
            cached_word_count: Cell::new(Some((0, prepared.word_count))),
            history: EditHistory::default(),
            is_loading: false,
            load_generation: 0,
            pending_cursor_offset: 0,
            pending_has_unsaved_buffer: false,
        }
    }

    pub fn is_loading(&self) -> bool {
        self.is_loading
    }

    pub fn load_generation(&self) -> u64 {
        self.load_generation
    }

    pub fn pending_cursor_offset(&self) -> usize {
        self.pending_cursor_offset
    }

    pub fn pending_has_unsaved_buffer(&self) -> bool {
        self.pending_has_unsaved_buffer
    }

    /// Marks an existing document as loading (e.g., before an async reload from disk)
    /// and returns a new generation token so stale background results are ignored.
    pub fn begin_loading(&mut self) -> u64 {
        self.load_generation = self.load_generation.wrapping_add(1);
        self.is_loading = true;
        self.pending_cursor_offset = self.head;
        self.pending_has_unsaved_buffer = self.file_path.is_none() || self.is_dirty();
        self.marked_range = None;
        self.load_generation
    }

    /// Re-enables a document after a failed async reload while keeping its prior content intact.
    pub fn cancel_loading(&mut self) {
        self.is_loading = false;
        self.load_generation = self.load_generation.wrapping_add(1);
        self.pending_cursor_offset = 0;
        self.pending_has_unsaved_buffer = false;
    }

    /// Populates a placeholder document with content prepared off the UI thread and clears
    /// its loading flag.
    pub fn finish_loading_prepared(
        &mut self,
        prepared: PreparedDocumentContent,
        line_ending_override: Option<LineEnding>,
        disk_fingerprint: Option<(u64, Option<SystemTime>)>,
        cursor_offset: usize,
        is_recovered_dirty: bool,
    ) {
        self.line_ending = line_ending_override.unwrap_or(prepared.line_ending);
        self.rope = prepared.rope;
        self.disk_fingerprint = disk_fingerprint;
        self.marked_range = None;
        self.preferred_column = None;
        let clamped_cursor = self.clamp_to_char_boundary(cursor_offset);
        self.anchor = clamped_cursor;
        self.head = clamped_cursor;
        self.scroll_offset_lines = 0.0;
        self.scroll_offset_x = 0.0;
        self.revision = self.revision.wrapping_add(1);
        self.next_content_id = self.next_content_id.wrapping_add(1);
        self.content_id = self.next_content_id;
        self.saved_line_ending = self.line_ending;
        self.last_direct_save_failed_revision = None;
        self.snapshot_revision = None;
        self.history.clear();
        self.is_loading = false;
        self.pending_cursor_offset = 0;
        self.pending_has_unsaved_buffer = false;
        if is_recovered_dirty {
            self.saved_content_id = self.content_id.wrapping_sub(1);
            self.autosaved_revision = self.revision;
        } else {
            self.mark_saved();
        }
        self.cached_word_count
            .set(Some((self.revision, prepared.word_count)));
    }

    pub fn display_title(&self) -> String {
        if let Some(path) = &self.file_path
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
        {
            return name.to_owned();
        }
        self.title.clone()
    }

    pub fn is_untitled(&self) -> bool {
        self.file_path.is_none()
    }

    /// Renames an untitled tab. Refuses file-backed documents and empty/whitespace-only names.
    pub fn rename_untitled(&mut self, new_title: &str) -> bool {
        if self.file_path.is_some() {
            return false;
        }
        let cleaned: String = new_title
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.title = trimmed.chars().take(120).collect();
        true
    }

    pub fn set_file_path(&mut self, path: PathBuf, detected_syntax: Option<String>) {
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            self.title = name.to_owned();
        }
        if let Some(syntax) = detected_syntax {
            self.syntax_id = syntax;
        }
        self.file_path = Some(path);
    }

    /// Replaces the document text with freshly loaded content from disk, preserving
    /// tab identity and indentation settings while clamping cursor and scroll bounds safely.
    pub fn reload_from_raw_text(
        &mut self,
        raw_text: &str,
        disk_fingerprint: Option<(u64, Option<SystemTime>)>,
    ) {
        let prepared = PreparedDocumentContent::from_raw_text(raw_text);
        self.finish_reload_prepared(prepared, disk_fingerprint);
    }

    /// Replaces the document text with pre-normalized content prepared off the UI thread,
    /// preserving tab identity, indentation, and clamped cursor/scroll state.
    pub fn finish_reload_prepared(
        &mut self,
        prepared: PreparedDocumentContent,
        disk_fingerprint: Option<(u64, Option<SystemTime>)>,
    ) {
        self.line_ending = prepared.line_ending;
        self.rope = prepared.rope;
        self.disk_fingerprint = disk_fingerprint;
        self.marked_range = None;
        self.preferred_column = None;
        let target_cursor = if self.is_loading {
            self.pending_cursor_offset
        } else {
            self.head
        };
        let clamped_cursor = self.clamp_to_char_boundary(target_cursor);
        self.anchor = clamped_cursor;
        self.head = clamped_cursor;
        let max_scroll = self.line_count().saturating_sub(1) as f32;
        self.scroll_offset_lines = self.scroll_offset_lines.clamp(0.0, max_scroll);
        self.scroll_offset_x = 0.0;
        self.revision = self.revision.wrapping_add(1);
        self.next_content_id = self.next_content_id.wrapping_add(1);
        self.content_id = self.next_content_id;
        self.saved_content_id = self.content_id;
        self.saved_line_ending = self.line_ending;
        self.autosaved_revision = self.revision;
        self.last_direct_save_failed_revision = None;
        self.snapshot_revision = None;
        self.cached_word_count
            .set(Some((self.revision, prepared.word_count)));
        self.history.clear();
        self.is_loading = false;
        self.pending_cursor_offset = 0;
        self.pending_has_unsaved_buffer = false;
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    pub fn encoded_for_disk(&self) -> String {
        match self.line_ending {
            LineEnding::Lf => self.rope.to_string(),
            LineEnding::CrLf => {
                let mut out = String::with_capacity(
                    self.rope.len_bytes().saturating_add(self.rope.len_lines()),
                );
                for chunk in self.rope.chunks() {
                    let mut rest = chunk;
                    while let Some(nl_idx) = rest.find('\n') {
                        out.push_str(&rest[..nl_idx]);
                        out.push_str("\r\n");
                        rest = &rest[nl_idx + 1..];
                    }
                    out.push_str(rest);
                }
                out
            }
        }
    }

    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn len_utf16(&self) -> usize {
        self.rope.len_utf16_cu()
    }

    pub fn word_count(&self) -> usize {
        if let Some((rev, count)) = self.cached_word_count.get()
            && rev == self.revision
        {
            return count;
        }
        let mut count = 0usize;
        let mut in_word = false;
        for ch in self.rope.chars() {
            if ch.is_whitespace() {
                in_word = false;
            } else if !in_word {
                in_word = true;
                count += 1;
            }
        }
        self.cached_word_count.set(Some((self.revision, count)));
        count
    }

    pub fn selected_char_count(&self) -> usize {
        if !self.has_selection() {
            return 0;
        }
        let sel = self.selected_range();
        let start_char = self.rope.byte_to_char(sel.start);
        let end_char = self.rope.byte_to_char(sel.end);
        end_char.saturating_sub(start_char)
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.rope.len_bytes() == 0
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.content_id != self.saved_content_id || self.line_ending != self.saved_line_ending
    }

    /// Returns `true` when closing this tab could lose unsaved work:
    /// - unsaved tabs that contain text or were given a custom tab name, or
    /// - file-backed tabs with unsaved modifications.
    pub fn needs_close_confirmation(&self) -> bool {
        if self.is_loading {
            return self.pending_has_unsaved_buffer
                || (self.is_untitled() && !is_default_untitled_title(&self.title));
        }
        if self.is_untitled() {
            !self.is_empty() || !is_default_untitled_title(&self.title)
        } else {
            self.is_dirty()
        }
    }

    pub fn toggle_line_ending(&mut self) {
        self.line_ending = self.line_ending.toggled();
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn clamped_indent_spaces(&self) -> usize {
        self.indent_spaces.clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES)
    }

    pub fn apply_indent_config(&mut self, style: IndentStyle, spaces: usize) {
        self.indent_style = style;
        self.indent_spaces = spaces.clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES);
    }

    pub fn indent_status_label(&self) -> String {
        match self.indent_style {
            IndentStyle::Tabs => "Tabs".to_owned(),
            IndentStyle::Spaces => format!("Spaces: {}", self.clamped_indent_spaces()),
        }
    }

    pub fn needs_autosave(&self) -> bool {
        self.revision != self.autosaved_revision
    }

    /// Returns `true` when this document's clean fallback snapshot on disk is absent or stale.
    pub fn needs_snapshot(&self) -> bool {
        self.snapshot_revision != Some(self.revision)
    }

    pub fn mark_snapshotted(&mut self) {
        self.snapshot_revision = Some(self.revision);
    }

    pub fn mark_saved(&mut self) {
        self.saved_content_id = self.content_id;
        self.saved_line_ending = self.line_ending;
        self.autosaved_revision = self.revision;
        self.last_direct_save_failed_revision = None;
    }

    pub fn mark_autosaved(&mut self) {
        self.autosaved_revision = self.revision;
    }

    /// Returns `true` when direct file autosave has not already failed/blocked at this revision.
    pub fn should_attempt_direct_autosave(&self) -> bool {
        self.last_direct_save_failed_revision != Some(self.revision)
    }

    /// Records that direct disk autosave failed or was blocked at the current revision so
    /// the periodic autosave timer backs off until the user edits or manually saves.
    pub fn mark_direct_save_failed(&mut self) {
        self.last_direct_save_failed_revision = Some(self.revision);
    }

    pub fn mark_dirty_recovered(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.next_content_id = self.next_content_id.wrapping_add(1);
        self.content_id = self.next_content_id;
        self.autosaved_revision = self.revision;
        self.last_direct_save_failed_revision = None;
    }

    pub fn cursor_offset(&self) -> usize {
        self.head
    }

    pub fn anchor_offset(&self) -> usize {
        self.anchor
    }

    pub fn selected_range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn is_selection_reversed(&self) -> bool {
        self.head < self.anchor
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.head
    }

    pub fn selected_text(&self) -> String {
        let range = self.selected_range();
        self.slice_bytes(range)
    }

    pub fn slice_bytes(&self, range: Range<usize>) -> String {
        let start = self.clamp_to_char_boundary(range.start);
        let end = self.clamp_to_char_boundary(range.end).max(start);
        let start_char = self.rope.byte_to_char(start);
        let end_char = self.rope.byte_to_char(end);
        self.rope.slice(start_char..end_char).to_string()
    }

    pub fn line_count(&self) -> usize {
        self.rope.len_lines().max(1)
    }

    pub fn line_byte_range(&self, line_idx: usize) -> Range<usize> {
        if line_idx >= self.rope.len_lines() {
            let end = self.len_bytes();
            return end..end;
        }
        let start = self.rope.line_to_byte(line_idx);
        let slice = self.rope.line(line_idx);
        let mut len = slice.len_bytes();
        if len > 0 && slice.byte(len - 1) == b'\n' {
            len -= 1;
        }
        start..(start + len)
    }

    pub fn line_text(&self, line_idx: usize) -> String {
        if line_idx >= self.rope.len_lines() {
            return String::new();
        }
        let mut s = self.rope.line(line_idx).to_string();
        if s.ends_with('\n') {
            s.pop();
        }
        s
    }

    pub fn byte_to_line_col(&self, byte_offset: usize) -> (usize, usize) {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        let line_idx = self.rope.byte_to_line(clamped);
        let line_start_char = self.rope.line_to_char(line_idx);
        let target_char = self.rope.byte_to_char(clamped);
        (line_idx, target_char.saturating_sub(line_start_char))
    }

    /// Returns 0-based `(line_idx, visual_col)` where `\t` expands to the next tab stop.
    pub fn byte_to_line_visual_col(&self, byte_offset: usize, tab_width: usize) -> (usize, usize) {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        let line_idx = self.rope.byte_to_line(clamped);
        let line_start_char = self.rope.line_to_char(line_idx);
        let target_char = self.rope.byte_to_char(clamped);
        let step = tab_width.clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES);
        let mut col = 0usize;
        for ch in self.rope.slice(line_start_char..target_char).chars() {
            if ch == '\t' {
                col += step - (col % step);
            } else {
                col += 1;
            }
        }
        (line_idx, col)
    }

    /// Returns 1-based `(line, visual_column)` for the status bar, with `\t`
    /// advancing to the next tab stop.
    pub fn cursor_line_col_1based(&self) -> (usize, usize) {
        let (line, col) = self.byte_to_line_visual_col(self.head, self.clamped_indent_spaces());
        (line + 1, col + 1)
    }

    /// Maps a 0-based `(line_idx, target_visual_col)` to the nearest UTF-8 byte offset
    /// on that line, accounting for tab-stop expansion.
    pub fn line_visual_col_to_byte(
        &self,
        line_idx: usize,
        target_visual_col: usize,
        tab_width: usize,
    ) -> usize {
        let clamped_line = line_idx.min(self.line_count().saturating_sub(1));
        let range = self.line_byte_range(clamped_line);
        if clamped_line >= self.rope.len_lines() {
            return range.end;
        }
        let step = tab_width.clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES);

        let mut rel_byte = 0usize;
        let mut col = 0usize;
        for ch in self.rope.line(clamped_line).chars() {
            if ch == '\n' {
                break;
            }
            if col >= target_visual_col {
                return range.start + rel_byte;
            }
            let next_col = if ch == '\t' {
                col + (step - (col % step))
            } else {
                col + 1
            };
            // Snap to whichever side of a tab stop is closer to the target column.
            if next_col > target_visual_col {
                let dist_before = target_visual_col - col;
                let dist_after = next_col - target_visual_col;
                return if dist_before <= dist_after {
                    range.start + rel_byte
                } else {
                    range.start + rel_byte + ch.len_utf8()
                };
            }
            col = next_col;
            rel_byte += ch.len_utf8();
        }
        range.end
    }

    pub fn line_col_to_byte(&self, line_idx: usize, char_col: usize) -> usize {
        let clamped_line = line_idx.min(self.line_count().saturating_sub(1));
        let range = self.line_byte_range(clamped_line);
        let line_start_char = self.rope.byte_to_char(range.start);
        let line_end_char = self.rope.byte_to_char(range.end);
        let max_cols = line_end_char.saturating_sub(line_start_char);
        let target_char = line_start_char + char_col.min(max_cols);
        self.rope.char_to_byte(target_char)
    }

    pub fn clamp_to_char_boundary(&self, byte_offset: usize) -> usize {
        let total = self.rope.len_bytes();
        let pos = byte_offset.min(total);
        if pos == 0 || pos == total {
            return pos;
        }
        let (chunk, chunk_start, _, _) = self.rope.chunk_at_byte(pos);
        let mut local = pos - chunk_start;
        while local > 0 && !chunk.is_char_boundary(local) {
            local -= 1;
        }
        chunk_start + local
    }

    pub fn utf8_to_utf16_offset(&self, byte_offset: usize) -> usize {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        let char_idx = self.rope.byte_to_char(clamped);
        self.rope.char_to_utf16_cu(char_idx)
    }

    pub fn utf16_to_utf8_offset(&self, utf16_offset: usize) -> usize {
        let clamped_cu = utf16_offset.min(self.rope.len_utf16_cu());
        let char_idx = self.rope.utf16_cu_to_char(clamped_cu);
        self.rope.char_to_byte(char_idx)
    }

    pub fn utf8_range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.utf8_to_utf16_offset(range.start)..self.utf8_to_utf16_offset(range.end)
    }

    pub fn utf16_range_to_utf8(&self, range: &Range<usize>) -> Range<usize> {
        let a = self.utf16_to_utf8_offset(range.start);
        let b = self.utf16_to_utf8_offset(range.end);
        a.min(b)..a.max(b)
    }

    pub fn set_cursor(&mut self, byte_offset: usize) {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        self.anchor = clamped;
        self.head = clamped;
        self.preferred_column = None;
    }

    pub fn set_selection(&mut self, anchor: usize, head: usize) {
        self.anchor = self.clamp_to_char_boundary(anchor);
        self.head = self.clamp_to_char_boundary(head);
        self.preferred_column = None;
    }

    pub fn extend_selection_to(&mut self, head: usize) {
        self.head = self.clamp_to_char_boundary(head);
        self.preferred_column = None;
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.head = self.len_bytes();
        self.preferred_column = None;
    }

    fn snapshot(&self) -> HistoryEntry {
        HistoryEntry {
            rope: self.rope.clone(),
            anchor: self.anchor,
            head: self.head,
            content_id: self.content_id,
        }
    }

    fn record_undo_snapshot(&mut self) {
        let snap = self.snapshot();
        self.history.record(snap);
    }

    pub fn undo(&mut self) -> bool {
        let current = self.snapshot();
        if let Some(prev) = self.history.undo(current) {
            self.rope = prev.rope;
            self.anchor = prev.anchor;
            self.head = prev.head;
            self.content_id = prev.content_id;
            self.revision = self.revision.wrapping_add(1);
            self.cached_word_count.set(None);
            self.marked_range = None;
            self.preferred_column = None;
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        let current = self.snapshot();
        if let Some(next) = self.history.redo(current) {
            self.rope = next.rope;
            self.anchor = next.anchor;
            self.head = next.head;
            self.content_id = next.content_id;
            self.revision = self.revision.wrapping_add(1);
            self.cached_word_count.set(None);
            self.marked_range = None;
            self.preferred_column = None;
            true
        } else {
            false
        }
    }

    /// Returns `true` when replacing `range` with `replacement` keeps the document within
    /// `MAX_DOCUMENT_BYTES` (preventing clipboard OOM and crash-recovery truncation).
    pub fn can_accept_replacement(&self, range: Range<usize>, replacement: &str) -> bool {
        let start = self.clamp_to_char_boundary(range.start.min(range.end));
        let end = self.clamp_to_char_boundary(range.start.max(range.end));
        let removed_bytes = end.saturating_sub(start);
        let projected = self
            .len_bytes()
            .saturating_sub(removed_bytes)
            .saturating_add(replacement.len());
        projected <= MAX_DOCUMENT_BYTES
    }

    /// Returns a cloned `Rope` (`O(1)` Arc reference count bump) for lock-free background I/O.
    pub fn clone_rope(&self) -> Rope {
        self.rope.clone()
    }

    /// Returns the first `max_chars` characters of `line_idx` (excluding trailing `\n`) without
    /// allocating or copying the remainder of multi-megabyte minified lines.
    pub fn line_text_prefix(&self, line_idx: usize, max_chars: usize) -> String {
        let range = self.line_byte_range(line_idx);
        if range.is_empty() || max_chars == 0 {
            return String::new();
        }
        let slice = self.rope.byte_slice(range);
        let mut out = String::with_capacity(slice.len_bytes().min(max_chars.saturating_mul(2)));
        for ch in slice.chars().take(max_chars) {
            out.push(ch);
        }
        out
    }

    pub fn replace_byte_range(&mut self, range: Range<usize>, replacement: &str) {
        self.replace_byte_range_internal(range, replacement, true);
    }

    pub fn replace_byte_range_without_history(&mut self, range: Range<usize>, replacement: &str) {
        self.replace_byte_range_internal(range, replacement, false);
    }

    /// Replaces `range` with normalized `replacement` text and sets `marked_range` to the exact
    /// inserted byte range (or `None` when `replacement` is empty). Returns the inserted range.
    pub fn replace_and_mark_byte_range(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        record_history: bool,
    ) -> Range<usize> {
        let start = self.clamp_to_char_boundary(range.start.min(range.end));
        let end = self.clamp_to_char_boundary(range.start.max(range.end));
        let normalized = normalize_line_endings(replacement);
        let inserted_len = normalized.len();

        if start != end || inserted_len > 0 {
            self.replace_byte_range_internal(start..end, &normalized, record_history);
        }

        let inserted_end = start.saturating_add(inserted_len);
        if inserted_len > 0 {
            self.marked_range = Some(start..inserted_end);
        } else {
            self.marked_range = None;
        }
        start..inserted_end
    }

    fn replace_byte_range_internal(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        record_history: bool,
    ) {
        let start = self.clamp_to_char_boundary(range.start);
        let end = self.clamp_to_char_boundary(range.end).max(start);
        let normalized = normalize_line_endings(replacement);

        if start == end && normalized.is_empty() {
            return;
        }

        if record_history {
            self.record_undo_snapshot();
        }

        let start_char = self.rope.byte_to_char(start);
        let end_char = self.rope.byte_to_char(end);

        // Update cached word count incrementally in O(removed + inserted) instead of rescanning
        // the entire document on every keystroke.
        let next_cached_words = if let Some((rev, prev_words)) = self.cached_word_count.get()
            && rev == self.revision
        {
            let left_char = (start_char > 0).then(|| self.rope.char(start_char - 1));
            let right_char =
                (end_char < self.rope.len_chars()).then(|| self.rope.char(end_char));
            let before_window = count_words_in_window(
                left_char,
                self.rope.slice(start_char..end_char).chars(),
                right_char,
            );
            let after_window = count_words_in_window(left_char, normalized.chars(), right_char);
            Some(
                prev_words
                    .saturating_sub(before_window)
                    .saturating_add(after_window),
            )
        } else {
            None
        };

        if start_char < end_char {
            self.rope.remove(start_char..end_char);
        }
        if !normalized.is_empty() {
            self.rope.insert(start_char, &normalized);
        }

        let new_cursor = start + normalized.len();
        self.anchor = new_cursor;
        self.head = new_cursor;
        self.marked_range = None;
        self.preferred_column = None;
        self.next_content_id = self.next_content_id.wrapping_add(1);
        self.content_id = self.next_content_id;
        self.revision = self.revision.wrapping_add(1);
        self.cached_word_count
            .set(next_cached_words.map(|count| (self.revision, count)));
    }

    pub fn insert_text(&mut self, text: &str) {
        let target = self
            .marked_range
            .clone()
            .unwrap_or_else(|| self.selected_range());
        self.replace_byte_range(target, text);
    }

    /// Inserts directly typed keyboard text, applying auto-close for `()`, `[]`, and `{}`
    /// (placing the cursor between the pair so the user can keep typing its contents) and
    /// smart skip-over when typing an already-present closing delimiter.
    pub fn insert_typed_text(&mut self, text: &str) {
        self.insert_typed_text_with_options(text, false);
    }

    /// Inserts directly typed keyboard text with optional HTML/XML tag auto-closing
    /// enabled by the active language's syntax configuration (`auto_close_tags = true`).
    pub fn insert_typed_text_with_options(&mut self, text: &str, auto_close_tags: bool) {
        // Bypass bracket/tag auto-close & skip-over during active IME composition so preedit
        // replacement replaces `marked_range` directly without corrupting IME state.
        if self.marked_range.is_some() {
            self.insert_text(text);
            return;
        }

        let mut chars = text.chars();
        let single_char = match (chars.next(), chars.next()) {
            (Some(ch), None) => Some(ch),
            _ => None,
        };

        if let Some(ch) = single_char {
            if auto_close_tags && !self.has_selection() {
                if ch == '>' && self.try_auto_close_tag_on_gt() {
                    return;
                }
                if ch == '/' && self.try_auto_close_tag_on_slash() {
                    return;
                }
            }

            if let Some(close) = matching_closing_bracket(ch) {
                let sel = self.selected_range();
                if !sel.is_empty() {
                    let selected = self.slice_bytes(sel.clone());
                    let wrapped = format!("{ch}{selected}{close}");
                    let inner_start = sel.start + ch.len_utf8();
                    let inner_end = inner_start + selected.len();
                    self.replace_byte_range(sel, &wrapped);
                    self.set_selection(inner_start, inner_end);
                    return;
                }

                let next_char = self.char_at_byte(sel.end);
                if should_auto_close_before(next_char) {
                    let pair = format!("{ch}{close}");
                    let between = sel.start + ch.len_utf8();
                    self.replace_byte_range(sel, &pair);
                    // Keep cursor between the opening and closing delimiters for continuous typing.
                    self.set_cursor(between);
                    return;
                }
            } else if let Some(open) = matching_opening_bracket(ch)
                && !self.has_selection()
                && self.char_at_byte(self.head) == Some(ch)
                && self.is_bracket_pair_balanced_on_cursor_line(open, ch)
            {
                let next_pos = self.next_char_boundary(self.head);
                self.set_cursor(next_pos);
                return;
            }
        }

        self.insert_text(text);
    }

    /// Returns `true` when HTML5 void elements (`<br>`, `<img>`, `<input>`, etc.) should not
    /// be auto-closed. Disabled for XML documents where every non-self-closing tag needs a closer.
    fn should_skip_html_void_tags(&self) -> bool {
        if self.syntax_id.eq_ignore_ascii_case("xml") {
            return false;
        }
        !self
            .file_path
            .as_deref()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"))
    }

    /// Handles typing `>` at the end of an opening tag (e.g. `<div class="x"|`), inserting
    /// `></tag>` and leaving the cursor between the opening and closing tags.
    fn try_auto_close_tag_on_gt(&mut self) -> bool {
        let cursor = self.head;
        let scan_start = self.clamp_to_char_boundary(cursor.saturating_sub(MAX_OPEN_TAG_SCAN_BYTES));
        let prefix = self.slice_bytes(scan_start..cursor);
        let Some(tag_name) = extract_unclosed_opening_tag_before(&prefix) else {
            return false;
        };

        let skip_void = self.should_skip_html_void_tags();
        if skip_void && is_html_void_tag(tag_name) {
            return false;
        }

        // Avoid duplicating an existing closing tag immediately following the cursor (e.g.
        // when the user deletes `>` in `<div></div>` and re-types `>`).
        let suffix_end = self.clamp_to_char_boundary(
            cursor.saturating_add(tag_name.len().saturating_add(16)),
        );
        let suffix = self.slice_bytes(cursor..suffix_end);
        if starts_with_closing_tag(&suffix, tag_name, skip_void) {
            return false;
        }

        let inserted = format!("></{tag_name}>");
        let after_gt = cursor + 1;
        self.replace_byte_range(cursor..cursor, &inserted);
        self.set_cursor(after_gt);
        true
    }

    /// Handles typing `/` immediately after `<` (`</`), completing the nearest unclosed
    /// ancestor tag (`</tag>`) when no matching closing tag already exists after the cursor.
    fn try_auto_close_tag_on_slash(&mut self) -> bool {
        let cursor = self.head;
        if cursor == 0 || self.char_before_byte(cursor) != Some('<') {
            return false;
        }
        if let Some(next_ch) = self.char_at_byte(cursor)
            && !next_ch.is_whitespace()
            && next_ch != '<'
        {
            return false;
        }

        let skip_void = self.should_skip_html_void_tags();
        let before_end = cursor - 1;
        let before_start =
            self.clamp_to_char_boundary(before_end.saturating_sub(MAX_TAG_BALANCE_SCAN_BYTES));
        let before_slice = self.slice_bytes(before_start..before_end);
        let (before_tags, ends_in_comment) = scan_complete_tags(&before_slice, skip_void);
        if ends_in_comment {
            return false;
        }

        let mut open_stack: Vec<&str> = Vec::new();
        for tag in before_tags {
            match tag {
                ScannedTag::Opening(name) => open_stack.push(name),
                ScannedTag::Closing(name) => {
                    if let Some(pos) = open_stack
                        .iter()
                        .rposition(|open| tag_names_match(open, name, skip_void))
                    {
                        open_stack.truncate(pos);
                    }
                }
            }
        }

        let Some(&target_tag) = open_stack.last() else {
            return false;
        };

        // Do not auto-insert a duplicate closing tag if an unmatched closing tag for the same
        // element already follows the cursor.
        let unclosed_before = open_stack
            .iter()
            .filter(|open| tag_names_match(open, target_tag, skip_void))
            .count();
        let after_end =
            self.clamp_to_char_boundary(cursor.saturating_add(MAX_TAG_BALANCE_SCAN_BYTES));
        let after_slice = self.slice_bytes(cursor..after_end);
        let (after_tags, _) = scan_complete_tags(&after_slice, skip_void);
        let mut nested_opens_after = 0usize;
        let mut unmatched_closes_after = 0usize;
        for tag in after_tags {
            match tag {
                ScannedTag::Opening(name) if tag_names_match(name, target_tag, skip_void) => {
                    nested_opens_after += 1;
                }
                ScannedTag::Closing(name) if tag_names_match(name, target_tag, skip_void) => {
                    if nested_opens_after > 0 {
                        nested_opens_after -= 1;
                    } else {
                        unmatched_closes_after += 1;
                    }
                }
                _ => {}
            }
        }
        if unclosed_before <= unmatched_closes_after {
            return false;
        }

        let inserted = format!("/{target_tag}>");
        self.replace_byte_range(cursor..cursor, &inserted);
        true
    }

    fn char_at_byte(&self, byte_offset: usize) -> Option<char> {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        if clamped >= self.len_bytes() {
            return None;
        }
        let char_idx = self.rope.byte_to_char(clamped);
        Some(self.rope.char(char_idx))
    }

    fn char_before_byte(&self, byte_offset: usize) -> Option<char> {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        if clamped == 0 {
            return None;
        }
        let char_idx = self.rope.byte_to_char(clamped);
        Some(self.rope.char(char_idx - 1))
    }

    /// Returns `true` when the cursor's current line does not have more unclosed opening
    /// brackets than closing brackets, so typing `close` should skip over the existing closer.
    fn is_bracket_pair_balanced_on_cursor_line(&self, open: char, close: char) -> bool {
        let (line_idx, _) = self.byte_to_line_col(self.head);
        let line = self.line_text(line_idx);
        let mut opens = 0usize;
        let mut closes = 0usize;
        for c in line.chars() {
            if c == open {
                opens += 1;
            } else if c == close {
                closes += 1;
            }
        }
        opens <= closes
    }

    pub fn insert_newline_auto_indent(&mut self) {
        self.insert_newline_auto_indent_with_options(false);
    }

    pub fn insert_newline_auto_indent_with_options(&mut self, auto_close_tags: bool) {
        let sel = self.selected_range();
        let (line_idx, _) = self.byte_to_line_col(sel.start);
        let line = self.line_text(line_idx);
        let leading_ws: String = line
            .chars()
            .take_while(|ch| *ch == ' ' || *ch == '\t')
            .collect();

        // When pressing Enter directly between an empty bracket pair like `{|}`, `(|)`, or `[|]`,
        // expand onto an indented inner line with the closing bracket aligned below.
        if sel.is_empty()
            && let (Some(prev), Some(next)) =
                (self.char_before_byte(sel.start), self.char_at_byte(sel.end))
            && matching_closing_bracket(prev) == Some(next)
        {
            let indent_unit = self.indent_style.indent_unit(self.clamped_indent_spaces());
            let inner_prefix = format!("\n{leading_ws}{indent_unit}");
            let cursor_target = sel.start + inner_prefix.len();
            let inserted = format!("{inner_prefix}\n{leading_ws}");
            self.replace_byte_range(sel, &inserted);
            self.set_cursor(cursor_target);
            return;
        }

        // When pressing Enter directly between a matching empty tag pair like `<div>|</div>`,
        // expand onto an indented inner line with the closing tag aligned below.
        if auto_close_tags && sel.is_empty() && self.is_between_matching_tag_pair(sel.start) {
            let indent_unit = self.indent_style.indent_unit(self.clamped_indent_spaces());
            let inner_prefix = format!("\n{leading_ws}{indent_unit}");
            let cursor_target = sel.start + inner_prefix.len();
            let inserted = format!("{inner_prefix}\n{leading_ws}");
            self.replace_byte_range(sel, &inserted);
            self.set_cursor(cursor_target);
            return;
        }

        let inserted = format!("\n{}", leading_ws);
        self.replace_byte_range(sel, &inserted);
    }

    fn is_between_matching_tag_pair(&self, cursor: usize) -> bool {
        if cursor == 0 || self.char_before_byte(cursor) != Some('>') {
            return false;
        }
        let before_gt = cursor - 1;
        let scan_start =
            self.clamp_to_char_boundary(before_gt.saturating_sub(MAX_OPEN_TAG_SCAN_BYTES));
        let prefix = self.slice_bytes(scan_start..before_gt);
        let Some(tag_name) = extract_unclosed_opening_tag_before(&prefix) else {
            return false;
        };
        let suffix_end = self.clamp_to_char_boundary(
            cursor.saturating_add(tag_name.len().saturating_add(16)),
        );
        let suffix = self.slice_bytes(cursor..suffix_end);
        starts_with_closing_tag(&suffix, tag_name, self.should_skip_html_void_tags())
    }

    pub fn indent_selection(&mut self, style: IndentStyle, tab_spaces: usize) {
        let sel = self.selected_range();
        if sel.is_empty() {
            let inserted = match style {
                IndentStyle::Tabs => "\t".to_owned(),
                IndentStyle::Spaces => {
                    let step = tab_spaces.clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES);
                    let (_, visual_col) = self.byte_to_line_visual_col(sel.start, step);
                    " ".repeat(spaces_to_next_tab_stop(visual_col, step))
                }
            };
            self.replace_byte_range(sel, &inserted);
            return;
        }
        let indent_unit = style.indent_unit(tab_spaces);

        let (start_line, _) = self.byte_to_line_col(sel.start);
        let (mut end_line, end_col) = self.byte_to_line_col(sel.end);
        if end_line > start_line && end_col == 0 {
            end_line -= 1;
        }

        self.record_undo_snapshot();
        let mut added_before_start = 0usize;
        let mut total_added = 0usize;

        for line_idx in start_line..=end_line {
            let line_start = self.rope.line_to_byte(line_idx);
            let line_char = self.rope.byte_to_char(line_start);
            self.rope.insert(line_char, &indent_unit);
            if line_idx == start_line && sel.start > line_start {
                added_before_start += indent_unit.len();
            }
            total_added += indent_unit.len();
        }

        self.anchor = sel.start + added_before_start;
        self.head = sel.end + total_added;
        self.marked_range = None;
        self.preferred_column = None;
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn unindent_selection(&mut self, tab_spaces: usize) {
        let step = tab_spaces.clamp(MIN_INDENT_SPACES, MAX_INDENT_SPACES);
        let sel = self.selected_range();
        let (start_line, _) = self.byte_to_line_col(sel.start);
        let (mut end_line, end_col) = self.byte_to_line_col(sel.end);
        if end_line > start_line && end_col == 0 {
            end_line -= 1;
        }

        let mut any_removals = false;
        for line_idx in start_line..=end_line {
            if matches!(self.rope.line(line_idx).chars().next(), Some(' ' | '\t')) {
                any_removals = true;
                break;
            }
        }
        if !any_removals {
            return;
        }

        self.record_undo_snapshot();
        let mut new_start = sel.start;
        let mut new_end = sel.end;

        for line_idx in start_line..=end_line {
            let line_start = self.rope.line_to_byte(line_idx);
            let mut chars = self.rope.line(line_idx).chars();
            let remove_bytes = match chars.next() {
                Some('\t') => 1,
                Some(' ') => {
                    1 + chars
                        .take(step.saturating_sub(1))
                        .take_while(|ch| *ch == ' ')
                        .count()
                }
                _ => 0,
            };

            if remove_bytes > 0 {
                let start_char = self.rope.byte_to_char(line_start);
                let end_char = self.rope.byte_to_char(line_start + remove_bytes);
                self.rope.remove(start_char..end_char);

                if line_idx == start_line {
                    let offset_in_line = new_start.saturating_sub(line_start);
                    new_start = line_start + offset_in_line.saturating_sub(remove_bytes);
                }
                let end_offset = new_end.saturating_sub(line_start);
                new_end = line_start + end_offset.saturating_sub(remove_bytes);
            }
        }

        self.anchor = new_start.min(self.len_bytes());
        self.head = new_end.min(self.len_bytes()).max(self.anchor);
        self.marked_range = None;
        self.preferred_column = None;
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn backspace(&mut self) -> bool {
        if self.has_selection() {
            self.replace_byte_range(self.selected_range(), "");
            return true;
        }
        if self.head == 0 {
            return false;
        }
        let prev = self.previous_char_boundary(self.head);
        // Delete both halves of an empty matching bracket pair (`(|)`, `[|]`, `{|}`) in one step.
        if let (Some(open), Some(close)) =
            (self.char_before_byte(self.head), self.char_at_byte(self.head))
            && matching_closing_bracket(open) == Some(close)
        {
            let next = self.next_char_boundary(self.head);
            self.replace_byte_range(prev..next, "");
            return true;
        }
        self.replace_byte_range(prev..self.head, "");
        true
    }

    /// Deletes backward by one word (`Ctrl+Backspace`):
    /// - If text is selected, deletes the selection.
    /// - At column 0 (right after `\n`), deletes only the newline.
    /// - Otherwise stays on the current line: skips horizontal whitespace, stops at the start
    ///   of the line when only indentation precedes the cursor, or removes the preceding
    ///   contiguous word or punctuation run in a single undoable edit.
    pub fn delete_word_backward(&mut self) -> bool {
        if self.has_selection() {
            self.replace_byte_range(self.selected_range(), "");
            return true;
        }
        if self.head == 0 {
            return false;
        }

        let end = self.clamp_to_char_boundary(self.head);
        let mut char_idx = self.rope.byte_to_char(end);

        if self.rope.char(char_idx - 1) == '\n' {
            let start = self.rope.char_to_byte(char_idx - 1);
            self.replace_byte_range(start..end, "");
            return true;
        }

        let mut skipped_ws = false;
        while char_idx > 0 {
            let ch = self.rope.char(char_idx - 1);
            if ch == '\n' || !is_word_whitespace(ch) {
                break;
            }
            char_idx -= 1;
            skipped_ws = true;
        }

        if skipped_ws && (char_idx == 0 || self.rope.char(char_idx - 1) == '\n') {
            let start = self.rope.char_to_byte(char_idx);
            self.replace_byte_range(start..end, "");
            return true;
        }

        if char_idx > 0 && self.rope.char(char_idx - 1) != '\n' {
            let target_is_word = is_word_char(self.rope.char(char_idx - 1));
            while char_idx > 0 {
                let ch = self.rope.char(char_idx - 1);
                if ch == '\n' || is_word_whitespace(ch) || is_word_char(ch) != target_is_word {
                    break;
                }
                char_idx -= 1;
            }
        }

        let start = self.rope.char_to_byte(char_idx);
        if start == end {
            return false;
        }
        self.replace_byte_range(start..end, "");
        true
    }

    pub fn delete_forward(&mut self) -> bool {
        if self.has_selection() {
            self.replace_byte_range(self.selected_range(), "");
            return true;
        }
        if self.head >= self.len_bytes() {
            return false;
        }
        let next = self.next_char_boundary(self.head);
        self.replace_byte_range(self.head..next, "");
        true
    }

    pub fn duplicate_current_line(&mut self) {
        let (line_idx, col) = self.byte_to_line_col(self.head);
        let range = self.line_byte_range(line_idx);
        let line_content = self.line_text(line_idx);
        let inserted = format!("\n{}", line_content);
        self.replace_byte_range(range.end..range.end, &inserted);
        let new_pos = self.line_col_to_byte(line_idx + 1, col);
        self.set_cursor(new_pos);
    }

    pub fn delete_selected_lines(&mut self) -> bool {
        if self.is_empty() {
            return false;
        }
        let sel = self.selected_range();
        let (start_line, col) = self.byte_to_line_col(sel.start);
        let (mut end_line, end_col) = self.byte_to_line_col(sel.end);
        if end_line > start_line && end_col == 0 {
            end_line -= 1;
        }

        let line_start = self.rope.line_to_byte(start_line);
        let end_range = self.line_byte_range(end_line);
        let remove_range = if end_range.end < self.len_bytes() {
            line_start..(end_range.end + 1)
        } else if start_line > 0 {
            (line_start - 1)..end_range.end
        } else {
            0..self.len_bytes()
        };

        self.replace_byte_range(remove_range, "");
        let target_line = start_line.min(self.line_count().saturating_sub(1));
        let new_pos = self.line_col_to_byte(target_line, col);
        self.set_cursor(new_pos);
        true
    }

    pub fn transform_selection_uppercase(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        let sel = self.selected_range();
        let upper = self.slice_bytes(sel.clone()).to_uppercase();
        let start = sel.start;
        let end = start + upper.len();
        self.replace_byte_range(sel, &upper);
        self.set_selection(start, end);
        true
    }

    pub fn transform_selection_lowercase(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        let sel = self.selected_range();
        let lower = self.slice_bytes(sel.clone()).to_lowercase();
        let start = sel.start;
        let end = start + lower.len();
        self.replace_byte_range(sel, &lower);
        self.set_selection(start, end);
        true
    }

    pub fn sort_selected_lines(&mut self) -> bool {
        let (start_line, end_line) = if self.has_selection() {
            let sel = self.selected_range();
            let (s_line, _) = self.byte_to_line_col(sel.start);
            let (mut e_line, e_col) = self.byte_to_line_col(sel.end);
            if e_line > s_line && e_col == 0 {
                e_line -= 1;
            }
            (s_line, e_line)
        } else {
            let mut last = self.line_count().saturating_sub(1);
            // Exclude the trailing empty sentinel line when the file ends with `\n` so sorting
            // does not move a blank line to the top of the document.
            if last > 0 && self.len_bytes() > 0 && self.rope.byte(self.len_bytes() - 1) == b'\n' {
                last -= 1;
            }
            (0, last)
        };

        if end_line <= start_line {
            return false;
        }

        let mut keyed: Vec<(String, String)> = (start_line..=end_line)
            .map(|idx| {
                let line = self.line_text(idx);
                (line.to_lowercase(), line)
            })
            .collect();
        keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let lines: Vec<String> = keyed.into_iter().map(|(_, line)| line).collect();

        let replace_start = self.line_byte_range(start_line).start;
        let replace_end = self.line_byte_range(end_line).end;
        let joined = lines.join("\n");
        let had_selection = self.has_selection();
        self.replace_byte_range(replace_start..replace_end, &joined);
        if had_selection {
            self.set_selection(replace_start, replace_start + joined.len());
        }
        true
    }

    pub fn trim_trailing_whitespace(&mut self) -> usize {
        let (start_line, end_line) = if self.has_selection() {
            let sel = self.selected_range();
            let (s_line, _) = self.byte_to_line_col(sel.start);
            let (mut e_line, e_col) = self.byte_to_line_col(sel.end);
            if e_line > s_line && e_col == 0 {
                e_line -= 1;
            }
            (s_line, e_line)
        } else {
            let mut last = self.line_count().saturating_sub(1);
            // Skip the trailing empty sentinel line when the document ends with `\n`.
            if last > 0 && self.len_bytes() > 0 && self.rope.byte(self.len_bytes() - 1) == b'\n' {
                last -= 1;
            }
            (0, last)
        };

        let mut trimmed_count = 0usize;
        let mut rebuilt = Vec::with_capacity(end_line - start_line + 1);
        for idx in start_line..=end_line {
            let line = self.line_text(idx);
            let trimmed = line.trim_end_matches([' ', '\t']);
            if trimmed.len() != line.len() {
                trimmed_count += 1;
            }
            rebuilt.push(trimmed.to_owned());
        }

        if trimmed_count == 0 {
            return 0;
        }

        let replace_start = self.line_byte_range(start_line).start;
        let replace_end = self.line_byte_range(end_line).end;
        let joined = rebuilt.join("\n");
        self.replace_byte_range(replace_start..replace_end, &joined);
        trimmed_count
    }

    pub fn previous_char_boundary(&self, byte_offset: usize) -> usize {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        let char_idx = self.rope.byte_to_char(clamped);
        if char_idx == 0 {
            0
        } else {
            self.rope.char_to_byte(char_idx - 1)
        }
    }

    pub fn next_char_boundary(&self, byte_offset: usize) -> usize {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        let char_idx = self.rope.byte_to_char(clamped);
        if char_idx >= self.rope.len_chars() {
            self.len_bytes()
        } else {
            self.rope.char_to_byte(char_idx + 1)
        }
    }

    pub fn previous_word_boundary(&self, byte_offset: usize) -> usize {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        let mut char_idx = self.rope.byte_to_char(clamped);
        while char_idx > 0 && is_word_whitespace(self.rope.char(char_idx - 1)) {
            char_idx -= 1;
        }
        if char_idx == 0 {
            return 0;
        }
        let target_is_word = is_word_char(self.rope.char(char_idx - 1));
        while char_idx > 0 {
            let ch = self.rope.char(char_idx - 1);
            if is_word_whitespace(ch) || is_word_char(ch) != target_is_word {
                break;
            }
            char_idx -= 1;
        }
        self.rope.char_to_byte(char_idx)
    }

    pub fn next_word_boundary(&self, byte_offset: usize) -> usize {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        let total = self.rope.len_chars();
        let mut char_idx = self.rope.byte_to_char(clamped);
        while char_idx < total && is_word_whitespace(self.rope.char(char_idx)) {
            char_idx += 1;
        }
        if char_idx >= total {
            return self.len_bytes();
        }
        let target_is_word = is_word_char(self.rope.char(char_idx));
        while char_idx < total {
            let ch = self.rope.char(char_idx);
            if is_word_whitespace(ch) || is_word_char(ch) != target_is_word {
                break;
            }
            char_idx += 1;
        }
        self.rope.char_to_byte(char_idx)
    }

    /// Returns the byte range of the word (or contiguous same-class token) at `byte_offset`
    /// without crossing line boundaries.
    ///
    /// Used by double-click selection and word-level mouse dragging. When `byte_offset` lands
    /// immediately after a word character (for example, clicking the right half of a word's
    /// last letter), the preceding word is preferred so the entire word is selected.
    pub fn word_range_at(&self, byte_offset: usize) -> Range<usize> {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum CharClass {
            Word,
            HorizontalWhitespace,
            Punctuation,
        }

        fn classify(ch: char) -> Option<CharClass> {
            if ch == '\n' || ch == '\r' {
                None
            } else if is_word_char(ch) {
                Some(CharClass::Word)
            } else if is_word_whitespace(ch) {
                Some(CharClass::HorizontalWhitespace)
            } else {
                Some(CharClass::Punctuation)
            }
        }

        let clamped = self.clamp_to_char_boundary(byte_offset);
        let total = self.rope.len_chars();
        if total == 0 {
            return 0..0;
        }
        let char_idx = self.rope.byte_to_char(clamped);

        let right_class = (char_idx < total)
            .then(|| classify(self.rope.char(char_idx)))
            .flatten();
        let left_class = (char_idx > 0)
            .then(|| classify(self.rope.char(char_idx - 1)))
            .flatten();

        let (anchor_idx, target_class) = if right_class == Some(CharClass::Word) {
            (char_idx, CharClass::Word)
        } else if left_class == Some(CharClass::Word) {
            (char_idx - 1, CharClass::Word)
        } else if let Some(cls) = right_class {
            (char_idx, cls)
        } else if let Some(cls) = left_class {
            (char_idx - 1, cls)
        } else {
            return clamped..clamped;
        };

        let mut start = anchor_idx;
        while start > 0 && classify(self.rope.char(start - 1)) == Some(target_class) {
            start -= 1;
        }
        let mut end = anchor_idx + 1;
        while end < total && classify(self.rope.char(end)) == Some(target_class) {
            end += 1;
        }
        self.rope.char_to_byte(start)..self.rope.char_to_byte(end)
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend && self.has_selection() {
            self.set_cursor(self.selected_range().start);
            return;
        }
        let target = self.previous_char_boundary(self.head);
        self.apply_horizontal_move(target, extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        if !extend && self.has_selection() {
            self.set_cursor(self.selected_range().end);
            return;
        }
        let target = self.next_char_boundary(self.head);
        self.apply_horizontal_move(target, extend);
    }

    pub fn move_word_left(&mut self, extend: bool) {
        let target = self.previous_word_boundary(self.head);
        self.apply_horizontal_move(target, extend);
    }

    pub fn move_word_right(&mut self, extend: bool) {
        let target = self.next_word_boundary(self.head);
        self.apply_horizontal_move(target, extend);
    }

    pub fn move_line_home(&mut self, extend: bool) {
        let (line_idx, col) = self.byte_to_line_col(self.head);
        let line = self.line_text(line_idx);
        let first_non_ws = line
            .chars()
            .take_while(|ch| *ch == ' ' || *ch == '\t')
            .count();
        let target_col = if col == first_non_ws { 0 } else { first_non_ws };
        let target = self.line_col_to_byte(line_idx, target_col);
        self.apply_horizontal_move(target, extend);
    }

    pub fn move_line_end(&mut self, extend: bool) {
        let (line_idx, _) = self.byte_to_line_col(self.head);
        let target = self.line_byte_range(line_idx).end;
        self.apply_horizontal_move(target, extend);
    }

    pub fn move_document_start(&mut self, extend: bool) {
        self.apply_horizontal_move(0, extend);
    }

    pub fn move_document_end(&mut self, extend: bool) {
        self.apply_horizontal_move(self.len_bytes(), extend);
    }

    pub fn move_vertical(&mut self, line_delta: isize, extend: bool) {
        let tab_width = self.clamped_indent_spaces();
        let (line_idx, visual_col) = self.byte_to_line_visual_col(self.head, tab_width);
        let desired_col = self.preferred_column.unwrap_or(visual_col);
        let max_line = self.line_count().saturating_sub(1) as isize;
        let target_line = (line_idx as isize + line_delta).clamp(0, max_line) as usize;
        let target_byte = self.line_visual_col_to_byte(target_line, desired_col, tab_width);

        if extend {
            self.head = target_byte;
        } else {
            self.anchor = target_byte;
            self.head = target_byte;
        }
        self.preferred_column = Some(desired_col);
    }

    pub fn go_to_line(&mut self, one_based_line: usize) {
        let target_line = one_based_line
            .saturating_sub(1)
            .min(self.line_count().saturating_sub(1));
        let target_byte = self.line_col_to_byte(target_line, 0);
        self.set_cursor(target_byte);
    }

    fn apply_horizontal_move(&mut self, target: usize, extend: bool) {
        if extend {
            self.extend_selection_to(target);
        } else {
            self.set_cursor(target);
        }
    }

    pub fn find_all(&self, query: &str, case_sensitive: bool) -> Vec<Range<usize>> {
        if query.is_empty() {
            return Vec::new();
        }
        let normalized_query = if query.contains('\r') {
            std::borrow::Cow::Owned(normalize_line_endings(query))
        } else {
            std::borrow::Cow::Borrowed(query)
        };
        if normalized_query.is_empty() {
            return Vec::new();
        }

        // Fast line-by-line scan avoids cloning a 50 MiB Rope into a contiguous String and keeps
        // non-ASCII case-folding offset tables line-sized (~KiB instead of ~400 MiB).
        if !normalized_query.contains('\n') {
            let mut results = Vec::new();
            let mut line_buf = String::new();
            let mut line_byte_start = 0usize;
            for line in self.rope.lines() {
                let line_len = line.len_bytes();
                let content_len = if line_len > 0 && line.byte(line_len - 1) == b'\n' {
                    line_len - 1
                } else {
                    line_len
                };
                if content_len > 0 {
                    line_buf.clear();
                    for chunk in line.byte_slice(0..content_len).chunks() {
                        line_buf.push_str(chunk);
                    }
                    find_matches_in_str_into(
                        &line_buf,
                        &normalized_query,
                        case_sensitive,
                        line_byte_start,
                        MAX_FIND_MATCHES,
                        &mut results,
                    );
                    if results.len() >= MAX_FIND_MATCHES {
                        break;
                    }
                }
                line_byte_start += line_len;
            }
            return results;
        }

        let haystack = self.text();
        let mut results = Vec::new();
        find_matches_in_str_into(
            &haystack,
            &normalized_query,
            case_sensitive,
            0,
            MAX_FIND_MATCHES,
            &mut results,
        );
        results
    }

    pub fn find_next(&mut self, query: &str, case_sensitive: bool) -> Option<Range<usize>> {
        if query.is_empty() {
            return None;
        }
        let normalized_query = if query.contains('\r') {
            std::borrow::Cow::Owned(normalize_line_endings(query))
        } else {
            std::borrow::Cow::Borrowed(query)
        };
        if normalized_query.is_empty() {
            return None;
        }

        let search_from = self.selected_range().end;
        if !normalized_query.contains('\n') {
            let found = self.find_single_line_directional(
                &normalized_query,
                case_sensitive,
                search_from,
                true,
            )?;
            self.set_selection(found.start, found.end);
            return Some(found);
        }

        let matches = self.find_all(&normalized_query, case_sensitive);
        if matches.is_empty() {
            return None;
        }
        let found = matches
            .iter()
            .find(|m| m.start >= search_from)
            .unwrap_or(&matches[0])
            .clone();
        self.set_selection(found.start, found.end);
        Some(found)
    }

    pub fn find_previous(&mut self, query: &str, case_sensitive: bool) -> Option<Range<usize>> {
        if query.is_empty() {
            return None;
        }
        let normalized_query = if query.contains('\r') {
            std::borrow::Cow::Owned(normalize_line_endings(query))
        } else {
            std::borrow::Cow::Borrowed(query)
        };
        if normalized_query.is_empty() {
            return None;
        }

        let search_before = self.selected_range().start;
        if !normalized_query.contains('\n') {
            let found = self.find_single_line_directional(
                &normalized_query,
                case_sensitive,
                search_before,
                false,
            )?;
            self.set_selection(found.start, found.end);
            return Some(found);
        }

        let matches = self.find_all(&normalized_query, case_sensitive);
        if matches.is_empty() {
            return None;
        }
        let found = matches
            .iter()
            .rev()
            .find(|m| m.end <= search_before)
            .unwrap_or_else(|| matches.last().expect("matches non-empty"))
            .clone();
        self.set_selection(found.start, found.end);
        Some(found)
    }

    /// Streams line-by-line from the cursor's line (wrapping once) and stops on the first match.
    fn find_single_line_directional(
        &self,
        query: &str,
        case_sensitive: bool,
        pivot_byte: usize,
        forward: bool,
    ) -> Option<Range<usize>> {
        let total_lines = self.line_count();
        if total_lines == 0 {
            return None;
        }
        let start_line = self
            .rope
            .byte_to_line(pivot_byte.min(self.len_bytes()))
            .min(total_lines - 1);
        let mut line_buf = String::new();
        let mut line_matches = Vec::new();

        if forward {
            for step in 0..=total_lines {
                let line_idx = (start_line + step) % total_lines;
                let line_range = self.line_byte_range(line_idx);
                if line_range.is_empty() {
                    continue;
                }
                line_buf.clear();
                for chunk in self.rope.byte_slice(line_range.clone()).chunks() {
                    line_buf.push_str(chunk);
                }
                line_matches.clear();
                find_matches_in_str_into(
                    &line_buf,
                    query,
                    case_sensitive,
                    line_range.start,
                    MAX_FIND_MATCHES,
                    &mut line_matches,
                );
                let hit = if step == 0 {
                    line_matches.iter().find(|m| m.start >= pivot_byte)
                } else {
                    line_matches.first()
                };
                if let Some(m) = hit {
                    return Some(m.clone());
                }
            }
        } else {
            for step in 0..=total_lines {
                let line_idx = (start_line + total_lines - (step % total_lines)) % total_lines;
                let line_range = self.line_byte_range(line_idx);
                if line_range.is_empty() {
                    continue;
                }
                line_buf.clear();
                for chunk in self.rope.byte_slice(line_range.clone()).chunks() {
                    line_buf.push_str(chunk);
                }
                line_matches.clear();
                find_matches_in_str_into(
                    &line_buf,
                    query,
                    case_sensitive,
                    line_range.start,
                    MAX_FIND_MATCHES,
                    &mut line_matches,
                );
                let hit = if step == 0 {
                    line_matches.iter().rev().find(|m| m.end <= pivot_byte)
                } else {
                    line_matches.last()
                };
                if let Some(m) = hit {
                    return Some(m.clone());
                }
            }
        }
        None
    }

    pub fn replace_current_or_next(
        &mut self,
        query: &str,
        replacement: &str,
        case_sensitive: bool,
    ) -> bool {
        if query.is_empty() {
            return false;
        }
        let normalized_query = if query.contains('\r') {
            std::borrow::Cow::Owned(normalize_line_endings(query))
        } else {
            std::borrow::Cow::Borrowed(query)
        };
        let current_sel = self.selected_range();
        let selected_str = self.slice_bytes(current_sel.clone());
        let matches_current = if case_sensitive {
            selected_str == normalized_query.as_ref()
        } else {
            selected_str.to_lowercase() == normalized_query.to_lowercase()
        };

        if matches_current {
            self.replace_byte_range(current_sel, replacement);
            let _ = self.find_next(&normalized_query, case_sensitive);
            return true;
        }

        if let Some(found) = self.find_next(&normalized_query, case_sensitive) {
            self.replace_byte_range(found, replacement);
            let _ = self.find_next(&normalized_query, case_sensitive);
            return true;
        }
        false
    }

    pub fn replace_all(&mut self, query: &str, replacement: &str, case_sensitive: bool) -> usize {
        let matches = self.find_all(query, case_sensitive);
        if matches.is_empty() {
            return 0;
        }
        let count = matches.len();
        let normalized_replacement = normalize_line_endings(replacement);
        let matched_bytes: usize = matches.iter().map(|m| m.end - m.start).sum();
        let total_bytes = self.len_bytes();
        let estimated_len = total_bytes
            .saturating_sub(matched_bytes)
            .saturating_add(count.saturating_mul(normalized_replacement.len()));
        if estimated_len > MAX_REPLACE_ALL_OUTPUT_BYTES {
            return 0;
        }

        let mut rebuilt = String::with_capacity(estimated_len);
        let mut last_end = 0usize;

        for m in &matches {
            for chunk in self.rope.byte_slice(last_end..m.start).chunks() {
                rebuilt.push_str(chunk);
            }
            rebuilt.push_str(&normalized_replacement);
            last_end = m.end;
        }
        for chunk in self.rope.byte_slice(last_end..total_bytes).chunks() {
            rebuilt.push_str(chunk);
        }

        self.record_undo_snapshot();
        self.rope = Rope::from_str(&rebuilt);
        let clamped_cursor = self.head.min(self.len_bytes());
        self.set_cursor(clamped_cursor);
        self.marked_range = None;
        self.next_content_id = self.next_content_id.wrapping_add(1);
        self.content_id = self.next_content_id;
        self.revision = self.revision.wrapping_add(1);
        self.cached_word_count.set(None);
        count
    }

    pub fn file_extension(&self) -> Option<String> {
        path_extension_or_filename(self.file_path.as_deref())
    }

    /// Finds exact (case-sensitive) occurrences of the currently selected text intersecting
    /// `visible_range`, excluding any match that overlaps the active selection itself.
    pub fn find_selection_occurrences_in_range(
        &self,
        visible_range: Range<usize>,
    ) -> Vec<Range<usize>> {
        if !self.has_selection() {
            return Vec::new();
        }
        let sel = self.selected_range();
        if sel.len() > MAX_SELECTION_OCCURRENCE_BYTES {
            return Vec::new();
        }
        let needle = self.slice_bytes(sel.clone());
        if needle.trim().is_empty() {
            return Vec::new();
        }

        let total = self.len_bytes();
        let vis_start = self.clamp_to_char_boundary(visible_range.start.min(total));
        let vis_end = self
            .clamp_to_char_boundary(visible_range.end.min(total))
            .max(vis_start);
        if vis_start == vis_end {
            return Vec::new();
        }

        // Expand slightly past the viewport edges so multi-line matches straddling the top
        // or bottom visible line are still detected cleanly.
        let scan_start = self.clamp_to_char_boundary(vis_start.saturating_sub(needle.len()));
        let scan_end = self.clamp_to_char_boundary(vis_end.saturating_add(needle.len()).min(total));
        let mut matches = Vec::new();

        if scan_end.saturating_sub(scan_start) <= MAX_SELECTION_OCCURRENCE_WINDOW_BYTES {
            let window_text = self.slice_bytes(scan_start..scan_end);
            find_matches_in_str_into(
                &window_text,
                &needle,
                true,
                scan_start,
                MAX_SELECTION_OCCURRENCES_PER_VIEW,
                &mut matches,
            );
        } else if !needle.contains('\n') {
            // Bounded per-line fallback when the viewport contains multi-MB minified lines.
            let first_line = self.rope.byte_to_line(vis_start);
            let last_line = self.rope.byte_to_line(vis_end.saturating_sub(1));
            let mut scanned_bytes = 0usize;
            for line_idx in first_line..=last_line {
                let line_range = self.line_byte_range(line_idx);
                let budget = MAX_SELECTION_OCCURRENCE_WINDOW_BYTES.saturating_sub(scanned_bytes);
                if budget < needle.len() {
                    break;
                }
                let capped_end = self.clamp_to_char_boundary(
                    line_range.start.saturating_add(budget).min(line_range.end),
                );
                let line_slice = self.slice_bytes(line_range.start..capped_end);
                scanned_bytes += line_slice.len();
                find_matches_in_str_into(
                    &line_slice,
                    &needle,
                    true,
                    line_range.start,
                    MAX_SELECTION_OCCURRENCES_PER_VIEW,
                    &mut matches,
                );
                if matches.len() >= MAX_SELECTION_OCCURRENCES_PER_VIEW {
                    break;
                }
            }
        }

        matches.retain(|m| {
            m.end > vis_start && m.start < vis_end && (m.end <= sel.start || m.start >= sel.end)
        });
        matches
    }

    /// When the cursor (with no active selection) is at or right after `(`, `[`, `{`
    /// (or their closing partners `)`, `]`, `}`), returns `(open_range, close_range)`
    /// for the matching bracket pair.
    pub fn matching_bracket_pair(&self) -> Option<(Range<usize>, Range<usize>)> {
        if self.has_selection() {
            return None;
        }
        let cursor = self.clamp_to_char_boundary(self.head);
        let char_at = self.char_at_byte(cursor);
        let char_before = self.char_before_byte(cursor);

        // Priority: opening bracket directly at cursor (`|(`), opening bracket right before
        // cursor (`(|`), closing bracket right before cursor (`)|`), closing bracket at cursor (`|)`).
        if let Some(open_ch) = char_at
            && let Some(close_ch) = matching_closing_bracket(open_ch)
            && let Some(pair) = self.find_matching_closing_bracket(cursor, open_ch, close_ch)
        {
            return Some(pair);
        }
        if let Some(open_ch) = char_before
            && let Some(close_ch) = matching_closing_bracket(open_ch)
            && let Some(prev_byte) = cursor.checked_sub(open_ch.len_utf8())
            && let Some(pair) = self.find_matching_closing_bracket(prev_byte, open_ch, close_ch)
        {
            return Some(pair);
        }
        if let Some(close_ch) = char_before
            && let Some(open_ch) = matching_opening_bracket(close_ch)
            && let Some(prev_byte) = cursor.checked_sub(close_ch.len_utf8())
            && let Some(pair) = self.find_matching_opening_bracket(prev_byte, open_ch, close_ch)
        {
            return Some(pair);
        }
        if let Some(close_ch) = char_at
            && let Some(open_ch) = matching_opening_bracket(close_ch)
            && let Some(pair) = self.find_matching_opening_bracket(cursor, open_ch, close_ch)
        {
            return Some(pair);
        }
        None
    }

    fn find_matching_closing_bracket(
        &self,
        open_byte: usize,
        open_ch: char,
        close_ch: char,
    ) -> Option<(Range<usize>, Range<usize>)> {
        let start_byte = open_byte + open_ch.len_utf8();
        let total = self.len_bytes();
        if start_byte >= total {
            return None;
        }
        let scan_end =
            self.clamp_to_char_boundary(start_byte.saturating_add(MAX_BRACKET_SCAN_BYTES).min(total));
        let mut depth = 1usize;
        let mut offset = start_byte;

        for ch in self.rope.byte_slice(start_byte..scan_end).chars() {
            if ch == open_ch {
                depth += 1;
            } else if ch == close_ch {
                depth -= 1;
                if depth == 0 {
                    return Some((open_byte..start_byte, offset..(offset + ch.len_utf8())));
                }
            }
            offset += ch.len_utf8();
        }
        None
    }

    fn find_matching_opening_bracket(
        &self,
        close_byte: usize,
        open_ch: char,
        close_ch: char,
    ) -> Option<(Range<usize>, Range<usize>)> {
        let scan_start =
            self.clamp_to_char_boundary(close_byte.saturating_sub(MAX_BRACKET_SCAN_BYTES));
        let close_char_idx = self.rope.byte_to_char(close_byte);
        let mut chars = self.rope.chars_at(close_char_idx);
        let mut depth = 1usize;
        let mut offset = close_byte;

        while offset > scan_start {
            let Some(ch) = chars.prev() else {
                break;
            };
            offset = offset.saturating_sub(ch.len_utf8());
            if ch == close_ch {
                depth += 1;
            } else if ch == open_ch {
                depth -= 1;
                if depth == 0 {
                    return Some((
                        offset..(offset + ch.len_utf8()),
                        close_byte..(close_byte + close_ch.len_utf8()),
                    ));
                }
            }
        }
        None
    }
}

pub fn path_extension_or_filename(path: Option<&Path>) -> Option<String> {
    let path = path?;
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        return Some(ext.to_ascii_lowercase());
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.to_ascii_lowercase())
}

fn is_word_whitespace(ch: char) -> bool {
    ch.is_whitespace()
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn count_words_in_window<I: Iterator<Item = char>>(
    left: Option<char>,
    middle: I,
    right: Option<char>,
) -> usize {
    let mut count = 0usize;
    let mut in_word = false;
    for ch in left.into_iter().chain(middle).chain(right) {
        if ch.is_whitespace() {
            in_word = false;
        } else if !in_word {
            in_word = true;
            count += 1;
        }
    }
    count
}

fn find_matches_in_str_into(
    haystack: &str,
    needle: &str,
    case_sensitive: bool,
    base_offset: usize,
    max_total_results: usize,
    results: &mut Vec<Range<usize>>,
) {
    if needle.is_empty() || results.len() >= max_total_results {
        return;
    }
    if case_sensitive {
        for (idx, s) in haystack.match_indices(needle) {
            results.push((base_offset + idx)..(base_offset + idx + s.len()));
            if results.len() >= max_total_results {
                break;
            }
        }
        return;
    }

    // Fast path for ASCII text: ASCII case folding preserves 1:1 byte offsets,
    // avoiding the 8x `lower_to_orig` offset table allocation.
    if haystack.is_ascii() && needle.is_ascii() {
        let lowered_haystack = haystack.to_ascii_lowercase();
        let lowered_needle = needle.to_ascii_lowercase();
        for (idx, s) in lowered_haystack.match_indices(&lowered_needle) {
            results.push((base_offset + idx)..(base_offset + idx + s.len()));
            if results.len() >= max_total_results {
                break;
            }
        }
        return;
    }

    // Build a char-by-char lowercase mapping back to original UTF-8 byte offsets so
    // case-insensitive search remains safe even when Unicode case-folding alters byte length.
    let mut lowered = String::with_capacity(haystack.len());
    let mut lower_to_orig: Vec<usize> = Vec::with_capacity(haystack.len() + 1);

    for (orig_byte, ch) in haystack.char_indices() {
        for lower_ch in ch.to_lowercase() {
            let start_len = lowered.len();
            lowered.push(lower_ch);
            for _ in start_len..lowered.len() {
                lower_to_orig.push(orig_byte);
            }
        }
    }
    lower_to_orig.push(haystack.len());

    let lowered_needle = needle.to_lowercase();
    if lowered_needle.is_empty() {
        return;
    }

    let mut search_pos = 0usize;
    while let Some(rel) = lowered[search_pos..].find(&lowered_needle) {
        let lower_start = search_pos + rel;
        let lower_end = lower_start + lowered_needle.len();
        // Reject partial matches inside multi-char lowercase expansions (e.g. 'İ' -> "i\u{0307}").
        let valid_start =
            lower_start == 0 || lower_to_orig[lower_start] != lower_to_orig[lower_start - 1];
        let valid_end =
            lower_end == lowered.len() || lower_to_orig[lower_end] != lower_to_orig[lower_end - 1];
        if valid_start && valid_end {
            let orig_start = lower_to_orig[lower_start];
            let orig_end = if lower_end < lowered.len() {
                lower_to_orig[lower_end]
            } else {
                haystack.len()
            };
            if orig_end > orig_start {
                results.push((base_offset + orig_start)..(base_offset + orig_end));
                if results.len() >= max_total_results {
                    break;
                }
            }
            search_pos = lower_end.max(search_pos + 1);
        } else {
            search_pos = lower_start + 1;
        }
        while search_pos < lowered.len() && !lowered.is_char_boundary(search_pos) {
            search_pos += 1;
        }
    }
}

/// Splits an LF-normalized line into wrapped visual byte ranges of at most `max_cols`
/// characters, breaking after whitespace when possible while preserving UTF-8 boundaries.
pub fn split_line_for_wrap(line: &str, max_cols: usize) -> Vec<Range<usize>> {
    split_line_for_wrap_max(line, max_cols, usize::MAX)
}

/// Like [`split_line_for_wrap`], but stops immediately after producing `max_segments` visual
/// rows and tracks trailing-character counts in O(1) per character so huge single-line files
/// never stall viewport rendering.
pub fn split_line_for_wrap_max(
    line: &str,
    max_cols: usize,
    max_segments: usize,
) -> Vec<Range<usize>> {
    if max_segments == 0 {
        return Vec::new();
    }
    if line.is_empty() {
        return std::iter::once(0..0).collect();
    }
    let limit = max_cols.max(1);
    let mut ranges = Vec::with_capacity(max_segments.min(64));
    let mut seg_start = 0usize;
    let mut col_count = 0usize;
    let mut last_ws_end: Option<usize> = None;
    let mut chars_since_ws = 0usize;

    for (byte_idx, ch) in line.char_indices() {
        let next_idx = byte_idx + ch.len_utf8();
        col_count += 1;
        if ch.is_whitespace() {
            last_ws_end = Some(next_idx);
            chars_since_ws = 0;
        } else if last_ws_end.is_some() {
            chars_since_ws += 1;
        }

        if col_count >= limit {
            let (split_at, carry_cols) = match last_ws_end {
                Some(ws) if ws > seg_start && ws <= next_idx => (ws, chars_since_ws),
                _ => (next_idx, 0),
            };
            ranges.push(seg_start..split_at);
            if ranges.len() >= max_segments {
                return ranges;
            }
            seg_start = split_at;
            col_count = carry_cols;
            last_ws_end = None;
            chars_since_ws = 0;
        }
    }

    if seg_start < line.len() && ranges.len() < max_segments {
        ranges.push(seg_start..line.len());
    }
    if ranges.is_empty() {
        ranges.push(0..line.len());
    }
    ranges
}

