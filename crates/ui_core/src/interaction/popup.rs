use crate::{
    app::Window,
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    tree::{DomTree, NodeId},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PopupId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupKind {
    Popover,
    Menu,
    Submenu { parent: PopupId },
    Modal { dismissible: bool },
    Tooltip,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopupSide {
    #[default]
    Bottom,
    Top,
    Right,
    Left,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PopupPlacement {
    pub anchor: LogicalRect,
    pub side: PopupSide,
    pub offset: f32,
    pub margin: f32,
}

impl PopupPlacement {
    pub fn compute_origin(self, popup_size: LogicalSize, viewport: LogicalSize) -> LogicalPoint {
        let pw = popup_size.width.value();
        let ph = popup_size.height.value();
        let vw = viewport.width.value();
        let vh = viewport.height.value();
        let m = self.margin.max(0.0);

        let ax = self.anchor.origin.x.value();
        let ay = self.anchor.origin.y.value();
        let aw = self.anchor.size.width.value();
        let ah = self.anchor.size.height.value();

        let (mut x, mut y) = match self.side {
            PopupSide::Bottom => {
                let below = ay + ah + self.offset;
                let above = ay - ph - self.offset;
                let y = if below + ph + m <= vh || above < m {
                    below
                } else {
                    above
                };
                (ax, y)
            }
            PopupSide::Top => {
                let above = ay - ph - self.offset;
                let below = ay + ah + self.offset;
                let y = if above >= m || below + ph + m > vh {
                    above
                } else {
                    below
                };
                (ax, y)
            }
            PopupSide::Right => {
                let right = ax + aw + self.offset;
                let left = ax - pw - self.offset;
                let x = if right + pw + m <= vw || left < m {
                    right
                } else {
                    left
                };
                (x, ay)
            }
            PopupSide::Left => {
                let left = ax - pw - self.offset;
                let right = ax + aw + self.offset;
                let x = if left >= m || right + pw + m > vw {
                    left
                } else {
                    right
                };
                (x, ay)
            }
        };

        x = x.clamp(m, (vw - pw - m).max(m));
        y = y.clamp(m, (vh - ph - m).max(m));
        LogicalPoint::new(px(x), px(y))
    }
}

pub type PopupDismissHandler = Box<dyn FnMut(PopupId, &mut Window)>;

pub struct PopupEntry {
    pub id: PopupId,
    pub root: NodeId,
    pub owner: Option<NodeId>,
    pub kind: PopupKind,
    pub placement: Option<PopupPlacement>,
    on_dismiss: Option<PopupDismissHandler>,
}

pub(crate) type ClosedPopup = (PopupId, NodeId, Option<PopupDismissHandler>);

#[derive(Default)]
pub struct PopupStack {
    entries: Vec<PopupEntry>,
    next_id: u32,
}

impl PopupStack {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            next_id: 1,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn top(&self) -> Option<&PopupEntry> {
        self.entries.last()
    }

    pub fn has_modal(&self) -> bool {
        self.entries
            .iter()
            .any(|e| matches!(e.kind, PopupKind::Modal { .. }))
    }

    pub fn top_modal(&self) -> Option<&PopupEntry> {
        self.entries
            .iter()
            .rev()
            .find(|e| matches!(e.kind, PopupKind::Modal { .. }))
    }

    pub fn open(
        &mut self,
        root: NodeId,
        kind: PopupKind,
        placement: Option<PopupPlacement>,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> PopupId {
        self.open_internal(root, None, kind, placement, on_dismiss)
    }

    pub fn open_owned(
        &mut self,
        root: NodeId,
        owner: NodeId,
        kind: PopupKind,
        placement: Option<PopupPlacement>,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> PopupId {
        self.open_internal(root, Some(owner), kind, placement, on_dismiss)
    }

    fn open_internal(
        &mut self,
        root: NodeId,
        owner: Option<NodeId>,
        kind: PopupKind,
        placement: Option<PopupPlacement>,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> PopupId {
        let id = PopupId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.entries.push(PopupEntry {
            id,
            root,
            owner,
            kind,
            placement,
            on_dismiss,
        });
        id
    }

    pub fn discard(&mut self, id: PopupId) -> Vec<PopupId> {
        self.take_closed(id)
            .into_iter()
            .map(|(pid, _, _)| pid)
            .collect()
    }

    pub(crate) fn take_closed(&mut self, id: PopupId) -> Vec<ClosedPopup> {
        let Some(pos) = self.entries.iter().position(|e| e.id == id) else {
            return Vec::new();
        };
        let mut to_remove = vec![id];
        let mut changed = true;
        while changed {
            changed = false;
            for entry in &self.entries {
                if let PopupKind::Submenu { parent } = entry.kind
                    && to_remove.contains(&parent)
                    && !to_remove.contains(&entry.id)
                {
                    to_remove.push(entry.id);
                    changed = true;
                }
            }
        }
        let mut dismissed = Vec::new();
        for idx in (pos..self.entries.len()).rev() {
            if to_remove.contains(&self.entries[idx].id) {
                let mut entry = self.entries.remove(idx);
                dismissed.push((entry.id, entry.root, entry.on_dismiss.take()));
            }
        }
        dismissed
    }

    pub(crate) fn take_dismiss_top(&mut self) -> Vec<ClosedPopup> {
        let Some(top) = self.entries.last() else {
            return Vec::new();
        };
        if let PopupKind::Modal { dismissible: false } = top.kind {
            return Vec::new();
        }
        let id = top.id;
        self.take_closed(id)
    }

    pub(crate) fn take_outside_click(
        &mut self,
        tree: &DomTree,
        hit_node: Option<NodeId>,
    ) -> (bool, Vec<ClosedPopup>) {
        let Some(top) = self.entries.last() else {
            return (false, Vec::new());
        };
        if let Some(hit) = hit_node {
            let mut hit_idx = None;
            for (i, p) in self.entries.iter().enumerate().rev() {
                if p.root == hit || tree.is_ancestor(p.root, hit) {
                    hit_idx = Some(i);
                    break;
                }
            }
            if let Some(idx) = hit_idx {
                let mut dismissed = Vec::new();
                while self.entries.len() > idx + 1 {
                    if let Some(mut entry) = self.entries.pop() {
                        dismissed.push((entry.id, entry.root, entry.on_dismiss.take()));
                    }
                }
                return (false, dismissed);
            }

            let mut owner_idx = None;
            for (i, p) in self.entries.iter().enumerate().rev() {
                if let Some(owner) = p.owner
                    && (owner == hit || tree.is_ancestor(owner, hit))
                {
                    owner_idx = Some(i);
                    break;
                }
            }
            if let Some(idx) = owner_idx {
                let mut dismissed = Vec::new();
                while self.entries.len() > idx {
                    if let Some(mut entry) = self.entries.pop() {
                        dismissed.push((entry.id, entry.root, entry.on_dismiss.take()));
                    }
                }
                return (true, dismissed);
            }
        }

        match top.kind {
            PopupKind::Modal { dismissible: false } => (true, Vec::new()),
            PopupKind::Modal { dismissible: true } => {
                let id = top.id;
                let dismissed = self.take_closed(id);
                (true, dismissed)
            }
            PopupKind::Popover
            | PopupKind::Menu
            | PopupKind::Submenu { .. }
            | PopupKind::Tooltip => {
                let mut dismissed = Vec::new();
                while let Some(last) = self.entries.last() {
                    if matches!(last.kind, PopupKind::Modal { .. }) {
                        break;
                    }
                    let id = last.id;
                    dismissed.extend(self.take_closed(id));
                }
                (false, dismissed)
            }
        }
    }

    pub(crate) fn take_owned_in_subtree(
        &mut self,
        tree: &DomTree,
        removed: NodeId,
    ) -> Vec<(PopupId, NodeId)> {
        let matching_ids: Vec<PopupId> = self
            .entries
            .iter()
            .filter(|e| {
                e.owner
                    .is_some_and(|o| o == removed || tree.is_ancestor(removed, o))
            })
            .map(|e| e.id)
            .collect();
        let mut out = Vec::new();
        for id in matching_ids {
            for (pid, root, _) in self.take_closed(id) {
                out.push((pid, root));
            }
        }
        out
    }

    pub(crate) fn remove_entries_in_subtree(&mut self, tree: &DomTree, removed: NodeId) {
        self.entries
            .retain(|e| e.root != removed && !tree.is_ancestor(removed, e.root));
    }

    pub fn entries(&self) -> &[PopupEntry] {
        &self.entries
    }
}
