#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditOpKind {
    Insert,
    Delete,
    Replace,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditTransaction {
    pub kind: EditOpKind,
    pub offset: usize,
    pub removed: String,
    pub inserted: String,
    pub caret_before: usize,
    pub caret_after: usize,
    pub timestamp_ms: u64,
}

pub struct EditHistory {
    undo_stack: Vec<EditTransaction>,
    redo_stack: Vec<EditTransaction>,
    max_entries: usize,
    coalesce_window_ms: u64,
    coalesce_broken: bool,
}

impl Default for EditHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl EditHistory {
    pub fn new() -> Self {
        Self {
            undo_stack: Vec::with_capacity(64),
            redo_stack: Vec::with_capacity(16),
            max_entries: 256,
            coalesce_window_ms: 600,
            coalesce_broken: false,
        }
    }

    pub fn break_coalescing(&mut self) {
        self.coalesce_broken = true;
    }

    pub fn record(&mut self, tx: EditTransaction) {
        self.redo_stack.clear();
        if !self.coalesce_broken
            && let Some(last) = self.undo_stack.last_mut()
            && tx.timestamp_ms.saturating_sub(last.timestamp_ms) <= self.coalesce_window_ms
        {
            if last.kind == EditOpKind::Insert
                && tx.kind == EditOpKind::Insert
                && last.removed.is_empty()
                && tx.removed.is_empty()
                && tx.offset == last.offset + last.inserted.len()
                && !tx.inserted.contains('\n')
            {
                last.inserted.push_str(&tx.inserted);
                last.caret_after = tx.caret_after;
                last.timestamp_ms = tx.timestamp_ms;
                return;
            }
            if last.kind == EditOpKind::Delete
                && tx.kind == EditOpKind::Delete
                && last.inserted.is_empty()
                && tx.inserted.is_empty()
                && tx.offset + tx.removed.len() == last.offset
                && !tx.removed.contains('\n')
            {
                let mut combined = tx.removed;
                combined.push_str(&last.removed);
                last.removed = combined;
                last.offset = tx.offset;
                last.caret_after = tx.caret_after;
                last.timestamp_ms = tx.timestamp_ms;
                return;
            }
        }
        self.coalesce_broken = false;
        if self.undo_stack.len() >= self.max_entries {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(tx);
    }

    pub fn pop_undo(&mut self) -> Option<EditTransaction> {
        let tx = self.undo_stack.pop()?;
        self.redo_stack.push(tx.clone());
        self.coalesce_broken = true;
        Some(tx)
    }

    pub fn pop_redo(&mut self) -> Option<EditTransaction> {
        let tx = self.redo_stack.pop()?;
        self.undo_stack.push(tx.clone());
        self.coalesce_broken = true;
        Some(tx)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.coalesce_broken = false;
    }
}
