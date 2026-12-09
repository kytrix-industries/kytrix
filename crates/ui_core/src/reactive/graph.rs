use ahash::HashMap;
use smallvec::SmallVec;

use super::{memo::MemoId, signal::SignalId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceId {
    Signal(SignalId),
    Memo(MemoId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BindChannel {
    Style,
    Text,
    Chart,
    A11y,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReactiveTarget {
    Memo(MemoId),
    Node {
        window_bits: u64,
        node_bits: u64,
        channel: BindChannel,
    },
    Custom(u64),
}

#[derive(Clone, Copy, Debug)]
struct SubSlot {
    target: ReactiveTarget,
    dep_idx: u32,
}

#[derive(Clone, Copy, Debug)]
struct DepSlot {
    source: SourceId,
    sub_idx: u32,
}

pub(crate) struct SubscriberGraph {
    subscribers: HashMap<SourceId, Vec<SubSlot>>,
    dependencies: HashMap<ReactiveTarget, SmallVec<[DepSlot; 4]>>,
}

impl SubscriberGraph {
    pub(crate) fn new() -> Self {
        Self {
            subscribers: HashMap::default(),
            dependencies: HashMap::default(),
        }
    }

    pub(crate) fn replace_target_deps(&mut self, target: ReactiveTarget, next: &[SourceId]) {
        if let Some(existing) = self.dependencies.get(&target)
            && existing.len() == next.len()
            && existing
                .iter()
                .zip(next.iter())
                .all(|(dep, src)| dep.source == *src)
        {
            return;
        }
        self.detach_target(target);
        if next.is_empty() {
            return;
        }
        let mut deps = SmallVec::with_capacity(next.len());
        for (dep_idx, &source) in next.iter().enumerate() {
            let subs = self.subscribers.entry(source).or_default();
            let sub_idx = subs.len() as u32;
            subs.push(SubSlot {
                target,
                dep_idx: dep_idx as u32,
            });
            deps.push(DepSlot { source, sub_idx });
        }
        self.dependencies.insert(target, deps);
    }

    pub(crate) fn detach_target(&mut self, target: ReactiveTarget) {
        let Some(deps) = self.dependencies.remove(&target) else {
            return;
        };
        for dep in deps {
            let remove_key = if let Some(subs) = self.subscribers.get_mut(&dep.source) {
                let idx = dep.sub_idx as usize;
                if idx < subs.len() {
                    subs.swap_remove(idx);
                    if idx < subs.len() {
                        let moved = subs[idx];
                        if let Some(moved_deps) = self.dependencies.get_mut(&moved.target)
                            && let Some(slot) = moved_deps.get_mut(moved.dep_idx as usize)
                        {
                            slot.sub_idx = idx as u32;
                        }
                    }
                }
                subs.is_empty()
            } else {
                false
            };
            if remove_key {
                self.subscribers.remove(&dep.source);
            }
        }
    }

    pub(crate) fn remove_source(&mut self, source: SourceId) {
        let Some(subs) = self.subscribers.remove(&source) else {
            return;
        };
        for sub in subs {
            let remove_target = if let Some(deps) = self.dependencies.get_mut(&sub.target) {
                let idx = sub.dep_idx as usize;
                if idx < deps.len() {
                    deps.swap_remove(idx);
                    if idx < deps.len() {
                        let moved = deps[idx];
                        if let Some(moved_subs) = self.subscribers.get_mut(&moved.source)
                            && let Some(slot) = moved_subs.get_mut(moved.sub_idx as usize)
                        {
                            slot.dep_idx = idx as u32;
                        }
                    }
                }
                deps.is_empty()
            } else {
                false
            };
            if remove_target {
                self.dependencies.remove(&sub.target);
            }
        }
    }

    pub(crate) fn subscribers_of(&self, source: SourceId) -> SmallVec<[ReactiveTarget; 8]> {
        let Some(subs) = self.subscribers.get(&source) else {
            return SmallVec::new();
        };
        subs.iter().map(|s| s.target).collect()
    }

    pub(crate) fn subscriber_count(&self, source: SourceId) -> usize {
        self.subscribers.get(&source).map_or(0, Vec::len)
    }
}
