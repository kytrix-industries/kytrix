use std::{any::Any, marker::PhantomData};

use smallvec::SmallVec;

use super::{ReactiveRuntime, graph::SourceId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MemoId {
    index: u32,
    generation: u32,
}

impl MemoId {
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
pub struct Memo<T: 'static> {
    id: MemoId,
    _marker: PhantomData<fn() -> T>,
}

impl<T: 'static> Clone for Memo<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: 'static> Copy for Memo<T> {}

impl<T: 'static> PartialEq for Memo<T> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl<T: 'static> Eq for Memo<T> {}

impl<T: 'static> Memo<T> {
    pub(crate) const fn from_id(id: MemoId) -> Self {
        Self {
            id,
            _marker: PhantomData,
        }
    }

    pub const fn id(self) -> MemoId {
        self.id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemoState {
    Clean,
    Check,
    Dirty,
}

pub(crate) type MemoRecompute =
    Box<dyn Fn(&mut ReactiveRuntime, &mut Option<Box<dyn Any>>) -> bool>;

pub(crate) struct MemoEntry {
    pub state: MemoState,
    pub version: u64,
    pub value: Option<Box<dyn Any>>,
    pub dep_versions: SmallVec<[(SourceId, u64); 8]>,
    pub recompute: MemoRecompute,
}

impl MemoEntry {
    pub(crate) fn new<T, F>(compute: F) -> Self
    where
        T: PartialEq + 'static,
        F: Fn(&mut ReactiveRuntime) -> T + 'static,
    {
        let recompute: MemoRecompute = Box::new(move |rt, slot| {
            let next = compute(rt);
            if let Some(prev) = slot.as_deref().and_then(|v| v.downcast_ref::<T>())
                && *prev == next
            {
                return false;
            }
            *slot = Some(Box::new(next));
            true
        });
        Self {
            state: MemoState::Dirty,
            version: 0,
            value: None,
            dep_versions: SmallVec::new(),
            recompute,
        }
    }
}
