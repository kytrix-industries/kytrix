use std::{cell::Cell, ops::Range};

use smol_str::SmolStr;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

use crate::{
    color::Color,
    event::{ImeClauseKind, ImeEvent, ImePreedit, KeyCode, Modifiers},
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    platform::types::Clipboard,
    text::shaper::{CaretAffinity, ShapedParagraph, TextSpan},
    tree::NodeId,
};

#[derive(Clone, Debug, Default)]
pub struct TextBuffer {
    text: String,
    utf16_cache: Cell<(usize, usize)>,
}

impl PartialEq for TextBuffer {
    fn eq(&self, o: &Self) -> bool {
        self.text == o.text
    }
}
impl Eq for TextBuffer {}

impl TextBuffer {
    pub fn from_text(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            utf16_cache: Cell::new((0, 0)),
        }
    }
    pub fn as_str(&self) -> &str {
        &self.text
    }
    pub fn len(&self) -> usize {
        self.text.len()
    }
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
    pub fn clamp_char_boundary(&self, i: usize) -> usize {
        floor_boundary(&self.text, i)
    }
    pub fn grapheme_count(&self) -> usize {
        self.text.graphemes(true).count()
    }

    #[inline(always)]
    fn is_ascii_bnd(&self, i: usize) -> bool {
        let b = self.text.as_bytes();
        (i == 0 || b[i - 1] < 0x80)
            && (i == b.len() || b[i] < 0x80)
            && !(i > 0 && i < b.len() && b[i - 1] == b'\r' && b[i] == b'\n')
    }

    fn grapheme_step(&self, index: usize, dir: i8) -> usize {
        let (t, n) = (self.clamp_char_boundary(index), self.text.len());
        match dir {
            0 if t == 0 || t == n || self.is_ascii_bnd(t) => return t,
            -1 if t == 0 => return 0,
            -1 if self.is_ascii_bnd(t) && self.is_ascii_bnd(t - 1) => return t - 1,
            1 if t >= n => return n,
            1 if self.is_ascii_bnd(t) && self.is_ascii_bnd(t + 1) => return t + 1,
            _ => {}
        }
        let mut c = GraphemeCursor::new(t, n, true);
        match dir {
            0 if c.is_boundary(&self.text, 0).unwrap_or(true) => t,
            1 => c.next_boundary(&self.text, 0).ok().flatten().unwrap_or(n),
            _ => c.prev_boundary(&self.text, 0).ok().flatten().unwrap_or(0),
        }
    }

    pub fn clamp_grapheme_boundary(&self, index: usize) -> usize {
        self.grapheme_step(index, 0)
    }
    pub fn prev_grapheme_boundary(&self, index: usize) -> usize {
        self.grapheme_step(index, -1)
    }
    pub fn next_grapheme_boundary(&self, index: usize) -> usize {
        self.grapheme_step(index, 1)
    }

    pub fn prev_word_boundary(&self, index: usize) -> usize {
        let s = self.clamp_char_boundary(index);
        let (mut pos, mut in_w) = (s, false);
        for (i, ch) in self.text[..s].char_indices().rev() {
            if ch.is_whitespace() && in_w || !ch.is_whitespace() && is_word_sep(ch) {
                break;
            }
            in_w |= !ch.is_whitespace();
            pos = i;
        }
        if pos == s {
            self.prev_grapheme_boundary(pos)
        } else {
            pos
        }
    }

    pub fn next_word_boundary(&self, index: usize) -> usize {
        let s = self.clamp_char_boundary(index);
        let (mut off, mut in_ws) = (0usize, false);
        for (i, ch) in self.text[s..].char_indices() {
            if ch.is_whitespace() {
                in_ws = true;
            } else if in_ws || is_word_sep(ch) {
                break;
            }
            off = i + ch.len_utf8();
        }
        if off == 0 {
            self.next_grapheme_boundary(s)
        } else {
            s + off
        }
    }

    pub fn insert(&mut self, index: usize, text: &str) -> usize {
        let pos = self.clamp_char_boundary(index);
        if text.is_empty() {
            return pos;
        }
        if pos < self.utf16_cache.get().0 {
            self.utf16_cache.set((0, 0));
        }
        self.text.insert_str(pos, text);
        pos + text.len()
    }

    pub fn delete_range(&mut self, start: usize, end: usize) -> String {
        let (lo, hi) = (
            self.clamp_char_boundary(start.min(end)),
            self.clamp_char_boundary(start.max(end)),
        );
        if lo == hi {
            return String::new();
        }
        if lo < self.utf16_cache.get().0 {
            self.utf16_cache.set((0, 0));
        }
        self.text.drain(lo..hi).collect()
    }

    pub fn replace_range(&mut self, start: usize, end: usize, text: &str) -> (String, usize) {
        let lo = self.clamp_char_boundary(start.min(end));
        let rem = self.delete_range(start, end);
        (rem, self.insert(lo, text))
    }

    fn utf16_units(&self, lo: usize, hi: usize) -> usize {
        self.text.as_bytes()[lo..hi]
            .iter()
            .map(|&b| usize::from((b & 0xC0) != 0x80) + usize::from(b >= 0xF0))
            .sum()
    }

    pub fn byte_to_utf16(&self, byte_index: usize) -> usize {
        let (pos, (cb, cu)) = (self.clamp_char_boundary(byte_index), self.utf16_cache.get());
        let u = if cb <= self.text.len() && pos.abs_diff(cb) < pos {
            if pos >= cb {
                cu + self.utf16_units(cb, pos)
            } else {
                cu.saturating_sub(self.utf16_units(pos, cb))
            }
        } else {
            self.utf16_units(0, pos)
        };
        self.utf16_cache.set((pos, u));
        u
    }

    pub fn utf16_to_byte(&self, utf16: usize) -> usize {
        let mut units = 0usize;
        for (i, ch) in self.text.char_indices() {
            if units >= utf16 {
                return i;
            }
            units += ch.len_utf16();
        }
        self.text.len()
    }
}

fn is_word_sep(ch: char) -> bool {
    ".,;:/\\-+()[]{}!?".contains(ch)
}

#[derive(Clone, Debug)]
struct EditTx {
    offset: usize,
    removed: String,
    inserted: String,
    caret_before: usize,
    caret_after: usize,
    ts: u64,
}

#[derive(Default)]
struct EditHistory {
    undo: Vec<EditTx>,
    redo: Vec<EditTx>,
    bytes: usize,
    broken: bool,
}

impl EditHistory {
    const MAX_ENTRIES: usize = 256;
    const MAX_BYTES: usize = 4 * 1024 * 1024;

    fn record(&mut self, tx: EditTx) {
        let sz = |t: &EditTx| t.removed.len() + t.inserted.len();
        self.redo
            .drain(..)
            .for_each(|r| self.bytes = self.bytes.saturating_sub(sz(&r)));
        let n = sz(&tx);
        if !self.broken
            && let Some(l) = self.undo.last_mut()
            && tx.ts.saturating_sub(l.ts) <= 600
            && sz(l).saturating_add(n) <= Self::MAX_BYTES / 4
        {
            let ins = l.removed.is_empty()
                && tx.removed.is_empty()
                && !tx.inserted.is_empty()
                && tx.offset == l.offset + l.inserted.len();
            let del = !ins
                && l.inserted.is_empty()
                && tx.inserted.is_empty()
                && !tx.removed.is_empty()
                && tx.offset + tx.removed.len() == l.offset;
            if ins || del {
                if ins {
                    l.inserted.push_str(&tx.inserted);
                } else {
                    l.removed.insert_str(0, &tx.removed);
                    l.offset = tx.offset;
                }
                (l.caret_after, l.ts, self.bytes) = (tx.caret_after, tx.ts, self.bytes + n);
                return self.enforce();
            }
        }
        (self.broken, self.bytes) = (false, self.bytes + n);
        self.undo.push(tx);
        self.enforce();
    }

    fn enforce(&mut self) {
        while self.undo.len() > Self::MAX_ENTRIES
            || (self.bytes > Self::MAX_BYTES && self.undo.len() > 1)
        {
            let d = self.undo.remove(0);
            self.bytes = self
                .bytes
                .saturating_sub(d.removed.len() + d.inserted.len());
        }
    }

    fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        (self.bytes, self.broken) = (0, false);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImeSession {
    pub active: bool,
    pub composition_anchor: usize,
    pub preedit: Option<ImePreedit>,
}

impl ImeSession {
    pub fn is_composing(&self) -> bool {
        self.preedit.as_ref().is_some_and(|p| !p.text.is_empty())
    }
    pub fn clear(&mut self) {
        self.preedit = None;
    }
}

pub fn sanitize_input(raw: &str) -> String {
    raw.chars()
        .filter_map(|c| {
            (c == '\t')
                .then_some(' ')
                .or_else(|| (!c.is_control()).then_some(c))
        })
        .collect()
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
    pub buffer: TextBuffer,
    pub selection: Selection,
    history: EditHistory,
    pub ime: ImeSession,
    pub masked: bool,
    pub placeholder: SmolStr,
    pub placeholder_color: Color,
    pub scroll_offset: LogicalPoint,
    pub scroll_pending: bool,
    pub version: u64,
    pub target_text_node: Option<NodeId>,
    pub caret_color: Color,
    pub selection_color: Color,
}

impl Default for TextEditor {
    fn default() -> Self {
        Self::new()
    }
}

impl TextEditor {
    pub fn new() -> Self {
        Self {
            buffer: TextBuffer::default(),
            selection: Selection::collapsed(0),
            history: EditHistory::default(),
            ime: ImeSession::default(),
            masked: false,
            placeholder: SmolStr::new_static(""),
            placeholder_color: Color::hex(0x858380),
            scroll_offset: LogicalPoint::ZERO,
            scroll_pending: false,
            version: 1,
            target_text_node: None,
            caret_color: Color::hex(0x60A5FA),
            selection_color: Color::hex(0x60A5FA).with_opacity(0.28),
        }
    }

    pub fn with_text(text: &str) -> Self {
        let mut ed = Self::new();
        ed.set_text(text);
        ed
    }

    pub const fn with_masked(mut self, masked: bool) -> Self {
        self.masked = masked;
        self
    }

    pub const fn is_masked(&self) -> bool {
        self.masked
    }

    pub fn set_masked(&mut self, masked: bool) {
        if self.masked != masked {
            self.masked = masked;
            self.bump();
        }
    }

    pub fn display_text(&self) -> String {
        self.display_text_and_spans().0
    }

    pub fn set_placeholder(&mut self, placeholder: impl Into<SmolStr>, color: Color) {
        (self.placeholder, self.placeholder_color) = (placeholder.into(), color);
    }
    pub fn should_show_placeholder(&self) -> bool {
        self.buffer.is_empty() && !self.ime.is_composing() && !self.placeholder.is_empty()
    }
    pub fn break_history_coalescing(&mut self) {
        self.history.broken = true;
    }
    pub fn char_count(&self) -> usize {
        self.buffer.grapheme_count()
    }
    pub fn text(&self) -> String {
        self.buffer.as_str().to_owned()
    }
    pub fn selected_text(&self) -> String {
        let (lo, hi) = self.selection.range();
        let (a, b) = (
            self.buffer.clamp_char_boundary(lo),
            self.buffer.clamp_char_boundary(hi),
        );
        self.buffer.as_str()[a..b].to_owned()
    }

    pub fn ensure_caret_visible(&mut self, vp: LogicalSize, layout: &ShapedParagraph) {
        let vw = if vp.width.is_finite() {
            vp.width.0.max(1.0)
        } else {
            1.0
        };
        let mut sx = if self.scroll_offset.x.is_finite() {
            self.scroll_offset.x.0
        } else {
            0.0
        };
        let cw = if std::mem::take(&mut self.scroll_pending) {
            let cr = self.caret_rect(layout);
            let (cw, cx) = (cr.size.width.0.max(2.0), cr.origin.x.0);
            sx = if cx < sx {
                cx
            } else if cx + cw > sx + vw {
                cx + cw - vw
            } else {
                sx
            };
            cw
        } else {
            2.0
        };
        self.scroll_offset = LogicalPoint::new(
            px(sx.clamp(0.0, (layout.width + cw - vw).max(0.0))),
            px(0.0),
        );
    }

    pub fn set_text(&mut self, text: &str) {
        let clean = sanitize_input(text);
        self.selection = Selection::collapsed(clean.len());
        self.buffer = TextBuffer::from_text(&clean);
        self.history.clear();
        self.ime.clear();
        self.scroll_offset = LogicalPoint::ZERO;
        self.bump();
    }

    pub fn set_text_undoable(&mut self, text: &str, ts: u64) -> bool {
        let clean = sanitize_input(text);
        if self.buffer.as_str() == clean {
            return false;
        }
        self.apply_edit(0, self.buffer.len(), clean, true, ts);
        true
    }

    pub fn clear(&mut self, ts: u64) -> bool {
        if self.buffer.is_empty() && !self.ime.is_composing() {
            return false;
        }
        self.ime.clear();
        if self.buffer.is_empty() {
            self.bump();
            return true;
        }
        self.apply_edit(0, self.buffer.len(), String::new(), true, ts);
        self.scroll_offset = LogicalPoint::ZERO;
        true
    }

    fn active_preedit(&self) -> Option<(&ImePreedit, usize)> {
        let pre = self.ime.preedit.as_ref().filter(|p| !p.text.is_empty())?;
        Some((
            pre,
            self.buffer
                .clamp_grapheme_boundary(self.ime.composition_anchor)
                .min(self.buffer.len()),
        ))
    }

    pub fn display_text_and_spans(&self) -> (String, Vec<TextSpan>) {
        let base = self.buffer.as_str();
        let Some((pre, a)) = self.active_preedit() else {
            return (
                if self.masked {
                    mask_str(base)
                } else {
                    base.to_owned()
                },
                Vec::new(),
            );
        };
        let (out, da) = if self.masked {
            let pfx = mask_str(&base[..a]);
            let sfx = mask_str(&base[a..]);
            let da = pfx.len();
            (format!("{pfx}{}{sfx}", pre.text.as_str()), da)
        } else {
            (
                format!("{}{}{}", &base[..a], pre.text.as_str(), &base[a..]),
                a,
            )
        };
        let span = |s, e, tgt: bool| TextSpan {
            start: s,
            end: e,
            color: tgt.then_some(self.caret_color),
            font_weight: tgt.then_some(600),
            font_slant: None,
            underline: Some(true),
        };
        let spans = if pre.clauses.is_empty() {
            vec![span(da, da + pre.text.len(), false)]
        } else {
            pre.clauses
                .iter()
                .filter_map(|cl| {
                    let (s, e) = (
                        da + floor_boundary(&pre.text, cl.range.start),
                        da + floor_boundary(&pre.text, cl.range.end),
                    );
                    (s < e).then(|| span(s, e, cl.kind == ImeClauseKind::Target))
                })
                .collect()
        };
        (out, spans)
    }

    pub fn buffer_byte_to_display_byte(&self, buf_byte: usize) -> usize {
        let clamped = self.buffer.clamp_char_boundary(buf_byte);
        let base = self.buffer.as_str();
        let mapped = if self.masked {
            masked_offset(base, clamped)
        } else {
            clamped
        };
        match self.active_preedit() {
            Some((pre, a)) if clamped > a => mapped + pre.text.len(),
            _ => mapped,
        }
    }

    pub fn display_byte_to_buffer_byte(&self, db: usize) -> usize {
        let base = self.buffer.as_str();
        let adj = match self.active_preedit() {
            Some((pre, a)) => {
                let da = if self.masked {
                    masked_offset(base, a)
                } else {
                    a
                };
                if db > da && db <= da.saturating_add(pre.text.len()) {
                    return a;
                }
                if db > da { db - pre.text.len() } else { db }
            }
            None => db,
        };
        let raw = if self.masked {
            unmasked_offset(base, adj)
        } else {
            adj
        };
        self.buffer.clamp_grapheme_boundary(raw)
    }

    pub fn select_all(&mut self) {
        self.set_selection(0, self.buffer.len(), CaretAffinity::Downstream);
    }

    pub fn set_selection(&mut self, anchor: usize, focus: usize, affinity: CaretAffinity) {
        self.ime.clear();
        self.selection = Selection {
            anchor: self.buffer.clamp_grapheme_boundary(anchor),
            focus: self.buffer.clamp_grapheme_boundary(focus),
            affinity,
        };
    }

    pub fn insert_text(&mut self, raw: &str, ts: u64) -> bool {
        let clean = sanitize_input(raw);
        if clean.is_empty() {
            return false;
        }
        let (lo, hi) = self.selection.range();
        self.apply_edit(lo, hi, clean, false, ts);
        true
    }

    pub fn cut_selection(&mut self, ts: u64) -> Option<String> {
        (!self.selection.is_collapsed()).then(|| {
            let (lo, hi) = self.selection.range();
            self.apply_edit(lo, hi, String::new(), true, ts)
        })
    }

    pub fn backspace(&mut self, word: bool, ts: u64) -> bool {
        self.delete_dir(false, word, ts)
    }

    fn step_boundary(&self, pos: usize, fwd: bool, word: bool) -> usize {
        if self.masked && word {
            return if fwd { self.buffer.len() } else { 0 };
        }
        match (fwd, word) {
            (false, true) => self.buffer.prev_word_boundary(pos),
            (false, false) => self.buffer.prev_grapheme_boundary(pos),
            (true, true) => self.buffer.next_word_boundary(pos),
            (true, false) => self.buffer.next_grapheme_boundary(pos),
        }
    }

    fn delete_dir(&mut self, fwd: bool, word: bool, ts: u64) -> bool {
        let (lo, hi) = if self.selection.is_collapsed() {
            let f = self.selection.focus;
            let o = self.step_boundary(f, fwd, word);
            if fwd { (f, o) } else { (o, f) }
        } else {
            self.selection.range()
        };
        if lo == hi {
            if self.ime.is_composing() {
                self.ime.clear();
                self.bump();
                return true;
            }
            return false;
        }
        self.apply_edit(lo, hi, String::new(), false, ts);
        true
    }

    pub fn undo(&mut self) -> bool {
        self.step_history(true)
    }
    pub fn redo(&mut self) -> bool {
        self.step_history(false)
    }

    fn step_history(&mut self, undo: bool) -> bool {
        let (src, dst) = if undo {
            (&mut self.history.undo, &mut self.history.redo)
        } else {
            (&mut self.history.redo, &mut self.history.undo)
        };
        let Some(tx) = src.pop() else {
            return false;
        };
        self.history.broken = true;
        let (del_len, ins, caret) = if undo {
            (tx.inserted.len(), tx.removed.as_str(), tx.caret_before)
        } else {
            (tx.removed.len(), tx.inserted.as_str(), tx.caret_after)
        };
        self.buffer
            .replace_range(tx.offset, tx.offset + del_len, ins);
        dst.push(tx);
        self.selection = Selection::collapsed(self.buffer.clamp_grapheme_boundary(caret));
        self.ime.clear();
        self.bump();
        true
    }

    pub fn handle_ime(&mut self, ev: ImeEvent, ts: u64) -> bool {
        match ev {
            ImeEvent::Enabled => {
                self.ime.active = true;
                false
            }
            ImeEvent::Disabled | ImeEvent::Cancel => {
                if matches!(ev, ImeEvent::Disabled) {
                    self.ime.active = false;
                }
                let was = self.ime.is_composing();
                self.ime.clear();
                if was {
                    self.bump();
                }
                was
            }
            ImeEvent::Preedit(p) => {
                self.apply_preedit(*p, ts);
                true
            }
            ImeEvent::Commit {
                text,
                replace_range,
            } => {
                let had = self.ime.is_composing();
                self.ime.clear();
                if let Some(r) = replace_range {
                    self.set_selection(r.start, r.end, CaretAffinity::Downstream);
                }
                let ((lo, hi), clean) = (self.selection.range(), sanitize_input(&text));
                if clean.is_empty() && lo == hi {
                    if had {
                        self.bump();
                    }
                    return had;
                }
                self.apply_edit(lo, hi, clean, true, ts);
                true
            }
            ImeEvent::DeleteSurrounding {
                before_bytes,
                after_bytes,
            } => {
                let c = self.selection.focus;
                let (s, e) = (
                    self.buffer
                        .clamp_grapheme_boundary(c.saturating_sub(before_bytes)),
                    self.buffer
                        .clamp_grapheme_boundary(c.saturating_add(after_bytes)),
                );
                if s == e {
                    return false;
                }
                self.apply_edit(s, e, String::new(), true, ts);
                true
            }
        }
    }

    pub fn handle_key_event(
        &mut self,
        code: KeyCode,
        mods: Modifiers,
        text: Option<&str>,
        _: Option<&ShapedParagraph>,
        clip: &mut dyn Clipboard,
        ts: u64,
    ) -> (bool, bool) {
        let (shift, word, cmd) = (
            mods.contains(Modifiers::SHIFT),
            mods.contains(Modifiers::CTRL),
            mods.primary_command(),
        );
        let (mut handled, mut mutated) = (true, false);
        match code {
            KeyCode::Escape if self.ime.is_composing() => {
                self.ime.clear();
                self.bump();
            }
            KeyCode::Backspace => mutated = self.delete_dir(false, word, ts),
            KeyCode::Delete => mutated = self.delete_dir(true, word, ts),
            KeyCode::ArrowLeft => self.move_horiz(false, word, shift),
            KeyCode::ArrowRight => self.move_horiz(true, word, shift),
            KeyCode::Home => self.move_home(shift),
            KeyCode::End => {
                self.history.broken = true;
                self.update_caret(self.buffer.len(), shift, CaretAffinity::Upstream);
            }
            KeyCode::KeyA if cmd => self.select_all(),
            KeyCode::KeyC if cmd && self.masked => {}
            KeyCode::KeyC if cmd && !self.selection.is_collapsed() => {
                let _ = clip.set_text(&self.selected_text());
            }
            KeyCode::KeyX if cmd && self.masked => {}
            KeyCode::KeyX if cmd => {
                if let Some(cut) = self.cut_selection(ts) {
                    let _ = clip.set_text(&cut);
                    mutated = true;
                }
            }
            KeyCode::KeyV if cmd => {
                if let Ok(c) = clip.get_text()
                    && !c.is_empty()
                {
                    mutated = self.insert_text(&c, ts);
                }
            }
            KeyCode::KeyZ if cmd => {
                mutated = if shift { self.redo() } else { self.undo() };
                handled = mutated;
            }
            KeyCode::KeyY if cmd => {
                mutated = self.redo();
                handled = mutated;
            }
            _ if !cmd
                && !mods.contains(Modifiers::ALT)
                && text.is_some_and(|t| !t.is_empty() && !t.chars().all(char::is_control)) =>
            {
                mutated = self.insert_text(text.unwrap(), ts);
            }
            _ => handled = false,
        }
        (handled, mutated)
    }

    fn apply_edit(&mut self, lo: usize, hi: usize, ins: String, break_c: bool, ts: u64) -> String {
        let before = self.selection.focus;
        let (rem, after) = self.buffer.replace_range(lo, hi, &ins);
        if break_c {
            self.history.broken = true;
        }
        let ret = rem.clone();
        self.history.record(EditTx {
            offset: lo,
            removed: rem,
            inserted: ins,
            caret_before: before,
            caret_after: after,
            ts,
        });
        self.selection = Selection::collapsed(after);
        self.ime.clear();
        self.bump();
        ret
    }

    fn apply_preedit(&mut self, mut pre: ImePreedit, ts: u64) {
        if !self.selection.is_collapsed() {
            let (lo, hi) = self.selection.range();
            self.apply_edit(lo, hi, String::new(), true, ts);
        }
        if !self.ime.is_composing() {
            self.ime.composition_anchor = self.selection.focus;
        }
        if pre.text.is_empty() {
            self.ime.clear();
        } else {
            let clamp = |t: &str, r: &mut Range<usize>| {
                (r.start, r.end) = (floor_boundary(t, r.start), floor_boundary(t, r.end));
            };
            if let Some(c) = pre.cursor.as_mut() {
                clamp(&pre.text, c);
            }
            for cl in &mut pre.clauses {
                clamp(&pre.text, &mut cl.range);
            }
            self.ime.preedit = Some(pre);
        }
        self.bump();
    }

    fn move_horiz(&mut self, right: bool, word: bool, ext: bool) {
        self.history.broken = true;
        let next = if !ext && !self.selection.is_collapsed() {
            let (lo, hi) = self.selection.range();
            if right { hi } else { lo }
        } else {
            self.step_boundary(self.selection.focus, right, word)
        };
        let aff = if right {
            CaretAffinity::Upstream
        } else {
            CaretAffinity::Downstream
        };
        self.update_caret(next, ext, aff);
    }

    pub fn move_home(&mut self, ext: bool) {
        self.history.broken = true;
        self.update_caret(0, ext, CaretAffinity::Downstream);
    }
    pub fn pointer_hit(&mut self, pt: LogicalPoint, ext: bool, lay: &ShapedParagraph) {
        let (byte_index, affinity) = lay.hit_test(pt);
        self.update_caret(self.display_byte_to_buffer_byte(byte_index), ext, affinity);
    }
    pub fn select_word_at(&mut self, pt: LogicalPoint, lay: &ShapedParagraph) {
        if self.masked {
            self.select_all();
            self.history.broken = true;
            return;
        }
        let pos = self.display_byte_to_buffer_byte(lay.hit_test(pt).0);
        self.set_selection(
            self.buffer.prev_word_boundary(pos),
            self.buffer.next_word_boundary(pos),
            CaretAffinity::Upstream,
        );
        self.history.broken = true;
    }
    pub fn caret_rect(&self, lay: &ShapedParagraph) -> LogicalRect {
        lay.caret_rect(self.effective_display_caret_byte(), self.selection.affinity)
    }
    pub fn selection_rects(&self, lay: &ShapedParagraph) -> Vec<LogicalRect> {
        let (lo, hi) = self.selection.range();
        lay.selection_rects(
            self.buffer_byte_to_display_byte(lo),
            self.buffer_byte_to_display_byte(hi),
        )
    }
    pub fn effective_caret_byte(&self) -> usize {
        if let Some((pre, a)) = self.active_preedit() {
            return a + pre
                .cursor
                .as_ref()
                .map_or(pre.text.len(), |r| floor_boundary(&pre.text, r.end));
        }
        self.buffer.clamp_grapheme_boundary(self.selection.focus)
    }
    pub fn effective_display_caret_byte(&self) -> usize {
        if let Some((pre, a)) = self.active_preedit() {
            let da = if self.masked {
                masked_offset(self.buffer.as_str(), a)
            } else {
                a
            };
            return da
                + pre
                    .cursor
                    .as_ref()
                    .map_or(pre.text.len(), |r| floor_boundary(&pre.text, r.end));
        }
        self.buffer_byte_to_display_byte(self.selection.focus)
    }
    fn update_caret(&mut self, next: usize, ext: bool, aff: CaretAffinity) {
        self.ime.clear();
        let c = self.buffer.clamp_grapheme_boundary(next);
        (
            self.selection.focus,
            self.selection.affinity,
            self.scroll_pending,
        ) = (c, aff, true);
        if !ext {
            self.selection.anchor = c;
        }
    }
    fn bump(&mut self) {
        self.version = self.version.wrapping_add(1);
        self.scroll_pending = true;
    }
}

pub(crate) fn floor_boundary(text: &str, idx: usize) -> usize {
    let mut i = idx.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn mask_str(s: &str) -> String {
    "\u{2022}".repeat(s.chars().count())
}

fn masked_offset(base: &str, byte: usize) -> usize {
    let b = floor_boundary(base, byte);
    base[..b].chars().count() * '\u{2022}'.len_utf8()
}

fn unmasked_offset(base: &str, disp_byte: usize) -> usize {
    let char_idx = disp_byte / '\u{2022}'.len_utf8();
    base.char_indices()
        .nth(char_idx)
        .map_or(base.len(), |(i, _)| i)
}
