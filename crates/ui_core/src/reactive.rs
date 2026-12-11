use std::{any::Any, marker::PhantomData};

macro_rules! define_gen_id {
    ($($name:ident),*) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub struct $name { index: u32, generation: u32 }
        impl $name {
            pub(crate) const fn new(index: u32, generation: u32) -> Self { Self { index, generation } }
            pub const fn index(self) -> u32 { self.index }
            pub const fn generation(self) -> u32 { self.generation }
        }
    )*};
}

define_gen_id!(SignalId, ScopeId);

#[derive(Debug)]
pub struct Signal<T: 'static> {
    id: SignalId,
    marker: PhantomData<fn() -> T>,
}
impl<T: 'static> Clone for Signal<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T: 'static> Copy for Signal<T> {}
impl<T: 'static> PartialEq for Signal<T> {
    fn eq(&self, o: &Self) -> bool {
        self.id == o.id
    }
}
impl<T: 'static> Eq for Signal<T> {}
impl<T: 'static> Signal<T> {
    pub const fn id(self) -> SignalId {
        self.id
    }
}

pub(crate) struct GenSlab<T> {
    slots: Vec<Option<T>>,
    gens: Vec<u32>,
    free: Vec<u32>,
}

impl<T> Default for GenSlab<T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            gens: Vec::new(),
            free: Vec::new(),
        }
    }
}

impl<T> GenSlab<T> {
    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }
    pub(crate) fn insert_with(&mut self, make: impl FnOnce(u32, u32) -> T) -> (u32, u32) {
        let i = self.free.pop().unwrap_or_else(|| {
            let n = self.slots.len() as u32;
            self.slots.push(None);
            self.gens.push(1);
            n
        });
        let g = self.gens[i as usize];
        self.slots[i as usize] = Some(make(i, g));
        (i, g)
    }
    pub(crate) fn insert(&mut self, val: T) -> (u32, u32) {
        self.insert_with(|_, _| val)
    }
    pub(crate) fn alive(&self, i: u32, g: u32) -> bool {
        self.slots.get(i as usize).is_some_and(Option::is_some) && self.gens[i as usize] == g
    }
    pub(crate) fn get(&self, i: u32, g: u32) -> Option<&T> {
        self.alive(i, g)
            .then(|| self.slots[i as usize].as_ref())
            .flatten()
    }
    pub(crate) fn get_mut(&mut self, i: u32, g: u32) -> Option<&mut T> {
        self.alive(i, g)
            .then(|| self.slots[i as usize].as_mut())
            .flatten()
    }
    pub(crate) fn get_by_index(&self, i: u32) -> Option<(u32, &T)> {
        Some((self.gens[i as usize], self.slots.get(i as usize)?.as_ref()?))
    }
    pub(crate) fn get_mut_by_index(&mut self, i: u32) -> Option<&mut T> {
        self.slots.get_mut(i as usize)?.as_mut()
    }
    pub(crate) fn remove(&mut self, i: u32, g: u32) -> Option<T> {
        let val = self.alive(i, g).then(|| self.slots[i as usize].take())??;
        self.gens[i as usize] = self.gens[i as usize].wrapping_add(1).max(1);
        self.free.push(i);
        Some(val)
    }
}

#[derive(Default)]
struct ScopeEntry {
    parent: Option<ScopeId>,
    children: Vec<ScopeId>,
    signals: Vec<SignalId>,
}

#[derive(Default)]
pub struct ReactiveRuntime {
    signals: GenSlab<Box<dyn Any>>,
    scopes: GenSlab<ScopeEntry>,
}

impl ReactiveRuntime {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn create_scope(&mut self, parent: Option<ScopeId>) -> ScopeId {
        let (i, g) = self.scopes.insert(ScopeEntry {
            parent,
            ..Default::default()
        });
        let id = ScopeId::new(i, g);
        if let Some(pid) = parent
            && let Some(p) = self.scopes.get_mut(pid.index, pid.generation)
        {
            p.children.push(id);
        }
        id
    }
    pub fn dispose_scope(&mut self, scope: ScopeId) {
        if let Some(pid) = self.scope_parent(scope)
            && let Some(p) = self.scopes.get_mut(pid.index, pid.generation)
        {
            p.children.retain(|&c| c != scope);
        }
        let mut stack = vec![scope];
        while let Some(cur) = stack.pop() {
            let Some(e) = self.scopes.remove(cur.index, cur.generation) else {
                continue;
            };
            stack.extend(e.children);
            for s in e.signals {
                let _ = self.signals.remove(s.index, s.generation);
            }
        }
    }
    pub fn is_scope_alive(&self, s: ScopeId) -> bool {
        self.scopes.alive(s.index, s.generation)
    }
    pub fn scope_parent(&self, s: ScopeId) -> Option<ScopeId> {
        self.scopes.get(s.index, s.generation)?.parent
    }
    pub fn is_signal_alive(&self, id: SignalId) -> bool {
        self.signals.alive(id.index, id.generation)
    }
    pub fn create_signal<T: 'static>(&mut self, value: T) -> Signal<T> {
        self.create_signal_scoped(value, None)
    }
    pub fn create_signal_scoped<T: 'static>(
        &mut self,
        value: T,
        scope: Option<ScopeId>,
    ) -> Signal<T> {
        let (i, g) = self.signals.insert(Box::new(value));
        let id = SignalId::new(i, g);
        if let Some(sid) = scope
            && let Some(e) = self.scopes.get_mut(sid.index, sid.generation)
        {
            e.signals.push(id);
        }
        Signal {
            id,
            marker: PhantomData,
        }
    }
    pub fn read<T: 'static>(&mut self, signal: Signal<T>) -> Option<&T> {
        self.read_untracked(signal)
    }
    pub fn read_untracked<T: 'static>(&self, signal: Signal<T>) -> Option<&T> {
        self.signals
            .get(signal.id.index, signal.id.generation)?
            .downcast_ref::<T>()
    }
    pub fn write<T: PartialEq + 'static>(&mut self, signal: Signal<T>, value: T) -> bool {
        self.update(signal, |slot| {
            let chg = *slot != value;
            if chg {
                *slot = value;
            }
            chg
        })
    }
    pub fn update<T: 'static>(
        &mut self,
        signal: Signal<T>,
        mutate: impl FnOnce(&mut T) -> bool,
    ) -> bool {
        self.signals
            .get_mut(signal.id.index, signal.id.generation)
            .and_then(|s| s.downcast_mut::<T>())
            .is_some_and(mutate)
    }
}
