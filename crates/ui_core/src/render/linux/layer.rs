use ash::vk;

use super::{
    device::{GpuImageSet, GpuObject, SharedGpu, init_error},
    memory::MemoryNeed,
    pipeline::{LayerSets, RENDER_FORMAT, create_framebuffer},
};
use crate::{
    error::EngineError,
    render::{
        layer::{
            CacheFrameStats, LAYER_POOL_MAX_TARGETS, LayerContentKey, LayerContentState,
            LayerFormat, LayerPassPlan, LayerPlan, LayerTargetKey, LayerTargetPool,
        },
        retire::GpuResourceHandle,
    },
};

pub(crate) struct LayerTargets {
    sets: LayerSets,
    free_slots: Vec<u32>,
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
    image: vk::Image,
    framebuffer: vk::Framebuffer,
    layout: vk::ImageLayout,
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
    pub(crate) fn new(shared: &SharedGpu) -> Result<Self, EngineError> {
        let sets = LayerSets::new(shared.raw(), shared.pipeline().layer_set_layout())?;
        let mut free_slots = Vec::with_capacity(LAYER_POOL_MAX_TARGETS);
        free_slots.extend((0..LAYER_POOL_MAX_TARGETS as u32).rev());
        Ok(Self {
            sets,
            free_slots,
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
                self.free_slots.push(slot);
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
            self.free_slots.push(entry.slot);
        }
        for handle in std::mem::take(&mut self.retired_handles) {
            let _ = shared.release(handle);
        }
        self.retired_slots.clear();
        self.pool.reset();
    }

    pub(crate) fn leak(&mut self) {
        self.sets.leak();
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

    pub(crate) fn use_render(
        &mut self,
        shared: &SharedGpu,
        command: vk::CommandBuffer,
        key: LayerTargetKey,
    ) -> Option<(vk::Framebuffer, vk::Extent2D)> {
        let entry = self.resident.iter_mut().find(|entry| entry.key == key)?;
        barrier_to_attachment(shared.raw(), command, entry.image, entry.layout);
        entry.layout = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
        let [width, height] = entry.key.physical();
        Some((entry.framebuffer, vk::Extent2D { width, height }))
    }

    pub(crate) fn end_content(
        &mut self,
        shared: &SharedGpu,
        command: vk::CommandBuffer,
        key: LayerTargetKey,
    ) {
        let Some(entry) = self.resident.iter_mut().find(|entry| entry.key == key) else {
            return;
        };
        barrier_to_sample(shared.raw(), command, entry.image);
        entry.layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
    }

    pub(crate) fn sample_set(&self, key: LayerTargetKey) -> Option<vk::DescriptorSet> {
        let entry = self.resident_of(key)?;
        self.sets.set(entry.slot)
    }

    fn create(&mut self, shared: &SharedGpu, key: LayerTargetKey) -> bool {
        let Some(slot) = self.free_slots.pop() else {
            return false;
        };
        let [width, height] = key.physical();
        let extent = vk::Extent2D { width, height };
        let Ok(target) = create_target(shared, key.format(), extent) else {
            self.free_slots.push(slot);
            return false;
        };
        let handle = shared.allocate(GpuObject::ImageSet(target));
        self.sets.write(slot, target.view, shared.atlas().sampler());
        self.resident.push(LayerResident {
            key,
            handle,
            slot,
            image: target.image,
            framebuffer: target.framebuffer,
            layout: vk::ImageLayout::UNDEFINED,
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

fn format_of(format: LayerFormat) -> vk::Format {
    match format {
        LayerFormat::Bgra8 => RENDER_FORMAT,
    }
}

fn create_target(
    shared: &SharedGpu,
    format: LayerFormat,
    extent: vk::Extent2D,
) -> Result<GpuImageSet, EngineError> {
    let device = shared.raw();
    let image = unsafe {
        device.create_image(
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(format_of(format))
                .extent(vk::Extent3D {
                    width: extent.width,
                    height: extent.height,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::OPTIMAL)
                .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED)
                .initial_layout(vk::ImageLayout::UNDEFINED),
            None,
        )
    }
    .map_err(|error| init_error("create_image(layer target)", format!("{error:?}")))?;
    let requirements = unsafe { device.get_image_memory_requirements(image) };
    let memory = allocate(shared, &requirements).inspect_err(|_| unsafe {
        device.destroy_image(image, None);
    })?;
    if let Err(error) = unsafe { device.bind_image_memory(image, memory, 0) } {
        unsafe {
            device.free_memory(memory, None);
            device.destroy_image(image, None);
        }
        return Err(init_error(
            "bind_image_memory(layer target)",
            format!("{error:?}"),
        ));
    }
    let view = match unsafe {
        device.create_image_view(
            &vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(format_of(format))
                .subresource_range(
                    vk::ImageSubresourceRange::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .level_count(1)
                        .layer_count(1),
                ),
            None,
        )
    } {
        Ok(view) => view,
        Err(error) => {
            unsafe {
                device.free_memory(memory, None);
                device.destroy_image(image, None);
            }
            return Err(init_error(
                "create_image_view(layer target)",
                format!("{error:?}"),
            ));
        }
    };
    let framebuffer =
        match create_framebuffer(device, shared.pipeline().render_pass(true), view, extent) {
            Ok(framebuffer) => framebuffer,
            Err(error) => {
                unsafe {
                    device.destroy_image_view(view, None);
                    device.free_memory(memory, None);
                    device.destroy_image(image, None);
                }
                return Err(error);
            }
        };
    Ok(GpuImageSet {
        image,
        view,
        framebuffer,
        memory,
    })
}

fn allocate(
    shared: &SharedGpu,
    requirements: &vk::MemoryRequirements,
) -> Result<vk::DeviceMemory, EngineError> {
    let device = shared.raw();
    let memory_type = shared
        .memory_type(requirements.memory_type_bits, MemoryNeed::DEVICE_IMAGE)
        .ok_or_else(|| init_error("layer target memory", "no device-local memory type"))?;
    unsafe {
        device.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(requirements.size)
                .memory_type_index(memory_type),
            None,
        )
    }
    .map_err(|error| init_error("allocate_memory(layer target)", format!("{error:?}")))
}

fn barrier_to_attachment(
    device: &ash::Device,
    command: vk::CommandBuffer,
    image: vk::Image,
    from: vk::ImageLayout,
) {
    let (src_stage, src_access) = if from == vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL {
        (
            vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::AccessFlags::SHADER_READ,
        )
    } else {
        (
            vk::PipelineStageFlags::TOP_OF_PIPE,
            vk::AccessFlags::empty(),
        )
    };
    let barrier = layout_barrier(
        image,
        from,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        src_access,
        vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
    );
    submit_barrier(
        device,
        command,
        &barrier,
        src_stage,
        vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
    );
}

fn barrier_to_sample(device: &ash::Device, command: vk::CommandBuffer, image: vk::Image) {
    let barrier = layout_barrier(
        image,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
        vk::AccessFlags::SHADER_READ,
    );
    submit_barrier(
        device,
        command,
        &barrier,
        vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
        vk::PipelineStageFlags::FRAGMENT_SHADER,
    );
}

fn layout_barrier(
    image: vk::Image,
    from: vk::ImageLayout,
    to: vk::ImageLayout,
    src_access: vk::AccessFlags,
    dst_access: vk::AccessFlags,
) -> vk::ImageMemoryBarrier<'static> {
    vk::ImageMemoryBarrier::default()
        .old_layout(from)
        .new_layout(to)
        .image(image)
        .subresource_range(
            vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1),
        )
        .src_access_mask(src_access)
        .dst_access_mask(dst_access)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
}

fn submit_barrier(
    device: &ash::Device,
    command: vk::CommandBuffer,
    barrier: &vk::ImageMemoryBarrier<'_>,
    src_stage: vk::PipelineStageFlags,
    dst_stage: vk::PipelineStageFlags,
) {
    unsafe {
        device.cmd_pipeline_barrier(
            command,
            src_stage,
            dst_stage,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            std::slice::from_ref(barrier),
        );
    }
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
                LayerContent, LayerContentKey, LayerOp, LayerPlan, LayerTarget, LayerTargetKey,
                layer_slot,
            },
            linux::device::{SharedGpu, gpu_test_lock},
        },
    };

    fn layer(composite: f32) -> LayerOp {
        let target = LayerTarget::bucket(
            LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
            DevicePixelRatio::ONE,
        );
        LayerOp {
            effect: EffectId::new(0, 1),
            base: ChainId::NONE,
            transform: TransformId::NONE,
            pivot: [0.0, 0.0],
            clip: ClipId::NONE,
            target,
            composite,
            alpha_animated: false,
            transform_animated: false,
            depth: 0,
            nested: 0,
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

    fn plan(layers: &[LayerOp]) -> LayerPlan {
        let alphas: Vec<f32> = layers.iter().map(|layer| layer.composite).collect();
        let slots: Vec<u32> = layers.iter().map(layer_slot).collect();
        let palette = Palettes::for_test(&alphas, &slots);
        let ops: Vec<FrameOp> = layers
            .iter()
            .map(|layer| instances(layer.effect.index()))
            .collect();
        LayerPlan::new(layers, &palette, &ops, &[], 1.0).expect("层图")
    }

    #[test]
    fn the_vulkan_layer_target_pool_creates_reuses_and_retires_on_the_device() {
        let _guard = gpu_test_lock();
        let shared = SharedGpu::new_headless_isolated().expect("headless gpu");
        let baseline = shared.live_resources();
        let mut targets = LayerTargets::new(&shared).expect("layer targets");
        let layers = [layer(0.5)];
        let plan = plan(&layers);
        assert!(
            targets.sync(&shared, u64::MAX, 1, &plan),
            "单层必须激活离屏 pass"
        );
        assert!(targets.active());
        assert_eq!(targets.resident(), 1, "每个参与层一张 target");
        assert_eq!(targets.resident_bytes(), 64 * 64 * 4);
        assert_eq!(
            shared.live_resources(),
            baseline + 1,
            "layer target 必须登记进 GpuResourceHandle 台账"
        );
        let key = LayerTargetKey::of(layers[0].target, layer_slot(&layers[0])).expect("target key");
        assert!(
            targets.sample_set(key).is_some(),
            "合成的层描述符必须可绑定"
        );
        let content = LayerContentKey::of(&layers[0], 1.0, 0);
        assert!(
            targets.needs_content(key, content),
            "新建 target 必须重画内容"
        );
        targets.note_content_drawn(key, content);
        assert!(!targets.needs_content(key, content), "同版本不得重复画内容");
        assert_eq!(targets.content_draws(), 1);
        targets.note_content_reused();
        assert_eq!(targets.content_reuses(), 1);
        assert!(
            targets.sync(&shared, u64::MAX, 1, &plan),
            "内容版本不变仍保持激活"
        );
        assert_eq!(targets.resident_bytes(), 64 * 64 * 4, "α 变不得重建 target");

        targets.release_all(2);
        assert!(!targets.active());
        let retired = targets.take_retired();
        assert_eq!(
            retired.len(),
            1,
            "release_all 必须把 target 交给 retire（同 atlas/geometry）"
        );
        assert_eq!(
            shared.live_resources(),
            baseline + 1,
            "在飞帧完成前不得立即释放 target"
        );
        for handle in retired {
            assert!(shared.release(handle), "完成点之后必须能释放");
        }
        assert_eq!(shared.live_resources(), baseline);
        targets.release_idle(&shared);
        assert_eq!(shared.live_resources(), baseline, "退出时不得泄漏 target");
    }
}
