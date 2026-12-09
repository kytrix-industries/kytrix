pub mod graph;
pub mod memo;
pub mod signal;

use std::any::TypeId;

use ahash::HashMap;
use graph::SubscriberGraph;
pub use graph::{BindChannel, ReactiveTarget, SourceId};
pub use memo::{Memo, MemoId};
use memo::{MemoEntry, MemoState};
use signal::{AnyPool, ScopeEntry, TypedPool};
pub use signal::{ScopeId, Signal, SignalId};
use smallvec::SmallVec;

pub struct ReactiveRuntime {
    pools: HashMap<TypeId, Box<dyn AnyPool>>,
    signal_types: Vec<Option<TypeId>>,
    signal_generations: Vec<u32>,
    signal_free: Vec<u32>,
    memos: Vec<Option<MemoEntry>>,
    memo_generations: Vec<u32>,
    memo_free: Vec<u32>,
    scopes: Vec<Option<ScopeEntry>>,
    scope_generations: Vec<u32>,
    scope_free: Vec<u32>,
    graph: SubscriberGraph,
    tracking_stack: Vec<SmallVec<[SourceId; 8]>>,
    dirty_targets: Vec<ReactiveTarget>,
    batch_depth: u32,
    revision: u64,
}

impl Default for ReactiveRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl ReactiveRuntime {
    pub fn new() -> Self {
        Self {
            pools: HashMap::default(),
            signal_types: Vec::with_capacity(64),
            signal_generations: Vec::with_capacity(64),
            signal_free: Vec::new(),
            memos: Vec::with_capacity(32),
            memo_generations: Vec::with_capacity(32),
            memo_free: Vec::new(),
            scopes: Vec::with_capacity(32),
            scope_generations: Vec::with_capacity(32),
            scope_free: Vec::new(),
            graph: SubscriberGraph::new(),
            tracking_stack: Vec::new(),
            dirty_targets: Vec::new(),
            batch_depth: 0,
            revision: 1,
        }
    }

    pub fn create_scope(&mut self, parent: Option<ScopeId>) -> ScopeId {
        let index = if let Some(free) = self.scope_free.pop() {
            free
        } else {
            let idx = self.scopes.len() as u32;
            self.scopes.push(None);
            self.scope_generations.push(1);
            idx
        };
        let generation = self.scope_generations[index as usize];
        let id = ScopeId::new(index, generation);
        self.scopes[index as usize] = Some(ScopeEntry::new(parent));
        if let Some(parent_id) = parent
            && let Some(parent_entry) = self.scope_mut(parent_id)
        {
            parent_entry.children.push(id);
        }
        id
    }

    pub fn dispose_scope(&mut self, scope: ScopeId) -> Vec<ReactiveTarget> {
        let mut stack = vec![scope];
        let mut detached_targets = Vec::new();
        while let Some(current) = stack.pop() {
            if !self.is_scope_alive(current) {
                continue;
            }
            let idx = current.index() as usize;
            let Some(entry) = self.scopes[idx].take() else {
                continue;
            };
            self.scope_generations[idx] = self.scope_generations[idx].wrapping_add(1).max(1);
            self.scope_free.push(current.index());
            for child in entry.children {
                stack.push(child);
            }
            for target in entry.targets {
                self.graph.detach_target(target);
                detached_targets.push(target);
            }
            for memo_id in entry.memos {
                self.dispose_memo(memo_id);
            }
            for signal_id in entry.signals {
                self.dispose_signal(signal_id);
            }
        }
        detached_targets
    }

    pub fn is_scope_alive(&self, scope: ScopeId) -> bool {
        let idx = scope.index() as usize;
        idx < self.scopes.len()
            && self.scopes[idx].is_some()
            && self.scope_generations[idx] == scope.generation()
    }

    pub fn scope_parent(&self, scope: ScopeId) -> Option<ScopeId> {
        if !self.is_scope_alive(scope) {
            return None;
        }
        self.scopes[scope.index() as usize]
            .as_ref()
            .and_then(|e| e.parent)
    }

    pub fn create_signal<T: 'static>(&mut self, value: T) -> Signal<T> {
        self.create_signal_scoped(value, None)
    }

    pub fn create_signal_scoped<T: 'static>(
        &mut self,
        value: T,
        scope: Option<ScopeId>,
    ) -> Signal<T> {
        let index = if let Some(free) = self.signal_free.pop() {
            free
        } else {
            let idx = self.signal_types.len() as u32;
            self.signal_types.push(None);
            self.signal_generations.push(1);
            idx
        };
        let generation = self.signal_generations[index as usize];
        let type_id = TypeId::of::<T>();
        self.signal_types[index as usize] = Some(type_id);
        let pool = self
            .pools
            .entry(type_id)
            .or_insert_with(|| Box::new(TypedPool::<T>::new()));
        let typed = pool
            .as_any_mut()
            .downcast_mut::<TypedPool<T>>()
            .expect("signal type pool mismatch");
        typed.insert(index, generation, value, self.revision);
        let id = SignalId::new(index, generation);
        if let Some(scope_id) = scope
            && let Some(entry) = self.scope_mut(scope_id)
        {
            entry.signals.push(id);
        }
        Signal::from_id(id)
    }

    pub fn dispose_signal(&mut self, id: SignalId) -> bool {
        let idx = id.index() as usize;
        if idx >= self.signal_types.len() || self.signal_generations[idx] != id.generation() {
            return false;
        }
        let Some(type_id) = self.signal_types[idx].take() else {
            return false;
        };
        if let Some(pool) = self.pools.get_mut(&type_id) {
            pool.remove(id.index());
        }
        self.graph.remove_source(SourceId::Signal(id));
        self.signal_generations[idx] = self.signal_generations[idx].wrapping_add(1).max(1);
        self.signal_free.push(id.index());
        true
    }

    pub fn is_signal_alive(&self, id: SignalId) -> bool {
        let idx = id.index() as usize;
        idx < self.signal_types.len()
            && self.signal_types[idx].is_some()
            && self.signal_generations[idx] == id.generation()
    }

    pub fn read<T: 'static>(&mut self, signal: Signal<T>) -> Option<&T> {
        let id = signal.id();
        if !self.is_signal_alive(id) {
            return None;
        }
        self.record_read(SourceId::Signal(id));
        let type_id = TypeId::of::<T>();
        let pool = self.pools.get(&type_id)?;
        let typed = pool.as_any().downcast_ref::<TypedPool<T>>()?;
        typed.get(id.index(), id.generation())
    }

    pub fn read_untracked<T: 'static>(&self, signal: Signal<T>) -> Option<&T> {
        let id = signal.id();
        if !self.is_signal_alive(id) {
            return None;
        }
        let type_id = TypeId::of::<T>();
        let pool = self.pools.get(&type_id)?;
        let typed = pool.as_any().downcast_ref::<TypedPool<T>>()?;
        typed.get(id.index(), id.generation())
    }

    pub fn write<T: PartialEq + 'static>(&mut self, signal: Signal<T>, value: T) -> bool {
        self.update(signal, |slot| {
            if *slot == value {
                false
            } else {
                *slot = value;
                true
            }
        })
    }

    pub fn update<T: 'static, F: FnOnce(&mut T) -> bool>(
        &mut self,
        signal: Signal<T>,
        mutate: F,
    ) -> bool {
        let id = signal.id();
        if !self.is_signal_alive(id) {
            return false;
        }
        let type_id = TypeId::of::<T>();
        let Some(pool) = self.pools.get_mut(&type_id) else {
            return false;
        };
        let Some(typed) = pool.as_any_mut().downcast_mut::<TypedPool<T>>() else {
            return false;
        };
        let next_rev = self.revision.wrapping_add(1).max(1);
        let changed = typed.update(id.index(), id.generation(), next_rev, mutate);
        if !changed {
            return false;
        }
        self.revision = next_rev;
        self.propagate_change(SourceId::Signal(id));
        true
    }

    pub fn create_memo<T, F>(&mut self, compute: F, scope: Option<ScopeId>) -> Memo<T>
    where
        T: PartialEq + 'static,
        F: Fn(&mut ReactiveRuntime) -> T + 'static,
    {
        let index = if let Some(free) = self.memo_free.pop() {
            free
        } else {
            let idx = self.memos.len() as u32;
            self.memos.push(None);
            self.memo_generations.push(1);
            idx
        };
        let generation = self.memo_generations[index as usize];
        let id = MemoId::new(index, generation);
        let entry = MemoEntry::new(compute);
        self.memos[index as usize] = Some(entry);
        if let Some(scope_id) = scope
            && let Some(scope_entry) = self.scope_mut(scope_id)
        {
            scope_entry.memos.push(id);
        }
        let _ = self.evaluate_memo(id);
        Memo::from_id(id)
    }

    pub fn dispose_memo(&mut self, id: MemoId) -> bool {
        let idx = id.index() as usize;
        if idx >= self.memos.len() || self.memo_generations[idx] != id.generation() {
            return false;
        }
        if self.memos[idx].take().is_none() {
            return false;
        }
        self.graph.detach_target(ReactiveTarget::Memo(id));
        self.graph.remove_source(SourceId::Memo(id));
        self.memo_generations[idx] = self.memo_generations[idx].wrapping_add(1).max(1);
        self.memo_free.push(id.index());
        true
    }

    pub fn read_memo<T: 'static>(&mut self, memo: Memo<T>) -> Option<&T> {
        let id = memo.id();
        if !self.is_memo_alive(id) {
            return None;
        }
        self.ensure_memo_fresh(id);
        self.record_read(SourceId::Memo(id));
        let idx = id.index() as usize;
        self.memos[idx]
            .as_ref()?
            .value
            .as_deref()?
            .downcast_ref::<T>()
    }

    pub fn is_memo_alive(&self, id: MemoId) -> bool {
        let idx = id.index() as usize;
        idx < self.memos.len()
            && self.memos[idx].is_some()
            && self.memo_generations[idx] == id.generation()
    }

    pub fn track<R>(
        &mut self,
        target: ReactiveTarget,
        scope: Option<ScopeId>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        self.tracking_stack.push(SmallVec::new());
        let output = f(self);
        let deps = self.tracking_stack.pop().unwrap_or_default();
        self.graph.replace_target_deps(target, &deps);
        if let Some(scope_id) = scope
            && let Some(entry) = self.scope_mut(scope_id)
            && !entry.targets.contains(&target)
        {
            entry.targets.push(target);
        }
        output
    }

    pub fn detach_target(&mut self, target: ReactiveTarget) {
        self.graph.detach_target(target);
    }

    pub fn batch<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.batch_depth += 1;
        let out = f(self);
        self.batch_depth -= 1;
        out
    }

    pub fn is_batching(&self) -> bool {
        self.batch_depth > 0
    }

    pub fn drain_dirty_targets(&mut self) -> Vec<ReactiveTarget> {
        std::mem::take(&mut self.dirty_targets)
    }

    pub fn has_dirty_targets(&self) -> bool {
        !self.dirty_targets.is_empty()
    }

    pub fn subscriber_count(&self, source: SourceId) -> usize {
        self.graph.subscriber_count(source)
    }

    fn scope_mut(&mut self, id: ScopeId) -> Option<&mut ScopeEntry> {
        let idx = id.index() as usize;
        if idx < self.scopes.len() && self.scope_generations[idx] == id.generation() {
            self.scopes[idx].as_mut()
        } else {
            None
        }
    }

    fn record_read(&mut self, source: SourceId) {
        if let Some(frame) = self.tracking_stack.last_mut()
            && !frame.contains(&source)
        {
            frame.push(source);
        }
    }

    fn source_version(&self, source: SourceId) -> u64 {
        match source {
            SourceId::Signal(id) => {
                let idx = id.index() as usize;
                let Some(type_id) = self.signal_types.get(idx).and_then(|t| *t) else {
                    return 0;
                };
                self.pools
                    .get(&type_id)
                    .map_or(0, |pool| pool.version(id.index(), id.generation()))
            }
            SourceId::Memo(id) => {
                let idx = id.index() as usize;
                if self.is_memo_alive(id) {
                    self.memos[idx].as_ref().map_or(0, |m| m.version)
                } else {
                    0
                }
            }
        }
    }

    fn propagate_change(&mut self, root: SourceId) {
        let mut memo_queue: Vec<(MemoId, bool)> = Vec::new();
        for target in self.graph.subscribers_of(root) {
            match target {
                ReactiveTarget::Memo(memo_id) => memo_queue.push((memo_id, true)),
                other => self.dirty_targets.push(other),
            }
        }
        while let Some((memo_id, direct)) = memo_queue.pop() {
            let idx = memo_id.index() as usize;
            if !self.is_memo_alive(memo_id) {
                continue;
            }
            let Some(entry) = self.memos[idx].as_mut() else {
                continue;
            };
            let prev = entry.state;
            if direct {
                entry.state = MemoState::Dirty;
            } else if entry.state == MemoState::Clean {
                entry.state = MemoState::Check;
            }
            if prev == MemoState::Clean {
                for downstream in self.graph.subscribers_of(SourceId::Memo(memo_id)) {
                    match downstream {
                        ReactiveTarget::Memo(next_memo) => memo_queue.push((next_memo, false)),
                        other => self.dirty_targets.push(other),
                    }
                }
            }
        }
    }

    fn ensure_memo_fresh(&mut self, id: MemoId) {
        let idx = id.index() as usize;
        let state = match self.memos.get(idx).and_then(|m| m.as_ref()) {
            Some(entry) => entry.state,
            None => return,
        };
        match state {
            MemoState::Clean => {}
            MemoState::Dirty => {
                let _ = self.evaluate_memo(id);
            }
            MemoState::Check => {
                let deps: SmallVec<[(SourceId, u64); 8]> = self.memos[idx]
                    .as_ref()
                    .map(|entry| entry.dep_versions.clone())
                    .unwrap_or_default();
                let mut changed = false;
                for (dep, recorded_ver) in deps {
                    if let SourceId::Memo(dep_memo) = dep {
                        self.ensure_memo_fresh(dep_memo);
                    }
                    if self.source_version(dep) != recorded_ver {
                        changed = true;
                        break;
                    }
                }
                if changed {
                    let _ = self.evaluate_memo(id);
                } else if let Some(entry) = self.memos[idx].as_mut() {
                    entry.state = MemoState::Clean;
                }
            }
        }
    }

    fn evaluate_memo(&mut self, id: MemoId) -> bool {
        let idx = id.index() as usize;
        let Some(mut entry) = self.memos[idx].take() else {
            return false;
        };
        self.tracking_stack.push(SmallVec::new());
        let changed = (entry.recompute)(self, &mut entry.value);
        let deps = self.tracking_stack.pop().unwrap_or_default();
        self.graph
            .replace_target_deps(ReactiveTarget::Memo(id), &deps);
        entry.dep_versions.clear();
        for dep in &deps {
            entry.dep_versions.push((*dep, self.source_version(*dep)));
        }
        if changed || entry.version == 0 {
            self.revision = self.revision.wrapping_add(1).max(1);
            entry.version = self.revision;
        }
        entry.state = MemoState::Clean;
        self.memos[idx] = Some(entry);
        changed
    }
}
