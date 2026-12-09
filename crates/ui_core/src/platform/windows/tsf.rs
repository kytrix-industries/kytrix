use crate::{
    event::{ImeClause, ImeClauseKind, ImeEvent, ImePreedit},
    math::LogicalRect,
    text::TextBuffer,
};

#[derive(Clone, Debug, Default)]
pub struct TsfBridge {
    active: bool,
    caret_rect: LogicalRect,
    composition_start_utf16: usize,
    composition_end_utf16: usize,
    pending_events: Vec<ImeEvent>,
}

impl TsfBridge {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_active(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        self.active = active;
        self.pending_events.push(if active {
            ImeEvent::Enabled
        } else {
            ImeEvent::Disabled
        });
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn set_caret_rect(&mut self, rect: LogicalRect) {
        self.caret_rect = rect;
    }

    pub fn caret_rect(&self) -> LogicalRect {
        self.caret_rect
    }

    pub fn get_text_utf16(&self, buffer: &TextBuffer, acp_start: usize, acp_end: usize) -> String {
        let start = buffer.utf16_to_byte(acp_start);
        let end = buffer.utf16_to_byte(acp_end);
        buffer.slice_string(start, end)
    }

    pub fn on_tsf_composition_update(
        &mut self,
        text: &str,
        cursor_utf16: Option<(usize, usize)>,
        clause_ranges_utf16: &[(usize, usize, ImeClauseKind)],
    ) {
        let cursor = cursor_utf16.map(|(s, e)| {
            let bs = utf16_offset_to_byte(text, s);
            let be = utf16_offset_to_byte(text, e);
            bs..be
        });
        let mut clauses = smallvec::SmallVec::new();
        for &(s, e, kind) in clause_ranges_utf16 {
            let bs = utf16_offset_to_byte(text, s);
            let be = utf16_offset_to_byte(text, e);
            if bs < be {
                clauses.push(ImeClause {
                    range: bs..be,
                    kind,
                });
            }
        }
        self.composition_end_utf16 = self.composition_start_utf16 + text.encode_utf16().count();
        self.pending_events
            .push(ImeEvent::Preedit(Box::new(ImePreedit {
                text: text.into(),
                cursor,
                clauses,
                replace_range: None,
            })));
    }

    pub fn on_tsf_commit(
        &mut self,
        buffer: &TextBuffer,
        text: &str,
        replace_utf16: Option<(usize, usize)>,
    ) {
        let replace_range = replace_utf16.map(|(s, e)| {
            let bs = buffer.utf16_to_byte(s);
            let be = buffer.utf16_to_byte(e);
            bs..be
        });
        self.composition_start_utf16 = 0;
        self.composition_end_utf16 = 0;
        self.pending_events.push(ImeEvent::Commit {
            text: text.into(),
            replace_range,
        });
    }

    pub fn on_tsf_cancel(&mut self) {
        self.composition_start_utf16 = 0;
        self.composition_end_utf16 = 0;
        self.pending_events.push(ImeEvent::Cancel);
    }

    pub fn drain_events(&mut self) -> Vec<ImeEvent> {
        std::mem::take(&mut self.pending_events)
    }
}

fn utf16_offset_to_byte(text: &str, utf16_off: usize) -> usize {
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if units >= utf16_off {
            return byte_idx;
        }
        units += ch.len_utf16();
    }
    text.len()
}
