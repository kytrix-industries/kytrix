use std::{
    any::{Any, TypeId},
    cell::RefCell,
    marker::PhantomData,
    rc::Rc,
};

use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::app::Window;

const NONE: u32 = u32::MAX;
const MAX_FLUSH_PASSES: usize = 64;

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

define_gen_id!(SignalId, ScopeId, EffectId);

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
        let val = self.slots.get(i as usize)?.as_ref()?;
        Some((self.gens[i as usize], val))
    }
    #[cfg(test)]
    pub(crate) fn get_mut_by_index(&mut self, i: u32) -> Option<&mut T> {
        self.slots.get_mut(i as usize)?.as_mut()
    }
    pub(crate) fn active_mut(&mut self, i: u32) -> &mut T {
        self.slots[i as usize].as_mut().expect("active slot")
    }
    pub(crate) fn remove(&mut self, i: u32, g: u32) -> Option<T> {
        if !self.alive(i, g) {
            return None;
        }
        let val = self.slots[i as usize].take().expect("alive slot");
        self.gens[i as usize] = self.gens[i as usize].wrapping_add(1).max(1);
        self.free.push(i);
        Some(val)
    }
}

enum SignalValue {
    Bool(bool),
    U8(u8),
    U32(u32),
    Usize(usize),
    OptUsize(Option<usize>),
    F32(f32),
    F64(f64),
    Smol(SmolStr),
    Boxed(Box<dyn Any>),
}

impl SignalValue {
    #[inline]
    fn from_typed<T: 'static>(value: T) -> Self {
        let mut slot = Some(value);
        let any: &mut dyn Any = &mut slot;
        macro_rules! try_inline {
            ($($ty:ty => $var:ident),* $(,)?) => {
                $(
                    if TypeId::of::<T>() == TypeId::of::<$ty>() {
                        return Self::$var(
                            any.downcast_mut::<Option<$ty>>()
                                .and_then(Option::take)
                                .expect("matched inline type"),
                        );
                    }
                )*
            };
        }
        try_inline!(
            bool => Bool,
            u8 => U8,
            u32 => U32,
            usize => Usize,
            Option<usize> => OptUsize,
            f32 => F32,
            f64 => F64,
            SmolStr => Smol,
        );
        Self::Boxed(Box::new(slot.expect("boxed value")))
    }

    fn as_any(&self) -> &dyn Any {
        match self {
            Self::Bool(v) => v,
            Self::U8(v) => v,
            Self::U32(v) => v,
            Self::Usize(v) => v,
            Self::OptUsize(v) => v,
            Self::F32(v) => v,
            Self::F64(v) => v,
            Self::Smol(v) => v,
            Self::Boxed(b) => b.as_ref(),
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        match self {
            Self::Bool(v) => v,
            Self::U8(v) => v,
            Self::U32(v) => v,
            Self::Usize(v) => v,
            Self::OptUsize(v) => v,
            Self::F32(v) => v,
            Self::F64(v) => v,
            Self::Smol(v) => v,
            Self::Boxed(b) => b.as_mut(),
        }
    }

    #[inline]
    fn downcast_ref<T: 'static>(&self) -> Option<&T> {
        self.as_any().downcast_ref::<T>()
    }

    #[inline]
    fn downcast_mut<T: 'static>(&mut self) -> Option<&mut T> {
        self.as_any_mut().downcast_mut::<T>()
    }
}

struct SignalSlot {
    value: SignalValue,
    sub_head: u32,
    last_track_epoch: u64,
    version: u32,
}

#[derive(Clone, Copy)]
struct DepLink {
    signal: u32,
    signal_gen: u32,
    effect: u32,
    effect_gen: u32,
    prev_sub: u32,
    next_sub: u32,
    prev_dep: u32,
    next_dep: u32,
}

impl DepLink {
    const EMPTY: Self = Self {
        signal: NONE,
        signal_gen: 0,
        effect: NONE,
        effect_gen: 0,
        prev_sub: NONE,
        next_sub: NONE,
        prev_dep: NONE,
        next_dep: NONE,
    };
}

type EffectCallback = Box<dyn FnMut(&mut ReactiveRuntime, &mut Window)>;

struct EffectSlot {
    dep_head: u32,
    dep_tail: u32,
    dep_cursor: u32,
    dirty: bool,
    callback: Option<EffectCallback>,
}

#[derive(Default)]
struct ScopeEntry {
    parent: Option<ScopeId>,
    children: SmallVec<[ScopeId; 4]>,
    signals: SmallVec<[SignalId; 8]>,
    effects: SmallVec<[EffectId; 8]>,
}

enum QueuedOp {
    Bool(SignalId, bool),
    U8(SignalId, u8),
    U32(SignalId, u32),
    Usize(SignalId, usize),
    OptUsize(SignalId, Option<usize>),
    F32(SignalId, f32),
    F64(SignalId, f64),
    Smol(SignalId, SmolStr),
    Boxed(Box<dyn FnOnce(&mut ReactiveRuntime)>),
}

#[derive(Clone)]
pub struct ReactiveTx {
    queue: Rc<RefCell<Vec<QueuedOp>>>,
}

impl ReactiveTx {
    #[inline]
    pub fn write<T: PartialEq + 'static>(&self, signal: Signal<T>, value: T) {
        let mut slot = Some(value);
        let any: &mut dyn Any = &mut slot;
        macro_rules! try_queue {
            ($($ty:ty => $var:ident),* $(,)?) => {
                $(
                    if TypeId::of::<T>() == TypeId::of::<$ty>() {
                        let v = any
                            .downcast_mut::<Option<$ty>>()
                            .and_then(Option::take)
                            .expect("matched queued type");
                        self.queue.borrow_mut().push(QueuedOp::$var(signal.id, v));
                        return;
                    }
                )*
            };
        }
        try_queue!(
            bool => Bool,
            u8 => U8,
            u32 => U32,
            usize => Usize,
            Option<usize> => OptUsize,
            f32 => F32,
            f64 => F64,
            SmolStr => Smol,
        );
        let val = slot.expect("boxed queued value");
        self.queue
            .borrow_mut()
            .push(QueuedOp::Boxed(Box::new(move |rt| {
                rt.write(signal, val);
            })));
    }

    pub fn update<T: 'static>(
        &self,
        signal: Signal<T>,
        mutate: impl FnOnce(&mut T) -> bool + 'static,
    ) {
        self.queue
            .borrow_mut()
            .push(QueuedOp::Boxed(Box::new(move |rt| {
                rt.update(signal, mutate);
            })));
    }

    pub fn has_pending(&self) -> bool {
        !self.queue.borrow().is_empty()
    }
}

pub struct ReactiveRuntime {
    signals: GenSlab<SignalSlot>,
    effects: GenSlab<EffectSlot>,
    scopes: GenSlab<ScopeEntry>,
    links: Vec<DepLink>,
    link_free: Vec<u32>,
    tracking_stack: SmallVec<[(u32, u32, u64); 8]>,
    track_epoch: u64,
    dirty_queue: Vec<(u32, u32)>,
    flush_scratch: Vec<(u32, u32)>,
    tx_queue: Rc<RefCell<Vec<QueuedOp>>>,
    tx_scratch: Vec<QueuedOp>,
    batch_depth: u32,
}

impl Default for ReactiveRuntime {
    fn default() -> Self {
        Self {
            signals: GenSlab::default(),
            effects: GenSlab::default(),
            scopes: GenSlab::default(),
            links: Vec::with_capacity(64),
            link_free: Vec::with_capacity(16),
            tracking_stack: SmallVec::new(),
            track_epoch: 0,
            dirty_queue: Vec::with_capacity(32),
            flush_scratch: Vec::with_capacity(32),
            tx_queue: Rc::new(RefCell::new(Vec::with_capacity(16))),
            tx_scratch: Vec::with_capacity(16),
            batch_depth: 0,
        }
    }
}

impl ReactiveRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tx(&self) -> ReactiveTx {
        ReactiveTx {
            queue: Rc::clone(&self.tx_queue),
        }
    }

    pub fn has_pending_work(&self) -> bool {
        !self.dirty_queue.is_empty() || !self.tx_queue.borrow().is_empty()
    }

    pub fn live_link_count(&self) -> usize {
        self.links.len().saturating_sub(self.link_free.len())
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
            p.children.retain(|c| *c != scope);
        }
        let mut stack = SmallVec::<[ScopeId; 8]>::new();
        stack.push(scope);
        let mut signals_to_rm = SmallVec::<[SignalId; 16]>::new();
        let mut effects_to_rm = SmallVec::<[EffectId; 16]>::new();
        while let Some(cur) = stack.pop() {
            let Some(e) = self.scopes.remove(cur.index, cur.generation) else {
                continue;
            };
            stack.extend(e.children);
            signals_to_rm.extend(e.signals);
            effects_to_rm.extend(e.effects);
        }
        for eff in effects_to_rm {
            self.dispose_effect(eff);
        }
        for sig in signals_to_rm {
            self.dispose_signal(sig);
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

    pub fn is_effect_alive(&self, id: EffectId) -> bool {
        self.effects.alive(id.index, id.generation)
    }

    pub fn create_signal<T: 'static>(&mut self, value: T) -> Signal<T> {
        self.create_signal_scoped(value, None)
    }

    pub fn create_signal_scoped<T: 'static>(
        &mut self,
        value: T,
        scope: Option<ScopeId>,
    ) -> Signal<T> {
        let (i, g) = self.signals.insert(SignalSlot {
            value: SignalValue::from_typed(value),
            sub_head: NONE,
            last_track_epoch: 0,
            version: 0,
        });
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

    pub fn create_effect(
        &mut self,
        window: &mut Window,
        scope: Option<ScopeId>,
        f: impl FnMut(&mut Self, &mut Window) + 'static,
    ) -> EffectId {
        self.create_effect_boxed(window, scope, Box::new(f))
    }

    fn create_effect_boxed(
        &mut self,
        window: &mut Window,
        scope: Option<ScopeId>,
        cb: EffectCallback,
    ) -> EffectId {
        let (i, g) = self.effects.insert(EffectSlot {
            dep_head: NONE,
            dep_tail: NONE,
            dep_cursor: NONE,
            dirty: false,
            callback: Some(cb),
        });
        let id = EffectId::new(i, g);
        if let Some(sid) = scope
            && let Some(e) = self.scopes.get_mut(sid.index, sid.generation)
        {
            e.effects.push(id);
        }
        self.run_effect(i, g, window);
        id
    }

    pub fn dispose_effect(&mut self, id: EffectId) {
        let Some(e) = self.effects.remove(id.index, id.generation) else {
            return;
        };
        let mut cur = e.dep_head;
        while cur != NONE {
            let next = self.links[cur as usize].next_dep;
            self.unlink_edge_from_signal(cur);
            self.free_link(cur);
            cur = next;
        }
    }

    fn dispose_signal(&mut self, id: SignalId) {
        let s = self
            .signals
            .remove(id.index, id.generation)
            .expect("scoped signal");
        let mut cur = s.sub_head;
        while cur != NONE {
            let next = self.links[cur as usize].next_sub;
            self.unlink_edge_from_effect(cur);
            self.free_link(cur);
            cur = next;
        }
    }

    #[inline]
    pub fn read<T: 'static>(&mut self, signal: Signal<T>) -> Option<&T> {
        if !self.tracking_stack.is_empty() {
            self.track_read(signal.id);
        }
        self.read_untracked(signal)
    }

    #[inline]
    pub fn read_untracked<T: 'static>(&self, signal: Signal<T>) -> Option<&T> {
        self.signals
            .get(signal.id.index, signal.id.generation)?
            .value
            .downcast_ref::<T>()
    }

    #[inline]
    pub fn write<T: PartialEq + 'static>(&mut self, signal: Signal<T>, value: T) -> bool {
        self.update(signal, |slot| {
            let chg = *slot != value;
            if chg {
                *slot = value;
            }
            chg
        })
    }

    #[inline]
    pub fn update<T: 'static>(
        &mut self,
        signal: Signal<T>,
        mutate: impl FnOnce(&mut T) -> bool,
    ) -> bool {
        let sub_head = {
            let Some(slot) = self.signals.get_mut(signal.id.index, signal.id.generation) else {
                return false;
            };
            let val = slot.value.downcast_mut::<T>().expect("signal type matches");
            if !mutate(val) {
                return false;
            }
            slot.version = slot.version.wrapping_add(1);
            slot.sub_head
        };
        if sub_head != NONE {
            self.notify_subscribers(sub_head);
        }
        true
    }

    pub fn batch<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.batch_depth += 1;
        let r = f(self);
        self.batch_depth -= 1;
        r
    }

    pub fn batch_flush(&mut self, window: &mut Window, f: impl FnOnce(&mut Self)) -> usize {
        let mut f = Some(f);
        self.batch_flush_dyn(window, &mut |rt| {
            f.take().expect("batch_flush called once")(rt);
        })
    }

    fn batch_flush_dyn(&mut self, window: &mut Window, f: &mut dyn FnMut(&mut Self)) -> usize {
        self.batch_depth += 1;
        f(self);
        self.batch_depth -= 1;
        if self.batch_depth == 0 {
            self.flush(window)
        } else {
            0
        }
    }

    pub fn drain_tx(&mut self) -> usize {
        {
            let mut q = self.tx_queue.borrow_mut();
            if q.is_empty() {
                return 0;
            }
            std::mem::swap(&mut self.tx_scratch, &mut *q);
        }
        let mut ops = std::mem::take(&mut self.tx_scratch);
        let count = ops.len();
        for op in ops.drain(..) {
            match op {
                QueuedOp::Bool(id, v) => {
                    self.write_by_id(id, v);
                }
                QueuedOp::U8(id, v) => {
                    self.write_by_id(id, v);
                }
                QueuedOp::U32(id, v) => {
                    self.write_by_id(id, v);
                }
                QueuedOp::Usize(id, v) => {
                    self.write_by_id(id, v);
                }
                QueuedOp::OptUsize(id, v) => {
                    self.write_by_id(id, v);
                }
                QueuedOp::F32(id, v) => {
                    self.write_by_id(id, v);
                }
                QueuedOp::F64(id, v) => {
                    self.write_by_id(id, v);
                }
                QueuedOp::Smol(id, v) => {
                    self.write_by_id(id, v);
                }
                QueuedOp::Boxed(f) => f(self),
            }
        }
        self.tx_scratch = ops;
        count
    }

    #[inline]
    fn write_by_id<T: PartialEq + 'static>(&mut self, id: SignalId, value: T) -> bool {
        self.write(
            Signal {
                id,
                marker: PhantomData,
            },
            value,
        )
    }

    pub fn flush(&mut self, window: &mut Window) -> usize {
        if self.batch_depth > 0 {
            return 0;
        }
        let mut executed = 0usize;
        for _ in 0..MAX_FLUSH_PASSES {
            self.drain_tx();
            if self.dirty_queue.is_empty() {
                break;
            }
            std::mem::swap(&mut self.flush_scratch, &mut self.dirty_queue);
            let mut batch = std::mem::take(&mut self.flush_scratch);
            for (ei, eg) in batch.drain(..) {
                let is_dirty = self
                    .effects
                    .get_mut(ei, eg)
                    .is_some_and(|e| std::mem::replace(&mut e.dirty, false));
                if is_dirty {
                    self.run_effect(ei, eg, window);
                    executed += 1;
                }
            }
            self.flush_scratch = batch;
        }
        executed
    }

    #[inline]
    fn notify_subscribers(&mut self, mut cur: u32) {
        while cur != NONE {
            let link = self.links[cur as usize];
            if let Some(eff) = self.effects.get_mut(link.effect, link.effect_gen)
                && !eff.dirty
            {
                eff.dirty = true;
                self.dirty_queue.push((link.effect, link.effect_gen));
            }
            cur = link.next_sub;
        }
    }

    fn run_effect(&mut self, ei: u32, eg: u32, window: &mut Window) {
        let Some(mut cb) = self.effects.get_mut(ei, eg).and_then(|e| {
            let cb = e.callback.take()?;
            e.dep_cursor = e.dep_head;
            Some(cb)
        }) else {
            return;
        };
        self.track_epoch = self.track_epoch.wrapping_add(1).max(1);
        let epoch = self.track_epoch;
        self.tracking_stack.push((ei, eg, epoch));
        cb(self, window);
        self.tracking_stack.pop();
        if let Some(tail_start) = self.effects.get_mut(ei, eg).map(|e| {
            e.callback = Some(cb);
            std::mem::replace(&mut e.dep_cursor, NONE)
        }) && tail_start != NONE
        {
            self.prune_dep_tail(ei, eg, tail_start);
        }
    }

    #[inline]
    fn track_read(&mut self, sig_id: SignalId) {
        let &(ei, eg, epoch) = self.tracking_stack.last().expect("tracking active");
        let Some(sig) = self.signals.get(sig_id.index, sig_id.generation) else {
            return;
        };
        if sig.last_track_epoch == epoch {
            return;
        }
        let Some(cursor) = self.effects.get(ei, eg).map(|e| e.dep_cursor) else {
            return;
        };
        if cursor != NONE {
            let l = self.links[cursor as usize];
            if l.signal == sig_id.index && l.signal_gen == sig_id.generation {
                self.signals
                    .get_mut(sig_id.index, sig_id.generation)
                    .expect("live signal")
                    .last_track_epoch = epoch;
                self.effects
                    .get_mut(ei, eg)
                    .expect("live effect")
                    .dep_cursor = l.next_dep;
                return;
            }
        }
        self.track_read_slow(ei, eg, epoch, cursor, sig_id);
    }

    #[cold]
    fn track_read_slow(&mut self, ei: u32, eg: u32, epoch: u64, cursor: u32, sig_id: SignalId) {
        if self.tracking_stack.len() > 1 {
            let mut cur = self.effects.get(ei, eg).expect("live effect").dep_head;
            while cur != cursor && cur != NONE {
                let l = self.links[cur as usize];
                if l.signal == sig_id.index && l.signal_gen == sig_id.generation {
                    self.signals
                        .get_mut(sig_id.index, sig_id.generation)
                        .expect("live signal")
                        .last_track_epoch = epoch;
                    return;
                }
                cur = l.next_dep;
            }
        }
        let idx = self.alloc_link();
        let old_sub_head = {
            let s = self
                .signals
                .get_mut(sig_id.index, sig_id.generation)
                .expect("live signal");
            s.last_track_epoch = epoch;
            std::mem::replace(&mut s.sub_head, idx)
        };
        if old_sub_head != NONE {
            self.links[old_sub_head as usize].prev_sub = idx;
        }
        let (prev_dep, next_dep) = if cursor != NONE {
            let prev = self.links[cursor as usize].prev_dep;
            self.links[cursor as usize].prev_dep = idx;
            if prev != NONE {
                self.links[prev as usize].next_dep = idx;
            } else {
                self.effects.get_mut(ei, eg).expect("live effect").dep_head = idx;
            }
            (prev, cursor)
        } else {
            let e = self.effects.get_mut(ei, eg).expect("live effect");
            let prev = e.dep_tail;
            if prev == NONE {
                e.dep_head = idx;
            }
            e.dep_tail = idx;
            if prev != NONE {
                self.links[prev as usize].next_dep = idx;
            }
            (prev, NONE)
        };
        self.links[idx as usize] = DepLink {
            signal: sig_id.index,
            signal_gen: sig_id.generation,
            effect: ei,
            effect_gen: eg,
            prev_sub: NONE,
            next_sub: old_sub_head,
            prev_dep,
            next_dep,
        };
    }

    fn prune_dep_tail(&mut self, ei: u32, eg: u32, tail_start: u32) {
        let prev = self.links[tail_start as usize].prev_dep;
        if prev != NONE {
            self.links[prev as usize].next_dep = NONE;
        } else {
            self.effects.get_mut(ei, eg).expect("live effect").dep_head = NONE;
        }
        self.effects.get_mut(ei, eg).expect("live effect").dep_tail = prev;
        let mut cur = tail_start;
        while cur != NONE {
            let next = self.links[cur as usize].next_dep;
            self.unlink_edge_from_signal(cur);
            self.free_link(cur);
            cur = next;
        }
    }

    fn unlink_edge_from_signal(&mut self, idx: u32) {
        let l = self.links[idx as usize];
        if l.prev_sub != NONE {
            self.links[l.prev_sub as usize].next_sub = l.next_sub;
        } else {
            self.signals
                .get_mut(l.signal, l.signal_gen)
                .expect("live signal")
                .sub_head = l.next_sub;
        }
        if l.next_sub != NONE {
            self.links[l.next_sub as usize].prev_sub = l.prev_sub;
        }
    }

    fn unlink_edge_from_effect(&mut self, idx: u32) {
        let l = self.links[idx as usize];
        let e = self
            .effects
            .get_mut(l.effect, l.effect_gen)
            .expect("live effect");
        if e.dep_cursor == idx {
            e.dep_cursor = l.next_dep;
        }
        if l.prev_dep == NONE {
            e.dep_head = l.next_dep;
        }
        if l.next_dep == NONE {
            e.dep_tail = l.prev_dep;
        }
        if l.prev_dep != NONE {
            self.links[l.prev_dep as usize].next_dep = l.next_dep;
        }
        if l.next_dep != NONE {
            self.links[l.next_dep as usize].prev_dep = l.prev_dep;
        }
    }

    #[inline]
    fn alloc_link(&mut self) -> u32 {
        if let Some(idx) = self.link_free.pop() {
            idx
        } else {
            let idx = self.links.len() as u32;
            self.links.push(DepLink::EMPTY);
            idx
        }
    }

    #[inline]
    fn free_link(&mut self, idx: u32) {
        self.links[idx as usize] = DepLink::EMPTY;
        self.link_free.push(idx);
    }
}
