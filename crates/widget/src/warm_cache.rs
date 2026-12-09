use std::{any::Any, collections::VecDeque};

use ahash::AHashMap;

use crate::identity::{PaneId, TabId, WorkspaceId};

pub type WarmPayload = Box<dyn Any>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WarmKey {
    pub workspace_id: WorkspaceId,
    pub pane_id: PaneId,
    pub tab_id: Option<TabId>,
}

impl WarmKey {
    pub fn pane(workspace_id: WorkspaceId, pane_id: PaneId) -> Self {
        Self {
            workspace_id,
            pane_id,
            tab_id: None,
        }
    }

    pub fn tab(workspace_id: WorkspaceId, pane_id: PaneId, tab_id: TabId) -> Self {
        Self {
            workspace_id,
            pane_id,
            tab_id: Some(tab_id),
        }
    }
}

pub struct WorkspaceWarmCache {
    max_workspaces: usize,
    entries: AHashMap<WarmKey, WarmPayload>,
    workspace_lru: VecDeque<WorkspaceId>,
}

impl Default for WorkspaceWarmCache {
    fn default() -> Self {
        Self::new(8)
    }
}

impl WorkspaceWarmCache {
    pub fn new(max_workspaces: usize) -> Self {
        Self {
            max_workspaces: max_workspaces.max(1),
            entries: AHashMap::with_capacity(32),
            workspace_lru: VecDeque::with_capacity(max_workspaces.max(1)),
        }
    }

    pub fn store(&mut self, key: WarmKey, payload: WarmPayload) {
        let ws = key.workspace_id.clone();
        self.touch_workspace(&ws);
        self.entries.insert(key, payload);
        self.evict_overflow();
    }

    pub fn take(&mut self, key: &WarmKey) -> Option<WarmPayload> {
        let value = self.entries.remove(key);
        if value.is_some() {
            self.prune_empty_workspace(&key.workspace_id);
        }
        value
    }

    pub fn take_typed<T: 'static>(&mut self, key: &WarmKey) -> Option<T> {
        let payload = self.take(key)?;
        payload.downcast::<T>().ok().map(|b| *b)
    }

    pub fn remove_pane(&mut self, workspace_id: &WorkspaceId, pane_id: &PaneId) {
        self.entries
            .retain(|k, _| !(&k.workspace_id == workspace_id && &k.pane_id == pane_id));
        self.prune_empty_workspace(workspace_id);
    }

    pub fn remove_tab(&mut self, workspace_id: &WorkspaceId, pane_id: &PaneId, tab_id: &TabId) {
        self.entries.remove(&WarmKey {
            workspace_id: workspace_id.clone(),
            pane_id: pane_id.clone(),
            tab_id: Some(tab_id.clone()),
        });
        self.prune_empty_workspace(workspace_id);
    }

    pub fn remove_workspace(&mut self, workspace_id: &WorkspaceId) {
        self.entries.retain(|k, _| &k.workspace_id != workspace_id);
        self.workspace_lru.retain(|id| id != workspace_id);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.workspace_lru.clear();
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn cached_workspace_count(&self) -> usize {
        self.workspace_lru.len()
    }

    pub fn has_workspace(&self, workspace_id: &WorkspaceId) -> bool {
        self.workspace_lru.iter().any(|id| id == workspace_id)
    }

    fn touch_workspace(&mut self, workspace_id: &WorkspaceId) {
        self.workspace_lru.retain(|id| id != workspace_id);
        self.workspace_lru.push_back(workspace_id.clone());
    }

    fn prune_empty_workspace(&mut self, workspace_id: &WorkspaceId) {
        let still_has = self.entries.keys().any(|k| &k.workspace_id == workspace_id);
        if !still_has {
            self.workspace_lru.retain(|id| id != workspace_id);
        }
    }

    fn evict_overflow(&mut self) {
        while self.workspace_lru.len() > self.max_workspaces {
            if let Some(oldest) = self.workspace_lru.pop_front() {
                self.entries.retain(|k, _| k.workspace_id != oldest);
            }
        }
    }
}
