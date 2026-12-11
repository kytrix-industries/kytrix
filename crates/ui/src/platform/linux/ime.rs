use smallvec::SmallVec;

use crate::{
    event::{EditorImeSnapshot, ImeClause, ImeClauseKind, ImeEvent, ImePreedit},
    math::LogicalRect,
};

#[derive(Clone, Debug, Default)]
pub struct WaylandImeState {
    pub entered: bool,
    pub enabled: bool,
    pub editor_id: Option<u64>,
    pub serial: u32,
    pending_preedit: Option<(String, i32, i32)>,
    pending_commit: Option<String>,
    pending_delete: Option<(u32, u32)>,
    composing: bool,
}

impl WaylandImeState {
    pub fn on_enter(&mut self) {
        self.entered = true;
    }

    pub fn on_leave(&mut self) -> Option<ImeEvent> {
        self.entered = false;
        self.pending_preedit = None;
        self.pending_commit = None;
        self.pending_delete = None;
        if std::mem::take(&mut self.composing) {
            Some(ImeEvent::Cancel)
        } else {
            None
        }
    }

    pub fn on_preedit_string(&mut self, text: Option<String>, begin: i32, end: i32) {
        self.pending_preedit = Some((text.unwrap_or_default(), begin, end));
    }

    pub fn on_commit_string(&mut self, text: Option<String>) {
        self.pending_commit = text;
    }

    pub fn on_delete_surrounding_text(&mut self, before: u32, after: u32) {
        self.pending_delete = Some((before, after));
    }

    pub fn on_done(&mut self, serial: u32) -> Vec<ImeEvent> {
        self.serial = serial;
        let mut out = Vec::new();
        if let Some((before, after)) = self.pending_delete.take() {
            out.push(ImeEvent::DeleteSurrounding {
                before_bytes: before as usize,
                after_bytes: after as usize,
            });
        }
        if let Some(text) = self.pending_commit.take() {
            self.composing = false;
            out.push(ImeEvent::Commit {
                text: text.into(),
                replace_range: None,
            });
        }
        if let Some((text, begin, end)) = self.pending_preedit.take() {
            self.composing = !text.is_empty();
            let cursor = if begin >= 0 && end >= begin {
                let s = (begin as usize).min(text.len());
                let e = (end as usize).min(text.len());
                Some(s..e)
            } else {
                None
            };
            let mut clauses = SmallVec::new();
            if !text.is_empty() {
                clauses.push(ImeClause {
                    range: 0..text.len(),
                    kind: ImeClauseKind::Target,
                });
            }
            out.push(ImeEvent::Preedit(Box::new(ImePreedit {
                text: text.into(),
                cursor,
                clauses,
                replace_range: None,
            })));
        }
        out
    }

    pub fn is_composing(&self) -> bool {
        self.composing
    }

    pub fn sync_snapshot(&mut self, snapshot: Option<&EditorImeSnapshot>) -> (bool, bool) {
        let wants = snapshot.is_some();
        let next_id = snapshot.map(|s| s.editor_id);
        let switched = self.editor_id != next_id;
        if switched {
            self.editor_id = next_id;
            self.composing = false;
        }
        let changed = self.enabled != wants || switched;
        self.enabled = wants;
        (wants, changed)
    }

    pub fn cursor_rect_i32(rect: LogicalRect) -> (i32, i32, i32, i32) {
        (
            rect.origin.x.0.round() as i32,
            rect.origin.y.0.round() as i32,
            rect.size.width.0.round().max(1.0) as i32,
            rect.size.height.0.round().max(1.0) as i32,
        )
    }
}
