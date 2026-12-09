use crate::{
    event::{ImeClause, ImeClauseKind, ImeEvent, ImePreedit},
    math::LogicalRect,
};

#[derive(Clone, Debug, Default)]
pub struct WaylandTextInputV3 {
    enabled: bool,
    pending_preedit: Option<ImePreedit>,
    pending_commit: Option<String>,
    pending_delete: Option<(usize, usize)>,
    cursor_rect: LogicalRect,
    events: Vec<ImeEvent>,
}

impl WaylandTextInputV3 {
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        self.events.push(if enabled {
            ImeEvent::Enabled
        } else {
            ImeEvent::Disabled
        });
    }

    pub fn set_cursor_rect(&mut self, rect: LogicalRect) {
        self.cursor_rect = rect;
    }

    pub fn on_preedit_string(&mut self, text: String, cursor_begin: i32, cursor_end: i32) {
        if text.is_empty() {
            self.pending_preedit = None;
            return;
        }
        let cursor = if cursor_begin >= 0 && cursor_end >= cursor_begin {
            let s = (cursor_begin as usize).min(text.len());
            let e = (cursor_end as usize).min(text.len());
            Some(s..e)
        } else {
            None
        };
        let mut clauses = smallvec::SmallVec::new();
        clauses.push(ImeClause {
            range: 0..text.len(),
            kind: ImeClauseKind::Target,
        });
        self.pending_preedit = Some(ImePreedit {
            text: text.into(),
            cursor,
            clauses,
            replace_range: None,
        });
    }

    pub fn on_commit_string(&mut self, text: String) {
        self.pending_commit = Some(text);
    }

    pub fn on_delete_surrounding_text(&mut self, before_length: u32, after_length: u32) {
        self.pending_delete = Some((before_length as usize, after_length as usize));
    }

    pub fn on_done(&mut self) {
        if let Some((before, after)) = self.pending_delete.take() {
            self.events.push(ImeEvent::DeleteSurrounding {
                before_bytes: before,
                after_bytes: after,
            });
        }
        if let Some(commit) = self.pending_commit.take() {
            self.pending_preedit = None;
            self.events.push(ImeEvent::Commit {
                text: commit.into(),
                replace_range: None,
            });
        } else if let Some(preedit) = self.pending_preedit.take() {
            self.events.push(ImeEvent::Preedit(Box::new(preedit)));
        } else {
            self.events.push(ImeEvent::Cancel);
        }
    }

    pub fn drain_events(&mut self) -> Vec<ImeEvent> {
        std::mem::take(&mut self.events)
    }
}
