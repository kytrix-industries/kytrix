use std::sync::Arc;

use smol_str::SmolStr;
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    color::Color,
    event::{ImeClauseKind, ImeEvent, ImePreedit},
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    text::{
        cache::{CaretAffinity, ShapedParagraph},
        edit::{
            buffer::TextBuffer,
            history::{EditHistory, EditOpKind, EditTransaction},
            ime::{ImeSession, sanitize_input},
        },
        shape::TextShaper,
        style::{TextSpan, TextStyle},
    },
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextInputFilter {
    Numeric {
        allow_decimal: bool,
        allow_negative: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub focus: usize,
    pub affinity: CaretAffinity,
}

impl Selection {
    pub const fn collapsed(offset: usize) -> Self {
        Self {
            anchor: offset,
            focus: offset,
            affinity: CaretAffinity::Downstream,
        }
    }

    pub const fn range(self) -> (usize, usize) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    pub const fn is_collapsed(self) -> bool {
        self.anchor == self.focus
    }
}

pub struct TextEditor {
    buffer: TextBuffer,
    selection: Selection,
    history: EditHistory,
    ime: ImeSession,
    multiline: bool,
    read_only: bool,
    max_chars: Option<usize>,
    max_lines: Option<usize>,
    input_filter: Option<TextInputFilter>,
    placeholder: SmolStr,
    placeholder_color: Color,
    scroll_offset: LogicalPoint,
    scroll_to_caret_pending: bool,
    preferred_x: Option<f32>,
    version: u64,
    cached_layout: Option<Arc<ShapedParagraph>>,
    target_text_node: Option<NodeId>,
    clear_button_node: Option<NodeId>,
    counter_text_node: Option<NodeId>,
    mask_char: Option<char>,
    caret_color: Color,
    selection_color: Color,
}

impl Default for TextEditor {
    fn default() -> Self {
        Self::new(false)
    }
}

impl TextEditor {
    pub fn new(multiline: bool) -> Self {
        Self {
            buffer: TextBuffer::new(),
            selection: Selection::collapsed(0),
            history: EditHistory::new(),
            ime: ImeSession::default(),
            multiline,
            read_only: false,
            max_chars: None,
            max_lines: None,
            input_filter: None,
            placeholder: SmolStr::new_static(""),
            placeholder_color: Color::hex(0x858380),
            scroll_offset: LogicalPoint::ZERO,
            scroll_to_caret_pending: false,
            preferred_x: None,
            version: 1,
            cached_layout: None,
            target_text_node: None,
            clear_button_node: None,
            counter_text_node: None,
            mask_char: None,
            caret_color: Color::hex(0x60A5FA),
            selection_color: Color::hex(0x60A5FA).with_opacity(0.28),
        }
    }

    pub fn with_text(text: &str, multiline: bool) -> Self {
        let mut ed = Self::new(multiline);
        ed.set_text(text);
        ed
    }

    pub fn is_multiline(&self) -> bool {
        self.multiline
    }

    pub fn set_max_chars(&mut self, max_chars: Option<usize>) {
        self.max_chars = max_chars;
        if let Some(limit) = max_chars {
            let current = self.buffer.to_string_lossless();
            let truncated = truncate_graphemes(&current, limit);
            if truncated.len() < current.len() {
                let len = truncated.len();
                self.buffer = TextBuffer::from_text(truncated);
                self.selection = Selection::collapsed(len);
                self.bump_version();
            }
        }
    }

    pub fn max_chars(&self) -> Option<usize> {
        self.max_chars
    }

    pub fn set_max_lines(&mut self, max_lines: Option<usize>) {
        self.max_lines = max_lines.map(|n| n.max(1));
        if self.multiline
            && let Some(limit) = self.max_lines
        {
            let current = self.buffer.to_string_lossless();
            let truncated = truncate_lines(&current, limit);
            if truncated.len() < current.len() {
                let len = truncated.len();
                self.buffer = TextBuffer::from_text(truncated);
                self.selection = Selection::collapsed(len);
                self.bump_version();
            }
        }
    }

    pub fn max_lines(&self) -> Option<usize> {
        self.max_lines
    }

    pub fn set_input_filter(&mut self, filter: Option<TextInputFilter>) {
        self.input_filter = filter;
    }

    pub fn input_filter(&self) -> Option<TextInputFilter> {
        self.input_filter
    }

    pub fn set_placeholder(&mut self, placeholder: impl Into<SmolStr>, color: Color) {
        self.placeholder = placeholder.into();
        self.placeholder_color = color;
    }

    pub fn placeholder(&self) -> &str {
        self.placeholder.as_str()
    }

    pub fn placeholder_color(&self) -> Color {
        self.placeholder_color
    }

    pub fn should_show_placeholder(&self) -> bool {
        self.buffer.is_empty() && !self.ime.is_composing() && !self.placeholder.is_empty()
    }

    pub fn scroll_offset(&self) -> LogicalPoint {
        self.scroll_offset
    }

    pub fn set_scroll_offset(&mut self, offset: LogicalPoint) {
        self.scroll_offset =
            LogicalPoint::new(px(offset.x.value().max(0.0)), px(offset.y.value().max(0.0)));
    }

    pub fn request_scroll_to_caret(&mut self) {
        self.scroll_to_caret_pending = true;
    }

    pub fn ensure_caret_visible(&mut self, viewport: LogicalSize, layout: &ShapedParagraph) {
        if !self.scroll_to_caret_pending {
            let vw = viewport.width.value().max(1.0);
            let vh = viewport.height.value().max(1.0);
            let max_sx = (layout.width + 2.0 - vw).max(0.0);
            let max_sy = (layout.height - vh).max(0.0);
            self.scroll_offset.x = px(self.scroll_offset.x.value().clamp(0.0, max_sx));
            self.scroll_offset.y = px(self.scroll_offset.y.value().clamp(0.0, max_sy));
            return;
        }
        self.scroll_to_caret_pending = false;
        let vw = viewport.width.value().max(1.0);
        let vh = viewport.height.value().max(1.0);
        let crect = self.caret_rect(layout);
        let caret_w = crect.size.width.value().max(2.0);
        if !self.multiline {
            let mut sx = self.scroll_offset.x.value();
            let cx = crect.origin.x.value();
            if cx < sx {
                sx = cx;
            } else if cx + caret_w > sx + vw {
                sx = cx + caret_w - vw;
            }
            let max_sx = (layout.width + caret_w - vw).max(0.0);
            self.scroll_offset.x = px(sx.clamp(0.0, max_sx));
            self.scroll_offset.y = px(0.0);
        } else {
            let mut sy = self.scroll_offset.y.value();
            let top = crect.origin.y.value();
            let bottom = top + crect.size.height.value();
            if top < sy {
                sy = top;
            } else if bottom > sy + vh {
                sy = bottom - vh;
            }
            let max_sy = (layout.height - vh).max(0.0);
            self.scroll_offset.x = px(0.0);
            self.scroll_offset.y = px(sy.clamp(0.0, max_sy));
        }
    }

    pub fn scroll_vertical_by(&mut self, delta_y: f32, viewport_h: f32, content_h: f32) -> bool {
        if !self.multiline {
            return false;
        }
        let max_sy = (content_h - viewport_h.max(1.0)).max(0.0);
        let prev = self.scroll_offset.y.value();
        let next = (prev - delta_y).clamp(0.0, max_sy);
        if (next - prev).abs() > 0.1 {
            self.scroll_offset.y = px(next);
            true
        } else {
            false
        }
    }

    pub fn char_count(&self) -> usize {
        self.buffer.grapheme_count()
    }

    pub fn line_count(&self) -> usize {
        self.buffer.line_count()
    }

    pub fn set_target_text_node(&mut self, node: Option<NodeId>) {
        self.target_text_node = node;
    }

    pub fn target_text_node(&self) -> Option<NodeId> {
        self.target_text_node
    }

    pub fn set_clear_button_node(&mut self, node: Option<NodeId>) {
        self.clear_button_node = node;
    }

    pub fn clear_button_node(&self) -> Option<NodeId> {
        self.clear_button_node
    }

    pub fn set_counter_text_node(&mut self, node: Option<NodeId>) {
        self.counter_text_node = node;
    }

    pub fn counter_text_node(&self) -> Option<NodeId> {
        self.counter_text_node
    }

    pub fn set_mask_char(&mut self, ch: Option<char>) {
        if self.mask_char != ch {
            self.mask_char = ch;
            self.bump_version();
        }
    }

    pub fn mask_char(&self) -> Option<char> {
        self.mask_char
    }

    pub fn is_masked(&self) -> bool {
        self.mask_char.is_some()
    }

    pub fn set_caret_color(&mut self, color: Color) {
        self.caret_color = color;
    }

    pub fn caret_color(&self) -> Color {
        self.caret_color
    }

    pub fn set_selection_color(&mut self, color: Color) {
        self.selection_color = color;
    }

    pub fn selection_color(&self) -> Color {
        self.selection_color
    }

    pub fn set_text(&mut self, text: &str) {
        let prepared = self.prepare_replacement_text(text, 0, self.buffer.len());
        let len = prepared.len();
        self.buffer = TextBuffer::from_text(&prepared);
        self.selection = Selection::collapsed(len);
        self.ime.clear();
        self.scroll_offset = LogicalPoint::ZERO;
        self.bump_version();
    }

    pub fn set_text_undoable(&mut self, text: &str, timestamp_ms: u64) -> bool {
        if self.read_only {
            return false;
        }
        let prepared = self.prepare_replacement_text(text, 0, self.buffer.len());
        let current = self.buffer.to_string_lossless();
        if current == prepared {
            return false;
        }
        let caret_before = self.selection.focus;
        let len = self.buffer.len();
        let (removed, new_end) = self.buffer.replace_range(0, len, &prepared);
        self.history.break_coalescing();
        self.history.record(EditTransaction {
            kind: EditOpKind::Replace,
            offset: 0,
            removed,
            inserted: prepared,
            caret_before,
            caret_after: new_end,
            timestamp_ms,
        });
        self.selection = Selection::collapsed(new_end);
        self.ime.clear();
        self.preferred_x = None;
        self.bump_version();
        true
    }

    pub fn clear(&mut self, timestamp_ms: u64) -> bool {
        if self.read_only || (self.buffer.is_empty() && !self.ime.is_composing()) {
            return false;
        }
        self.ime.clear();
        if self.buffer.is_empty() {
            self.bump_version();
            return true;
        }
        let caret_before = self.selection.focus;
        let len = self.buffer.len();
        let removed = self.buffer.delete_range(0, len);
        self.history.break_coalescing();
        self.history.record(EditTransaction {
            kind: EditOpKind::Delete,
            offset: 0,
            removed,
            inserted: String::new(),
            caret_before,
            caret_after: 0,
            timestamp_ms,
        });
        self.selection = Selection::collapsed(0);
        self.scroll_offset = LogicalPoint::ZERO;
        self.preferred_x = None;
        self.bump_version();
        true
    }

    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn text(&self) -> String {
        self.buffer.to_string_lossless()
    }

    pub fn display_text_and_spans(&self) -> (String, Vec<TextSpan>) {
        let raw = self.buffer.to_string_lossless();
        let base = if let Some(ch) = self.mask_char {
            let count = raw.graphemes(true).count();
            let mut masked = String::with_capacity(count * ch.len_utf8());
            for _ in 0..count {
                masked.push(ch);
            }
            masked
        } else {
            raw
        };
        let Some(preedit) = self.ime.preedit.as_ref() else {
            return (base, Vec::new());
        };
        if preedit.text.is_empty() {
            return (base, Vec::new());
        }
        let anchor = self.buffer_byte_to_display_byte(self.ime.composition_anchor);
        let mut combined = String::with_capacity(base.len() + preedit.text.len());
        combined.push_str(&base[..anchor]);
        combined.push_str(preedit.text.as_str());
        combined.push_str(&base[anchor..]);
        let mut spans = Vec::new();
        if preedit.clauses.is_empty() {
            spans.push(TextSpan {
                start: anchor,
                end: anchor + preedit.text.len(),
                color: None,
                font_weight: None,
                font_slant: None,
                underline: Some(true),
            });
        } else {
            for clause in &preedit.clauses {
                let s = anchor + clause.range.start.min(preedit.text.len());
                let e = anchor + clause.range.end.min(preedit.text.len());
                let is_target = clause.kind == ImeClauseKind::Target;
                if s < e {
                    spans.push(TextSpan {
                        start: s,
                        end: e,
                        color: is_target.then_some(self.caret_color),
                        font_weight: is_target.then_some(600),
                        font_slant: None,
                        underline: Some(true),
                    });
                }
            }
        }
        (combined, spans)
    }

    pub fn buffer_byte_to_display_byte(&self, byte_offset: usize) -> usize {
        let clamped = self.buffer.clamp_grapheme_boundary(byte_offset);
        let Some(ch) = self.mask_char else {
            return clamped;
        };
        let raw = self.buffer.to_string_lossless();
        raw[..clamped].graphemes(true).count() * ch.len_utf8()
    }

    pub fn display_byte_to_buffer_byte(&self, display_byte: usize) -> usize {
        let Some(ch) = self.mask_char else {
            return self.buffer.clamp_grapheme_boundary(display_byte);
        };
        let grapheme_idx = display_byte / ch.len_utf8().max(1);
        let raw = self.buffer.to_string_lossless();
        raw.grapheme_indices(true)
            .nth(grapheme_idx)
            .map_or(raw.len(), |(idx, _)| idx)
    }

    pub fn buffer(&self) -> &TextBuffer {
        &self.buffer
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    pub fn ime(&self) -> &ImeSession {
        &self.ime
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn selected_text(&self) -> String {
        let (lo, hi) = self.selection.range();
        self.buffer.slice_string(lo, hi)
    }

    pub fn select_all(&mut self) {
        self.selection = Selection {
            anchor: 0,
            focus: self.buffer.len(),
            affinity: CaretAffinity::Downstream,
        };
        self.preferred_x = None;
    }

    pub fn set_selection(&mut self, anchor: usize, focus: usize, affinity: CaretAffinity) {
        self.selection = Selection {
            anchor: self.buffer.clamp_grapheme_boundary(anchor),
            focus: self.buffer.clamp_grapheme_boundary(focus),
            affinity,
        };
        self.preferred_x = None;
    }

    pub fn insert_text(&mut self, raw: &str, timestamp_ms: u64) -> bool {
        if self.read_only {
            return false;
        }
        let (lo, hi) = self.selection.range();
        let clean = self.prepare_replacement_text(raw, lo, hi);
        if clean.is_empty() {
            return false;
        }
        let caret_before = self.selection.focus;
        let (removed, new_end) = self.buffer.replace_range(lo, hi, &clean);
        let kind = if removed.is_empty() {
            EditOpKind::Insert
        } else {
            EditOpKind::Replace
        };
        self.history.record(EditTransaction {
            kind,
            offset: lo,
            removed,
            inserted: clean,
            caret_before,
            caret_after: new_end,
            timestamp_ms,
        });
        self.selection = Selection::collapsed(new_end);
        self.ime.clear();
        self.preferred_x = None;
        self.bump_version();
        true
    }

    pub fn cut_selection(&mut self, timestamp_ms: u64) -> Option<String> {
        if self.read_only || self.mask_char.is_some() || self.selection.is_collapsed() {
            return None;
        }
        let (lo, hi) = self.selection.range();
        let caret_before = self.selection.focus;
        let removed = self.buffer.delete_range(lo, hi);
        self.history.break_coalescing();
        self.history.record(EditTransaction {
            kind: EditOpKind::Delete,
            offset: lo,
            removed: removed.clone(),
            inserted: String::new(),
            caret_before,
            caret_after: lo,
            timestamp_ms,
        });
        self.selection = Selection::collapsed(lo);
        self.preferred_x = None;
        self.bump_version();
        Some(removed)
    }

    pub fn backspace(&mut self, word: bool, timestamp_ms: u64) -> bool {
        if self.read_only {
            return false;
        }
        let (lo, hi) = if self.selection.is_collapsed() {
            let start = if word {
                self.buffer.prev_word_boundary(self.selection.focus)
            } else {
                self.buffer.prev_grapheme_boundary(self.selection.focus)
            };
            (start, self.selection.focus)
        } else {
            self.selection.range()
        };
        if lo == hi {
            return false;
        }
        let caret_before = self.selection.focus;
        let removed = self.buffer.delete_range(lo, hi);
        self.history.record(EditTransaction {
            kind: EditOpKind::Delete,
            offset: lo,
            removed,
            inserted: String::new(),
            caret_before,
            caret_after: lo,
            timestamp_ms,
        });
        self.selection = Selection::collapsed(lo);
        self.preferred_x = None;
        self.bump_version();
        true
    }

    pub fn delete_forward(&mut self, word: bool, timestamp_ms: u64) -> bool {
        if self.read_only {
            return false;
        }
        let (lo, hi) = if self.selection.is_collapsed() {
            let end = if word {
                self.buffer.next_word_boundary(self.selection.focus)
            } else {
                self.buffer.next_grapheme_boundary(self.selection.focus)
            };
            (self.selection.focus, end)
        } else {
            self.selection.range()
        };
        if lo == hi {
            return false;
        }
        let caret_before = self.selection.focus;
        let removed = self.buffer.delete_range(lo, hi);
        self.history.record(EditTransaction {
            kind: EditOpKind::Delete,
            offset: lo,
            removed,
            inserted: String::new(),
            caret_before,
            caret_after: lo,
            timestamp_ms,
        });
        self.selection = Selection::collapsed(lo);
        self.preferred_x = None;
        self.bump_version();
        true
    }

    pub fn undo(&mut self) -> bool {
        if self.read_only {
            return false;
        }
        let Some(tx) = self.history.pop_undo() else {
            return false;
        };
        self.buffer
            .replace_range(tx.offset, tx.offset + tx.inserted.len(), &tx.removed);
        self.selection = Selection::collapsed(self.buffer.clamp_grapheme_boundary(tx.caret_before));
        self.ime.clear();
        self.preferred_x = None;
        self.bump_version();
        true
    }

    pub fn redo(&mut self) -> bool {
        if self.read_only {
            return false;
        }
        let Some(tx) = self.history.pop_redo() else {
            return false;
        };
        self.buffer
            .replace_range(tx.offset, tx.offset + tx.removed.len(), &tx.inserted);
        self.selection = Selection::collapsed(self.buffer.clamp_grapheme_boundary(tx.caret_after));
        self.ime.clear();
        self.preferred_x = None;
        self.bump_version();
        true
    }

    pub fn handle_ime(&mut self, event: ImeEvent, timestamp_ms: u64) -> bool {
        if self.read_only {
            return false;
        }
        match event {
            ImeEvent::Enabled => {
                self.ime.active = true;
                false
            }
            ImeEvent::Disabled => {
                let was_composing = self.ime.is_composing();
                self.ime.active = false;
                self.ime.clear();
                if was_composing {
                    self.bump_version();
                }
                was_composing
            }
            ImeEvent::Preedit(preedit) => {
                self.apply_preedit(*preedit);
                true
            }
            ImeEvent::Commit {
                text,
                replace_range,
            } => {
                let had_preedit = self.ime.is_composing();
                self.ime.clear();
                if let Some(range) = replace_range.as_ref() {
                    let lo = self.buffer.clamp_grapheme_boundary(range.start);
                    let hi = self.buffer.clamp_grapheme_boundary(range.end);
                    self.selection = Selection {
                        anchor: lo,
                        focus: hi,
                        affinity: CaretAffinity::Downstream,
                    };
                }
                let (lo, hi) = self.selection.range();
                let clean = self.prepare_replacement_text(text.as_str(), lo, hi);
                if clean.is_empty() && lo == hi {
                    if had_preedit {
                        self.bump_version();
                        return true;
                    }
                    return false;
                }
                let caret_before = self.selection.focus;
                let (removed, new_end) = self.buffer.replace_range(lo, hi, &clean);
                self.history.break_coalescing();
                self.history.record(EditTransaction {
                    kind: EditOpKind::Replace,
                    offset: lo,
                    removed,
                    inserted: clean,
                    caret_before,
                    caret_after: new_end,
                    timestamp_ms,
                });
                self.selection = Selection::collapsed(new_end);
                self.preferred_x = None;
                self.bump_version();
                true
            }
            ImeEvent::DeleteSurrounding {
                before_bytes,
                after_bytes,
            } => {
                let caret = self.selection.focus;
                let start = self
                    .buffer
                    .clamp_grapheme_boundary(caret.saturating_sub(before_bytes));
                let end = self
                    .buffer
                    .clamp_grapheme_boundary(caret.saturating_add(after_bytes));
                if start == end {
                    return false;
                }
                let removed = self.buffer.delete_range(start, end);
                self.history.break_coalescing();
                self.history.record(EditTransaction {
                    kind: EditOpKind::Delete,
                    offset: start,
                    removed,
                    inserted: String::new(),
                    caret_before: caret,
                    caret_after: start,
                    timestamp_ms,
                });
                self.selection = Selection::collapsed(start);
                self.bump_version();
                true
            }
            ImeEvent::Cancel => {
                let was_composing = self.ime.is_composing();
                self.ime.clear();
                if was_composing {
                    self.bump_version();
                }
                was_composing
            }
        }
    }

    fn apply_preedit(&mut self, preedit: ImePreedit) {
        if !self.selection.is_collapsed() {
            let (lo, hi) = self.selection.range();
            let _ = self.buffer.delete_range(lo, hi);
            self.selection = Selection::collapsed(lo);
        }
        if !self.ime.is_composing() {
            self.ime.composition_anchor = self.selection.focus;
        }
        if preedit.text.is_empty() {
            self.ime.clear();
        } else {
            self.ime.preedit = Some(preedit);
        }
        self.bump_version();
    }

    pub fn move_left(&mut self, word: bool, extend: bool) {
        self.history.break_coalescing();
        let next = if !extend && !self.selection.is_collapsed() {
            self.selection.range().0
        } else if word {
            self.buffer.prev_word_boundary(self.selection.focus)
        } else {
            self.buffer.prev_grapheme_boundary(self.selection.focus)
        };
        self.update_caret(next, extend, CaretAffinity::Downstream);
    }

    pub fn move_right(&mut self, word: bool, extend: bool) {
        self.history.break_coalescing();
        let next = if !extend && !self.selection.is_collapsed() {
            self.selection.range().1
        } else if word {
            self.buffer.next_word_boundary(self.selection.focus)
        } else {
            self.buffer.next_grapheme_boundary(self.selection.focus)
        };
        self.update_caret(next, extend, CaretAffinity::Upstream);
    }

    pub fn move_home(&mut self, extend: bool) {
        self.history.break_coalescing();
        self.update_caret(0, extend, CaretAffinity::Downstream);
    }

    pub fn move_end(&mut self, extend: bool) {
        self.history.break_coalescing();
        self.update_caret(self.buffer.len(), extend, CaretAffinity::Upstream);
    }

    pub fn move_line_home(&mut self, extend: bool) {
        self.history.break_coalescing();
        let target = if self.multiline {
            self.buffer.line_start_byte(self.selection.focus)
        } else {
            0
        };
        self.update_caret(target, extend, CaretAffinity::Downstream);
    }

    pub fn move_line_end(&mut self, extend: bool) {
        self.history.break_coalescing();
        let target = if self.multiline {
            self.buffer.line_end_byte(self.selection.focus)
        } else {
            self.buffer.len()
        };
        self.update_caret(target, extend, CaretAffinity::Upstream);
    }

    pub fn move_vertical(&mut self, delta_lines: isize, extend: bool, layout: &ShapedParagraph) {
        if layout.lines.is_empty() {
            return;
        }
        let caret_rect = layout.caret_rect(self.effective_caret_byte(), self.selection.affinity);
        let x = *self
            .preferred_x
            .get_or_insert_with(|| caret_rect.origin.x.value());
        let current_line = layout
            .hit_test(LogicalPoint::new(
                caret_rect.origin.x,
                caret_rect.origin.y + caret_rect.size.height * 0.5,
            ))
            .line_index;
        let target_line = (current_line as isize + delta_lines)
            .clamp(0, (layout.lines.len() - 1) as isize) as usize;
        let line = &layout.lines[target_line];
        let mid_y = (line.top + line.bottom) * 0.5;
        let hit = layout.hit_test(LogicalPoint::new(px(x), px(mid_y)));
        let next = self.display_byte_to_buffer_byte(hit.byte_index);
        self.selection.focus = next;
        self.selection.affinity = hit.affinity;
        if !extend {
            self.selection.anchor = next;
        }
        self.scroll_to_caret_pending = true;
        self.history.break_coalescing();
    }

    pub fn pointer_hit(
        &mut self,
        local_point: LogicalPoint,
        extend: bool,
        layout: &ShapedParagraph,
    ) {
        let hit = layout.hit_test(local_point);
        let next = self.display_byte_to_buffer_byte(hit.byte_index);
        self.update_caret(next, extend, hit.affinity);
    }

    pub fn select_word_at(&mut self, local_point: LogicalPoint, layout: &ShapedParagraph) {
        let hit = layout.hit_test(local_point);
        let pos = self.display_byte_to_buffer_byte(hit.byte_index);
        let lo = self.buffer.prev_word_boundary(pos);
        let hi = self.buffer.next_word_boundary(pos);
        self.selection.anchor = lo;
        self.selection.focus = hi;
        self.selection.affinity = CaretAffinity::Upstream;
        self.preferred_x = None;
        self.history.break_coalescing();
    }

    pub fn select_line_at(&mut self, local_point: LogicalPoint, layout: &ShapedParagraph) {
        if !self.multiline {
            self.select_all();
            return;
        }
        let hit = layout.hit_test(local_point);
        let pos = self.display_byte_to_buffer_byte(hit.byte_index);
        let lo = self.buffer.line_start_byte(pos);
        let hi = self.buffer.line_end_byte(pos);
        self.selection.anchor = lo;
        self.selection.focus = hi;
        self.selection.affinity = CaretAffinity::Upstream;
        self.preferred_x = None;
        self.history.break_coalescing();
    }

    pub fn shape_layout(
        &mut self,
        shaper: &mut TextShaper,
        style: &TextStyle,
        max_width: Option<f32>,
    ) -> Arc<ShapedParagraph> {
        let (display, spans) = self.display_text_and_spans();
        let shaped = shaper.shape(&display, &spans, style, max_width);
        self.cached_layout = Some(Arc::clone(&shaped));
        shaped
    }

    pub fn caret_rect(&self, layout: &ShapedParagraph) -> LogicalRect {
        layout.caret_rect(self.effective_caret_byte(), self.selection.affinity)
    }

    pub fn selection_rects(&self, layout: &ShapedParagraph) -> Vec<LogicalRect> {
        let (lo, hi) = self.selection.range();
        let d_lo = self.buffer_byte_to_display_byte(lo);
        let d_hi = self.buffer_byte_to_display_byte(hi);
        layout.selection_rects(d_lo, d_hi)
    }

    pub fn effective_caret_byte(&self) -> usize {
        if let Some(preedit) = self.ime.preedit.as_ref()
            && !preedit.text.is_empty()
        {
            let cursor_in_preedit = preedit
                .cursor
                .as_ref()
                .map_or(preedit.text.len(), |r| r.end.min(preedit.text.len()));
            return self.buffer_byte_to_display_byte(self.ime.composition_anchor)
                + cursor_in_preedit;
        }
        self.buffer_byte_to_display_byte(self.selection.focus)
    }

    fn prepare_replacement_text(&self, raw: &str, replace_lo: usize, replace_hi: usize) -> String {
        let mut clean = sanitize_input(raw, self.multiline);
        if clean.is_empty() {
            return clean;
        }
        let full = self.buffer.to_string_lossless();
        let lo = self.buffer.clamp_char_boundary(replace_lo.min(replace_hi));
        let hi = self.buffer.clamp_char_boundary(replace_lo.max(replace_hi));
        let prefix = &full[..lo];
        let suffix = &full[hi..];

        if let Some(TextInputFilter::Numeric {
            allow_decimal,
            allow_negative,
        }) = self.input_filter
        {
            let has_dot_around = prefix.contains('.') || suffix.contains('.');
            let has_minus_around = !prefix.is_empty() || suffix.starts_with('-');
            let mut seen_dot = has_dot_around;
            let mut filtered = String::with_capacity(clean.len());
            for ch in clean.chars() {
                if ch.is_ascii_digit() {
                    filtered.push(ch);
                } else if ch == '.' && allow_decimal && !seen_dot {
                    seen_dot = true;
                    filtered.push(ch);
                } else if ch == '-' && allow_negative && !has_minus_around && filtered.is_empty() {
                    filtered.push(ch);
                }
            }
            clean = filtered;
        }

        if self.multiline
            && let Some(max_lines) = self.max_lines
        {
            let existing_nl = prefix.bytes().filter(|&b| b == b'\n').count()
                + suffix.bytes().filter(|&b| b == b'\n').count();
            let allowed_nl = max_lines.saturating_sub(1).saturating_sub(existing_nl);
            clean = truncate_lines(&clean, allowed_nl + 1).to_owned();
        }

        if let Some(max_chars) = self.max_chars {
            let existing_g = prefix.graphemes(true).count() + suffix.graphemes(true).count();
            let remaining = max_chars.saturating_sub(existing_g);
            clean = truncate_graphemes(&clean, remaining).to_owned();
        }

        clean
    }

    fn update_caret(&mut self, next: usize, extend: bool, affinity: CaretAffinity) {
        let clamped = self.buffer.clamp_grapheme_boundary(next);
        self.selection.focus = clamped;
        self.selection.affinity = affinity;
        if !extend {
            self.selection.anchor = clamped;
        }
        self.preferred_x = None;
        self.scroll_to_caret_pending = true;
    }

    fn bump_version(&mut self) {
        self.version = self.version.wrapping_add(1);
        self.cached_layout = None;
        self.scroll_to_caret_pending = true;
    }
}

fn truncate_graphemes(text: &str, max_graphemes: usize) -> &str {
    if max_graphemes == 0 {
        return "";
    }
    match text.grapheme_indices(true).nth(max_graphemes) {
        Some((byte_idx, _)) => &text[..byte_idx],
        None => text,
    }
}

fn truncate_lines(text: &str, max_lines: usize) -> &str {
    if max_lines == 0 {
        return "";
    }
    let mut lines = 1usize;
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            if lines >= max_lines {
                return &text[..idx];
            }
            lines += 1;
        }
    }
    text
}
