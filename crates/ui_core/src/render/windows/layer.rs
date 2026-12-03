use windows::Win32::Graphics::{
    Direct3D12::*,
    Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_SAMPLE_DESC},
};

use crate::{
    error::EngineError,
    render::{
        layer::{
            CacheFrameStats, LAYER_POOL_MAX_TARGETS, LayerContentKey, LayerContentState,
            LayerFormat, LayerPassPlan, LayerPlan, LayerTargetKey, LayerTargetPool,
        },
        retire::GpuResourceHandle,
        windows::device::{SharedGpu, init_error_from},
    },
};

pub(crate) struct LayerTargets {
    heap: ID3D12DescriptorHeap,
    srv_base: u32,
    free_rtv: Vec<u32>,
    retired_slots: Vec<(u64, u32)>,
    retired_handles: Vec<GpuResourceHandle>,
    resident: Vec<LayerResident>,
    pool: LayerTargetPool,
    active: bool,
    content_draws: u64,
    cache_frame: CacheFrameStats,
    content_reuses: u64,
}

struct LayerResident {
    key: LayerTargetKey,
    handle: GpuResourceHandle,
    slot: u32,
    texture: ID3D12Resource,
    state: D3D12_RESOURCE_STATES,
    drawn: Option<LayerContentKey>,
}

impl LayerContentState for LayerTargets {
    fn needs_content(&self, key: LayerTargetKey, content: LayerContentKey) -> bool {
        LayerTargets::needs_content(self, key, content)
    }

    fn content_needs_full_damage(&self, key: LayerTargetKey, content: LayerContentKey) -> bool {
        LayerTargets::content_needs_full_damage(self, key, content)
    }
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
            retired_slots: Vec::new(),
            retired_handles: Vec::new(),
            resident: Vec::with_capacity(LAYER_POOL_MAX_TARGETS),
            pool: LayerTargetPool::default(),
            active: false,
            content_draws: 0,
            cache_frame: CacheFrameStats::default(),
            content_reuses: 0,
        })
    }

    pub(crate) const fn active(&self) -> bool {
        self.active
    }
    pub(crate) fn frame_cache_stats(&self) -> CacheFrameStats {
        self.cache_frame
    }

    pub(crate) fn note_cache_hit(&mut self) {
        self.cache_frame.hits = self.cache_frame.hits.saturating_add(1);
    }

    pub(crate) fn note_cache_miss(&mut self) {
        self.cache_frame.misses = self.cache_frame.misses.saturating_add(1);
    }

    pub(crate) fn note_cache_content_draw(&mut self) {
        self.cache_frame.content_draws = self.cache_frame.content_draws.saturating_add(1);
    }

    pub(crate) fn note_cache_evictions(&mut self, evictions: u32) {
        self.cache_frame.evictions = self.cache_frame.evictions.saturating_add(evictions);
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn pool_report(&self) -> crate::render::layer::PoolMemoryReport {
        self.pool.memory_report()
    }

    #[cfg(test)]
    pub(crate) const fn content_draws(&self) -> u64 {
        self.content_draws
    }

    #[cfg(test)]
    pub(crate) const fn content_reuses(&self) -> u64 {
        self.content_reuses
    }

    pub(crate) fn sync(
        &mut self,
        shared: &SharedGpu,
        completed: u64,
        signal: u64,
        plan: &LayerPlan,
    ) -> bool {
        self.recycle(completed);
        self.cache_frame = CacheFrameStats::default();
        let wanted = plan.wanted().collect::<Vec<_>>();
        let pool_plan = self.pool.plan_frame(&wanted);
        self.note_cache_evictions(pool_plan.cache_evictions);
        if !LayerPassPlan::evaluate(&pool_plan).enabled {
            self.release_all(signal);
            return false;
        }
        for key in &pool_plan.evict {
            self.evict(*key, signal);
        }
        for key in &pool_plan.create {
            if !self.create(shared, *key) {
                self.release_all(signal);
                return false;
            }
        }
        self.active = true;
        true
    }

    fn recycle(&mut self, completed: u64) {
        let mut index = 0;
        while index < self.retired_slots.len() {
            if self.retired_slots[index].0 <= completed {
                let (_, slot) = self.retired_slots.swap_remove(index);
                self.free_rtv.push(slot);
            } else {
                index += 1;
            }
        }
    }

    fn release_slot(&mut self, slot: u32, signal: u64) {
        self.retired_slots.push((signal, slot));
    }

    fn release_handle(&mut self, handle: GpuResourceHandle) {
        self.retired_handles.push(handle);
    }

    pub(crate) fn take_retired(&mut self) -> Vec<GpuResourceHandle> {
        std::mem::take(&mut self.retired_handles)
    }

    pub(crate) fn release_all(&mut self, signal: u64) {
        self.active = false;
        for entry in std::mem::take(&mut self.resident) {
            self.release_handle(entry.handle);
            self.release_slot(entry.slot, signal);
        }
        self.pool.reset();
    }

    pub(crate) fn release_idle(&mut self, shared: &SharedGpu) {
        self.active = false;
        for entry in std::mem::take(&mut self.resident) {
            let _ = shared.release(entry.handle);
            self.free_rtv.push(entry.slot);
        }
        for handle in std::mem::take(&mut self.retired_handles) {
            let _ = shared.release(handle);
        }
        self.retired_slots.clear();
        self.pool.reset();
    }

    fn resident_of(&self, key: LayerTargetKey) -> Option<&LayerResident> {
        self.resident.iter().find(|entry| entry.key == key)
    }

    pub(crate) fn needs_content(&self, key: LayerTargetKey, content: LayerContentKey) -> bool {
        self.resident_of(key)
            .is_none_or(|entry| entry.drawn != Some(content))
    }

    pub(crate) fn content_needs_full_damage(
        &self,
        key: LayerTargetKey,
        content: LayerContentKey,
    ) -> bool {
        self.resident_of(key).is_none_or(|entry| {
            entry
                .drawn
                .is_none_or(|drawn| content.needs_full_redraw(drawn))
        })
    }

    pub(crate) fn note_content_drawn(&mut self, key: LayerTargetKey, content: LayerContentKey) {
        let Some(entry) = self.resident.iter_mut().find(|entry| entry.key == key) else {
            return;
        };
        entry.drawn = Some(content);
        self.content_draws = self.content_draws.saturating_add(1);
    }

    pub(crate) fn note_content_reused(&mut self) {
        self.content_reuses = self.content_reuses.saturating_add(1);
    }

    pub(crate) fn rtv(
        &self,
        shared: &SharedGpu,
        key: LayerTargetKey,
    ) -> Option<D3D12_CPU_DESCRIPTOR_HANDLE> {
        let entry = self.resident_of(key)?;
        Some(rtv_handle(shared.raw(), &self.heap, entry.slot))
    }

    pub(crate) fn srv(
        &self,
        shared: &SharedGpu,
        key: LayerTargetKey,
    ) -> Option<D3D12_GPU_DESCRIPTOR_HANDLE> {
        let entry = self.resident_of(key)?;
        Some(shared.srv_heap().layer_table(self.srv_base, entry.slot))
    }

    fn transition(
        &mut self,
        list: &ID3D12GraphicsCommandList,
        key: LayerTargetKey,
        state: D3D12_RESOURCE_STATES,
    ) {
        let Some(entry) = self.resident.iter_mut().find(|entry| entry.key == key) else {
            return;
        };
        if entry.state == state {
            return;
        }
        transition_texture(list, &entry.texture, entry.state, state);
        entry.state = state;
    }

    pub(crate) fn use_render(
        &mut self,
        list: &ID3D12GraphicsCommandList,
        shared: &SharedGpu,
        key: LayerTargetKey,
    ) -> Option<D3D12_CPU_DESCRIPTOR_HANDLE> {
        self.transition(list, key, D3D12_RESOURCE_STATE_RENDER_TARGET);
        self.rtv(shared, key)
    }

    pub(crate) fn use_sample(
        &mut self,
        list: &ID3D12GraphicsCommandList,
        shared: &SharedGpu,
        key: LayerTargetKey,
    ) -> Option<D3D12_GPU_DESCRIPTOR_HANDLE> {
        self.transition(list, key, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
        self.srv(shared, key)
    }

    fn create(&mut self, shared: &SharedGpu, key: LayerTargetKey) -> bool {
        let Some(slot) = self.free_rtv.pop() else {
            return false;
        };
        let Ok(texture) = create_target(shared.raw(), key) else {
            self.free_rtv.push(slot);
            return false;
        };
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
            drawn: None,
        });
        true
    }

    fn evict(&mut self, key: LayerTargetKey, signal: u64) {
        let Some(index) = self.resident.iter().position(|entry| entry.key == key) else {
            return;
        };
        let entry = self.resident.swap_remove(index);
        self.release_handle(entry.handle);
        self.release_slot(entry.slot, signal);
    }

    #[cfg(test)]
    fn resident(&self) -> usize {
        self.resident.len()
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn resident_bytes(&self) -> u64 {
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

    use super::LayerTargets;
    use crate::{
        math::{DevicePixelRatio, DeviceRect, LogicalRect, dp, px},
        paint::{instance::FrameOp, scene::ChunkId},
        render::{
            chain::{ChainId, ClipId, EffectId, Palettes, TransformId},
            layer::{
                LAYER_POOL_MAX_TARGETS, LayerContent, LayerContentKey, LayerOp, LayerPlan,
                LayerTarget, LayerTargetKey, layer_slot,
            },
            windows::device::{SharedGpu, gpu_test_lock},
        },
    };

    fn op(target: LayerTarget, composite: f32, depth: u8, nested: u16) -> LayerOp {
        LayerOp {
            effect: EffectId::NONE,
            base: ChainId::NONE,
            transform: TransformId::NONE,
            pivot: [0.0, 0.0],
            clip: ClipId::NONE,
            target,
            composite,
            alpha_animated: false,
            transform_animated: false,
            depth,
            nested,
            parent: 0,
            bounds: target.logical_rect(),
            origin: [0.0, 0.0],
            content_epoch: 0,
            structure_epoch: 0,
            cache: false,
            content: SmallVec::from_vec(vec![LayerContent {
                chunk: ChunkId::for_test(0, 1),
                translate: [0.0, 0.0],
                clips: SmallVec::new(),
            }]),
        }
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

    fn gpu_ops(targets: &[LayerTarget], composite: f32) -> Vec<LayerOp> {
        targets
            .iter()
            .enumerate()
            .map(|(index, target)| {
                let mut layer = op(*target, composite, 0, 0);
                layer.effect = EffectId::new(u32::try_from(index).unwrap_or(0), 1);
                layer
            })
            .collect()
    }

    fn gpu_palette(layers: &[LayerOp]) -> Palettes {
        let alphas: Vec<f32> = layers.iter().map(|layer| layer.composite).collect();
        let slots: Vec<u32> = layers.iter().map(layer_slot).collect();
        Palettes::for_test(&alphas, &slots)
    }

    fn gpu_plan(layers: &[LayerOp]) -> LayerPlan {
        let palette = gpu_palette(layers);
        let ops: Vec<FrameOp> = layers
            .iter()
            .map(|layer| instances(layer.effect.index()))
            .collect();
        LayerPlan::new(layers, &palette, &ops, &[], 1.0).expect("层图")
    }

    fn key_of(layer: &LayerOp) -> LayerTargetKey {
        LayerTargetKey::of(layer.target, layer_slot(layer)).expect("target key")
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
        let first = gpu_ops(&[bucket(64.0, 0.0)], 0.5);
        let plan = gpu_plan(&first);
        assert!(
            targets.sync(&shared, u64::MAX, 1, &plan),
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
        let key = key_of(&first[0]);
        assert!(targets.rtv(&shared, key).is_some(), "合成的 RTV 必须可绑定");
        let srv = targets.srv(&shared, key).expect("合成的层 SRV");
        assert_ne!(srv.ptr, 0, "层 target 必须写进 SRV 堆的 layer 段");
        assert!(
            targets
                .srv(
                    &shared,
                    LayerTargetKey::of(bucket(128.0, 0.0), 1).expect("未驻留 target")
                )
                .is_none(),
            "未驻留的桶没有 SRV"
        );

        let alpha_only = gpu_ops(&[bucket(64.0, 0.0)], 0.25);
        let plan = gpu_plan(&alpha_only);
        assert!(targets.sync(&shared, u64::MAX, 1, &plan), "α 变仍保持激活");
        assert_eq!(targets.resident(), 1, "α 变不得重建 target");
        assert_eq!(shared.live_resources(), baseline + 1);

        let moved = gpu_ops(&[bucket(64.0, 128.0)], 0.25);
        let plan = gpu_plan(&moved);
        assert!(targets.sync(&shared, u64::MAX, 1, &plan));
        assert_eq!(targets.resident(), 1, "同尺寸换原点复用 target");
        assert_eq!(shared.live_resources(), baseline + 1);

        let resized = gpu_ops(&[bucket(128.0, 0.0)], 0.25);
        let plan = gpu_plan(&resized);
        assert!(targets.sync(&shared, u64::MAX, 1, &plan));
        assert_eq!(targets.resident(), 1, "桶尺寸变只保留一个 target");
        assert_eq!(targets.resident_bytes(), 128 * 128 * 4);
        assert_eq!(
            shared.live_resources(),
            baseline + 2,
            "被驱逐的旧纹理不得提前释放（在飞帧仍可能采样）"
        );
        for handle in targets.take_retired() {
            assert!(shared.release(handle), "完成点之后必须能释放");
        }
        assert_eq!(
            shared.live_resources(),
            baseline + 1,
            "evict 只释放旧纹理，新纹理保留"
        );

        let mut child = resized[0].clone();
        child.depth = 1;
        child.parent = 2;
        let mut parent = op(bucket(128.0, 0.0), 0.5, 0, 0);
        parent.effect = EffectId::new(1, 1);
        let nested = vec![parent, child];
        let plan = gpu_plan(&nested);
        assert!(
            targets.sync(&shared, u64::MAX, 1, &plan),
            "嵌套层必须能激活离屏 pass（子层先合成到父层 target）"
        );
        assert_eq!(targets.resident(), 2, "父层与子层各自一张 target");
        assert_eq!(shared.live_resources(), baseline + 2);

        targets.release_idle(&shared);
        assert_eq!(targets.resident(), 0);
        assert_eq!(shared.live_resources(), baseline, "退出时不得泄漏 target");
    }

    #[test]
    fn a_released_target_waits_for_the_in_flight_frames() {
        let _guard = gpu_test_lock();
        let shared = SharedGpu::new_warp().expect("WARP shared gpu");
        let baseline = shared.live_resources();
        let mut targets = LayerTargets::new(&shared, 0).expect("layer targets");
        let layers = gpu_ops(&[bucket(64.0, 0.0)], 0.5);
        let plan = gpu_plan(&layers);
        assert!(targets.sync(&shared, u64::MAX, 1, &plan));
        assert_eq!(shared.live_resources(), baseline + 1);

        targets.release_all(2);
        assert_eq!(
            targets.take_retired().len(),
            1,
            "release_all 必须把纹理交给 retire（同 atlas/geometry）"
        );
        assert_eq!(
            shared.live_resources(),
            baseline + 1,
            "在飞帧未完成前不得立即释放 target 纹理"
        );
        assert!(!targets.active());
    }

    #[test]
    fn an_empty_layer_graph_allocates_nothing() {
        let _guard = gpu_test_lock();
        let shared = SharedGpu::new_warp().expect("WARP shared gpu");
        let baseline = shared.live_resources();
        let mut targets = LayerTargets::new(&shared, 0).expect("layer targets");
        let mut layers = gpu_ops(&[bucket(64.0, 0.0)], 0.5);
        layers[0].effect = EffectId::new(0, 1);
        let palette = Palettes::for_test(&[0.5], &[1]);
        let plan = LayerPlan::new(&layers, &palette, &[], &[], 1.0).expect("层表存在");
        assert!(targets.sync(&shared, u64::MAX, 1, &plan));
        assert_eq!(targets.resident(), 0, "没有参与层时不得分配显存");
        assert_eq!(shared.live_resources(), baseline);
        targets.release_idle(&shared);
        assert_eq!(shared.live_resources(), baseline);
    }

    #[test]
    fn two_layers_of_the_same_bucket_are_not_aliased_on_the_device() {
        let _guard = gpu_test_lock();
        let shared = SharedGpu::new_warp().expect("WARP shared gpu");
        let baseline = shared.live_resources();
        let mut targets = LayerTargets::new(&shared, 0).expect("layer targets");
        let mut first = op(bucket(64.0, 0.0), 0.5, 0, 0);
        first.effect = EffectId::new(0, 1);
        let mut second = op(bucket(64.0, 0.0), 0.5, 0, 0);
        second.effect = EffectId::new(1, 1);
        let layers = vec![first.clone(), second.clone()];
        let plan = gpu_plan(&layers);
        assert!(targets.sync(&shared, u64::MAX, 1, &plan));
        assert_eq!(targets.resident(), 2, "同桶的父层与子层必须各有 target");
        let parent = targets.rtv(&shared, key_of(&first)).expect("父层 RTV");
        let child = targets.rtv(&shared, key_of(&second)).expect("子层 RTV");
        assert_ne!(parent.ptr, child.ptr, "嵌套层不得共用同一张纹理");
        assert_ne!(
            targets.srv(&shared, key_of(&first)).expect("父层 SRV").ptr,
            targets.srv(&shared, key_of(&second)).expect("子层 SRV").ptr
        );
        targets.release_idle(&shared);
        assert_eq!(shared.live_resources(), baseline);
    }

    #[test]
    fn the_content_key_tracks_alpha_free_content_versions() {
        let _guard = gpu_test_lock();
        let shared = SharedGpu::new_warp().expect("WARP shared gpu");
        let mut targets = LayerTargets::new(&shared, 0).expect("layer targets");
        let first = gpu_ops(&[bucket(64.0, 0.0)], 0.5);
        let plan = gpu_plan(&first);
        assert!(targets.sync(&shared, u64::MAX, 1, &plan));
        let target = key_of(&first[0]);
        let key = LayerContentKey::of(&first[0], 1.0, 7);
        assert!(
            targets.needs_content(target, key),
            "新建 target 必须重画内容"
        );
        targets.note_content_drawn(target, key);
        assert!(!targets.needs_content(target, key), "同版本不得重复画内容");
        assert_eq!(targets.content_draws(), 1);
        let alpha_only = LayerContentKey::of(&gpu_ops(&[bucket(64.0, 0.0)], 0.25)[0], 1.0, 7);
        assert!(
            !targets.needs_content(target, alpha_only),
            "α 变化只改合成 quad，内容版本不变"
        );
        let scrolled = LayerContentKey::of(&first[0], 1.0, 8);
        assert!(
            targets.needs_content(target, scrolled),
            "层内滚动偏移变化必须重画内容"
        );
        let moved = LayerContentKey::of(&gpu_ops(&[bucket(64.0, 128.0)], 0.5)[0], 1.0, 7);
        assert!(
            targets.needs_content(target, moved),
            "target 原点变化必须重画内容（内容在 target 内的位置变了）"
        );
        targets.release_idle(&shared);
        assert_eq!(targets.resident(), 0);
    }

    #[test]
    fn reclaimed_descriptors_wait_for_the_in_flight_frames() {
        let _guard = gpu_test_lock();
        let shared = SharedGpu::new_warp().expect("WARP shared gpu");
        let baseline = shared.live_resources();
        let mut targets = LayerTargets::new(&shared, 0).expect("layer targets");
        let layers = gpu_ops(&[bucket(64.0, 0.0)], 0.5);
        let plan = gpu_plan(&layers);
        for _ in 0..LAYER_POOL_MAX_TARGETS {
            assert!(targets.sync(&shared, 0, 1, &plan));
            targets.release_all(1);
            for handle in targets.take_retired() {
                let _ = shared.release(handle);
            }
        }
        assert!(
            !targets.sync(&shared, 0, 1, &plan),
            "描述符都被在飞帧占用时必须回退，不得覆写"
        );
        for handle in targets.take_retired() {
            let _ = shared.release(handle);
        }
        assert_eq!(shared.live_resources(), baseline, "回退不得泄漏纹理");
        assert!(
            targets.sync(&shared, 1, 2, &plan),
            "在飞帧完成后描述符必须可回收"
        );
        assert_eq!(targets.resident(), 1);
        targets.release_idle(&shared);
        assert_eq!(shared.live_resources(), baseline);
    }
}
