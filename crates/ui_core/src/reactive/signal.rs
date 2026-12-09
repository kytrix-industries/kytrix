use std::{any::Any, marker::PhantomData};

use super::{graph::ReactiveTarget, memo::MemoId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SignalId {
    index: u32,
    generation: u32,
}

impl SignalId {
    pub(crate) const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    pub const fn index(self) -> u32 {
        self.index
    }

    pub const fn generation(self) -> u32 {
        self.generation
    }
}

#[derive(Debug)]
pub struct Signal<T: 'static> {
    id: SignalId,
    _marker: PhantomData<fn() -> T>,
}

impl<T: 'static> Clone for Signal<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: 'static> Copy for Signal<T> {}

impl<T: 'static> PartialEq for Signal<T> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl<T: 'static> Eq for Signal<T> {}

impl<T: 'static> Signal<T> {
    pub(crate) const fn from_id(id: SignalId) -> Self {
        Self {
            id,
            _marker: PhantomData,
        }
    }

    pub const fn id(self) -> SignalId {
        self.id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScopeId {
    index: u32,
    generation: u32,
}

impl ScopeId {
    pub(crate) const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    pub const fn index(self) -> u32 {
        self.index
    }

    pub const fn generation(self) -> u32 {
        self.generation
    }
}

pub(crate) struct ScopeEntry {
    pub parent: Option<ScopeId>,
    pub children: Vec<ScopeId>,
    pub signals: Vec<SignalId>,
    pub memos: Vec<MemoId>,
    pub targets: Vec<ReactiveTarget>,
}

impl ScopeEntry {
    pub(crate) fn new(parent: Option<ScopeId>) -> Self {
        Self {
            parent,
            children: Vec::new(),
            signals: Vec::new(),
            memos: Vec::new(),
            targets: Vec::new(),
        }
    }
}

pub(crate) trait AnyPool {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
    fn remove(&mut self, index: u32);
    fn version(&self, index: u32, generation: u32) -> u64;
}

struct PoolSlot<T> {
    generation: u32,
    version: u64,
    value: T,
}

pub(crate) struct TypedPool<T: 'static> {
    slots: Vec<Option<PoolSlot<T>>>,
}

impl<T: 'static> TypedPool<T> {
    pub(crate) fn new() -> Self {
        Self { slots: Vec::new() }
    }

    pub(crate) fn insert(&mut self, index: u32, generation: u32, value: T, version: u64) {
        let idx = index as usize;
        if self.slots.len() <= idx {
            self.slots.resize_with(idx + 1, || None);
        }
        self.slots[idx] = Some(PoolSlot {
            generation,
            version,
            value,
        });
    }

    pub(crate) fn get(&self, index: u32, generation: u32) -> Option<&T> {
        let slot = self.slots.get(index as usize)?.as_ref()?;
        (slot.generation == generation).then_some(&slot.value)
    }

    pub(crate) fn update(
        &mut self,
        index: u32,
        generation: u32,
        next_version: u64,
        mutate: impl FnOnce(&mut T) -> bool,
    ) -> bool {
        let Some(slot) = self.slots.get_mut(index as usize).and_then(|s| s.as_mut()) else {
            return false;
        };
        if slot.generation != generation {
            return false;
        }
        if mutate(&mut slot.value) {
            slot.version = next_version;
            true
        } else {
            false
        }
    }
}

impl<T: 'static> AnyPool for TypedPool<T> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn remove(&mut self, index: u32) {
        if let Some(slot) = self.slots.get_mut(index as usize) {
            *slot = None;
        }
    }

    fn version(&self, index: u32, generation: u32) -> u64 {
        self.slots
            .get(index as usize)
            .and_then(|s| s.as_ref())
            .filter(|s| s.generation == generation)
            .map_or(0, |s| s.version)
    }
}
