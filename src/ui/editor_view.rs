use std::cell::{Ref, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;
use std::sync::Arc;

use gpui::{
    App, BorderStyle, Bounds, ClipboardItem, ContentMask, Context, Corners, CursorStyle, Edges,
    Element, ElementId, ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle,
    Focusable, GlobalElementId, InspectorElementId, LayoutId, ModifiersChangedEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Rgba, ScrollDelta,
    ScrollEvent, ShapedLine, SharedString, Style, TextAlign, TextRun, UTF16Selection,
    UnderlineStyle, Window, div, fill, outline, point, prelude::*, px, relative, size,
};

use crate::actions::{
    EditorBackspace, EditorBacktab, EditorCopy, EditorCut, EditorDelete, EditorDeleteLine,
    EditorDeleteWordBackward, EditorDocEnd, EditorDocStart, EditorDown, EditorDuplicateLine,
    EditorEnd, EditorEnter, EditorHome, EditorLeft, EditorPageDown, EditorPageUp, EditorPaste,
    EditorRedo, EditorRight, EditorSelectAll, EditorSelectDocEnd, EditorSelectDocStart,
    EditorSelectDown, EditorSelectEnd, EditorSelectHome, EditorSelectLeft, EditorSelectRight,
    EditorSelectUp, EditorSelectWordLeft, EditorSelectWordRight, EditorTab, EditorUndo, EditorUp,
    EditorWordLeft, EditorWordRight,
};
use crate::editor::{
    Document, UrlSpan, find_urls_in_line, next_available_untitled_number, sanitize_openable_url,
    split_line_for_wrap_max,
};
use crate::storage::AppSettings;
use crate::syntax::{HighlightSpan, SyntaxRegistry, TokenKind};
use crate::theme::{ThemeAppearance, ThemePalette, ThemeRegistry};

/// One contiguous non-tab piece of a rendered visual row, positioned at its
/// tab-stop-aligned horizontal offset from `row.text_left`.
#[derive(Clone)]
struct ShapedChunk {
    /// Byte range relative to the row's `doc_byte_start` (never contains `\t`).
    rel_doc_range: Range<usize>,
    /// Horizontal pixel offset from `row.text_left`.
    x_offset: Pixels,
    shaped_line: ShapedLine,
}

/// Builds a softly rounded, 1px-outlined highlight quad with a tinted background
/// (used for matching bracket pairs).
fn make_bordered_highlight_quad(bounds: Bounds<Pixels>, bg: Rgba, border: Rgba) -> PaintQuad {
    let mut quad = fill(bounds, bg);
    quad.corner_radii = Corners::all(px(2.0));
    quad.border_widths = Edges::all(px(1.0));
    quad.border_color = border.into();
    quad
}

/// Builds a softly rounded, 1px border-only quad with a transparent background
/// so matching occurrences of selected text keep their original text and background colors.
fn make_outline_highlight_quad(bounds: Bounds<Pixels>, border: Rgba) -> PaintQuad {
    let mut quad = outline(bounds, border, BorderStyle::Solid);
    quad.corner_radii = Corners::all(px(2.0));
    quad
}

/// Advances `current_x` to the next shared tab stop multiple of `tab_stop_px`,
/// guaranteeing at least `min_advance_px` of separation so subpixel rounding
/// never collapses or double-jumps a tab stop.
fn next_tab_stop_px(current_x: f32, tab_stop_px: f32, min_advance_px: f32) -> f32 {
    if !tab_stop_px.is_finite() || tab_stop_px <= 0.0 {
        return current_x;
    }
    let eps = min_advance_px.clamp(0.0, tab_stop_px * 0.5);
    let stop_index = ((current_x + eps) / tab_stop_px).floor() + 1.0;
    stop_index * tab_stop_px
}

#[derive(Clone)]
struct UrlHitbox {
    start_x: Pixels,
    end_x: Pixels,
    url: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct UrlTooltipAnchor {
    /// Window-space X coordinate where the hovered URL segment begins.
    anchor_x: f32,
    /// Window-space top Y of the hovered URL row.
    row_top: f32,
    /// Window-space bottom Y of the hovered URL row.
    row_bottom: f32,
}

const URL_TOOLTIP_TEXT: &str = "Ctrl+left click to open";
const URL_TOOLTIP_ESTIMATED_WIDTH: f32 = 152.0;
const URL_TOOLTIP_ESTIMATED_HEIGHT: f32 = 24.0;
const URL_TOOLTIP_GAP_PX: f32 = 4.0;
const URL_TOOLTIP_EDGE_MARGIN_PX: f32 = 6.0;

/// Computes editor-surface-local `(left, top)` coordinates for the URL hover tooltip,
/// preferring placement directly above the hovered line and flipping below near the top edge.
fn compute_url_tooltip_position(
    anchor: UrlTooltipAnchor,
    bounds_left: f32,
    bounds_top: f32,
    surface_width: f32,
    surface_height: f32,
) -> (f32, f32) {
    let local_x = anchor.anchor_x - bounds_left;
    let max_left =
        (surface_width - URL_TOOLTIP_ESTIMATED_WIDTH - URL_TOOLTIP_EDGE_MARGIN_PX)
            .max(URL_TOOLTIP_EDGE_MARGIN_PX);
    let left = local_x.clamp(URL_TOOLTIP_EDGE_MARGIN_PX, max_left);

    let local_row_top = anchor.row_top - bounds_top;
    let local_row_bottom = anchor.row_bottom - bounds_top;
    let top = if local_row_top >= URL_TOOLTIP_ESTIMATED_HEIGHT + URL_TOOLTIP_GAP_PX + 2.0 {
        local_row_top - URL_TOOLTIP_ESTIMATED_HEIGHT - URL_TOOLTIP_GAP_PX
    } else {
        let max_top =
            (surface_height - URL_TOOLTIP_ESTIMATED_HEIGHT - URL_TOOLTIP_GAP_PX)
                .max(URL_TOOLTIP_GAP_PX);
        (local_row_bottom + URL_TOOLTIP_GAP_PX).min(max_top)
    };

    (left, top)
}

#[derive(Clone)]
struct RenderedRowHitbox {
    doc_byte_start: usize,
    doc_byte_len: usize,
    top: Pixels,
    bottom: Pixels,
    text_left: Pixels,
    clip_left: Pixels,
    chunks: Vec<ShapedChunk>,
    url_hitboxes: Vec<UrlHitbox>,
}

impl RenderedRowHitbox {
    fn doc_byte_for_x(&self, x: Pixels) -> usize {
        if self.chunks.is_empty() {
            return self.doc_byte_start;
        }
        let rel_x = (x - self.text_left).max(px(0.0));
        let idx = self
            .chunks
            .partition_point(|c| c.x_offset <= rel_x)
            .saturating_sub(1);
        let chunk = &self.chunks[idx];
        let chunk_end_x = chunk.x_offset + chunk.shaped_line.width();

        if rel_x <= chunk_end_x {
            let local_x = (rel_x - chunk.x_offset).max(px(0.0));
            let local_byte = if chunk.rel_doc_range.is_empty() {
                0
            } else {
                chunk.shaped_line.closest_index_for_x(local_x)
            };
            return self.doc_byte_start
                + (chunk.rel_doc_range.start + local_byte).min(chunk.rel_doc_range.end);
        }

        if let Some(next_chunk) = self.chunks.get(idx + 1) {
            // Click landed inside the tab gap between `chunk` and `next_chunk`.
            let midpoint = (chunk_end_x + next_chunk.x_offset) * 0.5;
            return if rel_x < midpoint {
                self.doc_byte_start + chunk.rel_doc_range.end
            } else {
                self.doc_byte_start + next_chunk.rel_doc_range.start
            };
        }

        self.doc_byte_start + chunk.rel_doc_range.end
    }

    fn x_for_doc_byte(&self, doc_byte: usize) -> Pixels {
        if self.chunks.is_empty() {
            return self.text_left;
        }
        let rel = doc_byte
            .saturating_sub(self.doc_byte_start)
            .min(self.doc_byte_len);
        let idx = self
            .chunks
            .partition_point(|c| c.rel_doc_range.end < rel)
            .min(self.chunks.len() - 1);
        let chunk = &self.chunks[idx];
        let local = rel.saturating_sub(chunk.rel_doc_range.start);
        let local_x = if chunk.rel_doc_range.is_empty() {
            px(0.0)
        } else {
            chunk.shaped_line.x_for_index(local)
        };
        self.text_left + chunk.x_offset + local_x
    }
}

#[derive(Default)]
struct FindMatchCache {
    doc_id: String,
    revision: u64,
    query: String,
    case_sensitive: bool,
    matches: Vec<Range<usize>>,
}

const CACHE_OVERSCAN_LINES: usize = 32;
const BLOCK_COMMENT_CHECKPOINT_STRIDE: usize = 64;

const SCROLL_ZOOM_PIXEL_THRESHOLD: f32 = 24.0;

/// Converts a `Ctrl+Scroll` delta into a discrete zoom direction (`+1` in, `-1` out, or `0`),
/// handling both notched wheel events (`Lines`) and smooth high-DPI trackpad gestures (`Pixels`).
fn consume_zoom_scroll_delta(accum_px: &mut f32, delta: ScrollDelta) -> i8 {
    match delta {
        ScrollDelta::Lines(pt) => {
            *accum_px = 0.0;
            if pt.y > f32::EPSILON {
                1
            } else if pt.y < -f32::EPSILON {
                -1
            } else {
                0
            }
        }
        ScrollDelta::Pixels(pt) => {
            let y = f32::from(pt.y);
            if !y.is_finite() || y.abs() <= f32::EPSILON {
                return 0;
            }
            if (*accum_px > 0.0 && y < 0.0) || (*accum_px < 0.0 && y > 0.0) {
                *accum_px = 0.0;
            }
            *accum_px += y;
            if *accum_px >= SCROLL_ZOOM_PIXEL_THRESHOLD {
                *accum_px -= SCROLL_ZOOM_PIXEL_THRESHOLD;
                1
            } else if *accum_px <= -SCROLL_ZOOM_PIXEL_THRESHOLD {
                *accum_px += SCROLL_ZOOM_PIXEL_THRESHOLD;
                -1
            } else {
                0
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HiddenCharKind {
    Space,
    SpecialSpace,
    InvisibleControl,
}

/// Classifies characters inside a visual text chunk that should display an overlay marker
/// when "Show Hidden Characters" is enabled (`\t` and `\n` are rendered at chunk/line boundaries).
fn classify_hidden_char(ch: char) -> Option<HiddenCharKind> {
    match ch {
        ' ' => Some(HiddenCharKind::Space),
        '\u{00A0}'
        | '\u{1680}'
        | '\u{2000}'..='\u{200A}'
        | '\u{202F}'
        | '\u{205F}'
        | '\u{3000}' => Some(HiddenCharKind::SpecialSpace),
        '\u{200B}'..='\u{200F}'
        | '\u{2028}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}'
        | '\u{FEFF}'
        | '\u{00AD}' => Some(HiddenCharKind::InvisibleControl),
        c if c.is_control() && c != '\t' && c != '\n' => Some(HiddenCharKind::InvisibleControl),
        _ => None,
    }
}

/// Events emitted by [`EditorView`] to [`OxideWorkspace`] so scroll ticks and hover updates
/// never force a full workspace chrome rebuild.
#[derive(Debug, Clone)]
pub enum EditorViewEvent {
    ContentChanged,
    SelectionChanged,
    ContextMenuRequested(Point<Pixels>),
    StatusNotice(String),
    ZoomScroll(i8),
}

#[derive(Default)]
struct HighlightCache {
    doc_id: String,
    revision: u64,
    syntax_id: String,
    syntax_generation: u64,
    start_line: usize,
    end_line: usize,
    spans: Vec<Vec<HighlightSpan>>,
    /// Cached block-comment entry state at multiples of `BLOCK_COMMENT_CHECKPOINT_STRIDE`
    /// plus the last computed window edges.
    checkpoints: BTreeMap<usize, bool>,
}

#[derive(Default)]
struct UrlCache {
    doc_id: String,
    revision: u64,
    start_line: usize,
    end_line: usize,
    spans: Vec<Vec<UrlSpan>>,
}

#[derive(Default)]
struct TabStopCache {
    font_family: String,
    font_size_bits: u32,
    tab_spaces: usize,
    tab_stop_px: f32,
}

const SCROLLBAR_TRACK_WIDTH: f32 = 14.0;
const SCROLLBAR_TRACK_PADDING_Y: f32 = 4.0;
const SCROLLBAR_MIN_THUMB_HEIGHT: f32 = 28.0;
const SCROLLBAR_THUMB_WIDTH_IDLE: f32 = 6.0;
const SCROLLBAR_THUMB_WIDTH_ACTIVE: f32 = 8.0;

const HSCROLLBAR_TRACK_HEIGHT: f32 = 14.0;
const HSCROLLBAR_TRACK_PADDING_X: f32 = 4.0;
const HSCROLLBAR_MIN_THUMB_WIDTH: f32 = 28.0;
const HSCROLLBAR_THUMB_HEIGHT_IDLE: f32 = 6.0;
const HSCROLLBAR_THUMB_HEIGHT_ACTIVE: f32 = 8.0;
/// Small right breathing room once text actually overflows horizontally so the last char,
/// caret, and optional EOL badge are never obscured by the vertical scrollbar.
const HSCROLLBAR_END_BREATHING_PX: f32 = 24.0;
/// Upper bound on materialized characters per visible unwrapped line to guard against
/// multi-megabyte minified blobs while still supporting very long source/log lines.
const MAX_UNWRAPPED_RENDER_CHARS: usize = 16_384;

/// Estimates the horizontal pixel offset of a line prefix up to the cursor (handling tabs
/// via `next_tab_stop_px`) so `ensure_cursor_visible` can scroll immediately before prepaint.
fn estimate_line_prefix_width_px(prefix: &str, cell_px: f32, tab_stop_px: f32) -> f32 {
    let cell = cell_px.max(1.0);
    let min_adv = (cell * 0.25).max(0.25);
    let mut x = 0.0f32;
    for ch in prefix.chars() {
        if ch == '\t' {
            x = next_tab_stop_px(x, tab_stop_px, min_adv);
        } else {
            x += cell;
        }
    }
    x
}

/// Computes the next horizontal scroll offset (in pixels) needed to keep `cursor_local_x`
/// comfortably visible within `[scroll_x, scroll_x + viewport_width]`.
fn compute_horizontal_scroll_for_cursor(
    current_scroll_x: f32,
    cursor_local_x: f32,
    viewport_width: f32,
    cell_px: f32,
) -> f32 {
    let viewport = viewport_width.max(16.0);
    let current = current_scroll_x.max(0.0);
    let cursor_x = cursor_local_x.max(0.0);
    let right_pad = (cell_px * 3.0).clamp(16.0, 48.0).min(viewport * 0.25);
    let left_pad = (cell_px * 2.0).clamp(8.0, 32.0).min(viewport * 0.25);

    if cursor_x < current {
        (cursor_x - left_pad).max(0.0)
    } else if cursor_x > current + (viewport - right_pad).max(4.0) {
        (cursor_x + right_pad - viewport).max(0.0)
    } else {
        current
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ScrollbarMetrics {
    track_left: f32,
    track_top: f32,
    track_right: f32,
    track_bottom: f32,
    travel_top: f32,
    travel_range: f32,
    thumb_top: f32,
    thumb_height: f32,
    max_scroll: f32,
}

impl ScrollbarMetrics {
    fn compute(
        bounds: Bounds<Pixels>,
        total_lines: usize,
        visible_lines: usize,
        scroll_offset_lines: f32,
    ) -> Option<Self> {
        Self::from_rect(
            f32::from(bounds.left()),
            f32::from(bounds.top()),
            f32::from(bounds.right()),
            f32::from(bounds.bottom()),
            total_lines,
            visible_lines,
            scroll_offset_lines,
        )
    }

    fn from_rect(
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
        total_lines: usize,
        visible_lines: usize,
        scroll_offset_lines: f32,
    ) -> Option<Self> {
        if total_lines <= 1 {
            return None;
        }
        if total_lines <= visible_lines && scroll_offset_lines <= 0.0 {
            return None;
        }
        let width = right - left;
        let height = bottom - top;
        if width <= SCROLLBAR_TRACK_WIDTH || height <= 1.0 {
            return None;
        }

        let max_scroll = (total_lines - 1) as f32;
        let pad_y = SCROLLBAR_TRACK_PADDING_Y.min(height * 0.1);
        let travel_top = top + pad_y;
        let track_height = (height - 2.0 * pad_y).max(1.0);
        // Cap thumb ratio below 1.0 so small overflows still have draggable travel room.
        let ratio = (visible_lines.max(1) as f32 / total_lines as f32).clamp(0.05, 0.85);
        let thumb_height = (track_height * ratio)
            .max(SCROLLBAR_MIN_THUMB_HEIGHT)
            .min(track_height);
        let travel_range = (track_height - thumb_height).max(0.0);
        let progress = (scroll_offset_lines / max_scroll).clamp(0.0, 1.0);
        let thumb_top = travel_top + progress * travel_range;
        let track_left = (right - SCROLLBAR_TRACK_WIDTH).max(left);

        Some(Self {
            track_left,
            track_top: top,
            track_right: right,
            track_bottom: bottom,
            travel_top,
            travel_range,
            thumb_top,
            thumb_height,
            max_scroll,
        })
    }

    fn contains_track(&self, pos: Point<Pixels>) -> bool {
        self.contains_track_xy(f32::from(pos.x), f32::from(pos.y))
    }

    fn contains_track_xy(&self, x: f32, y: f32) -> bool {
        x >= self.track_left
            && x <= self.track_right
            && y >= self.track_top
            && y <= self.track_bottom
    }

    fn contains_thumb(&self, pos: Point<Pixels>) -> bool {
        self.contains_thumb_xy(f32::from(pos.x), f32::from(pos.y))
    }

    fn contains_thumb_xy(&self, x: f32, y: f32) -> bool {
        self.contains_track_xy(x, y) && y >= self.thumb_top && y <= self.thumb_top + self.thumb_height
    }

    fn clamp_thumb_top(&self, desired_thumb_top: f32) -> f32 {
        desired_thumb_top.clamp(self.travel_top, self.travel_top + self.travel_range)
    }

    fn scroll_offset_for_thumb_top(&self, desired_thumb_top: f32) -> f32 {
        if self.travel_range <= f32::EPSILON {
            return 0.0;
        }
        let clamped_top = self.clamp_thumb_top(desired_thumb_top);
        let progress = (clamped_top - self.travel_top) / self.travel_range;
        (progress * self.max_scroll).clamp(0.0, self.max_scroll)
    }

    /// Jumps the thumb to center on `click_y` and returns `(scroll_offset_lines, grab_offset_y)`
    /// so continuing to hold and drag moves the thumb immediately without a dead zone.
    fn click_on_track(&self, click_y: f32) -> (f32, f32) {
        let new_thumb_top = self.clamp_thumb_top(click_y - self.thumb_height * 0.5);
        let new_scroll = self.scroll_offset_for_thumb_top(new_thumb_top);
        // Keep the exact pointer-to-thumb offset (even for clicks in the track's top/bottom
        // padding outside the clamped thumb) so dragging back moves immediately with no dead zone.
        let grab_offset_y = click_y - new_thumb_top;
        (new_scroll, grab_offset_y)
    }

    fn track_bounds(&self) -> Bounds<Pixels> {
        Bounds::from_corners(
            point(px(self.track_left), px(self.track_top)),
            point(px(self.track_right), px(self.track_bottom)),
        )
    }

    fn thumb_bounds(&self, active: bool) -> Bounds<Pixels> {
        let width = if active {
            SCROLLBAR_THUMB_WIDTH_ACTIVE
        } else {
            SCROLLBAR_THUMB_WIDTH_IDLE
        };
        let right_margin = if active { 3.0 } else { 4.0 };
        Bounds::new(
            point(px(self.track_right - right_margin - width), px(self.thumb_top)),
            size(px(width), px(self.thumb_height)),
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct ScrollbarDrag {
    grab_offset_y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct HorizontalScrollbarMetrics {
    track_left: f32,
    track_top: f32,
    track_right: f32,
    track_bottom: f32,
    travel_left: f32,
    travel_range: f32,
    thumb_left: f32,
    thumb_width: f32,
    max_scroll: f32,
}

impl HorizontalScrollbarMetrics {
    /// Builds horizontal scrollbar geometry only when content overflows the viewport
    /// (`content_width_px > viewport_width_px + 1.0`) or the view is already scrolled right.
    fn from_rect(
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
        content_width_px: f32,
        viewport_width_px: f32,
        scroll_offset_x: f32,
    ) -> Option<Self> {
        let viewport = viewport_width_px.max(1.0);
        let has_offscreen_text = content_width_px > viewport + 1.0;
        if !has_offscreen_text && scroll_offset_x <= 0.5 {
            return None;
        }
        let width = right - left;
        let height = bottom - top;
        if width <= 1.0 || height < HSCROLLBAR_TRACK_HEIGHT {
            return None;
        }

        let max_scroll = if has_offscreen_text {
            (content_width_px + HSCROLLBAR_END_BREATHING_PX - viewport)
                .max(scroll_offset_x)
                .max(1.0)
        } else {
            scroll_offset_x.max(1.0)
        };

        let pad_x = HSCROLLBAR_TRACK_PADDING_X.min(width * 0.1);
        let travel_left = left + pad_x;
        let track_width = (width - 2.0 * pad_x).max(1.0);
        let total_span = (viewport + max_scroll).max(viewport);
        let ratio = (viewport / total_span).clamp(0.05, 0.85);
        let thumb_width = (track_width * ratio)
            .max(HSCROLLBAR_MIN_THUMB_WIDTH)
            .min(track_width);
        let travel_range = (track_width - thumb_width).max(0.0);
        let progress = (scroll_offset_x / max_scroll).clamp(0.0, 1.0);
        let thumb_left = travel_left + progress * travel_range;
        let track_top = (bottom - HSCROLLBAR_TRACK_HEIGHT).max(top);

        Some(Self {
            track_left: left,
            track_top,
            track_right: right,
            track_bottom: bottom,
            travel_left,
            travel_range,
            thumb_left,
            thumb_width,
            max_scroll,
        })
    }

    fn contains_track(&self, pos: Point<Pixels>) -> bool {
        self.contains_track_xy(f32::from(pos.x), f32::from(pos.y))
    }

    fn contains_track_xy(&self, x: f32, y: f32) -> bool {
        x >= self.track_left
            && x <= self.track_right
            && y >= self.track_top
            && y <= self.track_bottom
    }

    fn contains_thumb(&self, pos: Point<Pixels>) -> bool {
        self.contains_thumb_xy(f32::from(pos.x), f32::from(pos.y))
    }

    fn contains_thumb_xy(&self, x: f32, y: f32) -> bool {
        self.contains_track_xy(x, y) && x >= self.thumb_left && x <= self.thumb_left + self.thumb_width
    }

    fn clamp_thumb_left(&self, desired_thumb_left: f32) -> f32 {
        desired_thumb_left.clamp(self.travel_left, self.travel_left + self.travel_range)
    }

    fn scroll_offset_for_thumb_left(&self, desired_thumb_left: f32) -> f32 {
        if self.travel_range <= f32::EPSILON {
            return 0.0;
        }
        let clamped_left = self.clamp_thumb_left(desired_thumb_left);
        let progress = (clamped_left - self.travel_left) / self.travel_range;
        (progress * self.max_scroll).clamp(0.0, self.max_scroll)
    }

    fn click_on_track(&self, click_x: f32) -> (f32, f32) {
        let new_thumb_left = self.clamp_thumb_left(click_x - self.thumb_width * 0.5);
        let new_scroll = self.scroll_offset_for_thumb_left(new_thumb_left);
        let grab_offset_x = click_x - new_thumb_left;
        (new_scroll, grab_offset_x)
    }

    fn track_bounds(&self) -> Bounds<Pixels> {
        Bounds::from_corners(
            point(px(self.track_left), px(self.track_top)),
            point(px(self.track_right), px(self.track_bottom)),
        )
    }

    fn thumb_bounds(&self, active: bool) -> Bounds<Pixels> {
        let height = if active {
            HSCROLLBAR_THUMB_HEIGHT_ACTIVE
        } else {
            HSCROLLBAR_THUMB_HEIGHT_IDLE
        };
        let bottom_margin = if active { 3.0 } else { 4.0 };
        Bounds::new(
            point(px(self.thumb_left), px(self.track_bottom - bottom_margin - height)),
            size(px(self.thumb_width), px(height)),
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct HorizontalScrollbarDrag {
    grab_offset_x: f32,
}

/// Granularity of an active left-button mouse drag selection.
///
/// Storing the anchor word/line range ensures minor mouse movement during a
/// double-click or triple-click keeps the full word or line selected instead
/// of collapsing back to a character-level drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MouseSelectionMode {
    Char,
    Word { anchor_start: usize, anchor_end: usize },
    Line { anchor_start: usize, anchor_end: usize },
}

fn apply_mouse_drag_selection(doc: &mut Document, mode: MouseSelectionMode, offset: usize) {
    match mode {
        MouseSelectionMode::Char => {
            doc.extend_selection_to(offset);
        }
        MouseSelectionMode::Word {
            anchor_start,
            anchor_end,
        } => {
            if offset < anchor_start {
                let word = doc.word_range_at(offset);
                doc.set_selection(anchor_end, word.start.min(anchor_start));
            } else if offset > anchor_end {
                let word = doc.word_range_at(offset);
                doc.set_selection(anchor_start, word.end.max(anchor_end));
            } else {
                doc.set_selection(anchor_start, anchor_end);
            }
        }
        MouseSelectionMode::Line {
            anchor_start,
            anchor_end,
        } => {
            let (line_idx, _) = doc.byte_to_line_col(offset);
            let line = doc.line_byte_range(line_idx);
            if line.start < anchor_start {
                doc.set_selection(anchor_end, line.start);
            } else if line.end > anchor_end {
                doc.set_selection(anchor_start, line.end);
            } else {
                doc.set_selection(anchor_start, anchor_end);
            }
        }
    }
}

pub struct EditorView {
    focus_handle: FocusHandle,
    pub documents: Vec<Document>,
    pub active_index: usize,
    pub closed_documents: VecDeque<Document>,
    pub next_untitled_counter: usize,
    pub syntax_registry: Arc<SyntaxRegistry>,
    pub syntax_generation: u64,
    pub theme_registry: Arc<ThemeRegistry>,
    pub settings: AppSettings,
    pub find_query: String,
    pub find_case_sensitive: bool,
    find_match_cache: RefCell<FindMatchCache>,
    highlight_cache: RefCell<HighlightCache>,
    url_cache: RefCell<UrlCache>,
    tab_stop_cache: RefCell<TabStopCache>,
    last_bounds: Option<Bounds<Pixels>>,
    last_rows: Vec<RenderedRowHitbox>,
    last_visible_lines: usize,
    last_viewport_text_width: f32,
    last_cell_px: f32,
    last_tab_stop_px: f32,
    last_max_scroll_x: f32,
    last_scrollbar: Option<ScrollbarMetrics>,
    scrollbar_drag: Option<ScrollbarDrag>,
    is_scrollbar_hovered: bool,
    last_h_scrollbar: Option<HorizontalScrollbarMetrics>,
    h_scrollbar_drag: Option<HorizontalScrollbarDrag>,
    is_h_scrollbar_hovered: bool,
    pending_scroll_cursor_x: bool,
    last_mouse_pos: Option<Point<Pixels>>,
    ctrl_held: bool,
    hovered_url_active: bool,
    hovered_url_tooltip: Option<UrlTooltipAnchor>,
    mouse_selection: Option<MouseSelectionMode>,
    scroll_zoom_accum_px: f32,
}

impl EditorView {
    pub fn new(
        documents: Vec<Document>,
        active_index: usize,
        next_untitled_counter: usize,
        syntax_registry: Arc<SyntaxRegistry>,
        theme_registry: Arc<ThemeRegistry>,
        settings: AppSettings,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut docs = documents;
        let mut counter = next_untitled_counter.max(1);
        if docs.is_empty() {
            let untitled_num = next_available_untitled_number(&docs);
            docs.push(Document::new_untitled(
                format!("tab-{}", counter),
                untitled_num,
            ));
            counter = counter.saturating_add(1);
        }
        let clamped_active = active_index.min(docs.len().saturating_sub(1));

        Self {
            focus_handle: cx.focus_handle(),
            documents: docs,
            active_index: clamped_active,
            closed_documents: VecDeque::new(),
            next_untitled_counter: counter,
            syntax_registry,
            syntax_generation: 0,
            theme_registry,
            settings,
            find_query: String::new(),
            find_case_sensitive: false,
            find_match_cache: RefCell::new(FindMatchCache::default()),
            highlight_cache: RefCell::new(HighlightCache::default()),
            url_cache: RefCell::new(UrlCache::default()),
            tab_stop_cache: RefCell::new(TabStopCache::default()),
            last_bounds: None,
            last_rows: Vec::new(),
            last_visible_lines: 24,
            last_viewport_text_width: 640.0,
            last_cell_px: 8.4,
            last_tab_stop_px: 33.6,
            last_max_scroll_x: 0.0,
            last_scrollbar: None,
            scrollbar_drag: None,
            is_scrollbar_hovered: false,
            last_h_scrollbar: None,
            h_scrollbar_drag: None,
            is_h_scrollbar_hovered: false,
            pending_scroll_cursor_x: false,
            last_mouse_pos: None,
            ctrl_held: false,
            hovered_url_active: false,
            hovered_url_tooltip: None,
            mouse_selection: None,
            scroll_zoom_accum_px: 0.0,
        }
    }

    /// Allocates a unique internal buffer ID (`tab-<N>`) that does not collide with any
    /// open tab or recently closed tab waiting to be reopened.
    pub fn allocate_tab_id(&mut self) -> String {
        loop {
            let id = format!("tab-{}", self.next_untitled_counter);
            self.next_untitled_counter = self.next_untitled_counter.saturating_add(1);
            let exists = self.documents.iter().any(|d| d.id == id)
                || self.closed_documents.iter().any(|d| d.id == id);
            if !exists {
                return id;
            }
        }
    }

    /// Creates a new untitled tab using the lowest available `"Untitled <N>"` number starting at 1.
    pub fn new_untitled_document(&mut self) -> Document {
        let id = self.allocate_tab_id();
        let untitled_num = next_available_untitled_number(&self.documents);
        Document::new_untitled(id, untitled_num)
    }

    fn ensure_find_cache(&self) {
        let doc = self.active_doc();
        let mut cache = self.find_match_cache.borrow_mut();
        if cache.doc_id == doc.id
            && cache.revision == doc.revision()
            && cache.query == self.find_query
            && cache.case_sensitive == self.find_case_sensitive
        {
            return;
        }
        cache.doc_id.clone_from(&doc.id);
        cache.revision = doc.revision();
        cache.query.clone_from(&self.find_query);
        cache.case_sensitive = self.find_case_sensitive;
        cache.matches = if self.find_query.is_empty() {
            Vec::new()
        } else {
            doc.find_all(&self.find_query, self.find_case_sensitive)
        };
    }

    pub fn find_match_count(&self) -> usize {
        if self.find_query.is_empty() {
            return 0;
        }
        self.ensure_find_cache();
        self.find_match_cache.borrow().matches.len()
    }

    fn visible_find_matches(&self, visible_start: usize, visible_end: usize) -> Vec<Range<usize>> {
        if self.find_query.is_empty() {
            return Vec::new();
        }
        self.ensure_find_cache();
        let cache = self.find_match_cache.borrow();
        let start_idx = cache.matches.partition_point(|m| m.end <= visible_start);
        cache.matches[start_idx..]
            .iter()
            .take_while(|m| m.start < visible_end)
            .cloned()
            .collect()
    }

    fn cached_highlights(&self, start_line: usize, end_line: usize) -> Ref<'_, [Vec<HighlightSpan>]> {
        let doc = self.active_doc();
        let total = doc.line_count();
        let req_start = start_line.min(total);
        let req_end = end_line.min(total).max(req_start);
        {
            let mut cache = self.highlight_cache.borrow_mut();
            let same_doc_state = cache.doc_id == doc.id
                && cache.revision == doc.revision()
                && cache.syntax_id == doc.syntax_id
                && cache.syntax_generation == self.syntax_generation;

            let window_hit =
                same_doc_state && req_start >= cache.start_line && req_end <= cache.end_line;

            if !window_hit {
                if !same_doc_state {
                    cache.doc_id.clone_from(&doc.id);
                    cache.revision = doc.revision();
                    cache.syntax_id.clone_from(&doc.syntax_id);
                    cache.syntax_generation = self.syntax_generation;
                    cache.checkpoints.clear();
                    cache.checkpoints.insert(0, false);
                }

                // Overscan ±32 lines so 1-line scroll ticks are pure cache hits with zero work.
                let win_start = req_start.saturating_sub(CACHE_OVERSCAN_LINES);
                let win_end = (req_end + CACHE_OVERSCAN_LINES).min(total);

                // Resume block-comment state from the nearest checkpoint <= win_start
                // (capped to 2,000 lines if jumping far down a huge uncached file).
                let (cp_line, cp_state) = cache
                    .checkpoints
                    .range(..=win_start)
                    .next_back()
                    .map(|(&l, &s)| (l, s))
                    .unwrap_or((0, false));
                let scan_from = if win_start.saturating_sub(cp_line) > 2_000 {
                    win_start.saturating_sub(2_000)
                } else {
                    cp_line
                };
                let start_state = if scan_from == cp_line {
                    self.syntax_registry
                        .advance_document_block_comment_state(doc, scan_from, win_start, cp_state)
                } else {
                    self.syntax_registry
                        .advance_document_block_comment_state(doc, scan_from, win_start, false)
                };

                let (spans, end_states) = self
                    .syntax_registry
                    .highlight_document_lines_from_state(doc, win_start, win_end, start_state);

                cache.checkpoints.insert(win_start, start_state);
                for (offset, &after_state) in end_states.iter().enumerate() {
                    let next_line = win_start + offset + 1;
                    if next_line.is_multiple_of(BLOCK_COMMENT_CHECKPOINT_STRIDE)
                        || next_line == win_end
                    {
                        cache.checkpoints.insert(next_line, after_state);
                    }
                }
                cache.start_line = win_start;
                cache.end_line = win_end;
                cache.spans = spans;
            }
        }
        Ref::map(self.highlight_cache.borrow(), |c| {
            let offset = req_start.saturating_sub(c.start_line);
            let len = req_end.saturating_sub(req_start);
            let end = (offset + len).min(c.spans.len());
            &c.spans[offset.min(end)..end]
        })
    }

    fn cached_urls(&self, start_line: usize, end_line: usize) -> Ref<'_, [Vec<UrlSpan>]> {
        let doc = self.active_doc();
        let total = doc.line_count();
        let req_start = start_line.min(total);
        let req_end = end_line.min(total).max(req_start);
        {
            let mut cache = self.url_cache.borrow_mut();
            let same_doc_state = cache.doc_id == doc.id && cache.revision == doc.revision();
            let window_hit =
                same_doc_state && req_start >= cache.start_line && req_end <= cache.end_line;
            if !window_hit {
                let win_start = req_start.saturating_sub(CACHE_OVERSCAN_LINES);
                let win_end = (req_end + CACHE_OVERSCAN_LINES).min(total);
                cache.doc_id.clone_from(&doc.id);
                cache.revision = doc.revision();
                cache.start_line = win_start;
                cache.end_line = win_end;
                cache.spans = (win_start..win_end)
                    .map(|idx| {
                        // Cap URL scanning on multi-MB minified lines to avoid regex stalls.
                        let text = doc.line_text_prefix(idx, 4_096);
                        find_urls_in_line(&text)
                    })
                    .collect();
            }
        }
        Ref::map(self.url_cache.borrow(), |c| {
            let offset = req_start.saturating_sub(c.start_line);
            let len = req_end.saturating_sub(req_start);
            let end = (offset + len).min(c.spans.len());
            &c.spans[offset.min(end)..end]
        })
    }

    /// Returns the detected URL directly under `position` using exact pixel bounds
    /// so clicking in the gutter or trailing empty space never triggers a link.
    fn url_at_position(&self, position: Point<Pixels>) -> Option<&str> {
        self.url_hover_at_position(position).map(|(url, _)| url)
    }

    /// Returns the detected URL and its tooltip anchor bounds directly under `position`.
    fn url_hover_at_position(&self, position: Point<Pixels>) -> Option<(&str, UrlTooltipAnchor)> {
        for row in &self.last_rows {
            if position.y >= row.top && position.y <= row.bottom {
                if position.x < row.clip_left {
                    return None;
                }
                for hit in &row.url_hitboxes {
                    if position.x >= hit.start_x && position.x <= hit.end_x {
                        return Some((
                            hit.url.as_str(),
                            UrlTooltipAnchor {
                                anchor_x: f32::from(hit.start_x),
                                row_top: f32::from(row.top),
                                row_bottom: f32::from(row.bottom),
                            },
                        ));
                    }
                }
                return None;
            }
        }
        None
    }

    fn sync_hovered_url(&mut self) -> bool {
        let next_tooltip = if !self.is_scrollbar_hovered
            && self.scrollbar_drag.is_none()
            && !self.is_h_scrollbar_hovered
            && self.h_scrollbar_drag.is_none()
            && self.mouse_selection.is_none()
        {
            self.last_mouse_pos
                .and_then(|pos| self.url_hover_at_position(pos).map(|(_, anchor)| anchor))
        } else {
            None
        };
        let next_active = self.ctrl_held && next_tooltip.is_some();
        if next_active != self.hovered_url_active || next_tooltip != self.hovered_url_tooltip {
            self.hovered_url_active = next_active;
            self.hovered_url_tooltip = next_tooltip;
            true
        } else {
            false
        }
    }

    pub fn palette(&self) -> ThemePalette {
        self.theme_registry.get_or_fallback(&self.settings.theme_id)
    }

    pub fn active_doc(&self) -> &Document {
        &self.documents[self.active_index]
    }

    pub fn active_doc_mut(&mut self) -> &mut Document {
        &mut self.documents[self.active_index]
    }

    /// Returns `true` when the active document is still loading asynchronously,
    /// disabling all editor input, selection, scrolling, and mutations until ready.
    pub fn is_disabled(&self) -> bool {
        self.active_doc().is_loading()
    }

    pub fn line_height_px(&self) -> Pixels {
        px((self.settings.effective_font_size() * 1.55).round())
    }

    pub fn ensure_cursor_visible(&mut self) {
        let visible = self.last_visible_lines.max(3);
        let word_wrap = self.settings.word_wrap;
        let viewport_w = self.last_viewport_text_width.max(80.0);
        let cell_px = self.last_cell_px.max(6.0);
        let tab_stop_px = self.last_tab_stop_px.max(cell_px);

        let doc = self.active_doc_mut();
        let cursor_byte = doc.cursor_offset();
        let (cursor_line, cursor_col) = doc.byte_to_line_col(cursor_byte);
        let current_top = doc.scroll_offset_lines.max(0.0);
        let cursor_f = cursor_line as f32;

        if cursor_f < current_top {
            doc.scroll_offset_lines = cursor_f;
        } else if cursor_f >= current_top + (visible.saturating_sub(1)) as f32 {
            doc.scroll_offset_lines = (cursor_f - (visible.saturating_sub(2)) as f32).max(0.0);
        }

        if word_wrap {
            doc.scroll_offset_x = 0.0;
            self.pending_scroll_cursor_x = false;
        } else {
            let line_range = doc.line_byte_range(cursor_line);
            let prefix_end = cursor_byte.clamp(line_range.start, line_range.end);
            let est_cursor_x = if prefix_end.saturating_sub(line_range.start)
                <= MAX_UNWRAPPED_RENDER_CHARS * 4
            {
                let prefix = doc.slice_bytes(line_range.start..prefix_end);
                estimate_line_prefix_width_px(&prefix, cell_px, tab_stop_px)
            } else {
                (cursor_col.min(MAX_UNWRAPPED_RENDER_CHARS) as f32) * cell_px
            };
            doc.scroll_offset_x = compute_horizontal_scroll_for_cursor(
                doc.scroll_offset_x,
                est_cursor_x,
                viewport_w,
                cell_px,
            );
            self.pending_scroll_cursor_x = true;
        }
    }

    fn notify_edit(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.ensure_cursor_visible();
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(EditorViewEvent::ContentChanged);
        cx.notify();
    }

    fn notify_selection(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.ensure_cursor_visible();
        window.notify_text_selection_changed(&self.focus_handle);
        cx.emit(EditorViewEvent::SelectionChanged);
        cx.notify();
    }

    fn doc_offset_for_mouse(&self, position: Point<Pixels>) -> usize {
        if self.last_rows.is_empty() {
            return 0;
        }
        if let Some(first) = self.last_rows.first()
            && position.y < first.top
        {
            return first.doc_byte_for_x(position.x);
        }
        for row in &self.last_rows {
            if position.y >= row.top && position.y <= row.bottom {
                return row.doc_byte_for_x(position.x);
            }
        }
        if let Some(last) = self.last_rows.last() {
            return last.doc_byte_for_x(position.x);
        }
        self.active_doc().len_bytes()
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            return;
        }
        if let Some(sb) = self.last_scrollbar
            && sb.contains_track(event.position)
        {
            self.mouse_selection = None;
            self.pending_scroll_cursor_x = false;
            let click_y = f32::from(event.position.y);
            if sb.contains_thumb(event.position) {
                self.scrollbar_drag = Some(ScrollbarDrag {
                    grab_offset_y: (click_y - sb.thumb_top).clamp(0.0, sb.thumb_height),
                });
            } else {
                let (new_scroll, grab_offset_y) = sb.click_on_track(click_y);
                let max_scroll = (self.active_doc().line_count().saturating_sub(1)) as f32;
                self.active_doc_mut().scroll_offset_lines = new_scroll.clamp(0.0, max_scroll);
                self.scrollbar_drag = Some(ScrollbarDrag { grab_offset_y });
            }
            self.is_scrollbar_hovered = true;
            self.hovered_url_active = false;
            self.hovered_url_tooltip = None;
            cx.notify();
            return;
        }

        if let Some(hsb) = self.last_h_scrollbar
            && hsb.contains_track(event.position)
        {
            self.mouse_selection = None;
            self.pending_scroll_cursor_x = false;
            let click_x = f32::from(event.position.x);
            if hsb.contains_thumb(event.position) {
                self.h_scrollbar_drag = Some(HorizontalScrollbarDrag {
                    grab_offset_x: (click_x - hsb.thumb_left).clamp(0.0, hsb.thumb_width),
                });
            } else {
                let (new_scroll_x, grab_offset_x) = hsb.click_on_track(click_x);
                self.active_doc_mut().scroll_offset_x = new_scroll_x.clamp(0.0, hsb.max_scroll);
                self.h_scrollbar_drag = Some(HorizontalScrollbarDrag { grab_offset_x });
            }
            self.is_h_scrollbar_hovered = true;
            self.hovered_url_active = false;
            self.hovered_url_tooltip = None;
            cx.notify();
            return;
        }

        // Ctrl + Left Click on a detected web URL opens it in the default browser.
        if event.modifiers.control
            && !event.modifiers.alt
            && !event.modifiers.shift
            && event.click_count == 1
            && let Some(raw_url) = self.url_at_position(event.position)
            && let Some(safe_url) = sanitize_openable_url(raw_url)
        {
            window.focus(&self.focus_handle, cx);
            self.mouse_selection = None;
            cx.open_url(&safe_url);
            return;
        }

        window.focus(&self.focus_handle, cx);
        self.hovered_url_active = false;
        self.hovered_url_tooltip = None;
        let offset = self.doc_offset_for_mouse(event.position);
        let had_marked = self.active_doc().marked_range.is_some();
        if event.modifiers.shift {
            self.active_doc_mut().extend_selection_to(offset);
            self.mouse_selection = Some(MouseSelectionMode::Char);
        } else if event.click_count == 2 {
            let doc = self.active_doc_mut();
            let range = doc.word_range_at(offset);
            doc.set_selection(range.start, range.end);
            self.mouse_selection = Some(MouseSelectionMode::Word {
                anchor_start: range.start,
                anchor_end: range.end,
            });
        } else if event.click_count >= 3 {
            let doc = self.active_doc_mut();
            let (line_idx, _) = doc.byte_to_line_col(offset);
            let range = doc.line_byte_range(line_idx);
            doc.set_selection(range.start, range.end);
            self.mouse_selection = Some(MouseSelectionMode::Line {
                anchor_start: range.start,
                anchor_end: range.end,
            });
        } else {
            self.active_doc_mut().set_cursor(offset);
            self.mouse_selection = Some(MouseSelectionMode::Char);
        }
        if had_marked {
            self.active_doc_mut().marked_range = None;
            window.notify_text_input_changed(&self.focus_handle);
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.emit(EditorViewEvent::SelectionChanged);
        cx.notify();
    }

    fn on_right_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            return;
        }
        if let Some(sb) = self.last_scrollbar
            && sb.contains_track(event.position)
        {
            return;
        }
        if let Some(hsb) = self.last_h_scrollbar
            && hsb.contains_track(event.position)
        {
            return;
        }
        window.focus(&self.focus_handle, cx);
        self.mouse_selection = None;
        self.hovered_url_active = false;
        self.hovered_url_tooltip = None;
        let offset = self.doc_offset_for_mouse(event.position);
        let sel = self.active_doc().selected_range();
        if sel.is_empty() || offset < sel.start || offset > sel.end {
            self.active_doc_mut().set_cursor(offset);
            window.notify_text_selection_changed(&self.focus_handle);
            cx.emit(EditorViewEvent::SelectionChanged);
        }
        cx.emit(EditorViewEvent::ContextMenuRequested(event.position));
        cx.notify();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.mouse_selection = None;
        let drag_ended =
            self.scrollbar_drag.take().is_some() || self.h_scrollbar_drag.take().is_some();
        let hover_changed = self.sync_hovered_url();
        if drag_ended || hover_changed {
            cx.notify();
        }
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            self.mouse_selection = None;
            self.scrollbar_drag = None;
            self.h_scrollbar_drag = None;
            self.is_scrollbar_hovered = false;
            self.is_h_scrollbar_hovered = false;
            self.hovered_url_active = false;
            self.hovered_url_tooltip = None;
            return;
        }
        self.last_mouse_pos = Some(event.position);
        self.ctrl_held = event.modifiers.control;

        if event.pressed_button != Some(MouseButton::Left) {
            self.mouse_selection = None;
            let cleared =
                self.scrollbar_drag.take().is_some() || self.h_scrollbar_drag.take().is_some();
            if cleared {
                cx.notify();
            }
        }

        if let Some(drag) = self.scrollbar_drag {
            if let Some(sb) = self.last_scrollbar {
                let desired_thumb_top = f32::from(event.position.y) - drag.grab_offset_y;
                let max_scroll = (self.active_doc().line_count().saturating_sub(1)) as f32;
                let next_scroll = sb
                    .scroll_offset_for_thumb_top(desired_thumb_top)
                    .clamp(0.0, max_scroll);
                let doc = self.active_doc_mut();
                if (doc.scroll_offset_lines - next_scroll).abs() > f32::EPSILON {
                    doc.scroll_offset_lines = next_scroll;
                    cx.notify();
                }
            }
            return;
        }

        if let Some(drag) = self.h_scrollbar_drag {
            if let Some(hsb) = self.last_h_scrollbar {
                let desired_thumb_left = f32::from(event.position.x) - drag.grab_offset_x;
                let next_scroll_x = hsb
                    .scroll_offset_for_thumb_left(desired_thumb_left)
                    .clamp(0.0, hsb.max_scroll);
                let doc = self.active_doc_mut();
                if (doc.scroll_offset_x - next_scroll_x).abs() > f32::EPSILON {
                    doc.scroll_offset_x = next_scroll_x;
                    cx.notify();
                }
            }
            return;
        }

        if let Some(mode) = self.mouse_selection {
            if !self.settings.word_wrap
                && let Some(bounds) = self.last_bounds
            {
                let clip_left = self
                    .last_rows
                    .first()
                    .map_or(bounds.left(), |r| r.clip_left);
                let right_edge = bounds.right() - px(SCROLLBAR_TRACK_WIDTH);
                let step = (self.last_cell_px * 2.0).max(16.0);
                let max_x = self.last_max_scroll_x;
                if event.position.x > right_edge && max_x > 0.0 {
                    let doc = self.active_doc_mut();
                    doc.scroll_offset_x = (doc.scroll_offset_x + step).clamp(0.0, max_x);
                } else if event.position.x < clip_left {
                    let doc = self.active_doc_mut();
                    doc.scroll_offset_x = (doc.scroll_offset_x - step).max(0.0);
                }
            }
            let offset = self.doc_offset_for_mouse(event.position);
            apply_mouse_drag_selection(self.active_doc_mut(), mode, offset);
            window.notify_text_selection_changed(&self.focus_handle);
            cx.emit(EditorViewEvent::SelectionChanged);
            cx.notify();
            return;
        }

        let hovered = self
            .last_scrollbar
            .is_some_and(|sb| sb.contains_track(event.position));
        let h_hovered = self
            .last_h_scrollbar
            .is_some_and(|hsb| hsb.contains_track(event.position));
        let mut changed = false;
        if hovered != self.is_scrollbar_hovered {
            self.is_scrollbar_hovered = hovered;
            changed = true;
        }
        if h_hovered != self.is_h_scrollbar_hovered {
            self.is_h_scrollbar_hovered = h_hovered;
            changed = true;
        }
        if self.sync_hovered_url() {
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    fn on_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ctrl_held = event.modifiers.control;
        if self.sync_hovered_url() {
            cx.notify();
        }
    }

    fn on_scroll(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            return;
        }
        let zoom_modifier = if cfg!(target_os = "macos") {
            event.modifiers.platform || event.modifiers.control
        } else {
            event.modifiers.control
        };
        if zoom_modifier {
            let direction = consume_zoom_scroll_delta(&mut self.scroll_zoom_accum_px, event.delta);
            cx.stop_propagation();
            if direction != 0 {
                cx.emit(EditorViewEvent::ZoomScroll(direction));
            }
            return;
        }
        self.scroll_zoom_accum_px = 0.0;

        let lh = self.line_height_px();
        let delta_px = event.delta.pixel_delta(lh);
        let word_wrap = self.settings.word_wrap;
        let max_scroll_x = self.last_max_scroll_x;
        let dx = f32::from(delta_px.x);
        let dy = f32::from(delta_px.y);

        // Support native horizontal trackpad/tilt-wheel deltas and Shift+Mouse Wheel when unwrapped.
        if !word_wrap && (dx.abs() > f32::EPSILON || (event.modifiers.shift && dy.abs() > f32::EPSILON))
        {
            let horiz_delta = if dx.abs() > f32::EPSILON {
                -dx
            } else {
                -dy * 1.5
            };
            self.pending_scroll_cursor_x = false;
            let doc = self.active_doc_mut();
            let next_x = (doc.scroll_offset_x + horiz_delta).clamp(0.0, max_scroll_x);
            if (next_x - doc.scroll_offset_x).abs() > f32::EPSILON {
                doc.scroll_offset_x = next_x;
                cx.notify();
            }
            if event.modifiers.shift {
                return;
            }
        }

        let delta_lines: f32 = -(dy / f32::from(lh));
        let max_scroll = (self.active_doc().line_count().saturating_sub(1)) as f32;
        let doc = self.active_doc_mut();
        doc.scroll_offset_lines = (doc.scroll_offset_lines + delta_lines).clamp(0.0, max_scroll);
        cx.notify();
    }

    // Action handlers
    fn on_backspace(&mut self, _: &EditorBackspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        if self.active_doc_mut().backspace() {
            self.notify_edit(window, cx);
        }
    }

    fn on_delete_word_backward(
        &mut self,
        _: &EditorDeleteWordBackward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            return;
        }
        if self.active_doc_mut().delete_word_backward() {
            self.notify_edit(window, cx);
        }
    }

    fn on_delete(&mut self, _: &EditorDelete, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        if self.active_doc_mut().delete_forward() {
            self.notify_edit(window, cx);
        }
    }

    fn on_enter(&mut self, _: &EditorEnter, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        let auto_close_tags = self
            .syntax_registry
            .auto_close_tags_for(&self.active_doc().syntax_id);
        self.active_doc_mut()
            .insert_newline_auto_indent_with_options(auto_close_tags);
        self.notify_edit(window, cx);
    }

    fn on_tab(&mut self, _: &EditorTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        let doc = self.active_doc_mut();
        let style = doc.indent_style;
        let spaces = doc.clamped_indent_spaces();
        doc.indent_selection(style, spaces);
        self.notify_edit(window, cx);
    }

    fn on_backtab(&mut self, _: &EditorBacktab, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        let doc = self.active_doc_mut();
        let spaces = doc.clamped_indent_spaces();
        doc.unindent_selection(spaces);
        self.notify_edit(window, cx);
    }

    fn on_left(&mut self, _: &EditorLeft, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_left(false);
        self.notify_selection(window, cx);
    }

    fn on_right(&mut self, _: &EditorRight, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_right(false);
        self.notify_selection(window, cx);
    }

    fn on_up(&mut self, _: &EditorUp, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_vertical(-1, false);
        self.notify_selection(window, cx);
    }

    fn on_down(&mut self, _: &EditorDown, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_vertical(1, false);
        self.notify_selection(window, cx);
    }

    fn on_word_left(&mut self, _: &EditorWordLeft, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_word_left(false);
        self.notify_selection(window, cx);
    }

    fn on_word_right(&mut self, _: &EditorWordRight, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_word_right(false);
        self.notify_selection(window, cx);
    }

    fn on_home(&mut self, _: &EditorHome, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_line_home(false);
        self.notify_selection(window, cx);
    }

    fn on_end(&mut self, _: &EditorEnd, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_line_end(false);
        self.notify_selection(window, cx);
    }

    fn on_doc_start(&mut self, _: &EditorDocStart, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_document_start(false);
        self.notify_selection(window, cx);
    }

    fn on_doc_end(&mut self, _: &EditorDocEnd, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_document_end(false);
        self.notify_selection(window, cx);
    }

    fn on_page_up(&mut self, _: &EditorPageUp, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        let step = -(self.last_visible_lines.max(4) as isize - 2);
        self.active_doc_mut().move_vertical(step, false);
        self.notify_selection(window, cx);
    }

    fn on_page_down(&mut self, _: &EditorPageDown, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        let step = self.last_visible_lines.max(4) as isize - 2;
        self.active_doc_mut().move_vertical(step, false);
        self.notify_selection(window, cx);
    }

    fn on_select_left(&mut self, _: &EditorSelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_left(true);
        self.notify_selection(window, cx);
    }

    fn on_select_right(
        &mut self,
        _: &EditorSelectRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_right(true);
        self.notify_selection(window, cx);
    }

    fn on_select_up(&mut self, _: &EditorSelectUp, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_vertical(-1, true);
        self.notify_selection(window, cx);
    }

    fn on_select_down(&mut self, _: &EditorSelectDown, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_vertical(1, true);
        self.notify_selection(window, cx);
    }

    fn on_select_word_left(
        &mut self,
        _: &EditorSelectWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_word_left(true);
        self.notify_selection(window, cx);
    }

    fn on_select_word_right(
        &mut self,
        _: &EditorSelectWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_word_right(true);
        self.notify_selection(window, cx);
    }

    fn on_select_home(&mut self, _: &EditorSelectHome, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_line_home(true);
        self.notify_selection(window, cx);
    }

    fn on_select_end(&mut self, _: &EditorSelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_line_end(true);
        self.notify_selection(window, cx);
    }

    fn on_select_doc_start(
        &mut self,
        _: &EditorSelectDocStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_document_start(true);
        self.notify_selection(window, cx);
    }

    fn on_select_doc_end(
        &mut self,
        _: &EditorSelectDocEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().move_document_end(true);
        self.notify_selection(window, cx);
    }

    pub fn trigger_select_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_select_all(&EditorSelectAll, window, cx);
    }

    pub fn trigger_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_copy(&EditorCopy, window, cx);
    }

    pub fn trigger_cut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_cut(&EditorCut, window, cx);
    }

    pub fn trigger_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_paste(&EditorPaste, window, cx);
    }

    pub fn trigger_undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_undo(&EditorUndo, window, cx);
    }

    pub fn trigger_redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_redo(&EditorRedo, window, cx);
    }

    pub fn trigger_duplicate_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_duplicate_line(&EditorDuplicateLine, window, cx);
    }

    pub fn trigger_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_delete(&EditorDelete, window, cx);
    }

    pub fn trigger_delete_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_delete_line(&EditorDeleteLine, window, cx);
    }

    pub fn trigger_uppercase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        if self.active_doc_mut().transform_selection_uppercase() {
            self.notify_edit(window, cx);
        }
    }

    pub fn trigger_lowercase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        if self.active_doc_mut().transform_selection_lowercase() {
            self.notify_edit(window, cx);
        }
    }

    pub fn trigger_sort_lines(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        if self.active_doc_mut().sort_selected_lines() {
            self.notify_edit(window, cx);
        }
    }

    pub fn trigger_trim_whitespace(&mut self, window: &mut Window, cx: &mut Context<Self>) -> usize {
        if self.is_disabled() {
            return 0;
        }
        let count = self.active_doc_mut().trim_trailing_whitespace();
        if count > 0 {
            self.notify_edit(window, cx);
        }
        count
    }

    fn on_select_all(&mut self, _: &EditorSelectAll, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().select_all();
        window.notify_text_selection_changed(&self.focus_handle);
        cx.emit(EditorViewEvent::SelectionChanged);
        cx.notify();
    }

    fn on_copy(&mut self, _: &EditorCopy, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        let doc = self.active_doc();
        let text = if doc.has_selection() {
            doc.selected_text()
        } else {
            let (line_idx, _) = doc.byte_to_line_col(doc.cursor_offset());
            format!("{}\n", doc.line_text(line_idx))
        };
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn on_cut(&mut self, _: &EditorCut, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        let doc = self.active_doc_mut();
        if doc.has_selection() {
            let text = doc.selected_text();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            let sel = doc.selected_range();
            doc.replace_byte_range(sel, "");
            self.notify_edit(window, cx);
        }
    }

    fn on_paste(&mut self, _: &EditorPaste, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let doc = self.active_doc();
            let target = doc.marked_range.clone().unwrap_or_else(|| doc.selected_range());
            if !doc.can_accept_replacement(target, &text) {
                cx.emit(EditorViewEvent::StatusNotice(
                    "Paste blocked: exceeds 50 MB document limit".to_owned(),
                ));
                return;
            }
            self.active_doc_mut().insert_text(&text);
            self.notify_edit(window, cx);
        }
    }

    fn on_undo(&mut self, _: &EditorUndo, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        if self.active_doc_mut().undo() {
            self.notify_edit(window, cx);
        }
    }

    fn on_redo(&mut self, _: &EditorRedo, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        if self.active_doc_mut().redo() {
            self.notify_edit(window, cx);
        }
    }

    fn on_duplicate_line(
        &mut self,
        _: &EditorDuplicateLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().duplicate_current_line();
        self.notify_edit(window, cx);
    }

    fn on_delete_line(
        &mut self,
        _: &EditorDeleteLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            return;
        }
        if self.active_doc_mut().delete_selected_lines() {
            self.notify_edit(window, cx);
        }
    }
}

impl EventEmitter<EditorViewEvent> for EditorView {}

impl Focusable for EditorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for EditorView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let doc = self.active_doc();
        let utf8_range = doc.utf16_range_to_utf8(&range_utf16);
        actual_range.replace(doc.utf8_range_to_utf16(&utf8_range));
        Some(doc.slice_bytes(utf8_range))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let doc = self.active_doc();
        let sel = doc.selected_range();
        Some(UTF16Selection {
            range: doc.utf8_range_to_utf16(&sel),
            reversed: doc.is_selection_reversed(),
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            return;
        }
        let doc = self.active_doc_mut();
        let utf8 = doc.utf16_range_to_utf8(&range_utf16);
        doc.set_selection(utf8.start, utf8.end);
        self.notify_selection(window, cx);
    }

    fn text_length_utf16(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        Some(self.active_doc().len_utf16())
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        let doc = self.active_doc();
        doc.marked_range
            .as_ref()
            .map(|r| doc.utf8_range_to_utf16(r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() {
            return;
        }
        self.active_doc_mut().marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            return;
        }
        let auto_close_tags = self
            .syntax_registry
            .auto_close_tags_for(&self.active_doc().syntax_id);
        let doc = self.active_doc_mut();
        let target = range_utf16
            .as_ref()
            .map(|r| doc.utf16_range_to_utf8(r))
            .or_else(|| doc.marked_range.clone())
            .unwrap_or_else(|| doc.selected_range());
        if doc.marked_range.is_none() && target == doc.selected_range() {
            doc.insert_typed_text_with_options(new_text, auto_close_tags);
        } else {
            doc.replace_byte_range(target, new_text);
        }
        self.notify_edit(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() {
            return;
        }
        let doc = self.active_doc_mut();
        let had_marked = doc.marked_range.is_some();
        let target = range_utf16
            .as_ref()
            .map(|r| doc.utf16_range_to_utf8(r))
            .or_else(|| doc.marked_range.clone())
            .unwrap_or_else(|| doc.selected_range());
        let inserted = doc.replace_and_mark_byte_range(target, new_text, !had_marked);
        if let Some(rel_sel_utf16) = new_selected_range_utf16 {
            let base_utf16 = doc.utf8_to_utf16_offset(inserted.start);
            let max_utf16 = doc.utf8_to_utf16_offset(inserted.end);
            let sel_utf8 = doc.utf16_range_to_utf8(
                &(base_utf16.saturating_add(rel_sel_utf16.start).min(max_utf16)
                    ..base_utf16.saturating_add(rel_sel_utf16.end).min(max_utf16)),
            );
            doc.set_selection(sel_utf8.start, sel_utf8.end);
        }
        self.notify_edit(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let utf8 = self.active_doc().utf16_range_to_utf8(&range_utf16);
        for row in &self.last_rows {
            let row_end = row.doc_byte_start + row.doc_byte_len;
            if utf8.start >= row.doc_byte_start && utf8.start <= row_end {
                let x1 = row.x_for_doc_byte(utf8.start);
                let x2 = row.x_for_doc_byte(utf8.end.min(row_end));
                return Some(Bounds::from_corners(point(x1, row.top), point(x2, row.bottom)));
            }
        }
        Some(Bounds::new(bounds.origin, size(px(2.0), self.line_height_px())))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        pt: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let utf8 = self.doc_offset_for_mouse(pt);
        Some(self.active_doc().utf8_to_utf16_offset(utf8))
    }
}

struct EditorCanvasElement {
    editor: Entity<EditorView>,
}

struct VisualSegment {
    line_idx: usize,
    is_first_segment: bool,
    doc_byte_start: usize,
    line_local_range: Range<usize>,
}

struct PaintedRow {
    gutter_line: Option<ShapedLine>,
    gutter_pos: Point<Pixels>,
    active_bg: Option<PaintQuad>,
    occurrence_quads: Vec<PaintQuad>,
    find_quads: Vec<PaintQuad>,
    bracket_quads: Vec<PaintQuad>,
    selection_quad: Option<PaintQuad>,
    whitespace_quads: Vec<PaintQuad>,
    tab_marker_positions: Vec<Point<Pixels>>,
    nbsp_marker_positions: Vec<Point<Pixels>>,
    invisible_marker_positions: Vec<Point<Pixels>>,
    eol_marker_pos: Option<Point<Pixels>>,
    cursor_quad: Option<PaintQuad>,
    hitbox: RenderedRowHitbox,
}

struct HiddenCharGlyphs {
    tab: ShapedLine,
    nbsp: ShapedLine,
    invisible: ShapedLine,
    eol: ShapedLine,
}

struct CanvasPrepaint {
    gutter_bg: Option<PaintQuad>,
    gutter_border: Option<PaintQuad>,
    text_clip_bounds: Bounds<Pixels>,
    scrollbar_track: Option<PaintQuad>,
    scrollbar_thumb: Option<PaintQuad>,
    scrollbar_metrics: Option<ScrollbarMetrics>,
    h_scrollbar_track: Option<PaintQuad>,
    h_scrollbar_thumb: Option<PaintQuad>,
    h_scrollbar_metrics: Option<HorizontalScrollbarMetrics>,
    max_scroll_x: f32,
    viewport_text_width: f32,
    cell_px: f32,
    tab_stop_px: f32,
    refined_scroll_x: Option<f32>,
    hidden_glyphs: Option<HiddenCharGlyphs>,
    rows: Vec<PaintedRow>,
    visible_line_capacity: usize,
}

impl Element for EditorCanvasElement {
    type RequestLayoutState = ();
    type PrepaintState = CanvasPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let view = self.editor.read(cx);
        let doc = view.active_doc();
        let palette = view.palette();
        let font_size = px(view.settings.effective_font_size());
        let line_height = view.line_height_px();
        if doc.is_loading() {
            let visible_capacity = ((f32::from(bounds.size.height) / f32::from(line_height))
                .ceil() as usize)
                .max(1);
            return CanvasPrepaint {
                gutter_bg: None,
                gutter_border: None,
                text_clip_bounds: bounds,
                scrollbar_track: None,
                scrollbar_thumb: None,
                scrollbar_metrics: None,
                h_scrollbar_track: None,
                h_scrollbar_thumb: None,
                h_scrollbar_metrics: None,
                max_scroll_x: 0.0,
                viewport_text_width: f32::from(bounds.size.width).max(40.0),
                cell_px: (f32::from(font_size) * 0.6).max(6.0),
                tab_stop_px: (f32::from(font_size) * 0.6 * doc.clamped_indent_spaces() as f32)
                    .max(6.0),
                refined_scroll_x: None,
                hidden_glyphs: None,
                rows: Vec::new(),
                visible_line_capacity: visible_capacity,
            };
        }
        let show_whitespace = view.settings.show_whitespace;
        let text_style = window.text_style();
        let base_font = text_style.font();

        let marker_color = Rgba {
            a: 0.58,
            ..palette.text_muted
        };
        let control_color = Rgba {
            a: 0.82,
            ..palette.dirty_dot
        };
        let eol_pill_bg = Rgba {
            a: 0.55,
            ..palette.border_subtle
        };
        let hidden_glyphs = show_whitespace.then(|| {
            let shape_marker = |text: &str, size_px: Pixels, color: Rgba, window: &mut Window| {
                let run = TextRun {
                    len: text.len(),
                    font: base_font.clone(),
                    color: color.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                window.text_system().shape_line(
                    SharedString::from(text.to_owned()),
                    size_px,
                    &[run],
                    None,
                )
            };
            let invisible_size = px((f32::from(font_size) * 0.86).max(8.0));
            let eol_size = px((f32::from(font_size) * 0.68).max(7.5));
            HiddenCharGlyphs {
                tab: shape_marker("→", font_size, marker_color, window),
                nbsp: shape_marker("°", font_size, marker_color, window),
                invisible: shape_marker("◊", invisible_size, control_color, window),
                eol: shape_marker(doc.line_ending.label(), eol_size, marker_color, window),
            }
        });

        let total_lines = doc.line_count();
        let digits = total_lines.to_string().len().max(3);
        let gutter_width = if view.settings.show_line_numbers {
            px((digits as f32 * f32::from(font_size) * 0.62) + 26.0)
        } else {
            px(0.0)
        };
        let text_padding_left = px(14.0);
        let clip_left = bounds.left() + gutter_width;
        let text_origin_x = clip_left + text_padding_left;
        let scroll_offset_x = if view.settings.word_wrap {
            0.0
        } else {
            doc.scroll_offset_x.max(0.0)
        };
        let text_left = text_origin_x - px(scroll_offset_x);

        let visible_capacity = ((f32::from(bounds.size.height) / f32::from(line_height)).ceil()
            as usize)
            .max(1);
        let visible_full_lines = ((f32::from(bounds.size.height) / f32::from(line_height)).floor()
            as usize)
            .max(1);
        let has_vertical_scrollbar = total_lines > 1
            && (total_lines > visible_full_lines || doc.scroll_offset_lines > 0.0);
        let right_reserve = if has_vertical_scrollbar {
            SCROLLBAR_TRACK_WIDTH + 2.0
        } else {
            16.0
        };
        let text_area_width = (f32::from(bounds.size.width)
            - f32::from(gutter_width)
            - f32::from(text_padding_left)
            - right_reserve)
            .max(40.0);

        let start_line = (doc.scroll_offset_lines.floor() as usize)
            .min(total_lines.saturating_sub(1));
        let max_logical_end = (start_line + visible_capacity + 2).min(total_lines);

        let line_highlights = view.cached_highlights(start_line, max_logical_end);
        let line_urls = view.cached_urls(start_line, max_logical_end);

        let selected_range = doc.selected_range();
        let cursor_byte = doc.cursor_offset();
        let (cursor_line, cursor_col) = doc.byte_to_line_col(cursor_byte);

        // Slice cached find matches intersecting the visible viewport in O(log M).
        let visible_doc_start = doc.line_byte_range(start_line).start;
        let visible_doc_end = doc
            .line_byte_range(max_logical_end.saturating_sub(1))
            .end;
        let find_matches = view.visible_find_matches(visible_doc_start, visible_doc_end);
        let selection_occurrences =
            doc.find_selection_occurrences_in_range(visible_doc_start..visible_doc_end);
        let matching_brackets = doc.matching_bracket_pair();

        let is_dark_theme = palette.appearance == ThemeAppearance::Dark;
        // Border-only highlight for matching occurrences: no background tint, crisp 1px outline.
        let occurrence_border = Rgba {
            a: if is_dark_theme { 0.65 } else { 0.55 },
            ..palette.accent
        };
        let bracket_bg = Rgba {
            a: if is_dark_theme { 0.24 } else { 0.18 },
            ..palette.cursor
        };
        let bracket_border = Rgba {
            a: if is_dark_theme { 0.80 } else { 0.72 },
            ..palette.cursor
        };

        let approx_char_width = (f32::from(font_size) * 0.6).max(6.0);
        let wrap_cols = ((text_area_width / approx_char_width).floor() as usize).max(16);
        let tab_spaces = doc.clamped_indent_spaces();
        let font_size_bits = f32::from(font_size).to_bits();

        // Reuse cached tab-stop width unless font family, font size, or tab width changed.
        let tab_stop_px = {
            let mut cache = view.tab_stop_cache.borrow_mut();
            if cache.font_family == view.settings.font_family
                && cache.font_size_bits == font_size_bits
                && cache.tab_spaces == tab_spaces
                && cache.tab_stop_px.is_finite()
                && cache.tab_stop_px > 0.0
            {
                cache.tab_stop_px
            } else {
                let tab_sample = "0".repeat(tab_spaces);
                let tab_sample_run = TextRun {
                    len: tab_sample.len(),
                    font: base_font.clone(),
                    color: palette.syntax.plain.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let measured_tab_w = f32::from(
                    window
                        .text_system()
                        .shape_line(
                            SharedString::from(tab_sample),
                            font_size,
                            &[tab_sample_run],
                            None,
                        )
                        .width(),
                );
                let resolved = if measured_tab_w.is_finite() && measured_tab_w > 0.0 {
                    measured_tab_w
                } else {
                    (f32::from(font_size) * 0.6 * tab_spaces as f32).max(1.0)
                };
                cache.font_family.clone_from(&view.settings.font_family);
                cache.font_size_bits = font_size_bits;
                cache.tab_spaces = tab_spaces;
                cache.tab_stop_px = resolved;
                resolved
            }
        };
        let cell_px = tab_stop_px / tab_spaces as f32;
        let min_tab_advance_px = (cell_px * 0.25).max(0.25);

        // Bound per-line character materialization to what can actually appear in the
        // scrolled viewport (and up to the cursor on unwrapped lines) so huge minified
        // blobs never stall prepaint while long normal lines remain fully editable.
        let max_rows_needed = visible_capacity + 1;
        let max_line_chars = if view.settings.word_wrap {
            wrap_cols
                .saturating_mul(max_rows_needed.saturating_add(1))
                .saturating_add(64)
        } else {
            let scrolled_cols =
                ((scroll_offset_x + text_area_width) / approx_char_width).ceil() as usize;
            let cursor_needed = if cursor_line >= start_line && cursor_line < max_logical_end {
                cursor_col
            } else {
                0
            };
            scrolled_cols
                .max(cursor_needed)
                .saturating_add(128)
                .clamp(128, MAX_UNWRAPPED_RENDER_CHARS)
        };

        let visible_lines: Vec<String> = (start_line..max_logical_end)
            .map(|idx| doc.line_text_prefix(idx, max_line_chars))
            .collect();

        let mut segments: Vec<VisualSegment> = Vec::with_capacity(visible_capacity + 2);
        'outer: for line_idx in start_line..max_logical_end {
            let line_range = doc.line_byte_range(line_idx);
            let line_str = &visible_lines[line_idx - start_line];
            let remaining_rows = max_rows_needed.saturating_sub(segments.len());
            if remaining_rows == 0 {
                break;
            }
            if !view.settings.word_wrap || line_str.len() <= wrap_cols {
                segments.push(VisualSegment {
                    line_idx,
                    is_first_segment: true,
                    doc_byte_start: line_range.start,
                    line_local_range: 0..line_str.len(),
                });
                if segments.len() >= max_rows_needed {
                    break;
                }
            } else {
                for (seg_idx, local_range) in
                    split_line_for_wrap_max(line_str, wrap_cols, remaining_rows)
                        .into_iter()
                        .enumerate()
                {
                    segments.push(VisualSegment {
                        line_idx,
                        is_first_segment: seg_idx == 0,
                        doc_byte_start: line_range.start + local_range.start,
                        line_local_range: local_range,
                    });
                    if segments.len() >= max_rows_needed {
                        break 'outer;
                    }
                }
            }
        }

        let mut painted_rows = Vec::with_capacity(segments.len());
        let mut actual_max_line_width_px = 0.0f32;
        let mut cursor_refined_scroll_x: Option<f32> = None;

        for (row_idx, seg) in segments.iter().enumerate() {
            let row_top = bounds.top() + px(row_idx as f32 * f32::from(line_height));
            let row_bottom = row_top + line_height;
            if row_top >= bounds.bottom() {
                break;
            }

            let full_line = &visible_lines[seg.line_idx - start_line];
            let raw_slice = &full_line[seg.line_local_range.clone()];

            let spans_for_line = line_highlights
                .get(seg.line_idx - start_line)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let urls_for_line = line_urls
                .get(seg.line_idx - start_line)
                .map(Vec::as_slice)
                .unwrap_or(&[]);

            let mut chunks = Vec::new();
            let mut whitespace_quads = Vec::new();
            let mut tab_marker_positions = Vec::new();
            let mut nbsp_marker_positions = Vec::new();
            let mut invisible_marker_positions = Vec::new();
            let mut pen_x = 0.0f32;
            let mut rel_offset = 0usize;
            let max_visible_x = scroll_offset_x + text_area_width + 120.0;
            let must_reach_cursor = !view.settings.word_wrap
                && seg.line_idx == cursor_line
                && cursor_byte >= seg.doc_byte_start;
            let space_dot_size = (f32::from(font_size) * 0.16).clamp(2.0, 4.0);
            let space_dot_y = f32::from(row_top) + (f32::from(line_height) - space_dot_size) * 0.5;
            let nbsp_glyph_w = hidden_glyphs
                .as_ref()
                .map_or(0.0, |g| f32::from(g.nbsp.width()));

            for (chunk_idx, piece) in raw_slice.split('\t').enumerate() {
                if chunk_idx > 0 {
                    let tab_start_x = pen_x;
                    pen_x = next_tab_stop_px(pen_x, tab_stop_px, min_tab_advance_px);
                    if show_whitespace
                        && (view.settings.word_wrap
                            || (pen_x >= scroll_offset_x - 32.0 && tab_start_x <= max_visible_x))
                    {
                        tab_marker_positions.push(point(text_left + px(tab_start_x + 1.0), row_top));
                    }
                    rel_offset += 1; // Skip the `\t` byte in `raw_slice`.
                }
                let past_cursor = !must_reach_cursor || seg.doc_byte_start + rel_offset > cursor_byte;
                if !view.settings.word_wrap && pen_x > max_visible_x && past_cursor {
                    break;
                }
                let rel_start = rel_offset;
                let rel_end = rel_start + piece.len();
                rel_offset = rel_end;

                let shaped_line = if piece.is_empty() {
                    ShapedLine::default()
                } else {
                    let chunk_local_range = (seg.line_local_range.start + rel_start)
                        ..(seg.line_local_range.start + rel_end);
                    let chunk_doc_start = seg.doc_byte_start + rel_start;
                    let chunk_url_ranges: Vec<Range<usize>> = urls_for_line
                        .iter()
                        .filter_map(|u| {
                            if u.range.end <= chunk_local_range.start
                                || u.range.start >= chunk_local_range.end
                            {
                                return None;
                            }
                            let s = u.range.start.max(chunk_local_range.start)
                                - chunk_local_range.start;
                            let e = u.range.end.min(chunk_local_range.end)
                                - chunk_local_range.start;
                            (e > s).then_some(s..e)
                        })
                        .collect();

                    let runs = build_runs_for_chunk(
                        piece,
                        &chunk_local_range,
                        chunk_doc_start,
                        spans_for_line,
                        &chunk_url_ranges,
                        doc.marked_range.as_ref(),
                        &base_font,
                        &palette,
                    );
                    window.text_system().shape_line(
                        SharedString::from(piece.to_owned()),
                        font_size,
                        &runs,
                        None,
                    )
                };

                let chunk_x = px(pen_x);
                if show_whitespace && !piece.is_empty() {
                    let chunk_left_px = f32::from(text_left + chunk_x);
                    let clip_left_px = f32::from(clip_left);
                    for (local_idx, ch) in piece.char_indices() {
                        let Some(kind) = classify_hidden_char(ch) else {
                            continue;
                        };
                        let x1 = chunk_left_px + f32::from(shaped_line.x_for_index(local_idx));
                        if !view.settings.word_wrap && x1 - f32::from(text_left) > max_visible_x {
                            break;
                        }
                        if !view.settings.word_wrap && x1 + cell_px < clip_left_px {
                            continue;
                        }
                        match kind {
                            HiddenCharKind::Space => {
                                let x2 = chunk_left_px
                                    + f32::from(shaped_line.x_for_index(local_idx + 1));
                                let dot_x = (x1 + x2 - space_dot_size) * 0.5;
                                let mut dot = fill(
                                    Bounds::new(
                                        point(px(dot_x), px(space_dot_y)),
                                        size(px(space_dot_size), px(space_dot_size)),
                                    ),
                                    marker_color,
                                );
                                dot.corner_radii = Corners::all(px(space_dot_size * 0.5));
                                whitespace_quads.push(dot);
                            }
                            HiddenCharKind::SpecialSpace => {
                                let x2 = chunk_left_px
                                    + f32::from(
                                        shaped_line.x_for_index(local_idx + ch.len_utf8()),
                                    );
                                let gx = (x1 + x2 - nbsp_glyph_w) * 0.5;
                                nbsp_marker_positions.push(point(px(gx), row_top));
                            }
                            HiddenCharKind::InvisibleControl => {
                                invisible_marker_positions.push(point(px(x1), row_top));
                            }
                        }
                    }
                }
                pen_x += f32::from(shaped_line.width());
                chunks.push(ShapedChunk {
                    rel_doc_range: rel_start..rel_end,
                    x_offset: chunk_x,
                    shaped_line,
                });
            }

            let full_line_byte_len = doc.line_byte_range(seg.line_idx).len();
            if !view.settings.word_wrap {
                let shaped_bytes = seg.line_local_range.start + rel_offset;
                let unshaped_tail_px = if full_line_byte_len > shaped_bytes {
                    let remaining_chars = (full_line_byte_len - shaped_bytes)
                        .min(MAX_UNWRAPPED_RENDER_CHARS);
                    remaining_chars as f32 * cell_px
                } else {
                    0.0
                };
                actual_max_line_width_px = actual_max_line_width_px.max(pen_x + unshaped_tail_px);
            }

            let gutter_line = if view.settings.show_line_numbers && seg.is_first_segment {
                let num_str = format!("{:>width$}", seg.line_idx + 1, width = digits);
                let num_color = if seg.line_idx == cursor_line {
                    palette.text_primary
                } else {
                    palette.text_muted
                };
                let run = TextRun {
                    len: num_str.len(),
                    font: base_font.clone(),
                    color: num_color.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                Some(window.text_system().shape_line(
                    SharedString::from(num_str),
                    px((f32::from(font_size) - 1.0).max(7.0)),
                    &[run],
                    None,
                ))
            } else {
                None
            };

            let active_bg = if seg.line_idx == cursor_line && selected_range.is_empty() {
                Some(fill(
                    Bounds::from_corners(
                        point(bounds.left() + gutter_width, row_top),
                        point(bounds.right(), row_bottom),
                    ),
                    palette.active_line_bg,
                ))
            } else {
                None
            };

            let mut hitbox = RenderedRowHitbox {
                doc_byte_start: seg.doc_byte_start,
                doc_byte_len: raw_slice.len(),
                top: row_top,
                bottom: row_bottom,
                text_left,
                clip_left,
                chunks,
                url_hitboxes: Vec::new(),
            };
            hitbox.url_hitboxes = urls_for_line
                .iter()
                .filter_map(|u| {
                    if u.range.end <= seg.line_local_range.start
                        || u.range.start >= seg.line_local_range.end
                    {
                        return None;
                    }
                    let rel_start =
                        u.range.start.max(seg.line_local_range.start) - seg.line_local_range.start;
                    let rel_end =
                        u.range.end.min(seg.line_local_range.end) - seg.line_local_range.start;
                    let x1 = hitbox.x_for_doc_byte(seg.doc_byte_start + rel_start);
                    let x2 = hitbox.x_for_doc_byte(seg.doc_byte_start + rel_end);
                    (x2 > x1).then(|| UrlHitbox {
                        start_x: x1,
                        end_x: x2,
                        url: u.url.clone(),
                    })
                })
                .collect();

            let seg_doc_end = seg.doc_byte_start + raw_slice.len();

            let mut occurrence_quads = Vec::new();
            for occ in &selection_occurrences {
                if occ.end > seg.doc_byte_start
                    && occ.start < seg_doc_end
                    && !find_matches.iter().any(|fm| fm == occ)
                {
                    let x1 = hitbox.x_for_doc_byte(occ.start.max(seg.doc_byte_start));
                    let x2 = hitbox.x_for_doc_byte(occ.end.min(seg_doc_end));
                    if x2 > x1 {
                        occurrence_quads.push(make_outline_highlight_quad(
                            Bounds::from_corners(point(x1, row_top), point(x2, row_bottom)),
                            occurrence_border,
                        ));
                    }
                }
            }

            let mut find_quads = Vec::new();
            for m in &find_matches {
                if m.end > seg.doc_byte_start && m.start < seg_doc_end {
                    let x1 = hitbox.x_for_doc_byte(m.start.max(seg.doc_byte_start));
                    let x2 = hitbox.x_for_doc_byte(m.end.min(seg_doc_end));
                    if x2 > x1 {
                        find_quads.push(fill(
                            Bounds::from_corners(point(x1, row_top), point(x2, row_bottom)),
                            palette.find_match_bg,
                        ));
                    }
                }
            }

            let mut bracket_quads = Vec::new();
            if let Some((ref open_range, ref close_range)) = matching_brackets {
                for br in [open_range, close_range] {
                    if br.end > seg.doc_byte_start && br.start < seg_doc_end {
                        let x1 = hitbox.x_for_doc_byte(br.start.max(seg.doc_byte_start));
                        let x2 = hitbox.x_for_doc_byte(br.end.min(seg_doc_end));
                        if x2 > x1 {
                            bracket_quads.push(make_bordered_highlight_quad(
                                Bounds::from_corners(point(x1, row_top), point(x2, row_bottom)),
                                bracket_bg,
                                bracket_border,
                            ));
                        }
                    }
                }
            }

            let is_last_seg_of_line = seg.line_local_range.end >= full_line_byte_len;
            if !view.settings.word_wrap && view.pending_scroll_cursor_x && seg.line_idx == cursor_line
            {
                let exact_cursor_x = f32::from(hitbox.x_for_doc_byte(cursor_byte) - text_left);
                cursor_refined_scroll_x = Some(compute_horizontal_scroll_for_cursor(
                    scroll_offset_x,
                    exact_cursor_x,
                    text_area_width,
                    cell_px,
                ));
            }
            let selection_quad = if !selected_range.is_empty()
                && selected_range.end > seg.doc_byte_start
                && selected_range.start <= seg_doc_end
            {
                let x1 = hitbox.x_for_doc_byte(selected_range.start.max(seg.doc_byte_start));
                let mut x2 = hitbox.x_for_doc_byte(selected_range.end.min(seg_doc_end));
                if selected_range.end > seg_doc_end && is_last_seg_of_line {
                    x2 += px(7.0);
                }
                if x2 > x1 {
                    Some(fill(
                        Bounds::from_corners(point(x1, row_top), point(x2, row_bottom)),
                        palette.selection_bg,
                    ))
                } else {
                    None
                }
            } else {
                None
            };

            let cursor_on_this_seg = selected_range.is_empty()
                && seg.line_idx == cursor_line
                && cursor_byte >= seg.doc_byte_start
                && (cursor_byte < seg_doc_end || (cursor_byte == seg_doc_end && is_last_seg_of_line));

            let cursor_quad = if cursor_on_this_seg {
                let cx_pos = hitbox.x_for_doc_byte(cursor_byte);
                Some(fill(
                    Bounds::new(
                        point(cx_pos, row_top + px(1.0)),
                        size(px(2.0), (line_height - px(2.0)).max(px(10.0))),
                    ),
                    palette.cursor,
                ))
            } else {
                None
            };

            let eol_marker_pos = if let Some(glyphs) = hidden_glyphs.as_ref()
                && is_last_seg_of_line
                && seg.line_idx + 1 < total_lines
            {
                let eol_x = hitbox.x_for_doc_byte(seg_doc_end) + px(3.0);
                let pad_x = 3.0f32;
                let pill_w = f32::from(glyphs.eol.width()) + pad_x * 2.0;
                let pill_h = (f32::from(line_height) * 0.66).max(11.0);
                let pill_y = f32::from(row_top) + (f32::from(line_height) - pill_h) * 0.5;
                let mut pill = fill(
                    Bounds::new(point(eol_x, px(pill_y)), size(px(pill_w), px(pill_h))),
                    eol_pill_bg,
                );
                pill.corner_radii = Corners::all(px(3.0));
                whitespace_quads.push(pill);
                Some(point(eol_x + px(pad_x), row_top))
            } else {
                None
            };

            painted_rows.push(PaintedRow {
                gutter_line,
                gutter_pos: point(bounds.left() + px(10.0), row_top),
                active_bg,
                occurrence_quads,
                find_quads,
                bracket_quads,
                selection_quad,
                whitespace_quads,
                tab_marker_positions,
                nbsp_marker_positions,
                invisible_marker_positions,
                eol_marker_pos,
                cursor_quad,
                hitbox,
            });
        }

        let (gutter_bg, gutter_border) = if view.settings.show_line_numbers {
            (
                Some(fill(
                    Bounds::new(bounds.origin, size(gutter_width, bounds.size.height)),
                    palette.gutter_bg,
                )),
                Some(fill(
                    Bounds::new(
                        point(bounds.left() + gutter_width, bounds.top()),
                        size(px(1.0), bounds.size.height),
                    ),
                    palette.border_subtle,
                )),
            )
        } else {
            (None, None)
        };

        let h_track_right = f32::from(bounds.right())
            - if has_vertical_scrollbar {
                SCROLLBAR_TRACK_WIDTH
            } else {
                0.0
            };
        let has_offscreen_text =
            !view.settings.word_wrap && actual_max_line_width_px > text_area_width + 1.0;
        let max_scroll_x = if has_offscreen_text {
            (actual_max_line_width_px + HSCROLLBAR_END_BREATHING_PX - text_area_width).max(1.0)
        } else {
            0.0
        };
        // Only show the horizontal scrollbar when word wrap is off and text actually extends
        // offscreen (or the user is still dragging/scrolled while text sits offscreen to the left).
        let effective_h_scroll_for_bar = if !has_offscreen_text && view.h_scrollbar_drag.is_none() {
            0.0
        } else {
            scroll_offset_x
        };
        let h_scrollbar_metrics = if view.settings.word_wrap {
            None
        } else {
            HorizontalScrollbarMetrics::from_rect(
                f32::from(clip_left),
                f32::from(bounds.top()),
                h_track_right,
                f32::from(bounds.bottom()),
                actual_max_line_width_px,
                text_area_width,
                effective_h_scroll_for_bar,
            )
        };
        let refined_scroll_x = if view.settings.word_wrap {
            (doc.scroll_offset_x > 0.0).then_some(0.0)
        } else if let Some(target_x) = cursor_refined_scroll_x {
            let clamped_target = target_x.clamp(0.0, max_scroll_x.max(target_x));
            ((clamped_target - scroll_offset_x).abs() > 0.5).then_some(clamped_target)
        } else if view.h_scrollbar_drag.is_none() && !has_offscreen_text && scroll_offset_x > 0.0 {
            Some(0.0)
        } else if view.h_scrollbar_drag.is_none() && scroll_offset_x > max_scroll_x + 0.5 {
            Some(max_scroll_x)
        } else {
            None
        };

        let content_bottom = f32::from(bounds.bottom())
            - if h_scrollbar_metrics.is_some() {
                HSCROLLBAR_TRACK_HEIGHT
            } else {
                0.0
            };
        let text_clip_bounds = Bounds::from_corners(
            point(clip_left, bounds.top()),
            point(bounds.right(), px(content_bottom)),
        );

        let v_sb_bounds = Bounds::from_corners(
            bounds.origin,
            point(bounds.right(), px(content_bottom)),
        );
        let scrollbar_metrics = ScrollbarMetrics::compute(
            v_sb_bounds,
            total_lines,
            visible_full_lines,
            doc.scroll_offset_lines,
        );
        let is_sb_dragging = view.scrollbar_drag.is_some();
        let is_sb_active = is_sb_dragging || view.is_scrollbar_hovered;
        let (scrollbar_track, scrollbar_thumb) = if let Some(sb) = scrollbar_metrics {
            let track = is_sb_active.then(|| fill(sb.track_bounds(), palette.active_line_bg));
            let thumb_color = if is_sb_dragging {
                palette.text_secondary
            } else if view.is_scrollbar_hovered {
                palette.text_muted
            } else {
                palette.border
            };
            let mut thumb = fill(sb.thumb_bounds(is_sb_active), thumb_color);
            let radius = if is_sb_active { px(4.0) } else { px(3.0) };
            thumb.corner_radii = Corners::all(radius);
            (track, Some(thumb))
        } else {
            (None, None)
        };

        let is_hsb_dragging = view.h_scrollbar_drag.is_some();
        let is_hsb_active = is_hsb_dragging || view.is_h_scrollbar_hovered;
        let (h_scrollbar_track, h_scrollbar_thumb) = if let Some(hsb) = h_scrollbar_metrics {
            let track = is_hsb_active.then(|| fill(hsb.track_bounds(), palette.active_line_bg));
            let thumb_color = if is_hsb_dragging {
                palette.text_secondary
            } else if view.is_h_scrollbar_hovered {
                palette.text_muted
            } else {
                palette.border
            };
            let mut thumb = fill(hsb.thumb_bounds(is_hsb_active), thumb_color);
            let radius = if is_hsb_active { px(4.0) } else { px(3.0) };
            thumb.corner_radii = Corners::all(radius);
            (track, Some(thumb))
        } else {
            (None, None)
        };

        CanvasPrepaint {
            gutter_bg,
            gutter_border,
            text_clip_bounds,
            scrollbar_track,
            scrollbar_thumb,
            scrollbar_metrics,
            h_scrollbar_track,
            h_scrollbar_thumb,
            h_scrollbar_metrics,
            max_scroll_x,
            viewport_text_width: text_area_width,
            cell_px,
            tab_stop_px,
            refined_scroll_x,
            hidden_glyphs,
            rows: painted_rows,
            visible_line_capacity: visible_capacity,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus_handle, lh, is_disabled) = {
            let view = self.editor.read(cx);
            (
                view.focus_handle.clone(),
                view.line_height_px(),
                view.is_disabled(),
            )
        };
        let is_focused = !is_disabled && focus_handle.is_focused(window);

        if !is_disabled {
            window.handle_input(
                &focus_handle,
                ElementInputHandler::new(bounds, self.editor.clone()),
                cx,
            );
        }

        if let Some(bg) = prepaint.gutter_bg.take() {
            window.paint_quad(bg);
        }

        let mut rows = std::mem::take(&mut prepaint.rows);
        for row in &mut rows {
            if let Some(gline) = row.gutter_line.take() {
                let _ = gline.paint(row.gutter_pos, lh, TextAlign::Left, None, window, cx);
            }
        }
        if let Some(border) = prepaint.gutter_border.take() {
            window.paint_quad(border);
        }

        let mut hitboxes = Vec::with_capacity(rows.len());
        let hidden_glyphs = prepaint.hidden_glyphs.as_ref();
        window.with_content_mask(
            Some(ContentMask {
                bounds: prepaint.text_clip_bounds,
            }),
            |window| {
                for mut row in rows {
                    if let Some(active_bg) = row.active_bg.take() {
                        window.paint_quad(active_bg);
                    }
                    for oq in row.occurrence_quads.drain(..) {
                        window.paint_quad(oq);
                    }
                    for fq in row.find_quads.drain(..) {
                        window.paint_quad(fq);
                    }
                    for bq in row.bracket_quads.drain(..) {
                        window.paint_quad(bq);
                    }
                    if let Some(sel_q) = row.selection_quad.take() {
                        window.paint_quad(sel_q);
                    }
                    for wq in row.whitespace_quads.drain(..) {
                        window.paint_quad(wq);
                    }
                    for chunk in &row.hitbox.chunks {
                        if !chunk.rel_doc_range.is_empty() {
                            let pos = point(row.hitbox.text_left + chunk.x_offset, row.hitbox.top);
                            let _ = chunk
                                .shaped_line
                                .paint(pos, lh, TextAlign::Left, None, window, cx);
                        }
                    }
                    if let Some(glyphs) = hidden_glyphs {
                        for pos in &row.tab_marker_positions {
                            let _ = glyphs.tab.paint(*pos, lh, TextAlign::Left, None, window, cx);
                        }
                        for pos in &row.nbsp_marker_positions {
                            let _ = glyphs
                                .nbsp
                                .paint(*pos, lh, TextAlign::Left, None, window, cx);
                        }
                        for pos in &row.invisible_marker_positions {
                            let _ = glyphs
                                .invisible
                                .paint(*pos, lh, TextAlign::Left, None, window, cx);
                        }
                        if let Some(eol_pos) = row.eol_marker_pos {
                            let _ = glyphs
                                .eol
                                .paint(eol_pos, lh, TextAlign::Left, None, window, cx);
                        }
                    }
                    if is_focused
                        && let Some(cursor_q) = row.cursor_quad.take()
                    {
                        window.paint_quad(cursor_q);
                    }
                    hitboxes.push(row.hitbox);
                }
            },
        );

        if let Some(track) = prepaint.scrollbar_track.take() {
            window.paint_quad(track);
        }
        if let Some(thumb) = prepaint.scrollbar_thumb.take() {
            window.paint_quad(thumb);
        }
        if let Some(track) = prepaint.h_scrollbar_track.take() {
            window.paint_quad(track);
        }
        if let Some(thumb) = prepaint.h_scrollbar_thumb.take() {
            window.paint_quad(thumb);
        }

        let cap = prepaint.visible_line_capacity;
        let sb_metrics = prepaint.scrollbar_metrics;
        let h_sb_metrics = prepaint.h_scrollbar_metrics;
        let max_scroll_x = prepaint.max_scroll_x;
        let viewport_text_width = prepaint.viewport_text_width;
        let cell_px = prepaint.cell_px;
        let tab_stop_px = prepaint.tab_stop_px;
        let refined_scroll_x = prepaint.refined_scroll_x;
        self.editor.update(cx, |editor, cx| {
            editor.last_bounds = Some(bounds);
            editor.last_rows = hitboxes;
            editor.last_visible_lines = cap;
            editor.last_viewport_text_width = viewport_text_width;
            editor.last_cell_px = cell_px;
            editor.last_tab_stop_px = tab_stop_px;
            editor.last_max_scroll_x = max_scroll_x;
            editor.last_scrollbar = sb_metrics;
            editor.last_h_scrollbar = h_sb_metrics;
            editor.pending_scroll_cursor_x = false;
            if sb_metrics.is_none() {
                editor.is_scrollbar_hovered = false;
                editor.scrollbar_drag = None;
            }
            if h_sb_metrics.is_none() {
                editor.is_h_scrollbar_hovered = false;
                editor.h_scrollbar_drag = None;
            }
            let mut needs_repaint = false;
            if let Some(next_x) = refined_scroll_x {
                let doc = editor.active_doc_mut();
                if (doc.scroll_offset_x - next_x).abs() > 0.5 {
                    doc.scroll_offset_x = next_x;
                    needs_repaint = true;
                }
            }
            // Keep Ctrl+hover link cursor accurate after scrolling or tab switches.
            if editor.sync_hovered_url() || needs_repaint {
                cx.notify();
            }
        });
    }
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        let ui_font = window.text_style().font_family;
        let font_size = px(self.settings.effective_font_size());
        let line_height = self.line_height_px();
        let is_disabled = self.is_disabled();
        let loading_label = is_disabled.then(|| format!("Loading {}...", self.active_doc().display_title()));
        let cursor_style = if is_disabled
            || self.is_scrollbar_hovered
            || self.scrollbar_drag.is_some()
            || self.is_h_scrollbar_hovered
            || self.h_scrollbar_drag.is_some()
        {
            CursorStyle::Arrow
        } else if self.hovered_url_active {
            CursorStyle::PointingHand
        } else {
            CursorStyle::IBeam
        };
        let url_tooltip_pos = (!is_disabled)
            .then_some(self.hovered_url_tooltip)
            .flatten()
            .zip(self.last_bounds)
            .map(|(anchor, bounds)| {
                compute_url_tooltip_position(
                    anchor,
                    f32::from(bounds.left()),
                    f32::from(bounds.top()),
                    f32::from(bounds.size.width),
                    f32::from(bounds.size.height),
                )
            });

        div()
            .id("oxide-editor-surface")
            .relative()
            .key_context("EditorView")
            .track_focus(&self.focus_handle(cx))
            .cursor(cursor_style)
            .flex_1()
            .size_full()
            .overflow_hidden()
            .bg(palette.editor_bg)
            .font_family(SharedString::from(self.settings.font_family.clone()))
            .text_size(font_size)
            .line_height(line_height)
            .text_color(palette.syntax.plain)
            .on_action(cx.listener(Self::on_backspace))
            .on_action(cx.listener(Self::on_delete_word_backward))
            .on_action(cx.listener(Self::on_delete))
            .on_action(cx.listener(Self::on_enter))
            .on_action(cx.listener(Self::on_tab))
            .on_action(cx.listener(Self::on_backtab))
            .on_action(cx.listener(Self::on_left))
            .on_action(cx.listener(Self::on_right))
            .on_action(cx.listener(Self::on_up))
            .on_action(cx.listener(Self::on_down))
            .on_action(cx.listener(Self::on_word_left))
            .on_action(cx.listener(Self::on_word_right))
            .on_action(cx.listener(Self::on_home))
            .on_action(cx.listener(Self::on_end))
            .on_action(cx.listener(Self::on_doc_start))
            .on_action(cx.listener(Self::on_doc_end))
            .on_action(cx.listener(Self::on_page_up))
            .on_action(cx.listener(Self::on_page_down))
            .on_action(cx.listener(Self::on_select_left))
            .on_action(cx.listener(Self::on_select_right))
            .on_action(cx.listener(Self::on_select_up))
            .on_action(cx.listener(Self::on_select_down))
            .on_action(cx.listener(Self::on_select_word_left))
            .on_action(cx.listener(Self::on_select_word_right))
            .on_action(cx.listener(Self::on_select_home))
            .on_action(cx.listener(Self::on_select_end))
            .on_action(cx.listener(Self::on_select_doc_start))
            .on_action(cx.listener(Self::on_select_doc_end))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_cut))
            .on_action(cx.listener(Self::on_paste))
            .on_action(cx.listener(Self::on_undo))
            .on_action(cx.listener(Self::on_redo))
            .on_action(cx.listener(Self::on_duplicate_line))
            .on_action(cx.listener(Self::on_delete_line))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .on_hover(cx.listener(|ed, hovered, _window, cx| {
                if !hovered {
                    ed.last_mouse_pos = None;
                    let changed = ed.is_scrollbar_hovered
                        || ed.is_h_scrollbar_hovered
                        || ed.hovered_url_active
                        || ed.hovered_url_tooltip.is_some();
                    ed.is_scrollbar_hovered = false;
                    ed.is_h_scrollbar_hovered = false;
                    ed.hovered_url_active = false;
                    ed.hovered_url_tooltip = None;
                    if changed {
                        cx.notify();
                    }
                }
            }))
            .on_scroll(cx.listener(Self::on_scroll))
            .child(EditorCanvasElement {
                editor: cx.entity(),
            })
            .when_some(loading_label, |surface, label| {
                surface.child(
                    div()
                        .id("editor-loading-overlay")
                        .occlude()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui::Rgba {
                            a: 0.72,
                            ..palette.editor_bg
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .px(px(16.0))
                                .py(px(10.0))
                                .rounded(px(6.0))
                                .bg(palette.elevated_bg)
                                .border_1()
                                .border_color(palette.border)
                                .font_family(ui_font.clone())
                                .text_size(px(12.5))
                                .line_height(px(18.0))
                                .text_color(palette.text_secondary)
                                .child(
                                    div()
                                        .w(px(8.0))
                                        .h(px(8.0))
                                        .rounded(px(4.0))
                                        .bg(palette.accent),
                                )
                                .child(SharedString::from(label)),
                        ),
                )
            })
            .when_some(url_tooltip_pos, |surface, (left, top)| {
                surface.child(
                    div()
                        .id("url-hover-tooltip")
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.elevated_bg)
                        .px(px(8.0))
                        .py(px(3.0))
                        .font_family(ui_font.clone())
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(palette.text_primary)
                        .whitespace_nowrap()
                        .child(URL_TOOLTIP_TEXT),
                )
            })
    }
}

#[allow(clippy::too_many_arguments)]
fn build_runs_for_chunk(
    chunk_text: &str,
    chunk_local_range: &Range<usize>,
    chunk_doc_start: usize,
    line_spans: &[HighlightSpan],
    url_ranges: &[Range<usize>],
    marked_range: Option<&Range<usize>>,
    font: &gpui::Font,
    palette: &ThemePalette,
) -> Vec<TextRun> {
    if chunk_text.is_empty() {
        return Vec::new();
    }

    let chunk_len = chunk_text.len();
    let marked_local: Option<Range<usize>> = marked_range.and_then(|mr| {
        let chunk_doc_end = chunk_doc_start + chunk_len;
        if mr.end > chunk_doc_start && mr.start < chunk_doc_end {
            let r_start = mr.start.saturating_sub(chunk_doc_start);
            let r_end = mr.end.min(chunk_doc_end).saturating_sub(chunk_doc_start);
            Some(r_start..r_end)
        } else {
            None
        }
    });

    let mut runs: Vec<TextRun> = Vec::new();
    let mut covered = 0usize;

    for span in line_spans {
        if span.range.end <= chunk_local_range.start || span.range.start >= chunk_local_range.end {
            continue;
        }
        let span_start = (span.range.start.max(chunk_local_range.start) - chunk_local_range.start)
            .max(covered);
        let span_end = (span.range.end.min(chunk_local_range.end) - chunk_local_range.start)
            .max(span_start);

        if span_start > covered {
            push_run_with_overlays(
                &mut runs,
                covered..span_start,
                TokenKind::Plain,
                url_ranges,
                marked_local.as_ref(),
                font,
                palette,
            );
            covered = span_start;
        }
        if span_end > span_start {
            push_run_with_overlays(
                &mut runs,
                span_start..span_end,
                span.kind,
                url_ranges,
                marked_local.as_ref(),
                font,
                palette,
            );
            covered = span_end;
        }
    }

    if covered < chunk_len {
        push_run_with_overlays(
            &mut runs,
            covered..chunk_len,
            TokenKind::Plain,
            url_ranges,
            marked_local.as_ref(),
            font,
            palette,
        );
    }

    runs
}

/// Emits one or more `TextRun`s for `disp_range`, splitting cleanly at URL and IME
/// composition boundaries so detected web URLs render with accent color and underline.
fn push_run_with_overlays(
    runs: &mut Vec<TextRun>,
    disp_range: Range<usize>,
    kind: TokenKind,
    url_disp_ranges: &[Range<usize>],
    marked_disp: Option<&Range<usize>>,
    font: &gpui::Font,
    palette: &ThemePalette,
) {
    if disp_range.is_empty() {
        return;
    }

    let base_color: gpui::Hsla = palette.color_for_token(kind).into();
    let link_color: gpui::Hsla = palette.accent.into();

    let has_marked_overlap =
        marked_disp.is_some_and(|mr| mr.end > disp_range.start && mr.start < disp_range.end);
    let has_url_overlap = url_disp_ranges
        .iter()
        .any(|ur| ur.end > disp_range.start && ur.start < disp_range.end);

    if !has_marked_overlap && !has_url_overlap {
        runs.push(TextRun {
            len: disp_range.len(),
            font: font.clone(),
            color: base_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
        return;
    }

    let mut stops = Vec::with_capacity(8);
    stops.push(disp_range.start);
    stops.push(disp_range.end);

    if let Some(mr) = marked_disp
        && mr.end > disp_range.start
        && mr.start < disp_range.end
    {
        stops.push(mr.start.max(disp_range.start));
        stops.push(mr.end.min(disp_range.end));
    }
    for ur in url_disp_ranges {
        if ur.end > disp_range.start && ur.start < disp_range.end {
            stops.push(ur.start.max(disp_range.start));
            stops.push(ur.end.min(disp_range.end));
        }
    }

    stops.sort_unstable();
    stops.dedup();

    for window in stops.windows(2) {
        let seg_start = window[0];
        let seg_end = window[1];
        if seg_end <= seg_start {
            continue;
        }
        let is_url = url_disp_ranges
            .iter()
            .any(|ur| ur.start <= seg_start && ur.end >= seg_end);
        let is_marked = marked_disp.is_some_and(|mr| mr.start <= seg_start && mr.end >= seg_end);
        let color = if is_url { link_color } else { base_color };
        let underlined = is_url || is_marked;

        runs.push(TextRun {
            len: seg_end - seg_start,
            font: font.clone(),
            color,
            background_color: None,
            underline: underlined.then_some(UnderlineStyle {
                color: Some(color),
                thickness: px(1.0),
                wavy: false,
            }),
            strikethrough: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Bounds, Corners, Document, Edges, HSCROLLBAR_MIN_THUMB_WIDTH, HSCROLLBAR_TRACK_HEIGHT,
        HiddenCharKind, HorizontalScrollbarMetrics, MouseSelectionMode, Rgba,
        SCROLLBAR_MIN_THUMB_HEIGHT, SCROLLBAR_TRACK_WIDTH, ScrollDelta, ScrollbarMetrics,
        URL_TOOLTIP_EDGE_MARGIN_PX, URL_TOOLTIP_ESTIMATED_HEIGHT, URL_TOOLTIP_ESTIMATED_WIDTH,
        URL_TOOLTIP_GAP_PX, UrlTooltipAnchor, apply_mouse_drag_selection, classify_hidden_char,
        compute_horizontal_scroll_for_cursor, compute_url_tooltip_position,
        consume_zoom_scroll_delta, estimate_line_prefix_width_px, make_outline_highlight_quad,
        next_tab_stop_px, point, px,
    };

    #[test]
    fn scrollbar_hidden_when_content_fits_and_at_top() {
        assert!(ScrollbarMetrics::from_rect(0.0, 0.0, 800.0, 600.0, 1, 25, 0.0).is_none());
        assert!(ScrollbarMetrics::from_rect(0.0, 0.0, 800.0, 600.0, 20, 25, 0.0).is_none());
        assert!(ScrollbarMetrics::from_rect(0.0, 0.0, 800.0, 600.0, 25, 25, 0.0).is_none());
        // Tiny/degenerate viewport hides the scrollbar safely.
        assert!(ScrollbarMetrics::from_rect(0.0, 0.0, 10.0, 600.0, 200, 25, 0.0).is_none());
    }

    #[test]
    fn scrollbar_visible_when_overflowing_or_scrolled() {
        let sb = ScrollbarMetrics::from_rect(0.0, 40.0, 800.0, 640.0, 101, 25, 0.0)
            .expect("scrollbar should appear when total_lines > visible_lines");
        assert!((sb.track_left - (800.0 - SCROLLBAR_TRACK_WIDTH)).abs() < 1e-4);
        assert!((sb.max_scroll - 100.0).abs() < 1e-4);
        assert!(sb.thumb_height >= SCROLLBAR_MIN_THUMB_HEIGHT);
        assert!(sb.travel_range > 0.0);

        // Even if short document was wheel-scrolled past 0, scrollbar appears so user can drag back.
        let scrolled_short = ScrollbarMetrics::from_rect(0.0, 0.0, 800.0, 600.0, 10, 25, 3.0)
            .expect("scrollbar should appear when already scrolled");
        assert!(scrolled_short.travel_range > 0.0);
    }

    #[test]
    fn thumb_drag_maps_positions_and_clamps_cleanly() {
        let sb = ScrollbarMetrics::from_rect(0.0, 100.0, 800.0, 600.0, 201, 25, 50.0).unwrap();

        // Grabbing the thumb at an interior point and keeping pointer stationary yields no jump.
        let grab_y = sb.thumb_top + sb.thumb_height * 0.35;
        assert!(sb.contains_thumb_xy(795.0, grab_y));
        assert!(!sb.contains_track_xy(700.0, grab_y));
        let grab_offset = grab_y - sb.thumb_top;
        let same_scroll = sb.scroll_offset_for_thumb_top(grab_y - grab_offset);
        assert!((same_scroll - 50.0).abs() < 1e-3);

        // Dragging past top clamps to 0.0, dragging past bottom clamps to max_scroll.
        assert_eq!(sb.scroll_offset_for_thumb_top(-500.0), 0.0);
        assert!((sb.scroll_offset_for_thumb_top(2000.0) - 200.0).abs() < 1e-4);

        // Dragging to exact midpoint of travel reaches midpoint of document.
        let mid_top = sb.travel_top + sb.travel_range * 0.5;
        assert!((sb.scroll_offset_for_thumb_top(mid_top) - 100.0).abs() < 1e-3);
    }

    #[test]
    fn track_click_jumps_and_avoids_dead_zone_near_edges() {
        let sb = ScrollbarMetrics::from_rect(0.0, 0.0, 800.0, 508.0, 101, 20, 0.0).unwrap();

        // Click in the middle of the track jumps to ~50%.
        let mid_y = sb.travel_top + (sb.travel_range + sb.thumb_height) * 0.5;
        let (mid_scroll, mid_grab) = sb.click_on_track(mid_y);
        assert!((mid_scroll - 50.0).abs() < 1e-2);
        assert!((mid_grab - sb.thumb_height * 0.5).abs() < 1e-3);

        // Click near the bottom jumps to max_scroll, and dragging 1px upward immediately decreases scroll.
        let near_bottom_y = sb.track_bottom - 2.0;
        let (bottom_scroll, bottom_grab) = sb.click_on_track(near_bottom_y);
        assert!((bottom_scroll - 100.0).abs() < 1e-3);
        let dragged_up = sb.scroll_offset_for_thumb_top((near_bottom_y - 1.0) - bottom_grab);
        assert!(dragged_up < bottom_scroll);

        // Click near the top jumps to 0.0, and dragging 1px downward immediately increases scroll.
        let near_top_y = sb.track_top + 2.0;
        let (top_scroll, top_grab) = sb.click_on_track(near_top_y);
        assert_eq!(top_scroll, 0.0);
        let dragged_down = sb.scroll_offset_for_thumb_top((near_top_y + 1.0) - top_grab);
        assert!(dragged_down > top_scroll);
    }

    #[test]
    fn very_short_viewport_never_produces_negative_travel() {
        let sb = ScrollbarMetrics::from_rect(0.0, 0.0, 400.0, 16.0, 100, 1, 10.0).unwrap();
        assert!(sb.travel_range >= 0.0);
        assert!(sb.thumb_height <= 16.0);
        assert_eq!(sb.scroll_offset_for_thumb_top(8.0), 0.0);
    }

    #[test]
    fn url_tooltip_places_above_normal_rows_flips_below_top_and_clamps_horizontally() {
        // Normal interior row places tooltip 4px above the hovered row.
        let mid_anchor = UrlTooltipAnchor {
            anchor_x: 120.0,
            row_top: 200.0,
            row_bottom: 222.0,
        };
        let (left, top) = compute_url_tooltip_position(mid_anchor, 20.0, 60.0, 800.0, 600.0);
        assert!((left - 100.0).abs() < 1e-3);
        assert!(
            (top - (140.0 - URL_TOOLTIP_ESTIMATED_HEIGHT - URL_TOOLTIP_GAP_PX)).abs() < 1e-3
        );

        // First visible row has insufficient space above, so tooltip flips cleanly below the row.
        let top_anchor = UrlTooltipAnchor {
            anchor_x: 24.0,
            row_top: 68.0,
            row_bottom: 90.0,
        };
        let (top_left, top_y) =
            compute_url_tooltip_position(top_anchor, 20.0, 60.0, 800.0, 600.0);
        assert!((top_left - URL_TOOLTIP_EDGE_MARGIN_PX).abs() < 1e-3);
        assert!((top_y - (30.0 + URL_TOOLTIP_GAP_PX)).abs() < 1e-3);

        // Near right edge clamps horizontally inside the editor surface.
        let right_anchor = UrlTooltipAnchor {
            anchor_x: 790.0,
            row_top: 200.0,
            row_bottom: 222.0,
        };
        let (clamped_left, _) =
            compute_url_tooltip_position(right_anchor, 20.0, 60.0, 800.0, 600.0);
        let expected_max_left = 800.0 - URL_TOOLTIP_ESTIMATED_WIDTH - URL_TOOLTIP_EDGE_MARGIN_PX;
        assert!((clamped_left - expected_max_left).abs() < 1e-3);
    }

    #[test]
    fn pixel_tab_stops_align_across_lines_for_monospace_proportional_and_drift() {
        // Monospace 4-space tab stop: cell = 8px, tab_stop = 32px, min_advance = 2px.
        let cell = 8.0f32;
        let tab_stop = cell * 4.0;
        let min_adv = cell * 0.25;

        // 0, 1, 2, and 3 characters before a tab all align to the first stop (32px).
        for chars in 0..4 {
            let stop = next_tab_stop_px(chars as f32 * cell, tab_stop, min_adv);
            assert!((stop - 32.0).abs() < 1e-4, "chars={chars} got {stop}");
        }

        // Exactly 4 characters (and slight negative/positive subpixel drift) advance to 64px.
        for x in [31.95f32, 32.0, 32.05, 40.0, 48.0, 56.0] {
            let stop = next_tab_stop_px(x, tab_stop, min_adv);
            assert!((stop - 64.0).abs() < 1e-4, "x={x} got {stop}");
        }

        // Consecutive tabs step cleanly across stops: 0 -> 32 -> 64 -> 96.
        let t1 = next_tab_stop_px(0.0, tab_stop, min_adv);
        let t2 = next_tab_stop_px(t1, tab_stop, min_adv);
        let t3 = next_tab_stop_px(t2, tab_stop, min_adv);
        assert!((t1 - 32.0).abs() < 1e-4);
        assert!((t2 - 64.0).abs() < 1e-4);
        assert!((t3 - 96.0).abs() < 1e-4);

        // Proportional prefixes of varying pixel widths align to the same shared stop.
        let narrow_prefix = next_tab_stop_px(9.5, tab_stop, min_adv); // e.g. "iii"
        let wide_prefix = next_tab_stop_px(26.0, tab_stop, min_adv); // e.g. "WW"
        assert!((narrow_prefix - wide_prefix).abs() < 1e-4);
        assert!((narrow_prefix - 32.0).abs() < 1e-4);

        // Almost-touching proportional prefix (31px vs 32px stop) jumps to 64px so words never collide.
        assert!((next_tab_stop_px(31.0, tab_stop, min_adv) - 64.0).abs() < 1e-4);

        // Works for 1-space tab width too (tab_stop = 8px).
        assert!((next_tab_stop_px(0.0, cell, min_adv) - 8.0).abs() < 1e-4);
        assert!((next_tab_stop_px(8.0, cell, min_adv) - 16.0).abs() < 1e-4);
    }

    #[test]
    fn zoom_scroll_delta_handles_notched_wheels_and_smooth_trackpads() {
        let mut accum = 0.0f32;

        // Standard mouse wheel notches (`Lines`) emit immediately and clear pixel accumulator.
        assert_eq!(
            consume_zoom_scroll_delta(&mut accum, ScrollDelta::Lines(point(0.0, 3.0))),
            1
        );
        assert_eq!(
            consume_zoom_scroll_delta(&mut accum, ScrollDelta::Lines(point(0.0, -3.0))),
            -1
        );
        assert_eq!(
            consume_zoom_scroll_delta(&mut accum, ScrollDelta::Lines(point(0.0, 0.0))),
            0
        );

        // Smooth trackpad deltas (`Pixels`) accumulate until threshold without spurious jumps.
        assert_eq!(
            consume_zoom_scroll_delta(&mut accum, ScrollDelta::Pixels(point(px(0.0), px(12.0)))),
            0
        );
        assert_eq!(
            consume_zoom_scroll_delta(&mut accum, ScrollDelta::Pixels(point(px(0.0), px(12.0)))),
            1
        );
        // Reversing direction resets stale opposite-sign accumulation.
        assert_eq!(
            consume_zoom_scroll_delta(&mut accum, ScrollDelta::Pixels(point(px(0.0), px(10.0)))),
            0
        );
        assert_eq!(
            consume_zoom_scroll_delta(&mut accum, ScrollDelta::Pixels(point(px(0.0), px(-24.0)))),
            -1
        );
    }

    #[test]
    fn hidden_char_classifier_distinguishes_spaces_special_spaces_and_invisibles() {
        assert_eq!(classify_hidden_char(' '), Some(HiddenCharKind::Space));
        assert_eq!(
            classify_hidden_char('\u{00A0}'),
            Some(HiddenCharKind::SpecialSpace)
        );
        assert_eq!(
            classify_hidden_char('\u{3000}'),
            Some(HiddenCharKind::SpecialSpace)
        );
        assert_eq!(
            classify_hidden_char('\u{200B}'),
            Some(HiddenCharKind::InvisibleControl)
        );
        assert_eq!(
            classify_hidden_char('\u{FEFF}'),
            Some(HiddenCharKind::InvisibleControl)
        );
        assert_eq!(
            classify_hidden_char('\r'),
            Some(HiddenCharKind::InvisibleControl)
        );
        // Regular text, tabs, and newlines are not classified as inline chunk markers.
        assert_eq!(classify_hidden_char('a'), None);
        assert_eq!(classify_hidden_char('\t'), None);
        assert_eq!(classify_hidden_char('\n'), None);
    }

    #[test]
    fn horizontal_scrollbar_shows_only_when_text_is_offscreen() {
        // Content fits cleanly within viewport -> hidden.
        assert!(
            HorizontalScrollbarMetrics::from_rect(40.0, 0.0, 800.0, 600.0, 400.0, 740.0, 0.0)
                .is_none()
        );
        assert!(
            HorizontalScrollbarMetrics::from_rect(40.0, 0.0, 800.0, 600.0, 740.0, 740.0, 0.0)
                .is_none()
        );

        // Content extends past viewport -> visible with valid thumb & drag math.
        let hsb = HorizontalScrollbarMetrics::from_rect(
            40.0, 0.0, 800.0, 600.0, 1600.0, 740.0, 0.0,
        )
        .expect("horizontal scrollbar should appear when text overflows");
        assert!((hsb.track_top - (600.0 - HSCROLLBAR_TRACK_HEIGHT)).abs() < 1e-4);
        assert!(hsb.thumb_width >= HSCROLLBAR_MIN_THUMB_WIDTH);
        assert!(hsb.travel_range > 0.0);

        // Track click jumps cleanly and thumb drag clamps to [0, max_scroll].
        let (mid_scroll, _) = hsb.click_on_track(420.0);
        assert!(mid_scroll > 0.0 && mid_scroll < hsb.max_scroll);
        assert_eq!(hsb.scroll_offset_for_thumb_left(-100.0), 0.0);
        assert!((hsb.scroll_offset_for_thumb_left(5000.0) - hsb.max_scroll).abs() < 1e-4);
    }

    #[test]
    fn horizontal_cursor_tracking_keeps_offscreen_typing_and_home_visible() {
        let viewport = 400.0f32;
        let cell = 8.0f32;
        let tab_stop = 32.0f32;

        // Cursor within viewport keeps scroll at 0.
        assert_eq!(
            compute_horizontal_scroll_for_cursor(0.0, 120.0, viewport, cell),
            0.0
        );

        // Typing past right edge advances horizontal scroll so cursor stays in view with margin.
        let scrolled = compute_horizontal_scroll_for_cursor(0.0, 460.0, viewport, cell);
        assert!(scrolled > 60.0 && scrolled < 460.0);
        assert!(460.0 >= scrolled && 460.0 <= scrolled + viewport);

        // Navigating back left (e.g. Home) scrolls back to 0.
        assert_eq!(
            compute_horizontal_scroll_for_cursor(scrolled, 0.0, viewport, cell),
            0.0
        );

        // Tab-aware prefix width aligns to tab stops cleanly.
        assert!((estimate_line_prefix_width_px("\tab", cell, tab_stop) - 48.0).abs() < 1e-4);
        assert!((estimate_line_prefix_width_px("a\tb", cell, tab_stop) - 40.0).abs() < 1e-4);
    }

    #[test]
    fn outline_highlight_quad_has_transparent_background_and_border() {
        let bounds = Bounds::from_corners(point(px(10.0), px(20.0)), point(px(60.0), px(40.0)));
        let border = Rgba {
            r: 0.35,
            g: 0.62,
            b: 1.0,
            a: 0.65,
        };
        let quad = make_outline_highlight_quad(bounds, border);
        assert_eq!(quad.background, gpui::transparent_black().into());
        assert_eq!(quad.border_widths, Edges::all(px(1.0)));
        assert_eq!(quad.border_color, border.into());
        assert_eq!(quad.corner_radii, Corners::all(px(2.0)));
    }

    #[test]
    fn mouse_drag_selection_preserves_double_click_word_and_triple_click_line_on_jitter() {
        let mut doc = Document::from_raw_text(
            "tab-sel-1",
            "sel.txt",
            None,
            "alpha beta gamma\nsecond line here\nthird line",
            "plain",
        );

        // 1. Double-clicking "beta" (6..10) keeps the full word selected when mouse jitters inside it.
        let word = doc.word_range_at(8);
        assert_eq!(word, 6..10);
        doc.set_selection(word.start, word.end);
        let word_mode = MouseSelectionMode::Word {
            anchor_start: word.start,
            anchor_end: word.end,
        };
        for jitter_offset in 6..=10 {
            apply_mouse_drag_selection(&mut doc, word_mode, jitter_offset);
            assert_eq!(doc.selected_text(), "beta");
        }

        // Dragging right extends to whole next word; dragging left extends to whole previous word.
        apply_mouse_drag_selection(&mut doc, word_mode, 13);
        assert_eq!(doc.selected_text(), "beta gamma");
        apply_mouse_drag_selection(&mut doc, word_mode, 2);
        assert_eq!(doc.selected_text(), "alpha beta");
        apply_mouse_drag_selection(&mut doc, word_mode, 7);
        assert_eq!(doc.selected_text(), "beta");

        // 2. Triple-clicking line 1 ("second line here") keeps the whole line on jitter
        //    and extends cleanly by whole lines when dragging up or down.
        let line1 = doc.line_byte_range(1);
        doc.set_selection(line1.start, line1.end);
        let line_mode = MouseSelectionMode::Line {
            anchor_start: line1.start,
            anchor_end: line1.end,
        };
        for jitter_offset in [line1.start, line1.start + 5, line1.start + 10, line1.end] {
            apply_mouse_drag_selection(&mut doc, line_mode, jitter_offset);
            assert_eq!(doc.selected_text(), "second line here");
        }
        let line2_offset = doc.line_byte_range(2).start + 2;
        apply_mouse_drag_selection(&mut doc, line_mode, line2_offset);
        assert_eq!(doc.selected_text(), "second line here\nthird line");
        apply_mouse_drag_selection(&mut doc, line_mode, 3);
        assert_eq!(doc.selected_text(), "alpha beta gamma\nsecond line here");
        apply_mouse_drag_selection(&mut doc, line_mode, line1.start + 1);
        assert_eq!(doc.selected_text(), "second line here");
    }
}

