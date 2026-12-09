#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId {
    index: u32,
    generation: u32,
}

impl WindowId {
    pub(crate) const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    pub const fn index(self) -> u32 {
        self.index
    }

    pub const fn generation(self) -> u32 {
        self.generation
    }

    pub const fn to_bits(self) -> u64 {
        ((self.generation as u64) << 32) | (self.index as u64)
    }

    pub const fn tag(self) -> u16 {
        ((self.index ^ (self.generation.wrapping_mul(2654435761))) & 0xFFFF) as u16
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId {
    index: u32,
    generation: u32,
    window_tag: u16,
}

impl NodeId {
    pub(crate) const fn new(index: u32, generation: u32, window_tag: u16) -> Self {
        Self {
            index,
            generation,
            window_tag,
        }
    }

    pub const fn index(self) -> u32 {
        self.index
    }

    pub const fn generation(self) -> u32 {
        self.generation
    }

    pub const fn window_tag(self) -> u16 {
        self.window_tag
    }

    pub const fn to_bits(self) -> u64 {
        ((self.generation as u64) << 32) | (self.index as u64)
    }

    pub(crate) const fn to_taffy(self) -> taffy::NodeId {
        taffy::NodeId::new(self.index as u64)
    }
}
