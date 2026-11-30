use crate::node::id::NodeSlot;

const MIN_CAPACITY: u32 = 4;
const COMPACTION_THRESHOLD_SLOTS: usize = 4096;
const COMPACTION_DEAD_RATIO: usize = 4;
const UNALLOCATED: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChildRange {
    start: u32,
    len: u32,
}

impl ChildRange {
    pub(crate) fn len(self) -> usize {
        self.len as usize
    }
}

impl Default for ChildRange {
    fn default() -> Self {
        Self {
            start: UNALLOCATED,
            len: 0,
        }
    }
}

pub(crate) struct ChildrenArena {
    slots: Vec<NodeSlot>,
    dead_slots: usize,
    #[cfg(test)]
    relocations: usize,
}

impl ChildrenArena {
    pub(crate) fn new() -> Self {
        Self {
            slots: Vec::new(),
            dead_slots: 0,
            #[cfg(test)]
            relocations: 0,
        }
    }

    pub(crate) fn slice(&self, range: ChildRange) -> &[NodeSlot] {
        if range.len == 0 {
            return &[];
        }
        let start = range.start as usize;
        &self.slots[start..start + range.len()]
    }

    pub(crate) fn push(&mut self, range: &mut ChildRange, child: NodeSlot) {
        if range.len == self.capacity(*range) {
            let capacity = growth_capacity(range.len, 1);
            self.relocate(range, capacity, child);
        }
        let index = (range.start + range.len) as usize;
        self.slots[index] = child;
        range.len += 1;
    }

    pub(crate) fn insert(&mut self, range: &mut ChildRange, index: usize, child: NodeSlot) {
        if range.len == self.capacity(*range) {
            let capacity = growth_capacity(range.len, 1);
            self.relocate(range, capacity, child);
        }
        let position = (range.start as usize) + index;
        let end = (range.start + range.len) as usize;
        self.slots.copy_within(position..end, position + 1);
        self.slots[position] = child;
        range.len += 1;
    }

    pub(crate) fn remove(&mut self, range: &mut ChildRange, child: NodeSlot) -> bool {
        if range.len == 0 {
            return false;
        }
        let start = range.start as usize;
        let end = start + range.len();
        let Some(index) = self.slots[start..end]
            .iter()
            .position(|existing| *existing == child)
        else {
            return false;
        };
        self.slots
            .copy_within(start + index + 1..end, start + index);
        range.len -= 1;
        true
    }

    pub(crate) fn replace(&mut self, range: &mut ChildRange, items: &[NodeSlot]) {
        let Some(first) = items.first().copied() else {
            self.release(range);
            return;
        };
        if items.len() as u32 > self.capacity(*range) {
            let capacity = growth_capacity(range.len, items.len());
            self.relocate(range, capacity, first);
        }
        let start = range.start as usize;
        self.slots[start..start + items.len()].copy_from_slice(items);
        range.len = items.len() as u32;
    }

    pub(crate) fn release(&mut self, range: &mut ChildRange) {
        if range.start != UNALLOCATED {
            let start = range.start as usize;
            self.dead_slots += self.capacity(*range) as usize;
            self.slots[start - 1] = NodeSlot::from_bits(0);
        }
        *range = ChildRange::default();
    }

    pub(crate) fn needs_compaction(&self) -> bool {
        self.dead_slots > COMPACTION_THRESHOLD_SLOTS
            && self.dead_slots * COMPACTION_DEAD_RATIO > self.slots.len()
    }

    pub(crate) fn compact<'a>(&mut self, ranges: impl Iterator<Item = &'a mut ChildRange>) {
        let mut slots: Vec<NodeSlot> = Vec::with_capacity(self.slots.len());
        for range in ranges {
            if range.len == 0 {
                *range = ChildRange::default();
                continue;
            }
            let start = u32::try_from(slots.len() + 1).expect("children arena 槽位溢出 u32");
            let old_start = range.start as usize;
            slots.push(NodeSlot::from_bits(range.len));
            slots.extend_from_slice(&self.slots[old_start..old_start + range.len()]);
            range.start = start;
        }
        self.slots = slots;
        self.dead_slots = 0;
    }

    fn capacity(&self, range: ChildRange) -> u32 {
        if range.start == UNALLOCATED {
            return 0;
        }
        self.slots[range.start as usize - 1].to_bits()
    }

    fn allocate(&mut self, capacity: u32, fill: NodeSlot) -> u32 {
        let start = u32::try_from(self.slots.len() + 1).expect("children arena 槽位溢出 u32");
        self.slots.push(NodeSlot::from_bits(capacity));
        self.slots.resize((start + capacity) as usize, fill);
        start
    }

    fn relocate(&mut self, range: &mut ChildRange, capacity: u32, fill: NodeSlot) {
        if range.start == UNALLOCATED {
            range.start = self.allocate(capacity, fill);
            return;
        }
        let old_cap = self.capacity(*range) as usize;
        let old_start = range.start as usize;
        if old_start + old_cap == self.slots.len() {
            self.slots.resize(old_start + capacity as usize, fill);
            self.slots[old_start - 1] = NodeSlot::from_bits(capacity);
            return;
        }
        let start = self.allocate(capacity, fill);
        if range.len > 0 {
            self.slots
                .copy_within(old_start..old_start + range.len as usize, start as usize);
        }
        self.dead_slots += old_cap;
        self.slots[old_start - 1] = NodeSlot::from_bits(0);
        #[cfg(test)]
        {
            if range.len > 0 {
                self.relocations += 1;
            }
        }
        range.start = start;
    }

    #[cfg(test)]
    pub(crate) fn arena_stats(&self) -> (usize, usize, usize) {
        (self.slots.len(), self.dead_slots, self.relocations)
    }
}

fn growth_capacity(current_len: u32, required: usize) -> u32 {
    let required = u32::try_from(required).expect("children arena 段长溢出 u32");
    let doubled = current_len.saturating_mul(2);
    let needed = doubled.max(required);
    needed.max(MIN_CAPACITY)
}
