use std::ops::Range;
use std::sync::Arc;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId, InspectorElementId,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    ShapedLine, SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window,
    div, fill, point, prelude::*, px, relative, size,
};

use crate::actions::{
    MiniBackspace, MiniCopy, MiniCut, MiniDelete, MiniDeleteWordBackward, MiniEnd, MiniHome,
    MiniLeft, MiniPaste, MiniRight, MiniSelectAll, MiniSelectLeft, MiniSelectRight, MiniSubmit,
};
use crate::theme::ThemePalette;

type ChangeCallback = Arc<dyn Fn(&str, &mut Window, &mut App) + Send + Sync>;
type SubmitCallback = Arc<dyn Fn(&str, &mut Window, &mut App) + Send + Sync>;

/// Cap single-line overlay inputs (Find / Replace / Go to Line / Rename Tab) to 4 KiB
/// so accidental multi-megabyte pastes cannot stall layout or search.
const MAX_MINI_INPUT_BYTES: usize = 4096;

fn sanitize_mini_text(raw: &str, max_bytes: usize) -> String {
    let cleaned = raw.replace(['\r', '\n'], " ");
    if cleaned.len() <= max_bytes {
        return cleaned;
    }
    let mut end = max_bytes;
    while end > 0 && !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    cleaned[..end].to_owned()
}

pub struct MiniTextInput {
    focus_handle: FocusHandle,
    content: String,
    placeholder: SharedString,
    palette: ThemePalette,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    compact: bool,
    on_change: Option<ChangeCallback>,
    on_submit: Option<SubmitCallback>,
}

impl MiniTextInput {
    pub fn new(
        placeholder: impl Into<SharedString>,
        palette: ThemePalette,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_compact(placeholder, palette, false, cx)
    }

    pub fn new_compact(
        placeholder: impl Into<SharedString>,
        palette: ThemePalette,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_compact(placeholder, palette, true, cx)
    }

    fn with_compact(
        placeholder: impl Into<SharedString>,
        palette: ThemePalette,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: String::new(),
            placeholder: placeholder.into(),
            palette,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            compact,
            on_change: None,
            on_submit: None,
        }
    }

    pub fn set_palette(&mut self, palette: ThemePalette, cx: &mut Context<Self>) {
        self.palette = palette;
        cx.notify();
    }

    pub fn set_on_change<F>(&mut self, callback: F)
    where
        F: Fn(&str, &mut Window, &mut App) + Send + Sync + 'static,
    {
        self.on_change = Some(Arc::new(callback));
    }

    pub fn set_on_submit<F>(&mut self, callback: F)
    where
        F: Fn(&str, &mut Window, &mut App) + Send + Sync + 'static,
    {
        self.on_submit = Some(Arc::new(callback));
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn set_text(&mut self, text: impl Into<String>, window: &Window, cx: &mut Context<Self>) {
        self.content = sanitize_mini_text(&text.into(), MAX_MINI_INPUT_BYTES);
        let end = self.content.len();
        self.selected_range = 0..end;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn emit_change(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = self.on_change.clone() {
            let snapshot = self.content.clone();
            // Defer on the window (not `cx.defer_in`) so `MiniTextInput` is not re-leased
            // while the callback runs, allowing callers to read this input safely.
            window.defer(cx, move |window, cx| {
                cb(&snapshot, window, cx);
            });
        }
    }

    fn submit(&mut self, _: &MiniSubmit, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = self.on_submit.clone() {
            let snapshot = self.content.clone();
            window.defer(cx, move |window, cx| {
                cb(&snapshot, window, cx);
            });
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = self.clamp_char_boundary(offset);
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = self.clamp_char_boundary(offset);
        if self.selection_reversed {
            self.selected_range.start = clamped;
        } else {
            self.selected_range.end = clamped;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn clamp_char_boundary(&self, offset: usize) -> usize {
        let mut pos = offset.min(self.content.len());
        while pos > 0 && !self.content.is_char_boundary(pos) {
            pos -= 1;
        }
        pos
    }

    fn prev_boundary(&self, offset: usize) -> usize {
        let clamped = self.clamp_char_boundary(offset);
        self.content[..clamped]
            .char_indices()
            .next_back()
            .map(|(idx, _)| idx)
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        let clamped = self.clamp_char_boundary(offset);
        let mut iter = self.content[clamped..].char_indices();
        let _ = iter.next();
        iter.next()
            .map(|(rel, _)| clamped + rel)
            .unwrap_or(self.content.len())
    }

    fn offset_from_utf16(&self, utf16_offset: usize) -> usize {
        let mut utf8_offset = 0usize;
        let mut utf16_count = 0usize;
        for ch in self.content.chars() {
            if utf16_count >= utf16_offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, utf8_offset: usize) -> usize {
        let mut utf16_offset = 0usize;
        let mut utf8_count = 0usize;
        for ch in self.content.chars() {
            if utf8_count >= utf8_offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        let a = self.offset_from_utf16(range_utf16.start);
        let b = self.offset_from_utf16(range_utf16.end);
        a.min(b)..a.max(b)
    }

    fn left(&mut self, _: &MiniLeft, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.prev_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    fn right(&mut self, _: &MiniRight, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    fn home(&mut self, _: &MiniHome, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &MiniEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn select_left(&mut self, _: &MiniSelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.prev_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &MiniSelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &MiniSelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn prev_word_boundary(&self, offset: usize) -> usize {
        let clamped = self.clamp_char_boundary(offset);
        let mut iter = self.content[..clamped].char_indices().rev().peekable();
        let mut pos = clamped;

        while let Some(&(idx, ch)) = iter.peek() {
            if !ch.is_whitespace() {
                break;
            }
            pos = idx;
            iter.next();
        }
        let Some(&(_, first)) = iter.peek() else {
            return 0;
        };
        let target_is_word = first.is_alphanumeric() || first == '_';
        while let Some(&(idx, ch)) = iter.peek() {
            if ch.is_whitespace() || (ch.is_alphanumeric() || ch == '_') != target_is_word {
                break;
            }
            pos = idx;
            iter.next();
        }
        pos
    }

    fn backspace(&mut self, _: &MiniBackspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.prev_boundary(self.cursor_offset());
            if prev == self.cursor_offset() {
                return;
            }
            self.select_to(prev, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_word_backward(
        &mut self,
        _: &MiniDeleteWordBackward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            let prev = self.prev_word_boundary(self.cursor_offset());
            if prev == self.cursor_offset() {
                return;
            }
            self.select_to(prev, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &MiniDelete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if next == self.cursor_offset() {
                return;
            }
            self.select_to(next, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn copy(&mut self, _: &MiniCopy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_owned(),
            ));
        }
    }

    fn cut(&mut self, _: &MiniCut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_owned(),
            ));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn paste(&mut self, _: &MiniPaste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let clean = sanitize_mini_text(&text, MAX_MINI_INPUT_BYTES);
            self.replace_text_in_range(None, &clean, window, cx);
        }
    }

    fn index_for_mouse(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (&self.last_bounds, &self.last_layout) else {
            return 0;
        };
        line.closest_index_for_x(position.x - bounds.left())
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.compact {
            cx.stop_propagation();
        }
        self.is_selecting = true;
        self.focus_handle.focus(window, cx);
        let idx = self.index_for_mouse(event.position);
        if event.modifiers.shift {
            self.select_to(idx, window, cx);
        } else {
            self.move_to(idx, window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            if event.pressed_button != Some(MouseButton::Left) {
                self.is_selecting = false;
                return;
            }
            let idx = self.index_for_mouse(event.position);
            self.select_to(idx, window, cx);
        }
    }
}

impl Focusable for MiniTextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for MiniTextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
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
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let kept_bytes = self
            .content
            .len()
            .saturating_sub(range.end.saturating_sub(range.start));
        let budget = MAX_MINI_INPUT_BYTES.saturating_sub(kept_bytes);
        let clean = sanitize_mini_text(new_text, budget);
        self.content.replace_range(range.clone(), &clean);
        let new_pos = range.start + clean.len();
        self.selected_range = new_pos..new_pos;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        self.emit_change(window, cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let kept_bytes = self
            .content
            .len()
            .saturating_sub(range.end.saturating_sub(range.start));
        let budget = MAX_MINI_INPUT_BYTES.saturating_sub(kept_bytes);
        let clean = sanitize_mini_text(new_text, budget);
        self.content.replace_range(range.clone(), &clean);
        if !clean.is_empty() {
            self.marked_range = Some(range.start..(range.start + clean.len()));
        } else {
            self.marked_range = None;
        }
        let start_utf16 = self.offset_to_utf16(range.start);
        let inserted_utf16 = clean.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|sel| {
                self.range_from_utf16(
                    &(start_utf16.saturating_add(sel.start.min(inserted_utf16))
                        ..start_utf16.saturating_add(sel.end.min(inserted_utf16))),
                )
            })
            .unwrap_or_else(|| (range.start + clean.len())..(range.start + clean.len()));
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        self.emit_change(window, cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let line = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(bounds.left() + line.x_for_index(range.start), bounds.top()),
            point(bounds.left() + line.x_for_index(range.end), bounds.bottom()),
        ))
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
        let local = self.last_bounds?.localize(&pt)?;
        let line = self.last_layout.as_ref()?;
        let idx = line.closest_index_for_x(local.x);
        Some(self.offset_to_utf16(idx))
    }
}

struct MiniInputElement {
    input: Entity<MiniTextInput>,
}

struct MiniPrepaint {
    line: ShapedLine,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
}

impl Element for MiniInputElement {
    type RequestLayoutState = ();
    type PrepaintState = MiniPrepaint;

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
        style.size.height = window.line_height().into();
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
        let state = self.input.read(cx);
        let palette = state.palette;
        let selected_range = state.selected_range.clone();
        let cursor_idx = state.cursor_offset();
        let style = window.text_style();

        let (display_text, color) = if state.content.is_empty() {
            (state.placeholder.clone(), palette.text_muted.into())
        } else {
            (SharedString::from(state.content.clone()), palette.text_primary.into())
        };

        let base_run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        let runs = if let Some(marked) = state.marked_range.as_ref() {
            vec![
                TextRun {
                    len: marked.start,
                    ..base_run.clone()
                },
                TextRun {
                    len: marked.end.saturating_sub(marked.start),
                    underline: Some(UnderlineStyle {
                        color: Some(base_run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..base_run.clone()
                },
                TextRun {
                    len: display_text.len().saturating_sub(marked.end),
                    ..base_run
                },
            ]
            .into_iter()
            .filter(|r| r.len > 0)
            .collect()
        } else if display_text.is_empty() {
            Vec::new()
        } else {
            vec![base_run]
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);

        let (selection, cursor) = if !state.content.is_empty() && !selected_range.is_empty() {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(bounds.left() + line.x_for_index(selected_range.start), bounds.top()),
                        point(bounds.left() + line.x_for_index(selected_range.end), bounds.bottom()),
                    ),
                    palette.selection_bg,
                )),
                None,
            )
        } else {
            let x = if state.content.is_empty() {
                px(0.0)
            } else {
                line.x_for_index(cursor_idx)
            };
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(bounds.left() + x, bounds.top()),
                        size(px(1.5), bounds.bottom() - bounds.top()),
                    ),
                    palette.cursor,
                )),
            )
        };

        MiniPrepaint {
            line,
            cursor,
            selection,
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
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        if let Some(sel) = prepaint.selection.take() {
            window.paint_quad(sel);
        }
        let _ = prepaint.line.paint(
            bounds.origin,
            window.line_height(),
            TextAlign::Left,
            None,
            window,
            cx,
        );
        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }

        let shaped = prepaint.line.clone();
        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(shaped);
            input.last_bounds = Some(bounds);
        });
    }
}

impl Render for MiniTextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let focused = self.focus_handle.is_focused(window);
        let border_color = if focused {
            palette.accent
        } else {
            palette.border
        };

        let (height, min_w, pad_x, font_size, line_h) = if self.compact {
            (px(22.0), px(64.0), px(4.0), px(12.0), px(16.0))
        } else {
            (px(26.0), px(160.0), px(8.0), px(12.5), px(18.0))
        };

        div()
            .flex()
            .items_center()
            .key_context("MiniTextInput")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .h(height)
            .min_w(min_w)
            .when(self.compact, |el| el.w_full())
            .px(pad_x)
            .rounded(px(4.0))
            .border_1()
            .border_color(border_color)
            .bg(palette.editor_bg)
            .text_size(font_size)
            .line_height(line_h)
            .text_color(palette.text_primary)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete_word_backward))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::submit))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(MiniInputElement {
                input: cx.entity(),
            })
    }
}
