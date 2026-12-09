use crate::{
    event::{ImeClause, ImeClauseKind, ImeEvent, ImePreedit},
    math::LogicalRect,
    text::TextBuffer,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NsRange {
    pub location: usize,
    pub length: usize,
}

#[derive(Clone, Debug, Default)]
pub struct MacOsImeBridge {
    marked_range: Option<NsRange>,
    caret_rect: LogicalRect,
    pending: Vec<ImeEvent>,
}

impl MacOsImeBridge {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_marked_text(&self) -> bool {
        self.marked_range.is_some_and(|r| r.length > 0)
    }

    pub fn marked_range(&self) -> Option<NsRange> {
        self.marked_range
    }

    pub fn set_caret_rect(&mut self, rect: LogicalRect) {
        self.caret_rect = rect;
    }

    pub fn first_rect_for_range(
        &self,
        requested: NsRange,
        actual_range_out: Option<&mut NsRange>,
    ) -> LogicalRect {
        if let Some(out) = actual_range_out {
            *out = requested;
        }
        self.caret_rect
    }

    pub fn set_marked_text(
        &mut self,
        text: &str,
        selected_utf16: NsRange,
        replacement_utf16: Option<NsRange>,
        buffer: &TextBuffer,
    ) {
        if text.is_empty() {
            self.marked_range = None;
            self.pending.push(ImeEvent::Cancel);
            return;
        }
        self.marked_range = Some(NsRange {
            location: 0,
            length: text.encode_utf16().count(),
        });
        let cursor_start = utf16_to_byte_str(text, selected_utf16.location);
        let cursor_end = utf16_to_byte_str(text, selected_utf16.location + selected_utf16.length);
        let replace_range = replacement_utf16.map(|r| {
            let s = buffer.utf16_to_byte(r.location);
            let e = buffer.utf16_to_byte(r.location + r.length);
            s..e
        });
        let mut clauses = smallvec::SmallVec::new();
        clauses.push(ImeClause {
            range: 0..text.len(),
            kind: ImeClauseKind::Target,
        });
        self.pending.push(ImeEvent::Preedit(Box::new(ImePreedit {
            text: text.into(),
            cursor: Some(cursor_start..cursor_end),
            clauses,
            replace_range,
        })));
    }

    pub fn insert_text(
        &mut self,
        text: &str,
        replacement_utf16: Option<NsRange>,
        buffer: &TextBuffer,
    ) {
        self.marked_range = None;
        let replace_range = replacement_utf16.map(|r| {
            let s = buffer.utf16_to_byte(r.location);
            let e = buffer.utf16_to_byte(r.location + r.length);
            s..e
        });
        self.pending.push(ImeEvent::Commit {
            text: text.into(),
            replace_range,
        });
    }

    pub fn unmark_text(&mut self) {
        if self.marked_range.take().is_some() {
            self.pending.push(ImeEvent::Cancel);
        }
    }

    pub fn drain_events(&mut self) -> Vec<ImeEvent> {
        std::mem::take(&mut self.pending)
    }
}

fn utf16_to_byte_str(text: &str, utf16_offset: usize) -> usize {
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if units >= utf16_offset {
            return byte_idx;
        }
        units += ch.len_utf16();
    }
    text.len()
}
