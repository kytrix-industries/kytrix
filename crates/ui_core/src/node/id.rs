use std::{fmt, num::NonZeroU64};

use taffy::NodeId as TaffyNodeId;

use crate::window::WindowId;

const INDEX_BITS: u32 = 28;
const GENERATION_BITS: u32 = 24;
const SCOPE_BITS: u32 = 12;
const INDEX_MASK: u64 = (1 << INDEX_BITS) - 1;
const GENERATION_MASK: u64 = (1 << GENERATION_BITS) - 1;
const SCOPE_MASK: u64 = (1 << SCOPE_BITS) - 1;
const GENERATION_SHIFT: u32 = INDEX_BITS;
const SCOPE_SHIFT: u32 = INDEX_BITS + GENERATION_BITS;
const UNBOUND_SCOPE: u32 = 0;

const MAX_INDEX: u32 = INDEX_MASK as u32;
const MAX_GENERATION: u32 = GENERATION_MASK as u32;

pub(crate) const MAX_WINDOW_TAG: u32 = SCOPE_MASK as u32;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(NonZeroU64);

impl NodeId {
    const fn pack(index: u32, generation: u32, scope: u32) -> Self {
        assert!(index <= MAX_INDEX, "NodeId 下标超出 28 位空间");
        assert!(generation != 0, "NodeId 代际 0 是非法编码");
        assert!(generation <= MAX_GENERATION, "NodeId 代际超出 24 位空间");
        assert!(scope <= MAX_WINDOW_TAG, "NodeId 窗口 tag 超出 12 位空间");
        let packed = index as u64
            | ((generation as u64) << GENERATION_SHIFT)
            | ((scope as u64) << SCOPE_SHIFT);
        match NonZeroU64::new(packed) {
            Some(packed) => Self(packed),
            None => panic!("NodeId 编码不得为 0"),
        }
    }

    #[must_use]
    pub const fn index(self) -> u32 {
        (self.0.get() & INDEX_MASK) as u32
    }

    #[must_use]
    pub const fn generation(self) -> u32 {
        ((self.0.get() >> GENERATION_SHIFT) & GENERATION_MASK) as u32
    }

    #[must_use]
    pub fn window(self) -> Option<WindowId> {
        (self.window_tag() != UNBOUND_SCOPE).then(|| WindowId::from_raw(self.window_tag()))
    }

    #[must_use]
    pub const fn window_tag(self) -> u32 {
        (self.0.get() >> SCOPE_SHIFT) as u32
    }

    #[must_use]
    pub const fn to_bits(self) -> u64 {
        self.0.get()
    }

    #[must_use]
    #[cfg(test)]
    pub(crate) const fn from_bits(bits: u64) -> Option<Self> {
        match NonZeroU64::new(bits) {
            Some(packed) if (packed.get() & (GENERATION_MASK << GENERATION_SHIFT)) != 0 => {
                Some(Self(packed))
            }
            _ => None,
        }
    }

    pub(crate) const fn with_window_tag(self, scope: u32) -> Self {
        Self::pack(self.index(), self.generation(), scope)
    }

    #[cfg(test)]
    pub(crate) const fn for_test(index: u32, generation: u32) -> Self {
        Self::pack(index, generation, UNBOUND_SCOPE)
    }
}

impl fmt::Debug for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.window_tag() == UNBOUND_SCOPE {
            write!(f, "NodeId(n{}.{})", self.index(), self.generation())
        } else {
            write!(
                f,
                "NodeId(w{}.n{}.{})",
                self.window_tag(),
                self.index(),
                self.generation()
            )
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeSlot(u32);

impl NodeSlot {
    pub(crate) const NONE: Self = Self(u32::MAX);

    pub(crate) const fn from_index(index: u32) -> Self {
        Self(index)
    }

    pub(crate) const fn index(self) -> u32 {
        self.0
    }

    pub(crate) const fn is_none(self) -> bool {
        self.0 == u32::MAX
    }

    pub(crate) const fn to_bits(self) -> u32 {
        self.0
    }

    pub(crate) const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }
}

impl From<NodeId> for NodeSlot {
    fn from(node: NodeId) -> Self {
        Self::from_index(node.index())
    }
}

impl From<NodeSlot> for TaffyNodeId {
    fn from(slot: NodeSlot) -> Self {
        Self::new(u64::from(slot.0))
    }
}

impl From<TaffyNodeId> for NodeSlot {
    fn from(node: TaffyNodeId) -> Self {
        Self(u32::try_from(u64::from(node)).expect("taffy 节点键必须由 NodeSlot 签发"))
    }
}

pub(crate) trait ArenaKey: Copy {
    fn from_parts(index: u32, generation: u32) -> Self;
    fn parts(self) -> (u32, u32);

    fn scope(self) -> u32 {
        let _ = self;
        UNBOUND_SCOPE
    }

    fn with_scope(self, scope: u32) -> Self {
        let _ = scope;
        self
    }

    fn max_generation() -> u32 {
        u32::MAX
    }
}

impl ArenaKey for NodeId {
    fn from_parts(index: u32, generation: u32) -> Self {
        Self::pack(index, generation, UNBOUND_SCOPE)
    }

    fn parts(self) -> (u32, u32) {
        (self.index(), self.generation())
    }

    fn scope(self) -> u32 {
        self.window_tag()
    }

    fn with_scope(self, scope: u32) -> Self {
        self.with_window_tag(scope)
    }

    fn max_generation() -> u32 {
        MAX_GENERATION
    }
}

pub(crate) fn next_generation(generation: u32, limit: u32) -> Option<u32> {
    generation.checked_add(1).filter(|next| *next <= limit)
}

#[derive(Debug)]
pub(crate) struct Arena<T, K: ArenaKey = NodeId> {
    slots: Vec<Slot<T>>,
    free: Vec<u32>,
    retired: usize,
    scope: u32,
    _marker: std::marker::PhantomData<fn() -> K>,
}

#[derive(Debug)]
struct Slot<T> {
    generation: u32,
    value: Option<T>,
}

impl<T, K: ArenaKey> Arena<T, K> {
    pub(crate) fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            retired: 0,
            scope: UNBOUND_SCOPE,
            _marker: std::marker::PhantomData,
        }
    }

    pub(crate) fn set_scope(&mut self, scope: u32) {
        debug_assert!(
            self.slots.len() <= 1,
            "arena 的作用域只能在铸造句柄之前绑定"
        );
        self.scope = scope;
    }

    fn accept(&self, key: K) -> bool {
        let scope = key.scope();
        scope == UNBOUND_SCOPE || scope == self.scope
    }

    pub(crate) fn insert_with(&mut self, make: impl FnOnce(K) -> T) -> K {
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            debug_assert!(slot.value.is_none(), "free list 指向了存活槽位");
            let key = K::from_parts(index, slot.generation).with_scope(self.scope);
            slot.value = Some(make(key));
            key
        } else {
            let index = u32::try_from(self.slots.len()).expect("arena 槽位溢出 u32");
            let key = K::from_parts(index, 1).with_scope(self.scope);
            self.slots.push(Slot {
                generation: 1,
                value: Some(make(key)),
            });
            key
        }
    }

    pub(crate) fn remove(&mut self, key: K) -> Option<T> {
        if !self.accept(key) {
            return None;
        }
        let (index, generation) = key.parts();
        let slot = self.slots.get_mut(index as usize)?;
        if slot.generation != generation {
            return None;
        }
        let value = slot.value.take()?;
        match next_generation(slot.generation, K::max_generation()) {
            Some(next) => {
                slot.generation = next;
                self.free.push(index);
            }
            None => {
                slot.generation = 0;
                self.retired += 1;
            }
        }
        Some(value)
    }

    pub(crate) fn get(&self, key: K) -> Option<&T> {
        if !self.accept(key) {
            return None;
        }
        let (index, generation) = key.parts();
        let slot = self.slots.get(index as usize)?;
        if slot.generation != generation {
            return None;
        }
        slot.value.as_ref()
    }

    pub(crate) fn get_mut(&mut self, key: K) -> Option<&mut T> {
        if !self.accept(key) {
            return None;
        }
        let (index, generation) = key.parts();
        let slot = self.slots.get_mut(index as usize)?;
        if slot.generation != generation {
            return None;
        }
        slot.value.as_mut()
    }

    pub(crate) fn key_at(&self, index: u32) -> Option<K> {
        let slot = self.slots.get(index as usize)?;
        slot.value.as_ref()?;
        Some(K::from_parts(index, slot.generation).with_scope(self.scope))
    }

    pub(crate) fn get_at(&self, index: u32) -> Option<&T> {
        self.slots.get(index as usize)?.value.as_ref()
    }

    pub(crate) fn get_at_mut(&mut self, index: u32) -> Option<&mut T> {
        self.slots.get_mut(index as usize)?.value.as_mut()
    }

    pub(crate) fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.slots.iter_mut().filter_map(|slot| slot.value.as_mut())
    }

    pub(crate) fn len(&self) -> usize {
        self.slots
            .len()
            .saturating_sub(self.free.len() + self.retired)
    }

    pub(crate) fn slots_len(&self) -> usize {
        self.slots.len()
    }

    #[cfg(test)]
    pub(crate) fn retired_slots(&self) -> usize {
        self.retired
    }

    #[cfg(test)]
    pub(crate) fn force_generation_for_test(&mut self, key: K, generation: u32) -> K {
        let (index, _) = key.parts();
        let slot = &mut self.slots[index as usize];
        slot.generation = generation;
        K::from_parts(index, generation)
    }
}

#[cfg(test)]
mod tests {
    use super::{Arena, MAX_GENERATION, MAX_INDEX, NodeId, NodeSlot, SCOPE_MASK, next_generation};

    #[test]
    fn node_slot_is_a_four_byte_arena_index() {
        assert_eq!(size_of::<NodeSlot>(), 4, "NodeSlot 是 u32 槽位下标");
        assert_eq!(NodeSlot::NONE.to_bits(), u32::MAX);
        assert!(NodeSlot::NONE.is_none());
        assert_eq!(
            NodeSlot::from(NodeId::for_test(7, 3)),
            NodeSlot::from_index(7)
        );
        assert_eq!(NodeSlot::from_index(9).to_bits(), 9);
        assert_eq!(NodeSlot::from_bits(9), NodeSlot::from_index(9));
    }

    #[test]
    fn node_slot_roundtrips_the_taffy_node_key() {
        let slot = NodeSlot::from_index(42);
        let taffy: taffy::NodeId = slot.into();

        assert_eq!(u64::from(taffy), 42);
        assert_eq!(NodeSlot::from(taffy), slot);
    }

    #[test]
    fn node_id_is_packed_into_eight_bytes() {
        assert_eq!(
            size_of::<NodeId>(),
            8,
            "index 28 位 + 代际 24 位 + 窗口 tag 12 位 = 一个 u64"
        );
        assert_eq!(
            size_of::<Option<NodeId>>(),
            8,
            "NonZeroU64 的 niche ⇒ Option<NodeId> 零开销"
        );
    }

    #[test]
    fn node_id_fields_sit_at_their_bit_offsets() {
        let id = NodeId::for_test(3, 7).with_window_tag(5);

        assert_eq!(id.index(), 3);
        assert_eq!(id.generation(), 7);
        assert_eq!(id.window_tag(), 5);
        assert_eq!(id.window(), Some(crate::window::WindowId::for_test(5)));
        assert_eq!(id.to_bits(), 3 | (7 << 28) | (5 << 52));
    }

    #[test]
    fn node_id_uses_all_sixty_four_bits() {
        let widest = NodeId::for_test(MAX_INDEX, MAX_GENERATION)
            .with_window_tag(crate::node::id::MAX_WINDOW_TAG);

        assert_eq!(widest.to_bits(), u64::MAX);
        assert_eq!(
            (widest.index(), widest.generation(), widest.window_tag()),
            (MAX_INDEX, MAX_GENERATION, crate::node::id::MAX_WINDOW_TAG)
        );
        assert_eq!(NodeId::from_bits(u64::MAX), Some(widest));
    }

    #[test]
    fn node_id_from_bits_rejects_the_zero_generation_encoding() {
        let id = NodeId::for_test(3, 7).with_window_tag(11);

        assert_eq!(NodeId::from_bits(id.to_bits()), Some(id));
        assert_eq!(
            NodeId::from_bits(id.to_bits()).map(NodeId::to_bits),
            Some(id.to_bits())
        );
        assert_eq!(NodeId::from_bits(0), None);
        assert_eq!(NodeId::from_bits(1), None, "代际 0 的编码非法");
        assert_eq!(NodeId::from_bits(MAX_INDEX.into()), None, "只有下标位非零");
        assert_eq!(
            NodeId::from_bits(u64::MAX << 52),
            None,
            "只有窗口 tag 位非零"
        );
    }

    #[test]
    fn node_id_window_tag_fills_the_window_handle_space() {
        assert_eq!(
            u64::from(crate::node::id::MAX_WINDOW_TAG),
            SCOPE_MASK,
            "12 位窗口 tag 必须正好是 WindowId 的上限"
        );
        assert_eq!(
            crate::window::MAX_WINDOW_ID,
            crate::node::id::MAX_WINDOW_TAG
        );
    }

    #[test]
    #[should_panic(expected = "下标超出 28 位")]
    fn node_id_rejects_an_index_beyond_its_bits() {
        let _ = NodeId::for_test(MAX_INDEX + 1, 1);
    }

    #[test]
    #[should_panic(expected = "代际 0")]
    fn node_id_rejects_a_zero_generation() {
        let _ = NodeId::for_test(1, 0);
    }

    #[test]
    #[should_panic(expected = "代际超出 24 位")]
    fn node_id_rejects_a_generation_beyond_its_bits() {
        let _ = NodeId::for_test(1, MAX_GENERATION + 1);
    }

    #[test]
    #[should_panic(expected = "窗口 tag 超出 12 位")]
    fn node_id_rejects_a_window_tag_beyond_its_bits() {
        let _ = NodeId::for_test(1, 1).with_window_tag(crate::node::id::MAX_WINDOW_TAG + 1);
    }

    #[test]
    fn node_id_debug_names_the_window_scope_only_when_bound() {
        assert_eq!(format!("{:?}", NodeId::for_test(3, 7)), "NodeId(n3.7)");
        assert_eq!(
            format!("{:?}", NodeId::for_test(3, 7).with_window_tag(5)),
            "NodeId(w5.n3.7)"
        );
    }

    #[test]
    fn arena_insert_mints_generation_one() {
        let mut arena: Arena<u32, NodeId> = Arena::new();
        let first = arena.insert_with(|_| 10);
        let second = arena.insert_with(|_| 20);

        assert_eq!(first.index(), 0);
        assert_eq!(second.index(), 1);
        assert_eq!((first.generation(), second.generation()), (1, 1));
        assert_eq!(arena.len(), 2);
    }

    #[test]
    fn arena_get_rejects_stale_after_remove() {
        let mut arena: Arena<u32, NodeId> = Arena::new();
        let id = arena.insert_with(|_| 7);

        assert_eq!(arena.remove(id), Some(7));
        assert_eq!(arena.get(id), None);
        assert_eq!(arena.get_mut(id), None);
        assert_eq!(arena.remove(id), None, "重复释放必须幂等");
        assert_eq!(arena.len(), 0);
    }

    #[test]
    fn arena_reuses_index_with_bumped_generation() {
        let mut arena: Arena<u32, NodeId> = Arena::new();
        let old = arena.insert_with(|_| 1);
        arena.remove(old);
        let new = arena.insert_with(|_| 2);

        assert_eq!(new.index(), old.index(), "index 必须复用");
        assert_eq!(new.generation(), old.generation() + 1);
        assert_eq!(arena.get(old), None, "复用后旧句柄必须失效");
        assert_eq!(arena.get(new), Some(&2));
    }

    #[test]
    fn arena_generation_exhaustion_retires_instead_of_wrapping() {
        assert_eq!(next_generation(1, MAX_GENERATION), Some(2));
        assert_eq!(
            next_generation(MAX_GENERATION - 1, MAX_GENERATION),
            Some(MAX_GENERATION)
        );
        assert_eq!(
            next_generation(MAX_GENERATION, MAX_GENERATION),
            None,
            "NodeId 的 24 位代际空间用尽"
        );
        assert_eq!(
            next_generation(u32::MAX, u32::MAX),
            None,
            "32 位句柄空间用尽"
        );
    }

    #[test]
    fn retired_slot_never_revives_a_stale_handle() {
        let mut arena: Arena<u32, NodeId> = Arena::new();
        let first = arena.insert_with(|_| 1);
        let almost = arena.force_generation_for_test(first, MAX_GENERATION);

        assert_eq!(arena.remove(almost), Some(1));
        assert_eq!(arena.get(almost), None, "刚释放的句柄必须失效");
        assert_eq!(arena.retired_slots(), 1, "用尽的槽位必须退休");
        assert_eq!(arena.len(), 0);

        for value in 2..=5 {
            let next = arena.insert_with(|_| value);
            assert_ne!(next.index(), first.index(), "退休槽位不得被复用");
        }
        assert_eq!(arena.get(first), None, "旧代际的句柄不得复活");
    }

    #[test]
    fn arena_key_at_roundtrips_live_slots_only() {
        let mut arena: Arena<u32, NodeId> = Arena::new();
        let first = arena.insert_with(|_| 1);
        let second = arena.insert_with(|_| 2);

        assert_eq!(arena.key_at(first.index()), Some(first));
        assert_eq!(arena.key_at(second.index()), Some(second));
        assert_eq!(arena.key_at(9), None, "越界槽位没有键");

        arena.remove(first);
        assert_eq!(arena.key_at(first.index()), None, "释放后的槽位没有键");
    }

    #[test]
    fn arena_get_at_reads_live_slots_only() {
        let mut arena: Arena<u32, NodeId> = Arena::new();
        let first = arena.insert_with(|_| 1);

        assert_eq!(arena.get_at(first.index()), Some(&1));
        assert_eq!(arena.get_at(9), None);

        arena.remove(first);
        assert_eq!(arena.get_at(first.index()), None, "释放后的槽位没有值");
        assert_eq!(arena.get_at_mut(first.index()), None);
    }

    #[test]
    fn arena_values_mut_covers_only_live() {
        let mut arena: Arena<u32, NodeId> = Arena::new();
        let a = arena.insert_with(|_| 1);
        let b = arena.insert_with(|_| 2);
        let c = arena.insert_with(|_| 3);
        arena.remove(b);

        let live: Vec<u32> = arena.values_mut().map(|value| *value).collect();
        assert_eq!(live, vec![1, 3]);
        assert_eq!(arena.len(), 2);
        assert!(arena.get(a).is_some() && arena.get(c).is_some());
    }
}
