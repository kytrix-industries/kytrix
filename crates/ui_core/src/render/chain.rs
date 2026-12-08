use std::sync::Arc;

use smallvec::SmallVec;

#[cfg(test)]
use crate::render::motion::ColorChannel;
use crate::{
    math::{DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, PhysicalPx, Vec2, px},
    render::layer::LayerTarget,
};

pub(crate) const MAX_CHAIN_DEPTH: u8 = 16;

pub(crate) const MAX_CLIP_DEPTH: u8 = 8;

pub(crate) const CLIP_FLAG_ROUNDED: u8 = 1 << 0;

pub(crate) const EFFECT_FLAG_HAS_CANVAS: u8 = 1 << 0;

pub(crate) const EFFECT_FLAG_LAYER_PASS: u8 = 1 << 1;

pub(crate) const EFFECT_FLAG_PALETTE_SUBTREE: u8 = 1 << 2;

const NONE: u32 = u32::MAX;

macro_rules! chain_id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub(crate) struct $name {
            index: u32,
            generation: u32,
        }

        impl $name {
            pub(crate) const NONE: Self = Self {
                index: NONE,
                generation: 0,
            };

            pub(crate) const fn new(index: u32, generation: u32) -> Self {
                Self { index, generation }
            }

            pub(crate) const fn index(self) -> u32 {
                self.index
            }

            pub(crate) const fn generation(self) -> u32 {
                self.generation
            }

            pub(crate) const fn is_none(self) -> bool {
                self.index == NONE
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::NONE
            }
        }
    };
}

chain_id!(TransformId);
chain_id!(ClipId);
chain_id!(ScrollId);
chain_id!(EffectId);

pub(crate) use crate::paint::scene::ChainId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Chain {
    pub transform: TransformId,
    pub clip: ClipId,
    pub effect: EffectId,
    pub scroll: ScrollId,
}

impl Chain {
    pub(crate) const IDENTITY: Self = Self {
        transform: TransformId::NONE,
        clip: ClipId::NONE,
        effect: EffectId::NONE,
        scroll: ScrollId::NONE,
    };

    pub(crate) const fn is_identity(self) -> bool {
        self.transform.is_none()
            && self.clip.is_none()
            && self.effect.is_none()
            && self.scroll.is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Channel {
    Linear,
    Layer,
}

impl Channel {
    pub(crate) const fn is_layer(self) -> bool {
        matches!(self, Self::Layer)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EffectNode {
    pub parent: EffectId,
    pub alpha_local: f32,
    pub channel: Channel,
    pub flags: u8,
    pub content_bounds_local: LogicalRect,
    pub target: LayerTarget,
    pub content_epoch: u32,
    pub structure_epoch: u32,
    pub op_count: u16,
    pub subtree_op_count: u16,
}

impl EffectNode {
    pub(crate) fn new(parent: EffectId, alpha_local: f32, flags: u8) -> Self {
        Self {
            parent,
            alpha_local,
            channel: Channel::Linear,
            flags,
            content_bounds_local: LogicalRect::default(),
            target: LayerTarget::NONE,
            content_epoch: 0,
            structure_epoch: 0,
            op_count: 0,
            subtree_op_count: 0,
        }
    }

    #[cfg(test)]
    pub(crate) const fn has_canvas(self) -> bool {
        self.flags & EFFECT_FLAG_HAS_CANVAS != 0
    }

    pub(crate) const fn layer_pass(self) -> bool {
        self.flags & EFFECT_FLAG_LAYER_PASS != 0
    }

    pub(crate) const fn palette_subtree(self) -> bool {
        self.flags & EFFECT_FLAG_PALETTE_SUBTREE != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EffectAlpha {
    pub local: f32,
    pub linear_up: f32,
    pub channel: Channel,
}

impl EffectAlpha {
    pub(crate) const IDENTITY: Self = Self {
        local: 1.0,
        linear_up: 1.0,
        channel: Channel::Linear,
    };

    pub(crate) const fn content(self) -> f32 {
        if self.channel.is_layer() {
            1.0
        } else {
            self.local * self.linear_up
        }
    }

    pub(crate) const fn composite(self) -> f32 {
        self.local * self.linear_up
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TransformNode {
    pub parent: TransformId,
    pub translate: LogicalPoint,
    pub scale: Vec2,
    pub base: LogicalPoint,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TransformRotation {
    pub angle: f32,
    pub pivot: LogicalPoint,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ClipNode {
    pub parent: ClipId,
    pub rect: LogicalRect,
    pub corner_radius: [f32; 4],
    pub flags: u8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollSlot {
    pub offset: LogicalPoint,
    pub viewport: DeviceRect,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ChainOwn {
    pub transform: Option<TransformNode>,
    pub clip: Option<ClipNode>,
    pub clear_clip: bool,
    pub effect: Option<EffectId>,
    pub scroll: Option<ScrollSlot>,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct ClipItem {
    pub rect: [f32; 4],
    pub corner_radius: [f32; 4],
    pub meta: [u32; 4],
}

impl ClipItem {
    pub(crate) const UNBOUNDED: Self = Self {
        rect: [f32::MIN, f32::MIN, f32::MAX, f32::MAX],
        corner_radius: [0.0; 4],
        meta: [0; 4],
    };

    const BOUNDED: u32 = 1;

    pub(crate) const fn is_unbounded(self) -> bool {
        self.meta[0] == 0
    }

    #[cfg(test)]
    pub(crate) const fn is_empty(self) -> bool {
        self.rect[2] <= 0.0 || self.rect[3] <= 0.0
    }

    pub(crate) const fn kind(self) -> u8 {
        self.meta[1] as u8
    }
}

const PALETTE_SLOT_ENTRIES: usize = 8;

const PALETTE_IDENTITY: [[f32; 4]; PALETTE_SLOT_ENTRIES] = [
    [0.0, 0.0, 1.0, 1.0],
    [1.0, 0.0, 0.0, 0.0],
    [1.0, 1.0, 1.0, 1.0],
    [0.0, 0.0, 0.0, 0.0],
    [1.0, 1.0, 1.0, 1.0],
    [0.0, 0.0, 0.0, 0.0],
    [1.0, 1.0, 1.0, 1.0],
    [0.0, 0.0, 0.0, 0.0],
];

pub(crate) const COLOR_SLOT_RETIRE_EPOCHS: u32 = 3;

#[derive(Clone, Debug)]
pub(crate) struct Palettes {
    transforms: Arc<[[f32; 2]]>,
    device_transforms: Arc<[[f32; 4]]>,
    clips: Arc<[ClipItem]>,
    clip_nodes: Arc<[ClipNode]>,
    clip_generations: Arc<[u32]>,
    chains: Arc<[Chain]>,
    chain_generations: Arc<[u32]>,
    effects: Arc<[EffectAlpha]>,
    alpha: Arc<[f32]>,
    layers: Arc<[u32]>,
    epoch: u32,
    transform_epoch: u32,
}

impl Default for Palettes {
    fn default() -> Self {
        Self {
            transforms: Arc::from([]),
            device_transforms: Arc::from(PALETTE_IDENTITY),
            clips: Arc::from([]),
            clip_nodes: Arc::from([]),
            clip_generations: Arc::from([]),
            chains: Arc::from([]),
            chain_generations: Arc::from([]),
            effects: Arc::from([]),
            alpha: Arc::from([]),
            layers: Arc::from([]),
            epoch: 0,
            transform_epoch: 0,
        }
    }
}

impl Palettes {
    pub(crate) fn device_transforms(&self) -> &[[f32; 4]] {
        &self.device_transforms
    }

    pub(crate) fn slot_transform(&self, slot: u32) -> [f32; 4] {
        self.device_transforms
            .get(slot as usize * PALETTE_SLOT_ENTRIES)
            .copied()
            .unwrap_or([0.0, 0.0, 1.0, 1.0])
    }

    pub(crate) fn slot_rotation(&self, slot: u32) -> [f32; 4] {
        self.device_transforms
            .get(slot as usize * PALETTE_SLOT_ENTRIES + 1)
            .copied()
            .unwrap_or([1.0, 0.0, 0.0, 0.0])
    }

    #[cfg(test)]
    pub(crate) fn slot_color(&self, slot: u32, channel: ColorChannel) -> ([f32; 4], [f32; 4]) {
        let index = slot as usize * PALETTE_SLOT_ENTRIES;
        let offset = index + channel.palette_offset();
        (
            self.device_transforms
                .get(offset)
                .copied()
                .unwrap_or([1.0, 1.0, 1.0, 1.0]),
            self.device_transforms
                .get(offset + 1)
                .copied()
                .unwrap_or([0.0; 4]),
        )
    }

    pub(crate) fn slot_translate(&self, slot: u32) -> [f32; 2] {
        let [x, y, _, _] = self.slot_transform(slot);
        [x, y]
    }

    pub(crate) fn slot_translate_exact(&self, slot: u32) -> Option<[f32; 2]> {
        if slot == 0 {
            Some([0.0, 0.0])
        } else {
            self.transforms.get(slot as usize - 1).copied()
        }
    }

    pub(crate) fn slot_scale(&self, slot: u32) -> Vec2 {
        let [_, _, x, y] = self.slot_transform(slot);
        Vec2::new(x, y)
    }

    pub(crate) fn epoch(&self) -> u32 {
        self.epoch
    }

    pub(crate) fn transform_epoch(&self) -> u32 {
        self.transform_epoch
    }

    pub(crate) fn transform(&self, id: TransformId) -> [f32; 2] {
        if id.is_none() {
            return [0.0, 0.0];
        }
        self.transform_at(id.index())
    }

    pub(crate) fn transform_at(&self, index: u32) -> [f32; 2] {
        if index == NONE {
            return [0.0, 0.0];
        }
        self.transforms
            .get(index as usize)
            .copied()
            .unwrap_or([0.0, 0.0])
    }

    pub(crate) fn clip(&self, id: ClipId) -> ClipItem {
        if id.is_none() {
            return ClipItem::UNBOUNDED;
        }
        self.clips
            .get(id.index() as usize)
            .copied()
            .unwrap_or(ClipItem::UNBOUNDED)
    }

    pub(crate) fn clip_node(&self, id: ClipId) -> Option<ClipNode> {
        if id.is_none() {
            return None;
        }
        let index = id.index() as usize;
        if self.clip_generations.get(index).copied() != Some(id.generation()) {
            return None;
        }
        self.clip_nodes.get(index).copied()
    }

    pub(crate) fn transform_scale(&self, id: TransformId) -> Vec2 {
        if id.is_none() {
            return Vec2::ONE;
        }
        self.device_transforms
            .get(id.index() as usize * PALETTE_SLOT_ENTRIES + PALETTE_SLOT_ENTRIES)
            .map_or(Vec2::ONE, |transform| Vec2::new(transform[2], transform[3]))
    }

    pub(crate) fn composite_translate(&self, id: TransformId) -> [f32; 2] {
        if id.is_none() {
            return [0.0, 0.0];
        }
        self.device_transforms
            .get(id.index() as usize * PALETTE_SLOT_ENTRIES + PALETTE_SLOT_ENTRIES)
            .map_or([0.0, 0.0], |transform| [transform[0], transform[1]])
    }

    pub(crate) fn composite_transform(
        &self,
        id: TransformId,
        pivot: [f32; 2],
        shift: [f32; 2],
    ) -> [f32; 4] {
        let scale = self.transform_scale(id);
        let translate = self.composite_translate(id);
        [
            (pivot[0] - shift[0]) * (1.0 - scale.x) + translate[0],
            (pivot[1] - shift[1]) * (1.0 - scale.y) + translate[1],
            scale.x,
            scale.y,
        ]
    }

    pub(crate) fn chain(&self, id: ChainId) -> Option<Chain> {
        if id == ChainId::NONE {
            return None;
        }
        let index = id.index() as usize;
        if self.chain_generations.get(index).copied() != Some(id.generation()) {
            return None;
        }
        self.chains.get(index).copied()
    }

    #[cfg(test)]
    pub(crate) fn effect(&self, id: EffectId) -> EffectAlpha {
        if id.is_none() {
            return EffectAlpha::IDENTITY;
        }
        self.effects
            .get(id.index() as usize)
            .copied()
            .unwrap_or(EffectAlpha::IDENTITY)
    }

    #[cfg(test)]
    pub(crate) fn effects(&self) -> &[EffectAlpha] {
        &self.effects
    }

    pub(crate) fn alpha(&self, index: u32) -> f32 {
        self.alpha.get(index as usize).copied().unwrap_or(1.0)
    }

    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    pub(crate) fn alpha_table_len(&self) -> u32 {
        u32::try_from(self.effects.len())
            .unwrap_or(u32::MAX)
            .saturating_add(1)
    }

    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    pub(crate) fn alpha_table_entry(&self, index: u32) -> [f32; 4] {
        let Some(effect_index) = index.checked_sub(1) else {
            return [1.0, 1.0, 1.0, 1.0];
        };
        match self.effects.get(effect_index as usize) {
            Some(effect) => [
                self.alpha(effect_index),
                effect.content(),
                effect.local,
                effect.linear_up,
            ],
            None => [1.0, 1.0, 1.0, 1.0],
        }
    }

    #[cfg(test)]
    pub(crate) fn content_alpha(&self, index: u32) -> f32 {
        self.effects
            .get(index as usize)
            .copied()
            .unwrap_or(EffectAlpha::IDENTITY)
            .content()
    }

    pub(crate) fn layer_of(&self, index: u32) -> u32 {
        self.layers.get(index as usize).copied().unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn for_test(content_alpha: &[f32], layers: &[u32]) -> Self {
        Self {
            transforms: Arc::from(Vec::new()),
            device_transforms: Arc::from(PALETTE_IDENTITY),
            clips: Arc::from(Vec::new()),
            clip_nodes: Arc::from(Vec::new()),
            clip_generations: Arc::from(Vec::new()),
            chains: Arc::from(Vec::new()),
            chain_generations: Arc::from(Vec::new()),
            effects: content_alpha
                .iter()
                .map(|alpha| EffectAlpha {
                    local: *alpha,
                    linear_up: 1.0,
                    channel: Channel::Linear,
                })
                .collect::<Vec<_>>()
                .into(),
            alpha: Arc::from(content_alpha.to_vec()),
            layers: Arc::from(layers.to_vec()),
            epoch: 0,
            transform_epoch: 0,
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn with_epoch(&self, epoch: u32) -> Self {
        let mut next = self.clone();
        next.epoch = epoch;
        next
    }

    #[cfg(test)]
    pub(crate) fn alphas(&self) -> &[f32] {
        &self.alpha
    }

    pub(crate) fn with_translate_slots(
        &self,
        entries: &[(u32, [f32; 2])],
        epoch: u32,
    ) -> Arc<Self> {
        let mut next = self.clone();
        let mut transforms: Vec<[f32; 4]> = self.device_transforms.to_vec();
        for (slot, value) in entries {
            if let Some(entry) = transforms.get_mut(*slot as usize * PALETTE_SLOT_ENTRIES) {
                entry[0] = value[0];
                entry[1] = value[1];
            }
        }
        next.device_transforms = Arc::from(transforms);
        next.epoch = epoch;
        Arc::new(next)
    }

    pub(crate) fn with_motion(
        &self,
        evaluation: &crate::render::motion::MotionEvaluation,
        epoch: u32,
    ) -> Option<Arc<Self>> {
        if evaluation.is_empty() {
            return None;
        }
        let mut next = self.clone();
        if !evaluation.local.is_empty() || !evaluation.linear_up_factor.is_empty() {
            let mut effects: Vec<EffectAlpha> = self.effects.to_vec();
            for (index, value) in evaluation.local.iter() {
                if let Some(effect) = effects.get_mut(*index as usize) {
                    effect.local = *value;
                }
            }
            for (index, factor) in evaluation.linear_up_factor.iter() {
                if let Some(effect) = effects.get_mut(*index as usize) {
                    effect.linear_up *= factor;
                }
            }
            next.effects = Arc::from(effects);
        }
        if !evaluation.alpha_factor.is_empty() {
            let mut alpha: Vec<f32> = self.alpha.to_vec();
            for (index, factor) in evaluation.alpha_factor.iter() {
                if let Some(slot) = alpha.get_mut(*index as usize) {
                    *slot *= factor;
                }
            }
            next.alpha = Arc::from(alpha);
        }
        if !evaluation.translates.is_empty()
            || !evaluation.scales.is_empty()
            || !evaluation.rotations.is_empty()
            || !evaluation.colors.is_empty()
        {
            let mut transforms: Vec<[f32; 4]> = self.device_transforms.to_vec();
            for (slot, value) in evaluation.translates.iter() {
                if let Some(entry) = transforms.get_mut(*slot as usize * PALETTE_SLOT_ENTRIES) {
                    entry[0] = value[0];
                    entry[1] = value[1];
                }
            }
            for (slot, value) in evaluation.scales.iter() {
                if let Some(entry) = transforms.get_mut(*slot as usize * PALETTE_SLOT_ENTRIES) {
                    entry[2] = value[0];
                    entry[3] = value[1];
                }
            }
            for (slot, angle, pivot) in evaluation.rotations.iter() {
                let base = *slot as usize * PALETTE_SLOT_ENTRIES;
                let Some(affine) = transforms.get(base) else {
                    continue;
                };
                let world = [
                    affine[0] + pivot[0] * affine[2],
                    affine[1] + pivot[1] * affine[3],
                ];
                if let Some(entry) = transforms.get_mut(base + 1) {
                    *entry = [angle.cos(), angle.sin(), world[0], world[1]];
                }
            }
            for (slot, channel, mul, add) in evaluation.colors.iter() {
                let offset = *slot as usize * PALETTE_SLOT_ENTRIES + channel.palette_offset();
                if let Some(entry) = transforms.get_mut(offset) {
                    *entry = [*mul; 4];
                }
                if let Some(entry) = transforms.get_mut(offset + 1) {
                    *entry = *add;
                }
            }
            next.device_transforms = Arc::from(transforms);
        }
        next.epoch = epoch;
        Some(Arc::new(next))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PaletteUpdate {
    pub values: Arc<Palettes>,
}

pub(crate) fn translate_slot(translate: u32) -> Option<u32> {
    (translate != NONE).then(|| translate.saturating_add(1))
}

pub(crate) fn layer_alpha_slot(effect: u32) -> u32 {
    effect.saturating_add(1)
}

pub(crate) fn chunk_translate(palette: Option<&Palettes>, translate: u32) -> [f32; 2] {
    match palette {
        Some(palette) if translate != NONE => palette.slot_translate(translate.saturating_add(1)),
        _ => [0.0, 0.0],
    }
}

pub(crate) fn chunk_scale(palette: Option<&Palettes>, translate: u32) -> Vec2 {
    match palette {
        Some(palette) if translate != NONE => palette.slot_scale(translate.saturating_add(1)),
        _ => Vec2::ONE,
    }
}

fn device_transforms(
    transforms: &[[f32; 2]],
    scales: &[Vec2],
    rotations: &[[f32; 4]],
) -> Vec<[f32; 4]> {
    let mut entries: Vec<[f32; 4]> =
        Vec::with_capacity(PALETTE_SLOT_ENTRIES * (transforms.len() + 1));
    entries.extend_from_slice(&PALETTE_IDENTITY);
    entries.extend(transforms.iter().zip(scales).zip(rotations).flat_map(
        |(([x, y], scale), rotation)| {
            [
                [x.round(), y.round(), scale.x, scale.y],
                *rotation,
                [1.0, 1.0, 1.0, 1.0],
                [0.0, 0.0, 0.0, 0.0],
                [1.0, 1.0, 1.0, 1.0],
                [0.0, 0.0, 0.0, 0.0],
                [1.0, 1.0, 1.0, 1.0],
                [0.0, 0.0, 0.0, 0.0],
            ]
        },
    ));
    entries
}

#[derive(Debug)]
struct Store<T> {
    slots: Vec<Option<T>>,
    generations: Vec<u32>,
    refs: Vec<u32>,
    free: Vec<u32>,
}

impl<T: Copy> Store<T> {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            generations: Vec::new(),
            refs: Vec::new(),
            free: Vec::new(),
        }
    }

    fn alloc(&mut self, value: T, refs: u32) -> (u32, u32) {
        let index = match self.free.pop() {
            Some(index) => index,
            None => {
                self.slots.push(None);
                self.generations.push(1);
                self.refs.push(0);
                (self.slots.len() - 1) as u32
            }
        };
        let slot = index as usize;
        self.slots[slot] = Some(value);
        self.refs[slot] = refs;
        (index, self.generations[slot])
    }

    fn get(&self, index: u32, generation: u32) -> Option<&T> {
        if index == NONE {
            return None;
        }
        let slot = index as usize;
        if self.generations.get(slot).copied() != Some(generation) {
            return None;
        }
        self.slots.get(slot)?.as_ref()
    }

    fn live(&self, index: u32) -> Option<T> {
        if index == NONE {
            return None;
        }
        self.slots.get(index as usize).copied().flatten()
    }

    fn get_mut(&mut self, index: u32, generation: u32) -> Option<&mut T> {
        if index == NONE {
            return None;
        }
        let slot = index as usize;
        if self.generations.get(slot).copied() != Some(generation) {
            return None;
        }
        self.slots.get_mut(slot)?.as_mut()
    }

    fn retain(&mut self, index: u32, generation: u32) {
        if index == NONE {
            return;
        }
        let slot = index as usize;
        if self.generations.get(slot).copied() == Some(generation) {
            self.refs[slot] = self.refs[slot].saturating_add(1);
        }
    }

    fn release(&mut self, index: u32, generation: u32) -> Option<T> {
        if index == NONE {
            return None;
        }
        let slot = index as usize;
        if self.generations.get(slot).copied() != Some(generation) {
            return None;
        }
        self.refs[slot] = self.refs[slot].saturating_sub(1);
        if self.refs[slot] > 0 {
            return None;
        }
        let value = self.slots[slot].take()?;
        self.generations[slot] = self.generations[slot].wrapping_add(1).max(1);
        self.free.push(index);
        Some(value)
    }

    fn live_count(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }

    #[cfg(test)]
    fn clear(&mut self) {
        self.slots.clear();
        self.generations.clear();
        self.refs.clear();
        self.free.clear();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct TransformKey {
    parent: u32,
    translate: [u32; 2],
    scale: [u32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ClipKey {
    parent: u32,
    rect: [u32; 4],
    corner_radius: [u32; 4],
    flags: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ScrollKey {
    offset: [u32; 2],
    viewport: [i32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ChainKey {
    transform: [u32; 2],
    clip: [u32; 2],
    effect: [u32; 2],
    scroll: [u32; 2],
}

fn transform_key(node: &TransformNode) -> TransformKey {
    TransformKey {
        parent: node.parent.index(),
        translate: [
            node.translate.x.value().to_bits(),
            node.translate.y.value().to_bits(),
        ],
        scale: [node.scale.x.to_bits(), node.scale.y.to_bits()],
    }
}

fn clip_key(node: &ClipNode) -> ClipKey {
    ClipKey {
        parent: node.parent.index(),
        rect: [
            node.rect.origin.x.value().to_bits(),
            node.rect.origin.y.value().to_bits(),
            node.rect.size.width.value().to_bits(),
            node.rect.size.height.value().to_bits(),
        ],
        corner_radius: node.corner_radius.map(f32::to_bits),
        flags: node.flags,
    }
}

fn scroll_key(slot: &ScrollSlot) -> ScrollKey {
    ScrollKey {
        offset: [
            slot.offset.x.value().to_bits(),
            slot.offset.y.value().to_bits(),
        ],
        viewport: [
            slot.viewport.x0.value(),
            slot.viewport.y0.value(),
            slot.viewport.x1.value(),
            slot.viewport.y1.value(),
        ],
    }
}

fn chain_key(chain: Chain) -> ChainKey {
    ChainKey {
        transform: [chain.transform.index(), chain.transform.generation()],
        clip: [chain.clip.index(), chain.clip.generation()],
        effect: [chain.effect.index(), chain.effect.generation()],
        scroll: [chain.scroll.index(), chain.scroll.generation()],
    }
}

#[derive(Debug)]
pub(crate) struct ChainStore {
    transforms: Store<TransformNode>,
    rotations: Vec<Option<TransformRotation>>,
    clips: Store<ClipNode>,
    scrolls: Store<ScrollSlot>,
    effects: Store<EffectNode>,
    chains: Store<Chain>,
    transform_intern: ahash::HashMap<TransformKey, (u32, u32)>,
    clip_intern: ahash::HashMap<ClipKey, (u32, u32)>,
    scroll_intern: ahash::HashMap<ScrollKey, (u32, u32)>,
    chain_intern: ahash::HashMap<ChainKey, (u32, u32)>,
    palettes: Palettes,
    pending: Option<PaletteUpdate>,
    alpha_dirty: SmallVec<[u32; 8]>,
    layer_alpha: SmallVec<[u32; 4]>,
    retired_colors: SmallVec<[(u32, u32, u32); 8]>,
    epoch: u32,
    transform_epoch: u32,
    dirty: bool,
    palette_scale: f32,
}

impl Default for ChainStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ChainStore {
    pub(crate) fn new() -> Self {
        Self {
            transforms: Store::new(),
            rotations: Vec::new(),
            clips: Store::new(),
            scrolls: Store::new(),
            effects: Store::new(),
            chains: Store::new(),
            transform_intern: ahash::HashMap::default(),
            clip_intern: ahash::HashMap::default(),
            scroll_intern: ahash::HashMap::default(),
            chain_intern: ahash::HashMap::default(),
            palettes: Palettes::default(),
            pending: None,
            alpha_dirty: SmallVec::new(),
            layer_alpha: SmallVec::new(),
            retired_colors: SmallVec::new(),
            epoch: 0,
            transform_epoch: 0,
            dirty: true,
            palette_scale: 0.0,
        }
    }

    #[cfg(test)]
    pub(crate) fn retired_color_count(&self) -> usize {
        self.retired_colors.len()
    }

    pub(crate) fn alloc_color_slot(&mut self) -> (u32, u32) {
        self.purge_retired_colors();
        let node = TransformNode {
            parent: TransformId::NONE,
            translate: LogicalPoint::ZERO,
            scale: Vec2::ONE,
            base: LogicalPoint::ZERO,
        };
        let (index, generation) = self.transforms.alloc(node, 0);
        self.dirty = true;
        self.bump_transform_epoch();
        (index.saturating_add(1), generation)
    }

    pub(crate) fn release_color_slot(&mut self, slot: u32, generation: u32) {
        let Some(index) = slot.checked_sub(1) else {
            return;
        };
        self.retired_colors.push((index, generation, self.epoch));
    }

    fn purge_retired_colors(&mut self) {
        if self.retired_colors.is_empty() {
            return;
        }
        let now = self.epoch;
        let mut keep: SmallVec<[(u32, u32, u32); 8]> = SmallVec::new();
        for (index, generation, retire_epoch) in std::mem::take(&mut self.retired_colors) {
            if now.wrapping_sub(retire_epoch) >= COLOR_SLOT_RETIRE_EPOCHS {
                self.release_color_slot_store(index, generation);
            } else {
                keep.push((index, generation, retire_epoch));
            }
        }
        self.retired_colors = keep;
    }

    fn release_color_slot_store(&mut self, index: u32, generation: u32) {
        let Some(node) = self.transforms.get(index, generation).copied() else {
            return;
        };
        let key = transform_key(&node);
        if self.transform_intern.get(&key) == Some(&(index, generation)) {
            self.transform_intern.remove(&key);
        }
        self.transforms.release(index, generation);
        if let Some(rotation) = self.rotations.get_mut(index as usize) {
            *rotation = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn transform_node(&self, id: TransformId) -> Option<&TransformNode> {
        self.transforms.get(id.index(), id.generation())
    }

    #[cfg(test)]
    pub(crate) fn clip_node(&self, id: ClipId) -> Option<&ClipNode> {
        self.clips.get(id.index(), id.generation())
    }

    #[cfg(test)]
    pub(crate) fn scroll_slot(&self, id: ScrollId) -> Option<&ScrollSlot> {
        self.scrolls.get(id.index(), id.generation())
    }

    pub(crate) fn effect_node(&self, id: EffectId) -> Option<&EffectNode> {
        self.effects.get(id.index(), id.generation())
    }

    pub(crate) fn set_effect_alpha(&mut self, id: EffectId, alpha: f32) -> bool {
        let Some(effect) = self.effects.get_mut(id.index(), id.generation()) else {
            return false;
        };
        if effect.alpha_local == alpha {
            return false;
        }
        effect.alpha_local = alpha;
        if !self.alpha_dirty.contains(&id.index()) {
            self.alpha_dirty.push(id.index());
        }
        true
    }

    pub(crate) fn set_effect_layer(
        &mut self,
        id: EffectId,
        channel: Channel,
        flags: u8,
        target: LayerTarget,
    ) -> bool {
        let Some(effect) = self.effects.get_mut(id.index(), id.generation()) else {
            return false;
        };
        if effect.channel == channel && effect.flags == flags && effect.target == target {
            return false;
        }
        effect.channel = channel;
        effect.flags = flags;
        effect.target = target;
        effect.content_epoch = effect.content_epoch.wrapping_add(1).max(1);
        self.dirty = true;
        true
    }

    pub(crate) fn bump_content_epoch(&mut self, id: EffectId) -> bool {
        let Some(effect) = self.effects.get_mut(id.index(), id.generation()) else {
            return false;
        };
        effect.content_epoch = effect.content_epoch.wrapping_add(1).max(1);
        true
    }

    pub(crate) fn set_effect_alpha_slot(&mut self, id: EffectId, slot: u32) -> bool {
        if self.effects.get(id.index(), id.generation()).is_none() {
            return false;
        }
        let index = id.index();
        let animated = self.layer_alpha.contains(&index);
        if slot == 0 {
            if !animated {
                return false;
            }
            self.layer_alpha.retain(|entry| *entry != index);
            return true;
        }
        if slot != layer_alpha_slot(index) || animated {
            return false;
        }
        self.layer_alpha.push(index);
        true
    }

    pub(crate) fn effect_alpha_slot(&self, id: EffectId) -> u32 {
        if self.effect_node(id).is_none() || !self.layer_alpha.contains(&id.index()) {
            return 0;
        }
        layer_alpha_slot(id.index())
    }

    pub(crate) fn clear_layer_alpha_slot(&mut self, slot: u32) -> bool {
        let Some(index) = slot.checked_sub(1) else {
            return false;
        };
        if !self.layer_alpha.contains(&index) {
            return false;
        }
        self.layer_alpha.retain(|entry| *entry != index);
        true
    }

    pub(crate) fn effect_is_layer(&self, id: EffectId) -> bool {
        self.effect_node(id)
            .is_some_and(|node| node.channel.is_layer())
    }

    pub(crate) fn alloc_translate(&mut self, translate: LogicalPoint) -> TransformId {
        let node = TransformNode {
            parent: TransformId::NONE,
            translate,
            scale: Vec2::ONE,
            base: LogicalPoint::ZERO,
        };
        let (index, generation) = self.transforms.alloc(node, 0);
        self.dirty = true;
        self.bump_transform_epoch();
        TransformId::new(index, generation)
    }

    pub(crate) fn set_translate(&mut self, id: TransformId, translate: LogicalPoint) -> bool {
        let Some(node) = self.transforms.get_mut(id.index(), id.generation()) else {
            return false;
        };
        if node.translate == translate {
            return false;
        }
        node.translate = translate;
        self.dirty = true;
        self.bump_transform_epoch();
        true
    }

    pub(crate) fn set_scale(&mut self, id: TransformId, scale: Vec2) -> bool {
        let Some(node) = self.transforms.get_mut(id.index(), id.generation()) else {
            return false;
        };
        if node.scale == scale {
            return false;
        }
        node.scale = scale;
        self.dirty = true;
        self.bump_transform_epoch();
        true
    }

    pub(crate) fn release_translate(&mut self, id: TransformId) {
        if self
            .transforms
            .release(id.index(), id.generation())
            .is_some()
        {
            self.dirty = true;
            self.bump_transform_epoch();
        }
    }

    fn bump_transform_epoch(&mut self) {
        self.transform_epoch = self.transform_epoch.wrapping_add(1).max(1);
    }

    pub(crate) fn set_translate_at(&mut self, index: u32, translate: LogicalPoint) -> bool {
        let Some(generation) = self.transforms.generations.get(index as usize).copied() else {
            return false;
        };
        if generation == 0 {
            return false;
        }
        self.set_translate(TransformId::new(index, generation), translate)
    }

    pub(crate) fn set_scale_at(&mut self, index: u32, scale: Vec2) -> bool {
        let Some(generation) = self.transforms.generations.get(index as usize).copied() else {
            return false;
        };
        if generation == 0 {
            return false;
        }
        self.set_scale(TransformId::new(index, generation), scale)
    }

    pub(crate) fn set_rotation_at(&mut self, index: u32, angle: f32, pivot: LogicalPoint) -> bool {
        let Some(generation) = self.transforms.generations.get(index as usize).copied() else {
            return false;
        };
        if generation == 0 {
            return false;
        }
        let next = Some(TransformRotation { angle, pivot });
        let slot = index as usize;
        if self.rotations.len() <= slot {
            self.rotations.resize_with(slot + 1, || None);
        }
        if self.rotations[slot] == next {
            return false;
        }
        self.rotations[slot] = next;
        self.dirty = true;
        self.bump_transform_epoch();
        true
    }

    pub(crate) fn clear_rotation_at(&mut self, index: u32) -> bool {
        let slot = index as usize;
        let Some(rotation) = self.rotations.get_mut(slot) else {
            return false;
        };
        if rotation.take().is_none() {
            return false;
        }
        self.dirty = true;
        self.bump_transform_epoch();
        true
    }

    pub(crate) fn rotation_at(&self, index: u32) -> Option<TransformRotation> {
        self.rotations.get(index as usize).copied().flatten()
    }

    pub(crate) fn rotation_pivot_relative(
        &self,
        index: u32,
        pivot: LogicalPoint,
        scale: DevicePixelRatio,
    ) -> Option<[f32; 2]> {
        let generation = self.transforms.generations.get(index as usize).copied()?;
        if generation == 0 {
            return None;
        }
        let factor = scale.factor();
        Some([pivot.x.value() * factor, pivot.y.value() * factor])
    }

    pub(crate) fn rotation_pivot_device(
        &self,
        index: u32,
        pivot: LogicalPoint,
        scale: DevicePixelRatio,
    ) -> Option<[f32; 2]> {
        let relative = self.rotation_pivot_relative(index, pivot, scale)?;
        let [x, y] = self.accumulate_translate(index, scale);
        let accumulated = self.accumulate_scale(index);
        Some([
            x + relative[0] * accumulated.x,
            y + relative[1] * accumulated.y,
        ])
    }

    pub(crate) fn release_translate_at(&mut self, index: u32) {
        let Some(generation) = self.transforms.generations.get(index as usize).copied() else {
            return;
        };
        if generation == 0 {
            return;
        }
        self.release_translate(TransformId::new(index, generation));
    }

    pub(crate) fn translate_at(&self, index: u32) -> Option<LogicalPoint> {
        let generation = self.transforms.generations.get(index as usize).copied()?;
        if generation == 0 {
            return None;
        }
        self.transforms
            .get(index, generation)
            .map(|node| node.translate)
    }

    pub(crate) fn set_translate_base_at(&mut self, index: u32, base: LogicalPoint) -> bool {
        let Some(generation) = self.transforms.generations.get(index as usize).copied() else {
            return false;
        };
        if generation == 0 {
            return false;
        }
        let Some(node) = self.transforms.get_mut(index, generation) else {
            return false;
        };
        if node.base == base {
            return false;
        }
        node.base = base;
        true
    }

    pub(crate) fn translate_base_at(&self, index: u32) -> Option<LogicalPoint> {
        let generation = self.transforms.generations.get(index as usize).copied()?;
        if generation == 0 {
            return None;
        }
        self.transforms.get(index, generation).map(|node| node.base)
    }

    pub(crate) fn scale_at(&self, index: u32) -> Option<Vec2> {
        let generation = self.transforms.generations.get(index as usize).copied()?;
        if generation == 0 {
            return None;
        }
        self.transforms
            .get(index, generation)
            .map(|node| node.scale)
    }

    pub(crate) fn clip_parent(&self, id: ClipId) -> Option<ClipId> {
        self.clips
            .get(id.index(), id.generation())
            .map(|node| node.parent)
    }

    pub(crate) fn clip_node_value(&self, id: ClipId) -> Option<&ClipNode> {
        self.clips.get(id.index(), id.generation())
    }

    pub(crate) fn clip_depth(&self, id: ClipId) -> u8 {
        let mut depth = 0u8;
        let mut cursor = id;
        while depth < MAX_CHAIN_DEPTH {
            let Some(node) = self.clip_node_value(cursor) else {
                break;
            };
            depth = depth.saturating_add(1);
            cursor = node.parent;
        }
        depth
    }

    pub(crate) fn set_effect_content(
        &mut self,
        id: EffectId,
        bounds: LogicalRect,
        op_count: u16,
        subtree_op_count: u16,
    ) -> bool {
        let Some(effect) = self.effects.get_mut(id.index(), id.generation()) else {
            return false;
        };
        if effect.content_bounds_local == bounds
            && effect.op_count == op_count
            && effect.subtree_op_count == subtree_op_count
        {
            return false;
        }
        if effect.op_count != op_count || effect.subtree_op_count != subtree_op_count {
            effect.structure_epoch = effect.structure_epoch.wrapping_add(1).max(1);
        }
        effect.content_bounds_local = bounds;
        effect.op_count = op_count;
        effect.subtree_op_count = subtree_op_count;
        effect.content_epoch = effect.content_epoch.wrapping_add(1).max(1);
        true
    }

    pub(crate) fn chain_value(&self, id: ChainId) -> Option<&Chain> {
        self.chains.get(id.index(), id.generation())
    }

    pub(crate) fn chain_clip(&self, id: ChainId) -> ClipId {
        self.chain_value(id)
            .map_or(ClipId::NONE, |chain| chain.clip)
    }

    pub(crate) fn chain_effect(&self, id: ChainId) -> EffectId {
        self.chain_value(id)
            .map_or(EffectId::NONE, |chain| chain.effect)
    }

    pub(crate) fn chain_layer(&self, id: ChainId) -> bool {
        let effect = self.chain_effect(id);
        self.effect_node(effect)
            .is_some_and(|node| node.channel.is_layer() && !node.layer_pass())
    }

    #[cfg(test)]
    pub(crate) fn effect_channel(&self, id: EffectId) -> Option<Channel> {
        self.effect_node(id).map(|node| node.channel)
    }

    #[cfg(test)]
    pub(crate) fn chain_count(&self) -> usize {
        self.chains.live_count()
    }

    #[cfg(test)]
    pub(crate) fn transform_count(&self) -> usize {
        self.transforms.live_count()
    }

    #[cfg(test)]
    pub(crate) fn clip_count(&self) -> usize {
        self.clips.live_count()
    }

    #[cfg(test)]
    pub(crate) fn scroll_count(&self) -> usize {
        self.scrolls.live_count()
    }

    #[cfg(test)]
    pub(crate) fn effect_count(&self) -> usize {
        self.effects.live_count()
    }

    pub(crate) fn palettes(&self) -> &Palettes {
        &self.palettes
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn palette_payload(&self) -> Arc<Palettes> {
        Arc::new(self.palettes.clone())
    }

    #[cfg(test)]
    pub(crate) fn epoch(&self) -> u32 {
        self.epoch
    }

    pub(crate) fn effect_alpha(&self, id: EffectId) -> EffectAlpha {
        if id.is_none() {
            return EffectAlpha::IDENTITY;
        }
        self.alpha_at(id.index())
    }

    #[cfg(test)]
    pub(crate) fn effect_alpha_content(&self, id: EffectId) -> f32 {
        self.effect_alpha(id).content()
    }

    fn alpha_at(&self, index: u32) -> EffectAlpha {
        let Some(node) = self.effects.live(index) else {
            return EffectAlpha::IDENTITY;
        };
        let mut locals = [1.0f32; MAX_CHAIN_DEPTH as usize];
        let mut depth = 0usize;
        let mut cursor = node.parent;
        while depth < locals.len() {
            let Some(parent) = self.effects.get(cursor.index(), cursor.generation()) else {
                break;
            };
            if parent.channel.is_layer() {
                break;
            }
            locals[depth] = parent.alpha_local;
            depth += 1;
            cursor = parent.parent;
        }
        let mut linear_up = 1.0f32;
        for local in locals[..depth].iter().rev() {
            linear_up *= *local;
        }
        EffectAlpha {
            local: node.alpha_local,
            linear_up,
            channel: node.channel,
        }
    }

    fn alpha_accumulated(&self, index: u32) -> f32 {
        let Some(node) = self.effects.live(index) else {
            return 1.0;
        };
        let mut product = node.alpha_local;
        let mut cursor = node.parent;
        let mut depth = 0u8;
        while depth < MAX_CHAIN_DEPTH {
            let Some(parent) = self.effects.get(cursor.index(), cursor.generation()) else {
                break;
            };
            product *= parent.alpha_local;
            cursor = parent.parent;
            depth = depth.saturating_add(1);
        }
        product
    }

    pub(crate) fn chain_effect_index(&self, id: ChainId) -> u32 {
        self.chain_effect(id).index()
    }

    fn effect_has_linear_ancestor(&self, candidate: u32, own: u32) -> bool {
        let Some(generation) = self.effects.generations.get(candidate as usize).copied() else {
            return false;
        };
        if generation == 0 || candidate == own {
            return false;
        }
        let Some(node) = self.effects.get(candidate, generation) else {
            return false;
        };
        let mut cursor = node.parent;
        let mut depth = 0u8;
        while depth < MAX_CHAIN_DEPTH {
            if cursor.is_none() {
                return false;
            }
            if cursor.index() == own {
                return true;
            }
            let Some(parent) = self.effects.get(cursor.index(), cursor.generation()) else {
                return false;
            };
            if parent.channel.is_layer() {
                return false;
            }
            cursor = parent.parent;
            depth = depth.saturating_add(1);
        }
        false
    }

    pub(crate) fn motion_binding(
        &self,
        index: u32,
        channel: f32,
    ) -> Option<crate::render::motion::MotionBinding> {
        let generation = self.effects.generations.get(index as usize).copied()?;
        if generation == 0 {
            return None;
        }
        let node = self.effects.get(index, generation)?;
        if node.flags & EFFECT_FLAG_PALETTE_SUBTREE == 0 {
            return None;
        }
        if !(channel > 0.0 && channel.is_finite()) {
            return None;
        }
        if node.channel.is_layer() {
            if !(node.alpha_local > 0.0 && node.alpha_local <= 1.0) {
                return None;
            }
            let slots = self.effects.slots.len();
            let mut alpha: Vec<u32> = Vec::with_capacity(4);
            for candidate in 0..slots as u32 {
                let Some(candidate_generation) =
                    self.effects.generations.get(candidate as usize).copied()
                else {
                    break;
                };
                let Some(candidate_node) = self.effects.get(candidate, candidate_generation) else {
                    continue;
                };
                if candidate != index && !self.effect_has_ancestor(candidate_node, index) {
                    continue;
                }
                alpha.push(candidate);
            }
            if alpha.is_empty() {
                return None;
            }
            return Some(crate::render::motion::MotionBinding::LayerAlpha {
                layer_slot: layer_alpha_slot(index),
                alpha: Arc::from(alpha),
                local: channel,
            });
        }
        let local = node.alpha_local;
        if !(local > 0.0 && local < 1.0) {
            return None;
        }
        let slots = self.effects.slots.len();
        let mut alpha: Vec<u32> = Vec::with_capacity(2);
        let mut linear_up: Vec<u32> = Vec::with_capacity(2);
        for candidate in 0..slots as u32 {
            let Some(candidate_generation) =
                self.effects.generations.get(candidate as usize).copied()
            else {
                break;
            };
            let Some(candidate_node) = self.effects.get(candidate, candidate_generation) else {
                continue;
            };
            let involved = candidate == index || self.effect_has_linear_ancestor(candidate, index);
            if !involved {
                continue;
            }
            if candidate_node.channel.is_layer() {
                return None;
            }
            alpha.push(candidate);
            if candidate != index {
                linear_up.push(candidate);
            }
        }
        if alpha.is_empty() {
            return None;
        }
        Some(crate::render::motion::MotionBinding::Alpha {
            effect: index,
            local,
            divisor: channel,
            alpha: Arc::from(alpha),
            linear_up: Arc::from(linear_up),
        })
    }

    fn effect_has_ancestor(&self, node: &EffectNode, own: u32) -> bool {
        let mut cursor = node.parent;
        let mut depth = 0u8;
        while depth < MAX_CHAIN_DEPTH {
            if cursor.is_none() {
                return false;
            }
            if cursor.index() == own {
                return true;
            }
            let Some(parent) = self.effects.get(cursor.index(), cursor.generation()) else {
                return false;
            };
            cursor = parent.parent;
            depth = depth.saturating_add(1);
        }
        false
    }

    fn intern_transform_owned(&mut self, node: TransformNode) -> TransformId {
        let key = transform_key(&node);
        if let Some((index, generation)) = self.transform_intern.get(&key).copied() {
            return TransformId::new(index, generation);
        }
        let (index, generation) = self.transforms.alloc(node, 0);
        self.transform_intern.insert(key, (index, generation));
        self.dirty = true;
        TransformId::new(index, generation)
    }

    fn intern_clip_owned(&mut self, node: ClipNode) -> ClipId {
        let key = clip_key(&node);
        if let Some((index, generation)) = self.clip_intern.get(&key).copied() {
            return ClipId::new(index, generation);
        }
        let (index, generation) = self.clips.alloc(node, 0);
        self.clip_intern.insert(key, (index, generation));
        self.dirty = true;
        ClipId::new(index, generation)
    }

    fn intern_scroll_owned(&mut self, slot: ScrollSlot) -> ScrollId {
        let key = scroll_key(&slot);
        if let Some((index, generation)) = self.scroll_intern.get(&key).copied() {
            return ScrollId::new(index, generation);
        }
        let (index, generation) = self.scrolls.alloc(slot, 0);
        self.scroll_intern.insert(key, (index, generation));
        self.dirty = true;
        ScrollId::new(index, generation)
    }

    pub(crate) fn extend_chain(&mut self, parent: ChainId, own: ChainOwn) -> ChainId {
        let parent = self.chain_value(parent).copied().unwrap_or(Chain::IDENTITY);
        let transform = own
            .transform
            .map_or(parent.transform, |node| self.intern_transform_owned(node));
        let clip = if own.clear_clip {
            ClipId::NONE
        } else {
            own.clip
                .map_or(parent.clip, |node| self.intern_clip_owned(node))
        };
        let scroll = own
            .scroll
            .map_or(parent.scroll, |slot| self.intern_scroll_owned(slot));
        let effect = own.effect.unwrap_or(parent.effect);
        let chain = Chain {
            transform,
            clip,
            effect,
            scroll,
        };
        if chain.is_identity() {
            return ChainId::NONE;
        }
        self.intern_chain(chain)
    }

    pub(crate) fn alloc_effect(&mut self, node: EffectNode) -> EffectId {
        let (index, generation) = self.effects.alloc(node, 0);
        self.dirty = true;
        EffectId::new(index, generation)
    }

    pub(crate) fn intern_chain(&mut self, chain: Chain) -> ChainId {
        if chain.is_identity() {
            return ChainId::NONE;
        }
        let key = chain_key(chain);
        if let Some((index, generation)) = self.chain_intern.get(&key).copied() {
            self.chains.retain(index, generation);
            return ChainId::new(index, generation);
        }
        let (index, generation) = self.chains.alloc(chain, 1);
        self.chain_intern.insert(key, (index, generation));
        self.transforms
            .retain(chain.transform.index(), chain.transform.generation());
        self.clips
            .retain(chain.clip.index(), chain.clip.generation());
        self.effects
            .retain(chain.effect.index(), chain.effect.generation());
        self.scrolls
            .retain(chain.scroll.index(), chain.scroll.generation());
        self.dirty = true;
        ChainId::new(index, generation)
    }

    pub(crate) fn retain_chain(&mut self, id: ChainId) {
        self.chains.retain(id.index(), id.generation());
    }

    fn release_effect(&mut self, id: EffectId) {
        if self.effects.release(id.index(), id.generation()).is_some() {
            if !self.layer_alpha.is_empty() {
                self.layer_alpha.retain(|entry| *entry != id.index());
            }
            self.dirty = true;
        }
    }

    fn release_transform(&mut self, id: TransformId) {
        if let Some(node) = self.transforms.release(id.index(), id.generation()) {
            self.transform_intern.remove(&transform_key(&node));
            if let Some(rotation) = self.rotations.get_mut(id.index() as usize) {
                *rotation = None;
            }
            self.dirty = true;
            self.bump_transform_epoch();
        }
    }

    fn release_clip(&mut self, id: ClipId) {
        if let Some(node) = self.clips.release(id.index(), id.generation()) {
            self.clip_intern.remove(&clip_key(&node));
            self.dirty = true;
        }
    }

    fn release_scroll(&mut self, id: ScrollId) {
        if let Some(node) = self.scrolls.release(id.index(), id.generation()) {
            self.scroll_intern.remove(&scroll_key(&node));
            self.dirty = true;
        }
    }

    pub(crate) fn release_chain(&mut self, id: ChainId) {
        let Some(chain) = self.chains.release(id.index(), id.generation()) else {
            return;
        };
        self.chain_intern.remove(&chain_key(chain));
        self.dirty = true;
        self.release_transform(chain.transform);
        self.release_clip(chain.clip);
        self.release_effect(chain.effect);
        self.release_scroll(chain.scroll);
    }

    pub(crate) fn rebuild_palettes(&mut self, scale: DevicePixelRatio) -> bool {
        self.purge_retired_colors();
        let factor = scale.factor();
        if !self.dirty && self.alpha_dirty.is_empty() && self.palette_scale == factor {
            return false;
        }
        if !self.dirty && self.palette_scale == factor {
            let slots = self.effects.slots.len();
            let mut effects: Vec<EffectAlpha> = Vec::with_capacity(slots);
            let mut alpha: Vec<f32> = Vec::with_capacity(slots);
            for index in 0..slots {
                effects.push(self.alpha_at(index as u32));
                alpha.push(self.alpha_accumulated(index as u32));
            }
            self.palettes.effects = Arc::from(effects);
            self.palettes.alpha = Arc::from(alpha);
            self.alpha_dirty.clear();
            self.epoch = self.epoch.wrapping_add(1).max(1);
            self.palettes.epoch = self.epoch;
            self.palettes.transform_epoch = self.transform_epoch;
            self.pending = Some(PaletteUpdate {
                values: Arc::new(self.palettes.clone()),
            });
            return true;
        }
        let transforms = self.transforms.live_count();
        let mut palette_transforms: Vec<[f32; 2]> = Vec::with_capacity(transforms);
        let mut palette_scales: Vec<Vec2> = Vec::with_capacity(transforms);
        let mut palette_rotations: Vec<[f32; 4]> = Vec::with_capacity(transforms);
        for index in 0..self.transforms.slots.len() {
            let translate = self.accumulate_translate(index as u32, scale);
            let palette_scale = self.accumulate_scale(index as u32);
            palette_transforms.push(translate);
            palette_scales.push(palette_scale);
            palette_rotations.push(self.rotations.get(index).copied().flatten().map_or(
                [1.0, 0.0, 0.0, 0.0],
                |rotation| {
                    let pivot = self
                        .rotation_pivot_device(index as u32, rotation.pivot, scale)
                        .unwrap_or([0.0, 0.0]);
                    [
                        rotation.angle.cos(),
                        rotation.angle.sin(),
                        pivot[0],
                        pivot[1],
                    ]
                },
            ));
        }
        let clips = self.clips.live_count();
        let mut palette_clips: Vec<ClipItem> = Vec::with_capacity(clips);
        for index in 0..self.clips.slots.len() {
            palette_clips.push(self.compose_clip(index as u32, scale));
        }
        let clip_slots = self.clips.slots.len();
        let mut clip_nodes: Vec<ClipNode> = Vec::with_capacity(clip_slots);
        let mut clip_generations: Vec<u32> = Vec::with_capacity(clip_slots);
        for index in 0..clip_slots {
            clip_nodes.push(self.clips.live(index as u32).unwrap_or(ClipNode {
                parent: ClipId::NONE,
                rect: LogicalRect::default(),
                corner_radius: [0.0; 4],
                flags: 0,
            }));
            clip_generations.push(self.clips.generations[index]);
        }
        let chain_slots = self.chains.slots.len();
        let mut chains: Vec<Chain> = Vec::with_capacity(chain_slots);
        let mut chain_generations: Vec<u32> = Vec::with_capacity(chain_slots);
        for index in 0..chain_slots {
            chains.push(self.chains.live(index as u32).unwrap_or(Chain::IDENTITY));
            chain_generations.push(self.chains.generations[index]);
        }
        let effects = self.effects.live_count();
        let mut palette_effects: Vec<EffectAlpha> = Vec::with_capacity(effects);
        let mut palette_alpha: Vec<f32> = Vec::with_capacity(effects);
        for index in 0..self.effects.slots.len() {
            palette_effects.push(self.alpha_at(index as u32));
            palette_alpha.push(self.alpha_accumulated(index as u32));
        }
        let effect_slots = self.effects.slots.len();
        let mut palette_layers: Vec<u32> = Vec::with_capacity(effect_slots);
        for index in 0..effect_slots {
            palette_layers.push(self.layer_slot(index as u32));
        }
        self.palettes.transforms = Arc::from(palette_transforms);
        self.palettes.device_transforms = Arc::from(device_transforms(
            &self.palettes.transforms,
            &palette_scales,
            &palette_rotations,
        ));
        self.palettes.clips = Arc::from(palette_clips);
        self.palettes.clip_nodes = Arc::from(clip_nodes);
        self.palettes.clip_generations = Arc::from(clip_generations);
        self.palettes.chains = Arc::from(chains);
        self.palettes.chain_generations = Arc::from(chain_generations);
        self.palettes.effects = Arc::from(palette_effects);
        self.palettes.alpha = Arc::from(palette_alpha);
        self.palettes.layers = Arc::from(palette_layers);
        self.alpha_dirty.clear();
        self.epoch = self.epoch.wrapping_add(1).max(1);
        self.palettes.epoch = self.epoch;
        self.palettes.transform_epoch = self.transform_epoch;
        self.palette_scale = factor;
        self.dirty = false;
        self.pending = Some(PaletteUpdate {
            values: Arc::new(self.palettes.clone()),
        });
        true
    }

    pub(crate) fn take_palette(&mut self) -> Option<PaletteUpdate> {
        self.pending.take()
    }

    fn layer_slot(&self, index: u32) -> u32 {
        let mut cursor = index;
        let mut depth = 0u8;
        while let Some(node) = self.effects.live(cursor) {
            if node.channel.is_layer() {
                return cursor.saturating_add(1);
            }
            if node.parent.is_none() || depth >= MAX_CHAIN_DEPTH {
                break;
            }
            depth = depth.saturating_add(1);
            cursor = node.parent.index();
        }
        0
    }

    fn accumulate_translate(&self, index: u32, scale: DevicePixelRatio) -> [f32; 2] {
        let factor = scale.factor();
        let mut x = 0.0f32;
        let mut y = 0.0f32;
        let mut cursor = index;
        let mut depth = 0u8;
        while let Some(node) = self.transforms.live(cursor) {
            x += node.translate.x.value() * factor;
            y += node.translate.y.value() * factor;
            if node.parent.is_none() || depth >= MAX_CHAIN_DEPTH {
                break;
            }
            depth = depth.saturating_add(1);
            cursor = node.parent.index();
        }
        [x, y]
    }

    fn accumulate_scale(&self, index: u32) -> Vec2 {
        let mut scale = Vec2::ONE;
        let mut cursor = index;
        let mut depth = 0u8;
        while let Some(node) = self.transforms.live(cursor) {
            scale = scale * node.scale;
            if node.parent.is_none() || depth >= MAX_CHAIN_DEPTH {
                break;
            }
            depth = depth.saturating_add(1);
            cursor = node.parent.index();
        }
        scale
    }

    fn compose_clip(&self, index: u32, scale: DevicePixelRatio) -> ClipItem {
        let Some(node) = self.clips.live(index) else {
            return ClipItem::UNBOUNDED;
        };
        if node.rect.is_empty() || !node.rect.is_convertible() {
            return ClipItem {
                rect: [0.0, 0.0, 0.0, 0.0],
                corner_radius: [0.0; 4],
                meta: [ClipItem::BOUNDED, 0, 0, 0],
            };
        }
        let rect = clip_device_rect(node.rect, scale);
        let radii = clip_device_radius(node.corner_radius, scale, rect);
        let rounded = radii.iter().any(|radius| *radius > 0.0);
        ClipItem {
            rect,
            corner_radius: radii,
            meta: [
                ClipItem::BOUNDED,
                u32::from(rounded) * u32::from(CLIP_FLAG_ROUNDED),
                0,
                0,
            ],
        }
    }

    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        self.transforms.clear();
        self.rotations.clear();
        self.clips.clear();
        self.scrolls.clear();
        self.effects.clear();
        self.chains.clear();
        self.transform_intern.clear();
        self.clip_intern.clear();
        self.scroll_intern.clear();
        self.chain_intern.clear();
        self.pending = None;
        self.alpha_dirty.clear();
        self.retired_colors.clear();
        self.dirty = true;
    }
}

fn clip_device_rect(rect: LogicalRect, scale: DevicePixelRatio) -> [f32; 4] {
    let device = scale.to_covering_device_rect(rect);
    [
        device.x0.value() as f32,
        device.y0.value() as f32,
        device.width().value() as f32,
        device.height().value() as f32,
    ]
}

fn clip_device_radius(
    corner_radius: [f32; 4],
    scale: DevicePixelRatio,
    rect: [f32; 4],
) -> [f32; 4] {
    crate::math::normalize_physical_corner_radius(
        corner_radius.map(|radius| scale.to_physical(px(radius))),
        PhysicalPx::new(rect[2]),
        PhysicalPx::new(rect[3]),
    )
    .map(f32::from)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        CLIP_FLAG_ROUNDED, Chain, ChainId, ChainOwn, ChainStore, Channel, ClipId, ClipItem,
        ClipNode, EFFECT_FLAG_HAS_CANVAS, EFFECT_FLAG_LAYER_PASS, EffectAlpha, EffectId,
        EffectNode, MAX_CLIP_DEPTH, ScrollId, ScrollSlot, TransformId, TransformNode,
    };
    use crate::{
        math::{DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, Vec2, dp, px},
        render::layer::LayerTarget,
    };

    fn effect(parent: EffectId, alpha: f32) -> EffectNode {
        EffectNode::new(parent, alpha, 0)
    }

    fn rect_clip(parent: ClipId, rect: LogicalRect, radius: [f32; 4]) -> ClipNode {
        ClipNode {
            parent,
            rect,
            corner_radius: radius,
            flags: 0,
        }
    }

    fn translate(parent: TransformId, x: f32, y: f32) -> TransformNode {
        TransformNode {
            parent,
            translate: LogicalPoint::new(px(x), px(y)),
            scale: Vec2::ONE,
            base: LogicalPoint::ZERO,
        }
    }

    fn scroll(offset_y: f32) -> ScrollSlot {
        ScrollSlot {
            offset: LogicalPoint::new(px(0.0), px(offset_y)),
            viewport: DeviceRect::new(dp(0), dp(0), dp(100), dp(100)),
        }
    }

    fn clip_chain(store: &mut ChainStore, rect: LogicalRect, radius: [f32; 4]) -> ChainId {
        store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: None,
                clip: Some(rect_clip(ClipId::NONE, rect, radius)),
                ..ChainOwn::default()
            },
        )
    }

    #[test]
    fn a_layer_transform_scale_accumulates_per_axis_through_the_parent_chain() {
        let mut store = ChainStore::new();
        let parent = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                transform: Some(TransformNode {
                    parent: TransformId::NONE,
                    translate: LogicalPoint::ZERO,
                    scale: Vec2::new(2.0, 3.0),
                    base: LogicalPoint::ZERO,
                }),
                ..ChainOwn::default()
            },
        );
        let parent_transform = store.chain_value(parent).expect("chain").transform;
        let child = store.extend_chain(
            parent,
            ChainOwn {
                transform: Some(TransformNode {
                    parent: parent_transform,
                    translate: LogicalPoint::ZERO,
                    scale: Vec2::new(0.5, 1.5),
                    base: LogicalPoint::ZERO,
                }),
                ..ChainOwn::default()
            },
        );
        let child_transform = store.chain_value(child).expect("chain").transform;
        store.rebuild_palettes(DevicePixelRatio::ONE);
        assert_eq!(
            store.palettes().transform_scale(parent_transform),
            Vec2::new(2.0, 3.0)
        );
        assert_eq!(
            store.palettes().transform_scale(child_transform),
            Vec2::new(1.0, 4.5),
            "级联缩放必须逐轴相乘（非均匀不得被当成均匀）"
        );
        assert_eq!(
            store.palettes().transform_scale(TransformId::NONE),
            Vec2::ONE
        );
        let slot = super::translate_slot(child_transform.index()).expect("slot");
        assert_eq!(
            store.palettes().slot_transform(slot),
            [0.0, 0.0, 1.0, 4.5],
            "设备调色板入口必须逐轴携带 sx/sy"
        );
    }

    #[test]
    fn the_chain_layout_matches_the_contract() {
        assert_eq!(core::mem::size_of::<Chain>(), 32);
        assert_eq!(core::mem::size_of::<ChainId>(), 8);
        assert_eq!(core::mem::size_of::<TransformId>(), 8);
        assert_eq!(core::mem::size_of::<ClipId>(), 8);
        assert_eq!(core::mem::size_of::<ScrollId>(), 8);
        assert_eq!(core::mem::size_of::<EffectId>(), 8);
        assert_eq!(core::mem::size_of::<TransformNode>(), 32);
        assert_eq!(core::mem::size_of::<ClipNode>(), 44);
        assert_eq!(core::mem::size_of::<ScrollSlot>(), 24);
        assert_eq!(core::mem::size_of::<ClipItem>(), 48);
        assert_eq!(core::mem::size_of::<EffectAlpha>(), 12);
        assert_eq!(core::mem::size_of::<EffectNode>(), 68);
    }

    #[test]
    fn the_composite_transform_compensates_the_pivot_per_axis() {
        let mut store = ChainStore::new();
        let chain = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                transform: Some(TransformNode {
                    parent: TransformId::NONE,
                    translate: LogicalPoint::new(px(24.0), px(-8.0)),
                    scale: Vec2::new(0.5, 1.5),
                    base: LogicalPoint::ZERO,
                }),
                ..ChainOwn::default()
            },
        );
        let transform = store.chain_value(chain).expect("chain").transform;
        store.rebuild_palettes(DevicePixelRatio::ONE);
        let palettes = store.palettes();
        assert_eq!(
            palettes.composite_transform(transform, [10.0, 20.0], [8.0, 16.0]),
            [25.0, -10.0, 0.5, 1.5],
            "枢轴补偿与组平移必须逐轴复合：tx=(px−shift)(1−sx)+tx、ty=(py−shift)(1−sy)+ty"
        );
        assert_eq!(
            palettes.composite_transform(TransformId::NONE, [10.0, 20.0], [8.0, 16.0]),
            [0.0, 0.0, 1.0, 1.0],
            "无合成槽位必须逐轴恒等"
        );
    }

    #[test]
    fn an_empty_chain_own_is_the_none_id() {
        let mut store = ChainStore::new();
        assert_eq!(
            store.extend_chain(ChainId::NONE, ChainOwn::default()),
            ChainId::NONE
        );
        assert_eq!(store.chain_count(), 0);
    }

    #[test]
    fn extending_the_same_chain_twice_shares_one_slot() {
        let mut store = ChainStore::new();
        let own = ChainOwn {
            effect: None,
            transform: Some(translate(TransformId::NONE, 1.0, 2.0)),
            clip: None,
            scroll: Some(scroll(-8.0)),
            ..ChainOwn::default()
        };
        let first = store.extend_chain(ChainId::NONE, own);
        let second = store.extend_chain(ChainId::NONE, own);
        assert_eq!(first, second);
        assert_eq!(store.chain_count(), 1);
        assert_eq!(store.transform_count(), 1);
        assert_eq!(store.scroll_count(), 1);
    }

    #[test]
    fn releasing_a_chain_releases_its_components() {
        let mut store = ChainStore::new();
        let chain = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: None,
                transform: Some(translate(TransformId::NONE, 0.0, -8.0)),
                clip: Some(rect_clip(
                    ClipId::NONE,
                    LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
                    [0.0; 4],
                )),
                scroll: Some(scroll(0.0)),
                ..ChainOwn::default()
            },
        );
        assert_ne!(chain, ChainId::NONE);
        assert_eq!(store.transform_count(), 1);
        store.release_chain(chain);
        assert_eq!(store.chain_count(), 0);
        assert_eq!(store.transform_count(), 0);
        assert_eq!(store.clip_count(), 0);
        assert_eq!(store.scroll_count(), 0);
    }

    #[test]
    fn a_released_slot_gets_a_new_generation() {
        let mut store = ChainStore::new();
        let own = ChainOwn {
            effect: None,
            transform: Some(translate(TransformId::NONE, 3.0, 4.0)),
            ..ChainOwn::default()
        };
        let first = store.extend_chain(ChainId::NONE, own);
        let transform = store.chain_value(first).expect("chain").transform;
        store.release_chain(first);
        let second = store.extend_chain(ChainId::NONE, own);
        let again = store.chain_value(second).expect("chain").transform;
        assert_eq!(again.index(), transform.index());
        assert_ne!(again.generation(), transform.generation());
        assert!(store.transform_node(transform).is_none());
        assert!(store.transform_node(again).is_some());
    }

    #[test]
    fn a_shared_component_survives_one_of_two_chains() {
        let mut store = ChainStore::new();
        let clip_node = rect_clip(
            ClipId::NONE,
            LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
            [0.0; 4],
        );
        let first = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: None,
                clip: Some(clip_node),
                ..ChainOwn::default()
            },
        );
        let second = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: None,
                clip: Some(clip_node),
                transform: Some(translate(TransformId::NONE, 1.0, 0.0)),
                ..ChainOwn::default()
            },
        );
        assert_eq!(store.clip_count(), 1);
        store.release_chain(first);
        assert_eq!(store.clip_count(), 1, "另一个链仍引用同一 clip");
        store.release_chain(second);
        assert_eq!(store.clip_count(), 0);
    }

    #[test]
    fn a_relative_transform_accumulates_into_the_parent() {
        let mut store = ChainStore::new();
        let parent = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: None,
                transform: Some(translate(TransformId::NONE, 10.0, 20.0)),
                ..ChainOwn::default()
            },
        );
        let parent_transform = store.chain_value(parent).expect("parent").transform;
        let child = store.extend_chain(
            parent,
            ChainOwn {
                effect: None,
                transform: Some(translate(parent_transform, -4.0, 6.0)),
                ..ChainOwn::default()
            },
        );
        let child_transform = store.chain_value(child).expect("child").transform;
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        assert_eq!(store.palettes().transform(child_transform), [6.0, 26.0]);
        assert_eq!(
            store.palettes().transform(TransformId::NONE),
            [0.0, 0.0],
            "无 transform 读出零平移"
        );
    }

    #[test]
    fn the_transform_palette_is_published_in_device_space() {
        let mut store = ChainStore::new();
        let chain = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: None,
                transform: Some(translate(TransformId::NONE, 0.0, -7.0)),
                ..ChainOwn::default()
            },
        );
        let transform = store.chain_value(chain).expect("chain").transform;
        let scale = DevicePixelRatio::new(2.0).expect("scale");
        assert!(store.rebuild_palettes(scale));
        assert_eq!(
            store.palettes().transform(transform),
            [0.0, -14.0],
            "与 ClipPalette 同口径：调色板出口是设备像素（逻辑平移 × DPR）"
        );
    }

    #[test]
    fn a_chain_without_a_transform_reads_as_zero_translate() {
        let mut store = ChainStore::new();
        let chain = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: None,
                scroll: Some(scroll(-3.0)),
                ..ChainOwn::default()
            },
        );
        assert_eq!(
            store.chain_value(chain).expect("chain").transform,
            TransformId::NONE
        );
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        assert_eq!(store.palettes().transform(TransformId::NONE), [0.0, 0.0]);
    }

    #[test]
    fn a_clip_node_composes_into_one_device_entry() {
        let mut store = ChainStore::new();
        let chain = clip_chain(
            &mut store,
            LogicalRect::new(px(4.0), px(8.0), px(30.0), px(20.0)),
            [0.0; 4],
        );
        let clip = store.chain_value(chain).expect("chain").clip;
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let item = store.palettes().clip(clip);
        assert_eq!(item.rect, [4.0, 8.0, 30.0, 20.0]);
        assert_eq!(item.kind(), 0, "直角项不带圆角标志");
        assert!(!item.is_unbounded());
    }

    #[test]
    fn each_clip_node_keeps_its_own_entry() {
        let mut store = ChainStore::new();
        let outer = clip_chain(
            &mut store,
            LogicalRect::new(px(0.0), px(0.0), px(100.0), px(100.0)),
            [8.0; 4],
        );
        let outer_clip = store.chain_value(outer).expect("outer").clip;
        let inner = store.extend_chain(
            outer,
            ChainOwn {
                effect: None,
                clip: Some(rect_clip(
                    outer_clip,
                    LogicalRect::new(px(10.0), px(10.0), px(40.0), px(40.0)),
                    [4.0; 4],
                )),
                ..ChainOwn::default()
            },
        );
        let inner_clip = store.chain_value(inner).expect("inner").clip;
        assert_eq!(store.clip_count(), 2, "每个 ClipNode 独占一条 palette 条目");
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let outer_item = store.palettes().clip(outer_clip);
        let inner_item = store.palettes().clip(inner_clip);
        assert_eq!(outer_item.rect, [0.0, 0.0, 100.0, 100.0]);
        assert_eq!(outer_item.corner_radius, [8.0; 4]);
        assert_eq!(inner_item.rect, [10.0, 10.0, 40.0, 40.0]);
        assert_eq!(inner_item.corner_radius, [4.0; 4]);
        assert_eq!(inner_item.kind(), CLIP_FLAG_ROUNDED);
        assert_eq!(
            store.clip_node(inner_clip).expect("node").parent,
            outer_clip,
            "编码器按 parent 链逐条装进 ClipChain"
        );
    }

    #[test]
    fn a_clip_node_scales_with_the_dpr() {
        let mut store = ChainStore::new();
        let chain = clip_chain(
            &mut store,
            LogicalRect::new(px(2.5), px(2.5), px(10.0), px(10.0)),
            [0.0; 4],
        );
        let clip = store.chain_value(chain).expect("chain").clip;
        let scale = DevicePixelRatio::new(2.0).expect("scale");
        assert!(store.rebuild_palettes(scale));
        assert_eq!(
            store.palettes().clip(clip).rect,
            [5.0, 5.0, 20.0, 20.0],
            "covering 语义：原点向下取整、右/下向上取整"
        );
    }

    #[test]
    fn an_empty_clip_collapses_to_zero_area() {
        let mut store = ChainStore::new();
        let chain = clip_chain(&mut store, LogicalRect::default(), [0.0; 4]);
        let clip = store.chain_value(chain).expect("chain").clip;
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let item = store.palettes().clip(clip);
        assert!(item.is_empty());
        assert!(!item.is_unbounded(), "空 clip 仍然是有界剪裁");
    }

    #[test]
    fn a_clip_chain_deeper_than_the_limit_still_resolves() {
        let mut store = ChainStore::new();
        let mut parent = ChainId::NONE;
        for index in 0..(u32::from(MAX_CLIP_DEPTH) + 4) {
            let parent_clip = store
                .chain_value(parent)
                .map_or(ClipId::NONE, |chain| chain.clip);
            parent = store.extend_chain(
                parent,
                ChainOwn {
                    effect: None,
                    clip: Some(rect_clip(
                        parent_clip,
                        LogicalRect::new(px(index as f32), px(0.0), px(10.0), px(10.0)),
                        [0.0; 4],
                    )),
                    ..ChainOwn::default()
                },
            );
        }
        let clip = store.chain_value(parent).expect("chain").clip;
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        assert!(store.palettes().clip(clip).rect[2] > 0.0);
    }

    #[test]
    fn scroll_slots_intern_by_value() {
        let mut store = ChainStore::new();
        let slot = scroll(-12.0);
        let own = ChainOwn {
            effect: None,
            scroll: Some(slot),
            ..ChainOwn::default()
        };
        let first = store.extend_chain(ChainId::NONE, own);
        let second = store.extend_chain(ChainId::NONE, own);
        assert_eq!(first, second);
        assert_eq!(store.scroll_count(), 1);
        let scroll_id = store.chain_value(first).expect("chain").scroll;
        assert_eq!(store.scroll_slot(scroll_id).copied(), Some(slot));
    }

    #[test]
    fn an_inherited_component_is_not_duplicated() {
        let mut store = ChainStore::new();
        let parent = clip_chain(
            &mut store,
            LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
            [0.0; 4],
        );
        let parent_clip = store.chain_value(parent).expect("parent").clip;
        let child = store.extend_chain(
            parent,
            ChainOwn {
                effect: None,
                transform: Some(translate(TransformId::NONE, 2.0, 0.0)),
                ..ChainOwn::default()
            },
        );
        assert_eq!(
            store.chain_value(child).expect("child").clip,
            parent_clip,
            "子链继承父 clip 而不是新建"
        );
        assert_eq!(store.clip_count(), 1);
    }

    #[test]
    fn clearing_the_clip_drops_the_inherited_clip() {
        let mut store = ChainStore::new();
        let parent = clip_chain(
            &mut store,
            LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
            [0.0; 4],
        );
        let parent_clip = store.chain_clip(parent);
        assert!(!parent_clip.is_none(), "父链携带 clip");
        let child = store.extend_chain(
            parent,
            ChainOwn {
                clear_clip: true,
                transform: Some(translate(TransformId::NONE, 2.0, 0.0)),
                ..ChainOwn::default()
            },
        );
        assert_ne!(child, ChainId::NONE);
        assert_eq!(
            store.chain_clip(child),
            ClipId::NONE,
            "clear_clip 清掉父链继承的 clip"
        );
        assert_eq!(store.clip_count(), 1, "父链仍持有自己的 clip");
        assert_eq!(
            store.chain_clip(parent),
            parent_clip,
            "父链的 clip 不受子链 clear_clip 影响"
        );
    }

    #[test]
    fn chain_clip_reads_the_chain_and_defaults_to_none() {
        let mut store = ChainStore::new();
        let chain = clip_chain(
            &mut store,
            LogicalRect::new(px(3.0), px(4.0), px(5.0), px(6.0)),
            [0.0; 4],
        );
        let clip = store.chain_value(chain).expect("chain").clip;
        assert_eq!(store.chain_clip(chain), clip);
        assert_eq!(store.chain_clip(ChainId::NONE), ClipId::NONE);
        assert_eq!(
            store.chain_clip(ChainId::new(chain.index(), chain.generation() + 1)),
            ClipId::NONE,
            "generation 陈旧的 chain 读出 NONE"
        );
    }

    #[test]
    fn the_published_palettes_reject_stale_generations() {
        let mut store = ChainStore::new();
        let chain = clip_chain(
            &mut store,
            LogicalRect::new(px(1.0), px(2.0), px(8.0), px(8.0)),
            [4.0; 4],
        );
        let value = *store.chain_value(chain).expect("chain");
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let palettes = store.palettes();
        assert_eq!(palettes.chain(chain), Some(value));
        assert_eq!(
            palettes.chain(ChainId::new(chain.index(), chain.generation() + 1)),
            None,
            "generation 不匹配的 chain 读出 None"
        );
        assert_eq!(palettes.chain(ChainId::NONE), None);
        let node = palettes.clip_node(value.clip).expect("clip node");
        assert_eq!(
            node.rect,
            LogicalRect::new(px(1.0), px(2.0), px(8.0), px(8.0))
        );
        assert_eq!(node.corner_radius, [4.0; 4]);
        assert!(
            palettes
                .clip_node(ClipId::new(value.clip.index(), value.clip.generation() + 1))
                .is_none(),
            "generation 不匹配的 clip 读出 None"
        );
        assert!(palettes.clip_node(ClipId::NONE).is_none());
    }

    #[test]
    fn rebuilding_palettes_is_skipped_without_changes() {
        let mut store = ChainStore::new();
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let epoch = store.epoch();
        assert!(!store.rebuild_palettes(DevicePixelRatio::ONE));
        assert_eq!(store.epoch(), epoch);
        let _ = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: None,
                scroll: Some(scroll(0.0)),
                ..ChainOwn::default()
            },
        );
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        assert_eq!(store.epoch(), epoch + 1);
    }

    #[test]
    fn clearing_resets_every_table() {
        let mut store = ChainStore::new();
        let group = store.alloc_effect(effect(EffectId::NONE, 0.5));
        let _ = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: None,
                transform: Some(translate(TransformId::NONE, 1.0, 1.0)),
                clip: Some(rect_clip(
                    ClipId::NONE,
                    LogicalRect::new(px(0.0), px(0.0), px(2.0), px(2.0)),
                    [0.0; 4],
                )),
                scroll: Some(scroll(0.0)),
                ..ChainOwn::default()
            },
        );
        let _ = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: Some(group),
                ..ChainOwn::default()
            },
        );
        assert_eq!(store.effect_count(), 1);
        store.clear();
        assert_eq!(store.chain_count(), 0);
        assert_eq!(store.transform_count(), 0);
        assert_eq!(store.clip_count(), 0);
        assert_eq!(store.scroll_count(), 0);
        assert_eq!(store.effect_count(), 0);
    }

    fn group_chain(
        store: &mut ChainStore,
        parent_chain: ChainId,
        alpha: f32,
    ) -> (EffectId, ChainId) {
        let parent = store.chain_effect(parent_chain);
        let group = store.alloc_effect(effect(parent, alpha));
        let chain = store.extend_chain(
            parent_chain,
            ChainOwn {
                effect: Some(group),
                ..ChainOwn::default()
            },
        );
        (group, chain)
    }

    #[test]
    fn a_group_chain_is_interned_and_released_with_its_effect() {
        let mut store = ChainStore::new();
        let (group, chain) = group_chain(&mut store, ChainId::NONE, 0.5);
        assert_eq!(store.chain_effect(chain), group);
        assert_eq!(store.chain_count(), 1);
        assert_eq!(store.effect_count(), 1);
        store.release_chain(chain);
        assert_eq!(store.chain_count(), 0);
        assert_eq!(store.effect_count(), 0);
        assert!(store.effect_node(group).is_none());
    }

    #[test]
    fn an_effect_slot_gets_a_new_generation_after_release() {
        let mut store = ChainStore::new();
        let (group, chain) = group_chain(&mut store, ChainId::NONE, 0.5);
        store.release_chain(chain);
        let (fresh, _) = group_chain(&mut store, ChainId::NONE, 0.5);
        assert_eq!(fresh.index(), group.index());
        assert_ne!(fresh.generation(), group.generation());
    }

    #[test]
    fn updating_a_group_alpha_keeps_the_chain_and_marks_the_palette_dirty() {
        let mut store = ChainStore::new();
        let (group, chain) = group_chain(&mut store, ChainId::NONE, 0.5);
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        store.take_palette();
        assert!(store.set_effect_alpha(group, 0.25));
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        assert_eq!(store.palettes().effect(group).content(), 0.25);
        assert_eq!(store.chain_effect(chain), group, "α 变化不换 chain id");
        assert!(store.take_palette().is_some());
        assert!(store.take_palette().is_none(), "快照只取一次");
    }

    #[test]
    fn linear_groups_multiply_their_locals_for_the_content_alpha() {
        let mut store = ChainStore::new();
        let (wrapper, wrapper_chain) = group_chain(&mut store, ChainId::NONE, 0.5);
        let (_inner, inner_chain) = group_chain(&mut store, wrapper_chain, 0.5);
        let inner = store.chain_effect(inner_chain);
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        assert_eq!(store.effect_alpha(wrapper).linear_up, 1.0);
        assert_eq!(store.effect_alpha(wrapper).composite(), 0.5);
        let alpha = store.effect_alpha(inner);
        assert_eq!(alpha.local, 0.5);
        assert_eq!(alpha.linear_up, 0.5);
        assert_eq!(alpha.content(), 0.25, "A16: 0.5 × 0.5 = 0.25");
        assert_eq!(
            store.palettes().effect(inner).content(),
            0.25,
            "palette 与按需值一致（同一真源）"
        );
        assert_eq!(store.effect_alpha(wrapper).composite(), 0.5);
    }

    #[test]
    fn a_layer_ancestor_stops_the_linear_accumulation() {
        let mut store = ChainStore::new();
        let (_wrapper, wrapper_chain) = group_chain(&mut store, ChainId::NONE, 0.5);
        let (layer, layer_chain) = group_chain(&mut store, wrapper_chain, 0.5);
        assert!(store.set_effect_layer(layer, Channel::Layer, 0, LayerTarget::NONE));
        let (_inner, inner_chain) = group_chain(&mut store, layer_chain, 1.0);
        let inner = store.chain_effect(inner_chain);
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let layer_alpha = store.palettes().effect(layer);
        assert_eq!(layer_alpha.local, 0.5);
        assert_eq!(layer_alpha.linear_up, 0.5);
        assert_eq!(layer_alpha.content(), 1.0, "A11: 层内容 α_content ≡ 1");
        assert_eq!(
            layer_alpha.composite(),
            0.25,
            "A11: wrapper 0.5 × layer 0.5 = 0.25"
        );
        let inner_alpha = store.effect_alpha(inner);
        assert_eq!(inner_alpha.linear_up, 1.0, "Layer 边界切断 linear_up");
        assert_eq!(inner_alpha.content(), 1.0);
    }

    #[test]
    fn the_layer_table_maps_every_effect_to_its_nearest_layer_ancestor() {
        let mut store = ChainStore::new();
        let (_outer, outer_chain) = group_chain(&mut store, ChainId::NONE, 0.5);
        let (layer, layer_chain) = group_chain(&mut store, outer_chain, 0.5);
        assert!(store.set_effect_layer(layer, Channel::Layer, 0, LayerTarget::NONE));
        let (_inner, inner_chain) = group_chain(&mut store, layer_chain, 0.5);
        let outer = store.chain_effect(outer_chain);
        let inner = store.chain_effect(inner_chain);
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let palettes = store.palettes();
        assert_eq!(
            palettes.layer_of(outer.index()),
            0,
            "层外的 effect 不属于任何层"
        );
        assert_eq!(
            palettes.layer_of(layer.index()),
            layer.index() + 1,
            "层自身的 effect 就是它自己的最近层"
        );
        assert_eq!(palettes.layer_of(inner.index()), layer.index() + 1);
        assert_eq!(
            palettes.layer_of(u32::MAX),
            0,
            "无 effect 的 chunk 不属于任何层"
        );
        assert_eq!(
            palettes.content_alpha(inner.index()),
            0.5,
            "层内容只乘层内 α"
        );
        assert_eq!(palettes.effect(layer).composite(), 0.25, "wrapper × layer");
    }

    #[test]
    fn nested_layers_multiply_each_local_exactly_once() {
        let mut store = ChainStore::new();
        let (first, first_chain) = group_chain(&mut store, ChainId::NONE, 0.5);
        assert!(store.set_effect_layer(first, Channel::Layer, 0, LayerTarget::NONE));
        let (_linear, linear_chain) = group_chain(&mut store, first_chain, 0.5);
        let (second, _second_chain) = group_chain(&mut store, linear_chain, 0.5);
        assert!(store.set_effect_layer(second, Channel::Layer, 0, LayerTarget::NONE));
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let first_alpha = store.palettes().effect(first);
        let second_alpha = store.palettes().effect(second);
        assert_eq!(first_alpha.composite(), 0.5);
        assert_eq!(second_alpha.composite(), 0.25);
        assert_eq!(first_alpha.composite() * second_alpha.composite(), 0.125);
    }

    #[test]
    fn the_palette_alpha_accumulates_every_local_once() {
        let mut store = ChainStore::new();
        let (wrapper, wrapper_chain) = group_chain(&mut store, ChainId::NONE, 0.5);
        let (_inner, inner_chain) = group_chain(&mut store, wrapper_chain, 0.5);
        let inner = store.chain_effect(inner_chain);
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let alphas = store.palettes().alphas();
        assert_eq!(alphas[wrapper.index() as usize], 0.5);
        assert_eq!(alphas[inner.index() as usize], 0.25, "A16: 0.5 × 0.5");
        assert_eq!(store.effect_alpha(inner).content(), 0.25);
        assert_eq!(store.effect_alpha_content(EffectId::NONE), 1.0);
    }

    #[test]
    fn a_layer_channel_keeps_the_accumulated_alpha_for_the_palette() {
        let mut store = ChainStore::new();
        let (_wrapper, wrapper_chain) = group_chain(&mut store, ChainId::NONE, 0.5);
        let (layer, layer_chain) = group_chain(&mut store, wrapper_chain, 0.5);
        assert!(store.set_effect_layer(layer, Channel::Layer, 0, LayerTarget::NONE));
        let (_inner, inner_chain) = group_chain(&mut store, layer_chain, 0.5);
        let inner = store.chain_effect(inner_chain);
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        assert_eq!(
            store.effect_alpha(layer).content(),
            1.0,
            "Layer 组的 α_content 仍按设计恒 1"
        );
        let alphas = store.palettes().alphas();
        assert_eq!(alphas[layer.index() as usize], 0.25, "A2: 0.5 × 0.5");
        assert_eq!(alphas[inner.index() as usize], 0.125, "A3: 三层各乘一次");
    }

    #[test]
    fn the_effect_flags_expose_the_canvas_and_layer_pass_marks() {
        let mut store = ChainStore::new();
        let group =
            store.alloc_effect(EffectNode::new(EffectId::NONE, 0.5, EFFECT_FLAG_HAS_CANVAS));
        let node = store.effect_node(group).expect("effect");
        assert!(node.has_canvas());
        assert!(!node.layer_pass(), "未标记的 effect 不是 LayerPass 通道");
        let marked =
            store.alloc_effect(EffectNode::new(EffectId::NONE, 0.5, EFFECT_FLAG_LAYER_PASS));
        assert!(store.effect_node(marked).expect("effect").layer_pass());
    }

    #[test]
    fn an_alpha_only_change_shares_the_structural_palette_entries() {
        let mut store = ChainStore::new();
        let transformed = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                transform: Some(translate(TransformId::NONE, 4.0, 6.0)),
                ..ChainOwn::default()
            },
        );
        let _nested = group_chain(&mut store, transformed, 0.5);
        let (group, _chain) = group_chain(&mut store, ChainId::NONE, 0.5);
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        store.take_palette();
        let before = store.palettes().clone();
        assert!(store.set_effect_alpha(group, 0.25));
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let after = store.palettes();
        assert!(
            Arc::ptr_eq(&before.transforms, &after.transforms)
                && Arc::ptr_eq(&before.clips, &after.clips)
                && Arc::ptr_eq(&before.layers, &after.layers),
            "α 只改效果表：transform/clip/layer 表必须原样共享（不深拷贝）"
        );
        assert!(
            !Arc::ptr_eq(&before.effects, &after.effects)
                && !Arc::ptr_eq(&before.alpha, &after.alpha),
            "受影响的效果表必须换成新快照"
        );
        assert_eq!(after.effect(group).content(), 0.25);
        let update = store.take_palette().expect("palette");
        assert_eq!(update.values.effect(group).content(), 0.25);
        assert!(
            !store.rebuild_palettes(DevicePixelRatio::ONE),
            "排空后不再重建"
        );
    }

    #[test]
    fn the_palette_snapshot_covers_the_effect_entries() {
        let mut store = ChainStore::new();
        let (_group, _chain) = group_chain(&mut store, ChainId::NONE, 0.5);
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let update = store.take_palette().expect("palette");
        assert_eq!(update.values.effects().len(), 1);
        assert_eq!(update.values.effect(EffectId::new(0, 1)).local, 0.5);
        assert_eq!(update.values.effect(EffectId::NONE).content(), 1.0);
    }

    #[test]
    fn an_empty_effect_table_reads_as_a_flat_palette() {
        let mut store = ChainStore::new();
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let update = store.take_palette().expect("palette");
        assert!(update.values.effects().is_empty());
        assert_eq!(store.effect_alpha_content(EffectId::NONE), 1.0);
        assert_eq!(store.effect_channel(EffectId::NONE), None);
    }
}

#[cfg(test)]
mod motion_binding_tests {
    use super::{ChainId, ChainOwn, ChainStore, Channel, EffectId, EffectNode, LayerTarget};

    fn group(store: &mut ChainStore, parent_chain: ChainId, alpha: f32) -> (EffectId, ChainId) {
        let parent = store.chain_effect(parent_chain);
        let node = EffectNode::new(
            parent,
            alpha,
            crate::render::chain::EFFECT_FLAG_LAYER_PASS
                | crate::render::chain::EFFECT_FLAG_PALETTE_SUBTREE,
        );
        let effect = store.alloc_effect(node);
        let chain = store.extend_chain(
            parent_chain,
            ChainOwn {
                effect: Some(effect),
                ..ChainOwn::default()
            },
        );
        (effect, chain)
    }

    #[test]
    fn a_linear_group_binds_itself_and_its_linear_descendants() {
        let mut store = ChainStore::new();
        let (outer, outer_chain) = group(&mut store, ChainId::NONE, 0.5);
        let (inner, _) = group(&mut store, outer_chain, 0.5);
        let binding = store
            .motion_binding(outer.index(), 0.5)
            .expect("linear group must be driven by the compositor");
        let crate::render::motion::MotionBinding::Alpha {
            effect,
            local,
            divisor,
            alpha,
            linear_up,
        } = &binding
        else {
            panic!("linear 组必须绑定 α 通道：{binding:?}");
        };
        assert_eq!(*effect, outer.index());
        assert_eq!(
            *local, 0.5,
            "交棒 local 是该组自身的调色板值（含样式/弹层基础 α）"
        );
        assert_eq!(
            *divisor, 0.5,
            "交棒 divisor 只取动画通道值（求值期倍率 = 曲线值 / 交棒通道值）"
        );
        assert_eq!(
            alpha.as_ref(),
            &[outer.index(), inner.index()],
            "下层组的 α 槽位必须随外层曲线一起缩放"
        );
        assert_eq!(
            linear_up.as_ref(),
            &[inner.index()],
            "自身 linear_up 不含自己的 local，只有下层组需要重算"
        );
    }

    #[test]
    fn a_layer_group_binds_the_layer_alpha_table_and_its_whole_subtree() {
        let mut store = ChainStore::new();
        let (layer, layer_chain) = group(&mut store, ChainId::NONE, 0.5);
        assert!(store.set_effect_layer(
            layer,
            Channel::Layer,
            crate::render::chain::EFFECT_FLAG_LAYER_PASS
                | crate::render::chain::EFFECT_FLAG_PALETTE_SUBTREE,
            LayerTarget::NONE,
        ));
        let (inner, _) = group(&mut store, layer_chain, 0.5);
        let binding = store
            .motion_binding(layer.index(), 0.4)
            .expect("Layer 组必须能交棒到 layer α 表");
        let crate::render::motion::MotionBinding::LayerAlpha {
            layer_slot,
            alpha,
            local,
        } = &binding
        else {
            panic!("Layer 组必须绑定 layer α 表：{binding:?}");
        };
        assert_eq!(
            *layer_slot,
            layer.index() + 1,
            "layer α 表槽位 = 层 effect 索引 + 1（槽 0 恒等）"
        );
        assert_eq!(
            alpha.as_ref(),
            &[layer.index(), inner.index()],
            "层子树（含嵌套组）的调色板 α 槽位都要按同一倍率缩放（层 pass 关闭的回退路径）"
        );
        assert_eq!(
            *local, 0.4,
            "local 是交棒瞬间的动画通道 α，GPU 倍率 = 曲线值 / local"
        );
        assert_eq!(store.effect_alpha_slot(layer), 0, "未交棒时槽位必须是 0");
        assert!(store.set_effect_alpha_slot(layer, *layer_slot));
        assert_eq!(store.effect_alpha_slot(layer), *layer_slot);
        assert!(store.clear_layer_alpha_slot(*layer_slot));
        assert_eq!(store.effect_alpha_slot(layer), 0, "收敛/取消后必须清槽");
    }

    #[test]
    fn a_linear_group_above_a_layer_still_refuses_the_binding() {
        let mut store = ChainStore::new();
        let (outer, outer_chain) = group(&mut store, ChainId::NONE, 0.5);
        let (inner, _) = group(&mut store, outer_chain, 0.5);
        assert!(store.set_effect_layer(inner, Channel::Layer, 0, LayerTarget::NONE));
        assert!(
            store.motion_binding(outer.index(), 0.5).is_none(),
            "含 Layer 下层的 Linear 组不得交棒（层合成 α 需要重新烘焙）"
        );
    }

    #[test]
    fn the_compositor_palette_patch_matches_a_rebuilt_authoritative_palette() {
        use std::time::{Duration, Instant};

        use crate::{
            interaction::Easing,
            math::DevicePixelRatio,
            render::motion::{MotionTable, MotionTrack, MotionValue},
        };

        let mut store = ChainStore::new();
        let (outer, outer_chain) = group(&mut store, ChainId::NONE, 0.5);
        let (inner, _) = group(&mut store, outer_chain, 0.5);
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let binding = store.motion_binding(outer.index(), 0.5).expect("binding");
        let start = Instant::now();
        let table = MotionTable::new(vec![MotionTrack {
            binding,
            value: MotionValue::Scalar {
                from: 0.5,
                to: 0.25,
            },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(1),
                easing: Easing::Linear,
            },
        }]);
        let evaluation = table.evaluate(start + Duration::from_millis(1));
        let patched = store
            .palettes()
            .with_motion(&evaluation, 99)
            .expect("light patch");
        assert_eq!(patched.epoch(), 99, "epoch 必须变（否则 GPU 不重传）");
        assert!(store.set_effect_alpha(outer, 0.25));
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let authoritative = store.palettes();
        assert_eq!(patched.effects().len(), authoritative.effects().len());
        for (index, (left, right)) in patched
            .effects()
            .iter()
            .zip(authoritative.effects().iter())
            .enumerate()
        {
            assert!(
                (left.local - right.local).abs() < 1e-6,
                "槽 {index} local: {} vs {}",
                left.local,
                right.local
            );
            assert!(
                (left.linear_up - right.linear_up).abs() < 1e-6,
                "槽 {index} linear_up: {} vs {}",
                left.linear_up,
                right.linear_up
            );
        }
        assert_eq!(patched.alpha[outer.index() as usize], 0.25);
        assert_eq!(patched.alpha[inner.index() as usize], 0.125);
        assert_eq!(patched.alpha, authoritative.alpha);
    }

    #[test]
    fn a_style_alpha_group_patches_the_palette_like_a_rebuilt_authority() {
        use std::time::{Duration, Instant};

        use crate::{
            interaction::Easing,
            math::DevicePixelRatio,
            render::motion::{MotionTable, MotionTrack, MotionValue},
        };

        let mut store = ChainStore::new();
        let (outer, outer_chain) = group(&mut store, ChainId::NONE, 0.25);
        let (inner, _) = group(&mut store, outer_chain, 0.5);
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let binding = store.motion_binding(outer.index(), 0.5).expect("binding");
        let start = Instant::now();
        let table = MotionTable::new(vec![MotionTrack {
            binding,
            value: MotionValue::Scalar { from: 0.5, to: 1.0 },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(100),
                easing: Easing::Linear,
            },
        }]);
        let evaluation = table.evaluate(start + Duration::from_millis(50));
        let patched = store
            .palettes()
            .with_motion(&evaluation, 131)
            .expect("light patch");
        assert!(store.set_effect_alpha(outer, 0.375));
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let authoritative = store.palettes();
        for (index, (left, right)) in patched
            .effects()
            .iter()
            .zip(authoritative.effects().iter())
            .enumerate()
        {
            assert!(
                (left.local - right.local).abs() < 1e-6,
                "槽 {index} local: {} vs {}（样式/弹层基础 α 不得被 divisor 吃掉）",
                left.local,
                right.local
            );
            assert!(
                (left.linear_up - right.linear_up).abs() < 1e-6,
                "槽 {index} linear_up: {} vs {}",
                left.linear_up,
                right.linear_up
            );
        }
        assert_eq!(patched.alpha, authoritative.alpha);
        assert!((patched.alpha[outer.index() as usize] - 0.375).abs() < 1e-6);
        assert!((patched.alpha[inner.index() as usize] - 0.1875).abs() < 1e-6);
    }

    #[test]
    fn simultaneous_nested_tracks_patch_the_palette_like_a_rebuilt_authority() {
        use std::time::{Duration, Instant};

        use crate::{
            interaction::Easing,
            math::DevicePixelRatio,
            render::motion::{MotionTable, MotionTrack, MotionValue},
        };

        let mut store = ChainStore::new();
        let (outer, outer_chain) = group(&mut store, ChainId::NONE, 0.8);
        let (inner, _) = group(&mut store, outer_chain, 0.8);
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let outer_binding = store
            .motion_binding(outer.index(), 0.8)
            .expect("outer binding");
        let inner_binding = store
            .motion_binding(inner.index(), 0.8)
            .expect("inner binding");
        let start = Instant::now();
        let track = |binding, from: f32, to: f32| MotionTrack {
            binding,
            value: MotionValue::Scalar { from, to },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(100),
                easing: Easing::Linear,
            },
        };
        let table = MotionTable::new(vec![
            track(outer_binding, 0.8, 0.4),
            track(inner_binding, 0.8, 0.4),
        ]);
        let evaluation = table.evaluate(start + Duration::from_millis(50));
        let patched = store
            .palettes()
            .with_motion(&evaluation, 120)
            .expect("light patch");
        assert_eq!(patched.epoch(), 120, "epoch 必须变（否则 GPU 不重传）");
        assert!(store.set_effect_alpha(outer, 0.6));
        assert!(store.set_effect_alpha(inner, 0.6));
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let authoritative = store.palettes();
        assert_eq!(patched.effects().len(), authoritative.effects().len());
        for (index, (left, right)) in patched
            .effects()
            .iter()
            .zip(authoritative.effects().iter())
            .enumerate()
        {
            assert!(
                (left.local - right.local).abs() < 1e-6,
                "槽 {index} local: {} vs {}",
                left.local,
                right.local
            );
            assert!(
                (left.linear_up - right.linear_up).abs() < 1e-6,
                "槽 {index} linear_up: {} vs {}",
                left.linear_up,
                right.linear_up
            );
        }
        assert_eq!(patched.alpha, authoritative.alpha);
        assert!(
            (patched.alpha[outer.index() as usize] - 0.6).abs() < 1e-6,
            "外层曲线值"
        );
        assert!(
            (patched.alpha[inner.index() as usize] - 0.36).abs() < 1e-6,
            "内层必须是父子两条曲线之积（0.6 × 0.6）"
        );
    }

    #[test]
    fn a_group_outside_the_palette_subtree_refuses_the_binding() {
        let mut store = ChainStore::new();
        let effect = store.alloc_effect(EffectNode::new(EffectId::NONE, 0.5, 0));
        assert!(
            store.motion_binding(effect.index(), 0.5).is_none(),
            "没有 palette_subtree 标记的组没有调色板通道"
        );
    }

    #[test]
    fn palette_rebuilds_when_scale_changes_without_dirty() {
        use crate::math::{DevicePixelRatio, LogicalPoint, px};

        let mut store = ChainStore::new();
        let translate = store.alloc_translate(LogicalPoint::new(px(3.0), px(2.0)));
        let slot = translate.index() + 1;
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        assert_eq!(store.palettes().slot_translate(slot), [3.0, 2.0]);
        assert_eq!(
            store.palettes().slot_translate_exact(slot),
            Some([3.0, 2.0])
        );
        assert!(store.rebuild_palettes(DevicePixelRatio::new(1.25).expect("scale")));
        assert_eq!(store.palettes().slot_translate(slot), [4.0, 3.0]);
        assert_eq!(
            store.palettes().slot_translate_exact(slot),
            Some([3.75, 2.5])
        );
    }

    #[test]
    fn the_translate_patch_only_touches_the_bound_palette_slots() {
        use crate::{
            math::{DevicePixelRatio, LogicalPoint, px},
            render::motion::MotionEvaluation,
        };

        let mut store = ChainStore::new();
        let first = store.alloc_translate(LogicalPoint::new(px(10.0), px(20.0)));
        let second = store.alloc_translate(LogicalPoint::new(px(-4.0), px(6.0)));
        let scale = DevicePixelRatio::new(2.0).expect("scale");
        assert!(store.rebuild_palettes(scale));
        let slots = [
            super::translate_slot(first.index()).expect("slot"),
            super::translate_slot(second.index()).expect("slot"),
        ];
        assert_eq!(
            store.palettes().slot_translate(slots[0]),
            [20.0, 40.0],
            "调色板出口是设备像素"
        );
        let evaluation = MotionEvaluation {
            translates: smallvec::smallvec![(slots[0], [100.0, 200.0])],
            ..MotionEvaluation::default()
        };
        let patched = store
            .palettes()
            .with_motion(&evaluation, 77)
            .expect("translate patch");
        assert_eq!(patched.epoch(), 77);
        assert_eq!(
            patched.slot_translate(slots[0]),
            [100.0, 200.0],
            "绑定的槽位必须换成合成器求值"
        );
        assert_eq!(
            patched.slot_translate(slots[1]),
            [-8.0, 12.0],
            "未绑定的槽位必须逐字节保留"
        );
        assert_eq!(
            store.palettes().slot_translate(slots[0]),
            [20.0, 40.0],
            "权威调色板不得被 patch 改写"
        );
        assert!(
            store
                .palettes()
                .with_motion(&MotionEvaluation::default(), 78)
                .is_none(),
            "空求值不得产生新调色板（避免无谓的 GPU 重传）"
        );
    }

    #[test]
    fn the_scale_patch_only_touches_the_bound_palette_slots() {
        use crate::{
            math::{DevicePixelRatio, LogicalPoint, Vec2, px},
            render::motion::MotionEvaluation,
        };

        let mut store = ChainStore::new();
        let first = store.alloc_translate(LogicalPoint::new(px(10.0), px(20.0)));
        let second = store.alloc_translate(LogicalPoint::new(px(-4.0), px(6.0)));
        assert!(store.set_scale_at(first.index(), Vec2::splat(1.5)));
        assert!(store.rebuild_palettes(DevicePixelRatio::new(2.0).expect("scale")));
        let slots = [
            super::translate_slot(first.index()).expect("slot"),
            super::translate_slot(second.index()).expect("slot"),
        ];
        assert_eq!(
            store.palettes().slot_transform(slots[0]),
            [20.0, 40.0, 1.5, 1.5],
            "调色板出口是 [设备平移, 缩放]"
        );
        assert_eq!(
            store.palettes().slot_transform(slots[1]),
            [-8.0, 12.0, 1.0, 1.0],
            "未缩放的槽位恒 1"
        );
        let evaluation = MotionEvaluation {
            scales: smallvec::smallvec![(slots[0], [0.25, 0.25])],
            ..MotionEvaluation::default()
        };
        let patched = store
            .palettes()
            .with_motion(&evaluation, 77)
            .expect("scale patch");
        assert_eq!(patched.slot_scale(slots[0]), Vec2::splat(0.25));
        assert_eq!(
            patched.slot_translate(slots[0]),
            [20.0, 40.0],
            "缩放 patch 不得改动平移通道"
        );
        assert_eq!(
            patched.slot_transform(slots[1]),
            [-8.0, 12.0, 1.0, 1.0],
            "未绑定的槽位必须逐字节保留"
        );
        let both = MotionEvaluation {
            translates: smallvec::smallvec![(slots[0], [70.0, 90.0])],
            scales: smallvec::smallvec![(slots[0], [2.0, 2.0])],
            ..MotionEvaluation::default()
        };
        let patched = store
            .palettes()
            .with_motion(&both, 78)
            .expect("combined patch");
        assert_eq!(
            patched.slot_transform(slots[0]),
            [70.0, 90.0, 2.0, 2.0],
            "平移与缩放是同一槽位的两个独立通道"
        );
        assert_eq!(
            store.palettes().slot_transform(slots[0]),
            [20.0, 40.0, 1.5, 1.5],
            "权威调色板不得被 patch 改写"
        );
    }

    #[test]
    fn a_color_slot_is_retired_across_three_palette_epochs_before_reuse() {
        use crate::math::{DevicePixelRatio, LogicalPoint};

        let mut store = ChainStore::new();
        let (slot, generation) = store.alloc_color_slot();
        assert_eq!(slot, 1, "首个颜色槽位是 palette 槽 1（槽 0 是恒等入口）");
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        assert_eq!(store.palettes().device_transforms().len(), 8 * 2);
        store.release_color_slot(slot, generation);
        assert_eq!(store.retired_color_count(), 1, "释放必须先进入退休队列");
        let (reused_immediately, reused_generation) = store.alloc_color_slot();
        assert_ne!(
            reused_immediately, slot,
            "同一 palette epoch 内不得复用刚退休的槽位（旧场景可能仍在渲染）"
        );
        store.release_color_slot(reused_immediately, reused_generation);
        for _ in 0..4 {
            let dirty = store.alloc_translate(LogicalPoint::ZERO);
            assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
            store.release_translate(dirty);
        }
        assert_eq!(
            store.retired_color_count(),
            0,
            "退休满 3 个 palette epoch 后必须真正回收"
        );
        let mut recycled = Vec::with_capacity(3);
        for _ in 0..3 {
            let (reused, _) = store.alloc_color_slot();
            recycled.push(reused);
        }
        assert!(
            recycled.contains(&slot) || recycled.contains(&reused_immediately),
            "回收后的槽位必须进入可复用池（得到 {recycled:?}）"
        );
    }

    #[test]
    fn a_transform_slot_carries_identity_color_entries_and_accepts_channel_patches() {
        use crate::{
            math::{DevicePixelRatio, LogicalPoint, px},
            render::motion::{ColorChannel, MotionEvaluation},
        };

        let mut store = ChainStore::new();
        let first = store.alloc_translate(LogicalPoint::new(px(10.0), px(20.0)));
        let second = store.alloc_translate(LogicalPoint::new(px(-4.0), px(6.0)));
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let slots = [
            super::translate_slot(first.index()).expect("slot"),
            super::translate_slot(second.index()).expect("slot"),
        ];
        for slot in slots {
            for channel in [
                ColorChannel::Fill,
                ColorChannel::Border,
                ColorChannel::Foreground,
            ] {
                assert_eq!(
                    store.palettes().slot_color(slot, channel),
                    ([1.0, 1.0, 1.0, 1.0], [0.0, 0.0, 0.0, 0.0]),
                    "{channel:?} 未补丁槽位的颜色通道必须恒等"
                );
            }
        }
        assert_eq!(
            store.palettes().slot_color(0, ColorChannel::Fill),
            ([1.0, 1.0, 1.0, 1.0], [0.0, 0.0, 0.0, 0.0]),
            "槽 0 的颜色补丁入口是恒等"
        );
        assert_eq!(
            store.palettes().device_transforms().len(),
            8 * (second.index() as usize + 2),
            "调色板是逐槽八条 float4：[仿射, 旋转, fill*, border*, foreground*]"
        );
        let evaluation = MotionEvaluation {
            colors: smallvec::smallvec![(slots[0], ColorChannel::Fill, 0.25, [1.0, 0.0, 0.0, 0.5])],
            ..MotionEvaluation::default()
        };
        assert!(!evaluation.is_empty(), "只有颜色补丁的求值也是非空 motion");
        let patched = store
            .palettes()
            .with_motion(&evaluation, 88)
            .expect("fill patch");
        assert_eq!(patched.epoch(), 88, "epoch 必须变（否则 GPU 不重传）");
        assert_eq!(
            patched.slot_color(slots[0], ColorChannel::Fill),
            ([0.25; 4], [1.0, 0.0, 0.0, 0.5]),
            "颜色乘是逐通道标量、颜色加是逐通道绝对量"
        );
        for channel in [ColorChannel::Border, ColorChannel::Foreground] {
            assert_eq!(
                patched.slot_color(slots[0], channel),
                ([1.0, 1.0, 1.0, 1.0], [0.0, 0.0, 0.0, 0.0]),
                "{channel:?} 未被补丁的通道必须保持恒等"
            );
        }
        assert_eq!(
            patched.slot_transform(slots[0]),
            store.palettes().slot_transform(slots[0]),
            "颜色补丁不得改动仿射入口"
        );
        assert_eq!(
            patched.slot_rotation(slots[0]),
            store.palettes().slot_rotation(slots[0]),
            "颜色补丁不得改动旋转入口"
        );
        for channel in [
            ColorChannel::Fill,
            ColorChannel::Border,
            ColorChannel::Foreground,
        ] {
            assert_eq!(
                patched.slot_color(slots[1], channel),
                ([1.0, 1.0, 1.0, 1.0], [0.0, 0.0, 0.0, 0.0]),
                "未绑定槽位的 {channel:?} 通道必须保持恒等"
            );
        }
        assert_eq!(
            store.palettes().slot_color(slots[0], ColorChannel::Fill),
            ([1.0, 1.0, 1.0, 1.0], [0.0, 0.0, 0.0, 0.0]),
            "权威调色板不得被补丁改写"
        );
        let rebuilt = store.palettes().with_motion(&evaluation, 88).expect("same");
        assert_eq!(
            rebuilt.slot_color(slots[0], ColorChannel::Fill),
            patched.slot_color(slots[0], ColorChannel::Fill),
            "同一补丁必须确定"
        );
    }

    #[test]
    fn a_transform_slot_carries_an_interleaved_rotation_entry() {
        use crate::math::{DevicePixelRatio, LogicalPoint, px};

        let mut store = ChainStore::new();
        let transform = store.alloc_translate(LogicalPoint::new(px(10.0), px(20.0)));
        let index = transform.index();
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let identity = store.palettes().slot_rotation(0);
        assert_eq!(identity, [1.0, 0.0, 0.0, 0.0], "槽 0 的旋转是恒等");
        assert_eq!(
            store.palettes().slot_rotation(index + 1),
            [1.0, 0.0, 0.0, 0.0],
            "未旋转槽位的旋转入口是恒等"
        );
        assert_eq!(
            store.palettes().slot_transform(index + 1),
            [10.0, 20.0, 1.0, 1.0]
        );
        let pivot = LogicalPoint::new(px(30.0), px(40.0));
        assert!(store.set_rotation_at(index, std::f32::consts::FRAC_PI_2, pivot));
        assert!(!store.set_rotation_at(index, std::f32::consts::FRAC_PI_2, pivot));
        assert!(store.rebuild_palettes(DevicePixelRatio::new(2.0).expect("scale")));
        let rotation = store.palettes().slot_rotation(index + 1);
        assert!(
            (rotation[0] - 0.0).abs() < 1.0e-6 && (rotation[1] - 1.0).abs() < 1.0e-6,
            "旋转入口必须是 (cos, sin)：{rotation:?}"
        );
        assert_eq!(
            [rotation[2], rotation[3]],
            [80.0, 120.0],
            "枢轴是累计设备锚点：平移 (10,20) × DPR 2 + 局部 (30,40) × DPR 2"
        );
        assert_eq!(
            store.palettes().device_transforms().len(),
            8 * (index as usize + 2),
            "调色板是逐槽八条 float4（仿射 + 旋转 + 三条颜色通道的乘/加）"
        );
        assert!(store.clear_rotation_at(index));
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        assert_eq!(
            store.palettes().slot_rotation(index + 1),
            [1.0, 0.0, 0.0, 0.0],
            "清除旋转必须回到恒等"
        );
    }

    #[test]
    fn the_rotation_patch_only_touches_the_bound_rotation_entry() {
        use crate::{
            math::{DevicePixelRatio, LogicalPoint, px},
            render::motion::MotionEvaluation,
        };

        let mut store = ChainStore::new();
        let first = store.alloc_translate(LogicalPoint::new(px(10.0), px(20.0)));
        let second = store.alloc_translate(LogicalPoint::new(px(-4.0), px(6.0)));
        assert!(store.rebuild_palettes(DevicePixelRatio::ONE));
        let slots = [
            super::translate_slot(first.index()).expect("slot"),
            super::translate_slot(second.index()).expect("slot"),
        ];
        let evaluation = MotionEvaluation {
            rotations: smallvec::smallvec![(slots[0], 1.0, [50.0, 60.0])],
            ..MotionEvaluation::default()
        };
        assert!(!evaluation.is_empty(), "只有旋转的求值也是非空 motion");
        let patched = store
            .palettes()
            .with_motion(&evaluation, 91)
            .expect("rotation patch");
        let rotation = patched.slot_rotation(slots[0]);
        assert!(
            (rotation[0] - 1.0f32.cos()).abs() < 1.0e-6
                && (rotation[1] - 1.0f32.sin()).abs() < 1.0e-6,
            "旋转 patch 必须写入 cos/sin：{rotation:?}"
        );
        assert_eq!(
            [rotation[2], rotation[3]],
            [60.0, 80.0],
            "相对枢轴必须叠加仿射平移后按设备像素写入：平移 (10,20) + 局部 (50,60)"
        );
        assert_eq!(
            patched.slot_transform(slots[0]),
            [10.0, 20.0, 1.0, 1.0],
            "旋转 patch 不得改动仿射入口"
        );
        assert_eq!(
            patched.slot_rotation(slots[1]),
            [1.0, 0.0, 0.0, 0.0],
            "未绑定槽位的旋转入口必须逐字节保留"
        );
        assert_eq!(
            store.palettes().slot_rotation(slots[0]),
            [1.0, 0.0, 0.0, 0.0],
            "权威调色板不得被 patch 改写"
        );
    }
}
