use windows::Win32::Graphics::{
    Direct3D12::*,
    Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_SAMPLE_DESC},
};

use crate::{
    error::EngineError,
    paint::instance::FrameOp,
    render::{
        chain::Palettes,
        layer::{LayerFormat, LayerOp, LayerTarget},
        retire::GpuResourceHandle,
        windows::{
            device::{SharedGpu, init_error_from},
            pipeline::LAYER_SRVS,
        },
    },
};

pub(crate) const LAYER_POOL_BUDGET_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) const LAYER_POOL_MAX_TARGETS: usize = LAYER_SRVS as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct LayerTargetKey {
    physical: [u32; 2],
    format: LayerFormat,
}

impl LayerTargetKey {
    fn of(target: LayerTarget) -> Option<Self> {
        if target.is_none() {
            return None;
        }
        let physical = target.physical_size();
        if physical[0] == 0 || physical[1] == 0 {
            return None;
        }
        Some(Self {
            physical,
            format: target.format(),
        })
    }

    pub(crate) const fn physical(self) -> [u32; 2] {
        self.physical
    }

    pub(crate) const fn format(self) -> LayerFormat {
        self.format
    }

    pub(crate) fn bytes(self) -> u64 {
        let [width, height] = self.physical;
        u64::from(width) * u64::from(height) * 4
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LayerPoolPlan {
    pub create: Vec<LayerTargetKey>,
    pub evict: Vec<LayerTargetKey>,
    pub over_budget: bool,
}

#[derive(Clone, Debug, Default)]
struct LayerTargetPool {
    live: Vec<LayerTargetKey>,
}

impl LayerTargetPool {
    fn plan_frame(&mut self, layers: &[LayerOp]) -> LayerPoolPlan {
        let mut wanted: Vec<LayerTargetKey> = Vec::with_capacity(layers.len());
        for layer in layers {
            if layer.composite <= 0.0 || !layer.composite.is_finite() {
                continue;
            }
            if let Some(key) = LayerTargetKey::of(layer.target)
                && !wanted.contains(&key)
            {
                wanted.push(key);
            }
        }
        let mut admitted: Vec<LayerTargetKey> = Vec::with_capacity(wanted.len());
        let mut admitted_bytes = 0u64;
        let mut over_budget = false;
        for key in wanted {
            let fits = admitted.len() < LAYER_POOL_MAX_TARGETS
                && admitted_bytes.saturating_add(key.bytes()) <= LAYER_POOL_BUDGET_BYTES;
            if fits {
                admitted_bytes = admitted_bytes.saturating_add(key.bytes());
                admitted.push(key);
            } else {
                over_budget = true;
            }
        }
        let mut plan = LayerPoolPlan {
            create: Vec::with_capacity(admitted.len()),
            evict: Vec::new(),
            over_budget,
        };
        for key in &self.live {
            if !admitted.contains(key) {
                plan.evict.push(*key);
            }
        }
        self.live.retain(|key| admitted.contains(key));
        for key in &admitted {
            if !self.live.contains(key) {
                self.live.push(*key);
                plan.create.push(*key);
            }
        }
        plan
    }

    fn reset(&mut self) {
        self.live.clear();
    }

    #[cfg(test)]
    fn live_bytes(&self) -> u64 {
        self.live.iter().map(|key| key.bytes()).sum()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LayerPassPlan {
    pub enabled: bool,
}

impl LayerPassPlan {
    pub(crate) fn evaluate(layers: &[LayerOp], pool: &LayerPoolPlan) -> Self {
        let mut blocked = pool.over_budget || layers.len() != 1;
        let mut keys: Vec<LayerTargetKey> = Vec::with_capacity(layers.len());
        for layer in layers {
            let nested = layer.depth > 0 || layer.nested > 0;
            let targetless = layer.composite > 0.0 && layer.target.is_none();
            let contentless =
                layer.composite > 0.0 && (layer.content.is_empty() || !layer.complete);
            let alpha_invalid =
                !(0.0..=1.0).contains(&layer.composite) || !layer.composite.is_finite();
            blocked |= nested || targetless || contentless || alpha_invalid;
            if let Some(key) = LayerTargetKey::of(layer.target) {
                blocked |= keys.contains(&key);
                keys.push(key);
            }
        }
        Self { enabled: !blocked }
    }
}

pub(crate) fn single_layer_draw<'a>(
    layers: &'a [LayerOp],
    palette: Option<&Palettes>,
    ops: &[FrameOp],
) -> Option<&'a LayerOp> {
    let [layer] = layers else {
        return None;
    };
    if layer.effect.is_none() || layer.depth > 0 || layer.nested > 0 || !layer.complete {
        return None;
    }
    if layer.composite <= 0.0 || !(0.0..=1.0).contains(&layer.composite) {
        return None;
    }
    let palette = palette?;
    let composite = palette.composite_alpha(layer.effect.index());
    if composite <= 0.0 || !(0.0..=1.0).contains(&composite) {
        return None;
    }
    let id = layer.effect.index().saturating_add(1);
    let mut content = 0usize;
    for op in ops {
        if palette.layer_of(op.effect()) != id {
            continue;
        }
        if matches!(op, FrameOp::Geometry { .. }) {
            return None;
        }
        content = content.saturating_add(1);
    }
    (content != 0).then_some(layer)
}

pub(crate) struct LayerTargets {
    heap: ID3D12DescriptorHeap,
    srv_base: u32,
    free_rtv: Vec<u32>,
    resident: Vec<LayerResident>,
    pool: LayerTargetPool,
    enabled: bool,
    active: bool,
}

struct LayerResident {
    key: LayerTargetKey,
    handle: GpuResourceHandle,
    slot: u32,
    texture: ID3D12Resource,
    state: D3D12_RESOURCE_STATES,
}

impl LayerTargets {
    pub(crate) fn new(shared: &SharedGpu, srv_base: u32) -> Result<Self, EngineError> {
        let heap: ID3D12DescriptorHeap = unsafe {
            shared
                .raw()
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: LAYER_POOL_MAX_TARGETS as u32,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                    NodeMask: 0,
                })
        }
        .map_err(|error| init_error_from("CreateDescriptorHeap(layer RTV)", error))?;
        let mut free_rtv = Vec::with_capacity(LAYER_POOL_MAX_TARGETS);
        free_rtv.extend((0..LAYER_POOL_MAX_TARGETS as u32).rev());
        Ok(Self {
            heap,
            srv_base,
            free_rtv,
            resident: Vec::with_capacity(LAYER_POOL_MAX_TARGETS),
            pool: LayerTargetPool::default(),
            enabled: false,
            active: false,
        })
    }

    #[cfg(test)]
    pub(crate) fn enable(&mut self) {
        self.enabled = true;
    }

    pub(crate) const fn active(&self) -> bool {
        self.active
    }

    pub(crate) fn sync(
        &mut self,
        shared: &SharedGpu,
        layers: &[LayerOp],
    ) -> Result<bool, EngineError> {
        if !self.enabled {
            self.release_all(shared);
            return Ok(false);
        }
        let plan = self.pool.plan_frame(layers);
        if !LayerPassPlan::evaluate(layers, &plan).enabled {
            self.release_all(shared);
            return Ok(false);
        }
        for key in &plan.evict {
            self.evict(shared, *key);
        }
        for key in &plan.create {
            self.create(shared, *key)?;
        }
        self.active = true;
        Ok(true)
    }

    pub(crate) fn release_all(&mut self, shared: &SharedGpu) {
        self.active = false;
        for entry in std::mem::take(&mut self.resident) {
            let _ = shared.release(entry.handle);
            self.free_rtv.push(entry.slot);
        }
        self.pool.reset();
    }

    fn resident_of(&self, target: LayerTarget) -> Option<&LayerResident> {
        let key = LayerTargetKey::of(target)?;
        self.resident.iter().find(|entry| entry.key == key)
    }

    pub(crate) fn rtv(
        &self,
        shared: &SharedGpu,
        target: LayerTarget,
    ) -> Option<D3D12_CPU_DESCRIPTOR_HANDLE> {
        let entry = self.resident_of(target)?;
        Some(rtv_handle(shared.raw(), &self.heap, entry.slot))
    }

    pub(crate) fn srv(
        &self,
        shared: &SharedGpu,
        target: LayerTarget,
    ) -> Option<D3D12_GPU_DESCRIPTOR_HANDLE> {
        let entry = self.resident_of(target)?;
        Some(shared.srv_heap().layer_table(self.srv_base, entry.slot))
    }

    pub(crate) fn prepare_sample(&mut self, list: &ID3D12GraphicsCommandList) {
        for entry in &mut self.resident {
            if entry.state == D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                continue;
            }
            transition_texture(
                list,
                &entry.texture,
                entry.state,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            );
            entry.state = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
        }
    }

    pub(crate) fn prepare_render(&mut self, list: &ID3D12GraphicsCommandList) {
        for entry in &mut self.resident {
            if entry.state == D3D12_RESOURCE_STATE_RENDER_TARGET {
                continue;
            }
            transition_texture(
                list,
                &entry.texture,
                entry.state,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            );
            entry.state = D3D12_RESOURCE_STATE_RENDER_TARGET;
        }
    }

    fn create(&mut self, shared: &SharedGpu, key: LayerTargetKey) -> Result<(), EngineError> {
        let Some(slot) = self.free_rtv.pop() else {
            return Err(EngineError::AppInit {
                detail: smol_str::SmolStr::new_static("layer target descriptors exhausted"),
            });
        };
        let texture = create_target(shared.raw(), key)?;
        let handle = shared.allocate(texture.clone());
        let rtv = rtv_handle(shared.raw(), &self.heap, slot);
        create_render_target_view(shared.raw(), &texture, format_of(key.format()), rtv);
        shared
            .srv_heap()
            .write_layer(shared.raw(), self.srv_base, slot, &texture);
        self.resident.push(LayerResident {
            key,
            handle,
            slot,
            texture,
            state: D3D12_RESOURCE_STATE_RENDER_TARGET,
        });
        Ok(())
    }

    fn evict(&mut self, shared: &SharedGpu, key: LayerTargetKey) {
        let Some(index) = self.resident.iter().position(|entry| entry.key == key) else {
            return;
        };
        let entry = self.resident.swap_remove(index);
        let _ = shared.release(entry.handle);
        self.free_rtv.push(entry.slot);
    }

    #[cfg(test)]
    fn resident(&self) -> usize {
        self.resident.len()
    }

    #[cfg(test)]
    fn resident_bytes(&self) -> u64 {
        self.resident.iter().map(|entry| entry.key.bytes()).sum()
    }
}

fn format_of(format: LayerFormat) -> DXGI_FORMAT {
    match format {
        LayerFormat::Bgra8 => DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
    }
}

fn rtv_handle(
    device: &ID3D12Device,
    heap: &ID3D12DescriptorHeap,
    index: u32,
) -> D3D12_CPU_DESCRIPTOR_HANDLE {
    let size = unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) };
    let start = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
    D3D12_CPU_DESCRIPTOR_HANDLE {
        ptr: start.ptr + index as usize * size as usize,
    }
}

fn create_target(
    device: &ID3D12Device,
    key: LayerTargetKey,
) -> Result<ID3D12Resource, EngineError> {
    let physical = key.physical();
    let format = format_of(key.format());
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(physical[0]),
        Height: physical[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..D3D12_RESOURCE_DESC::default()
    };
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
        MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
    };
    let clear = D3D12_CLEAR_VALUE {
        Format: format,
        Anonymous: D3D12_CLEAR_VALUE_0 {
            Color: [0.0, 0.0, 0.0, 0.0],
        },
    };
    let mut out: Option<ID3D12Resource> = None;
    unsafe {
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            Some(&clear),
            &mut out,
        )
    }
    .map_err(|error| init_error_from("CreateCommittedResource(layer target)", error))?;
    out.ok_or_else(|| EngineError::AppInit {
        detail: smol_str::SmolStr::new_static("d3d12 layer target missing"),
    })
}

fn transition_texture(
    list: &ID3D12GraphicsCommandList,
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) {
    let mut barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: core::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: core::mem::ManuallyDrop::new(Some(resource.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    };
    unsafe { list.ResourceBarrier(core::slice::from_ref(&barrier)) };
    unsafe {
        let transition: &mut D3D12_RESOURCE_TRANSITION_BARRIER = &mut barrier.Anonymous.Transition;
        core::mem::ManuallyDrop::drop(&mut transition.pResource);
    }
}

fn create_render_target_view(
    device: &ID3D12Device,
    resource: &ID3D12Resource,
    format: DXGI_FORMAT,
    handle: D3D12_CPU_DESCRIPTOR_HANDLE,
) {
    let desc = D3D12_RENDER_TARGET_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_RENDER_TARGET_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_RTV {
                MipSlice: 0,
                PlaneSlice: 0,
            },
        },
    };
    unsafe { device.CreateRenderTargetView(resource, Some(&desc), handle) };
}

#[cfg(test)]
mod tests {
    use smallvec::SmallVec;

    use super::{
        LAYER_POOL_BUDGET_BYTES, LAYER_POOL_MAX_TARGETS, LayerPassPlan, LayerPoolPlan,
        LayerTargetKey, LayerTargetPool, LayerTargets, single_layer_draw,
    };
    use crate::{
        math::{DevicePixelRatio, DeviceRect, LogicalRect, dp, px},
        paint::{instance::FrameOp, scene::ChunkId},
        render::{
            chain::{ChainId, ClipId, EffectId, Palettes, TransformId},
            layer::{LayerContent, LayerOp, LayerTarget},
            windows::device::{SharedGpu, gpu_test_lock},
        },
    };

    fn op(target: LayerTarget, composite: f32, depth: u8, nested: u16) -> LayerOp {
        LayerOp {
            effect: EffectId::NONE,
            base: ChainId::NONE,
            transform: TransformId::NONE,
            clip: ClipId::NONE,
            target,
            composite,
            depth,
            nested,
            bounds: target.logical_rect(),
            complete: true,
            content: SmallVec::from_vec(vec![LayerContent {
                chunk: ChunkId::for_test(0, 1),
                translate: [0.0, 0.0],
                clips: SmallVec::new(),
            }]),
        }
    }

    fn filled(effect: EffectId, composite: f32) -> LayerOp {
        let mut layer = op(bucket(64.0, 0.0), composite, 0, 0);
        layer.effect = effect;
        layer
    }

    fn instances(effect: u32) -> FrameOp {
        FrameOp::Instances {
            start: 0,
            len: 2,
            bounds: DeviceRect::new(dp(0), dp(0), dp(32), dp(32)),
            scroll: 0,
            effect,
        }
    }

    fn bucket(width: f32, x: f32) -> LayerTarget {
        LayerTarget::bucket(
            LogicalRect::new(px(x), px(0.0), px(width), px(width)),
            DevicePixelRatio::ONE,
        )
    }

    fn big_bucket(width: f32, x: f32) -> LayerTarget {
        LayerTarget::bucket(
            LogicalRect::new(px(x), px(0.0), px(width), px(4096.0)),
            DevicePixelRatio::ONE,
        )
    }

    #[test]
    fn the_target_pool_reuses_equal_buckets_and_evicts_stale_ones() {
        let mut pool = LayerTargetPool::default();
        let ops = [op(bucket(64.0, 0.0), 0.5, 0, 0)];
        let plan = pool.plan_frame(&ops);
        assert_eq!(plan.create.len(), 1, "首帧必须新建 target");
        assert!(plan.evict.is_empty());
        assert!(!plan.over_budget);
        assert_eq!(pool.live_bytes(), 64 * 64 * 4);

        let plan = pool.plan_frame(&ops);
        assert!(plan.create.is_empty(), "同桶同 dpr 必须复用");
        assert!(plan.evict.is_empty());

        let moved = [op(bucket(64.0, 128.0), 0.5, 0, 0)];
        let plan = pool.plan_frame(&moved);
        assert!(
            plan.create.is_empty() && plan.evict.is_empty(),
            "同尺寸换原点不换 target（位置在合成 quad 上施加）"
        );

        let resized = [op(bucket(128.0, 0.0), 0.5, 0, 0)];
        let plan = pool.plan_frame(&resized);
        assert_eq!(plan.create.len(), 1, "桶尺寸变必须重建 target（#31）");
        assert_eq!(plan.evict.len(), 1, "旧桶必须回收");
        assert_eq!(pool.live_bytes(), 128 * 128 * 4);

        let plan = pool.plan_frame(&[]);
        assert_eq!(plan.evict.len(), 1, "层消失后 target 必须回收");
        assert_eq!(pool.live_bytes(), 0, "池不得泄漏 target");
    }

    #[test]
    fn an_alpha_change_keeps_the_target_and_a_dpr_change_rebuilds_it() {
        let mut pool = LayerTargetPool::default();
        let rect = LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0));
        let one = [op(
            LayerTarget::bucket(rect, DevicePixelRatio::ONE),
            0.5,
            0,
            0,
        )];
        pool.plan_frame(&one);
        let alpha_only = [op(
            LayerTarget::bucket(rect, DevicePixelRatio::ONE),
            0.25,
            0,
            0,
        )];
        let plan = pool.plan_frame(&alpha_only);
        assert!(
            plan.create.is_empty() && plan.evict.is_empty(),
            "α 变只改合成，不换 target"
        );
        let two = [op(
            LayerTarget::bucket(rect, DevicePixelRatio::new(2.0).expect("scale")),
            0.25,
            0,
            0,
        )];
        let plan = pool.plan_frame(&two);
        assert_eq!(plan.create.len(), 1, "DPR 是 target 有效键（#8a）");
        assert_eq!(plan.evict.len(), 1);
        assert_eq!(pool.live_bytes(), 128 * 128 * 4);
    }

    #[test]
    fn the_budget_admits_targets_until_it_is_exhausted() {
        let mut pool = LayerTargetPool::default();
        assert_eq!(LAYER_POOL_BUDGET_BYTES, 64 * 1024 * 1024);
        let ops = [
            op(big_bucket(4096.0, 0.0), 0.5, 0, 0),
            op(big_bucket(8192.0, 0.0), 0.5, 0, 0),
        ];
        let plan = pool.plan_frame(&ops);
        assert!(plan.over_budget, "64 MB + 128 MB 超出 64 MB 层预算");
        assert_eq!(plan.create.len(), 1, "只允许放得下的 target");
        assert_eq!(pool.live_bytes(), LAYER_POOL_BUDGET_BYTES);
    }

    #[test]
    fn the_layer_pass_gate_requires_flat_unnested_targets() {
        let mut pool = LayerTargetPool::default();
        let flat = [op(bucket(64.0, 0.0), 0.5, 0, 0)];
        assert!(LayerPassPlan::evaluate(&flat, &pool.plan_frame(&flat)).enabled);
        assert!(
            !LayerPassPlan::evaluate(&[], &pool.plan_frame(&[])).enabled,
            "没有层时不得走离屏"
        );
        let deep = [op(bucket(64.0, 0.0), 0.5, 1, 0)];
        assert!(
            !LayerPassPlan::evaluate(&deep, &pool.plan_frame(&deep)).enabled,
            "嵌套层本阶段必须回退烘焙"
        );
        let nesting = [op(bucket(64.0, 0.0), 0.5, 0, 2)];
        assert!(!LayerPassPlan::evaluate(&nesting, &pool.plan_frame(&nesting)).enabled);
        let targetless = [op(LayerTarget::NONE, 0.5, 0, 0)];
        assert!(!LayerPassPlan::evaluate(&targetless, &pool.plan_frame(&targetless)).enabled);
        let invalid = [op(bucket(64.0, 0.0), 1.5, 0, 0)];
        assert!(!LayerPassPlan::evaluate(&invalid, &pool.plan_frame(&invalid)).enabled);
        let zero = [op(LayerTarget::NONE, 0.0, 0, 0)];
        assert!(
            LayerPassPlan::evaluate(&zero, &pool.plan_frame(&zero)).enabled,
            "α=0 的层不发合成 op，也不需要 target"
        );
        let over = [
            op(big_bucket(4096.0, 0.0), 0.5, 0, 0),
            op(big_bucket(8192.0, 0.0), 0.5, 0, 0),
        ];
        assert!(!LayerPassPlan::evaluate(&over, &pool.plan_frame(&over)).enabled);
        let collision = [
            op(bucket(64.0, 0.0), 0.5, 0, 0),
            op(bucket(64.0, 128.0), 0.5, 0, 0),
        ];
        assert!(
            !LayerPassPlan::evaluate(&collision, &pool.plan_frame(&collision)).enabled,
            "本阶段只允许单层，多层必须回退烘焙"
        );
        let mut contentless = op(bucket(64.0, 0.0), 0.5, 0, 0);
        contentless.content.clear();
        assert!(
            !LayerPassPlan::evaluate(&[contentless], &pool.plan_frame(&[])).enabled,
            "没有内容 chunk 的层不能启用离屏 pass（内容不完整 ⇒ 回退）"
        );
        let mut baked = op(bucket(64.0, 0.0), 0.5, 0, 0);
        baked.complete = false;
        assert!(
            !LayerPassPlan::evaluate(&[baked], &pool.plan_frame(&[])).enabled,
            "屏幕烘焙内容（Canvas）的层必须回退烘焙"
        );
    }

    #[test]
    fn only_a_single_flat_layer_with_drawable_content_ops_is_composited() {
        let layer = filled(EffectId::new(0, 1), 0.5);
        let palette = Palettes::for_test(&[1.0, 1.0], &[0, 1]);
        let inside = instances(1);
        let outside = instances(0);
        assert_eq!(
            single_layer_draw(std::slice::from_ref(&layer), Some(&palette), &[inside])
                .map(|op| op.effect),
            Some(layer.effect),
            "单层 + 层内实例 op ⇒ 走离屏 pass"
        );
        assert!(
            single_layer_draw(
                std::slice::from_ref(&layer),
                Some(&palette),
                &[inside, outside]
            )
            .is_some(),
            "层外 op 不影响层内内容判定"
        );
        let geometry = FrameOp::Geometry {
            index: 0,
            clip_index: 0,
            clip_rect: [0; 4],
            bounds: DeviceRect::new(dp(0), dp(0), dp(32), dp(32)),
            effect: 1,
        };
        assert!(
            single_layer_draw(std::slice::from_ref(&layer), Some(&palette), &[geometry]).is_none(),
            "几何内容 op 尚未接线 ⇒ 该层必须回退烘焙"
        );
        assert!(
            single_layer_draw(std::slice::from_ref(&layer), Some(&palette), &[outside]).is_none(),
            "层内没有任何 op ⇒ 内容不完整，回退"
        );
        assert!(
            single_layer_draw(std::slice::from_ref(&layer), None, &[inside]).is_none(),
            "没有 palette 就无法把 op 归到层"
        );
        assert!(
            single_layer_draw(
                &[layer.clone(), filled(EffectId::new(4, 1), 0.5)],
                Some(&palette),
                &[inside]
            )
            .is_none(),
            "多层本阶段必须回退"
        );
        let mut nested = layer.clone();
        nested.nested = 1;
        assert!(single_layer_draw(&[nested], Some(&palette), &[inside]).is_none());
        let mut deep = layer.clone();
        deep.depth = 1;
        assert!(single_layer_draw(&[deep], Some(&palette), &[inside]).is_none());
        let mut invalid = layer.clone();
        invalid.composite = 1.5;
        assert!(single_layer_draw(&[invalid], Some(&palette), &[inside]).is_none());
        let mut transparent = layer;
        transparent.composite = 0.0;
        assert!(single_layer_draw(&[transparent], Some(&palette), &[inside]).is_none());
    }

    #[test]
    fn the_target_key_is_derived_from_the_physical_bucket_and_format() {
        let key = LayerTargetKey::of(bucket(64.0, 0.0)).expect("target");
        assert_eq!(key.physical(), [64, 64]);
        assert_eq!(key.bytes(), 64 * 64 * 4);
        assert_eq!(LayerTargetKey::of(LayerTarget::NONE), None);
        assert_eq!(
            LayerTargetKey::of(bucket(128.0, 0.0))
                .expect("target")
                .physical(),
            [128, 128]
        );
        assert_eq!(LAYER_POOL_MAX_TARGETS, 16);
    }

    fn gpu_ops(targets: &[LayerTarget], composite: f32) -> Vec<LayerOp> {
        targets
            .iter()
            .map(|target| op(*target, composite, 0, 0))
            .collect()
    }

    #[test]
    fn layer_targets_create_reuse_evict_and_release_on_the_device() {
        let _guard = gpu_test_lock();
        let shared = SharedGpu::new_warp().expect("WARP shared gpu");
        let baseline = shared.live_resources();
        let base = crate::render::windows::pipeline::DescriptorArena::new()
            .allocate()
            .expect("window descriptor segment");
        let mut targets = LayerTargets::new(&shared, base).expect("layer targets");
        targets.enable();
        let first = gpu_ops(&[bucket(64.0, 0.0)], 0.5);
        assert!(
            targets.sync(&shared, &first).expect("first sync"),
            "单层内容完整时必须激活离屏 pass"
        );
        assert!(targets.active());
        assert_eq!(targets.resident(), 1);
        assert_eq!(targets.resident_bytes(), 64 * 64 * 4);
        assert_eq!(
            shared.live_resources(),
            baseline + 1,
            "纹理必须登记进资源表"
        );
        let target = first[0].target;
        assert!(
            targets.rtv(&shared, target).is_some(),
            "合成的 RTV 必须可绑定"
        );
        let srv = targets.srv(&shared, target).expect("合成的层 SRV");
        assert_ne!(srv.ptr, 0, "层 target 必须写进 SRV 堆的 layer 段");
        assert!(
            targets.srv(&shared, bucket(128.0, 0.0)).is_none(),
            "未驻留的桶没有 SRV"
        );

        let alpha_only = gpu_ops(&[bucket(64.0, 0.0)], 0.25);
        assert!(
            targets.sync(&shared, &alpha_only).expect("alpha sync"),
            "α 变仍保持激活"
        );
        assert_eq!(targets.resident(), 1, "α 变不得重建 target");
        assert_eq!(shared.live_resources(), baseline + 1);

        let moved = gpu_ops(&[bucket(64.0, 128.0)], 0.25);
        assert!(targets.sync(&shared, &moved).expect("moved sync"));
        assert_eq!(targets.resident(), 1, "同尺寸换原点复用 target");
        assert_eq!(shared.live_resources(), baseline + 1);

        let resized = gpu_ops(&[bucket(128.0, 0.0)], 0.25);
        assert!(targets.sync(&shared, &resized).expect("rebucket sync"));
        assert_eq!(targets.resident(), 1, "桶尺寸变只保留一个 target");
        assert_eq!(targets.resident_bytes(), 128 * 128 * 4);
        assert_eq!(
            shared.live_resources(),
            baseline + 1,
            "evict 必须释放旧纹理"
        );

        let nested = [op(bucket(128.0, 0.0), 0.25, 1, 0)];
        assert!(!targets.sync(&shared, &nested).expect("nested sync"));
        assert!(!targets.active(), "门禁拒绝时必须停用离屏 pass");
        assert_eq!(targets.resident(), 0, "门禁拒绝时必须回退并释放");
        assert_eq!(shared.live_resources(), baseline);

        assert!(targets.sync(&shared, &resized).expect("re-admit sync"));
        assert_eq!(targets.resident(), 1);
        targets.release_all(&shared);
        assert_eq!(targets.resident(), 0);
        assert_eq!(shared.live_resources(), baseline, "退出时不得泄漏 target");
    }

    #[test]
    fn disabled_layer_targets_allocate_nothing() {
        let _guard = gpu_test_lock();
        let shared = SharedGpu::new_warp().expect("WARP shared gpu");
        let baseline = shared.live_resources();
        let mut targets = LayerTargets::new(&shared, 0).expect("layer targets");
        let ops = gpu_ops(&[bucket(64.0, 0.0)], 0.5);
        assert!(!targets.sync(&shared, &ops).expect("disabled sync"));
        assert!(!targets.active());
        assert_eq!(targets.resident(), 0, "离屏 pass 未接线时不得分配显存");
        assert_eq!(shared.live_resources(), baseline);
    }

    #[test]
    fn the_budget_plan_reports_the_same_keys_as_the_pool() {
        let mut pool = LayerTargetPool::default();
        let ops = gpu_ops(&[big_bucket(4096.0, 0.0), big_bucket(8192.0, 0.0)], 0.5);
        let plan: LayerPoolPlan = pool.plan_frame(&ops);
        assert_eq!(plan.create.len(), 1);
        assert_eq!(plan.create[0].physical(), [4096, 4096]);
        assert!(plan.over_budget);
    }
}
