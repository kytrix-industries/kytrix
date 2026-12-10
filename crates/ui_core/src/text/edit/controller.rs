use std::sync::Arc;

use crate::{
    color::Color,
    event::{ImeClauseKind, ImeEvent, ImePreedit},
    math::{LogicalPoint, LogicalRect},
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
    preferred_x: Option<f32>,
    version: u64,
    cached_layout: Option<Arc<ShapedParagraph>>,
    target_text_node: Option<NodeId>,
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
            preferred_x: None,
            version: 1,
            cached_layout: None,
            target_text_node: None,
            mask_char: None,
            caret_color: Color::hex(0x60A5FA),
            selection_color: Color::hex(0x60A5FA).with_opacity(0.28),
        }
    }

    pub fn with_text(text: &str, multiline: bool) -> Self {
        let sanitized = sanitize_input(text, multiline);
        let len = sanitized.len();
        Self {
            buffer: TextBuffer::from_text(&sanitized),
            selection: Selection::collapsed(len),
            history: EditHistory::new(),
            ime: ImeSession::default(),
            multiline,
            read_only: false,
            preferred_x: None,
            version: 1,
            cached_layout: None,
            target_text_node: None,
            mask_char: None,
            caret_color: Color::hex(0x60A5FA),
            selection_color: Color::hex(0x60A5FA).with_opacity(0.28),
        }
    }

    pub fn set_target_text_node(&mut self, node: Option<NodeId>) {
        self.target_text_node = node;
    }

    pub fn target_text_node(&self) -> Option<NodeId> {
        self.target_text_node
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
        let sanitized = sanitize_input(text, self.multiline);
        let len = sanitized.len();
        self.buffer = TextBuffer::from_text(&sanitized);
        self.selection = Selection::collapsed(len);
        self.ime.clear();
        self.bump_version();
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
            let count = raw.chars().count();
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
                        color: is_target.then_some(Color::hex(0x60A5FA)),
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
        let clamped = self.buffer.clamp_char_boundary(byte_offset);
        let Some(ch) = self.mask_char else {
            return clamped;
        };
        let raw = self.buffer.to_string_lossless();
        raw[..clamped].chars().count() * ch.len_utf8()
    }

    pub fn display_byte_to_buffer_byte(&self, display_byte: usize) -> usize {
        let Some(ch) = self.mask_char else {
            return self.buffer.clamp_char_boundary(display_byte);
        };
        let char_idx = display_byte / ch.len_utf8().max(1);
        let raw = self.buffer.to_string_lossless();
        raw.char_indices()
            .nth(char_idx)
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
            anchor: self.buffer.clamp_char_boundary(anchor),
            focus: self.buffer.clamp_char_boundary(focus),
            affinity,
        };
        self.preferred_x = None;
    }

    pub fn insert_text(&mut self, raw: &str, timestamp_ms: u64) -> bool {
        if self.read_only {
            return false;
        }
        let clean = sanitize_input(raw, self.multiline);
        if clean.is_empty() {
            return false;
        }
        let (lo, hi) = self.selection.range();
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

    pub fn backspace(&mut self, word: bool, timestamp_ms: u64) -> bool {
        if self.read_only {
            return false;
        }
        let (lo, hi) = if self.selection.is_collapsed() {
            let start = if word {
                self.buffer.prev_word_boundary(self.selection.focus)
            } else {
                self.buffer.prev_char_boundary(self.selection.focus)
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
                self.buffer.next_char_boundary(self.selection.focus)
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
        self.selection = Selection::collapsed(self.buffer.clamp_char_boundary(tx.caret_before));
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
        self.selection = Selection::collapsed(self.buffer.clamp_char_boundary(tx.caret_after));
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
                self.ime.clear();
                if let Some(range) = replace_range.as_ref() {
                    let lo = self.buffer.clamp_char_boundary(range.start);
                    let hi = self.buffer.clamp_char_boundary(range.end);
                    self.selection = Selection {
                        anchor: lo,
                        focus: hi,
                        affinity: CaretAffinity::Downstream,
                    };
                }
                let clean = sanitize_input(text.as_str(), self.multiline);
                if clean.is_empty() && replace_range.is_none() {
                    self.bump_version();
                    return true;
                }
                let (lo, hi) = self.selection.range();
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
                    .clamp_char_boundary(caret.saturating_sub(before_bytes));
                let end = self
                    .buffer
                    .clamp_char_boundary(caret.saturating_add(after_bytes));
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
            self.buffer.prev_char_boundary(self.selection.focus)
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
            self.buffer.next_char_boundary(self.selection.focus)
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
        let hit = layout.hit_test(LogicalPoint::new(
            crate::math::px(x),
            crate::math::px(mid_y),
        ));
        let next = self.buffer.clamp_char_boundary(hit.byte_index);
        self.selection.focus = next;
        self.selection.affinity = hit.affinity;
        if !extend {
            self.selection.anchor = next;
        }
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

    fn update_caret(&mut self, next: usize, extend: bool, affinity: CaretAffinity) {
        let clamped = self.buffer.clamp_char_boundary(next);
        self.selection.focus = clamped;
        self.selection.affinity = affinity;
        if !extend {
            self.selection.anchor = clamped;
        }
        self.preferred_x = None;
    }

    fn bump_version(&mut self) {
        self.version = self.version.wrapping_add(1);
        self.cached_layout = None;
    }
}
