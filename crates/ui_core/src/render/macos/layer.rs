use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{
    MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};

use crate::{
    error::EngineError,
    render::{
        layer::{
            CacheFrameStats, LAYER_POOL_MAX_TARGETS, LayerContentKey, LayerContentState,
            LayerFormat, LayerPassPlan, LayerPlan, LayerTargetKey, LayerTargetPool,
        },
        macos::{
            device::{Device, GpuObject, init_error},
            queue::Queue,
        },
        retire::GpuResourceHandle,
    },
};

pub(crate) struct LayerTargets {
    resident: Vec<LayerResident>,
    pool: LayerTargetPool,
    cache_frame: CacheFrameStats,
    active: bool,
}

struct LayerResident {
    key: LayerTargetKey,
    handle: GpuResourceHandle,
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    drawn: Option<LayerContentKey>,
}

impl Default for LayerTargets {
    fn default() -> Self {
        Self::new()
    }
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
    pub(crate) fn new() -> Self {
        Self {
            resident: Vec::with_capacity(LAYER_POOL_MAX_TARGETS),
            pool: LayerTargetPool::default(),
            cache_frame: CacheFrameStats::default(),
            active: false,
        }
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

    pub(crate) fn sync(
        &mut self,
        device: &mut Device,
        queue: &mut Queue,
        signal: u64,
        plan: &LayerPlan,
    ) -> bool {
        self.cache_frame = CacheFrameStats::default();
        let wanted = plan.wanted().collect::<Vec<_>>();
        let pool_plan = self.pool.plan_frame(&wanted);
        self.note_cache_evictions(pool_plan.cache_evictions);
        if !LayerPassPlan::evaluate(&pool_plan).enabled {
            self.release_all(queue, signal);
            return false;
        }
        for key in &pool_plan.evict {
            self.evict(*key, queue, signal);
        }
        for key in &pool_plan.create {
            if !self.create(device, *key) {
                self.release_all(queue, signal);
                return false;
            }
        }
        self.active = true;
        true
    }

    pub(crate) fn release_all(&mut self, queue: &mut Queue, signal: u64) {
        self.active = false;
        for entry in std::mem::take(&mut self.resident) {
            queue.retire(signal, entry.handle);
        }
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
    }

    pub(crate) fn texture(&self, key: LayerTargetKey) -> Option<&ProtocolObject<dyn MTLTexture>> {
        self.resident_of(key).map(|entry| entry.texture.as_ref())
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn resident_bytes(&self) -> u64 {
        self.resident.iter().map(|entry| entry.key.bytes()).sum()
    }

    fn create(&mut self, device: &mut Device, key: LayerTargetKey) -> bool {
        let Ok(texture) = create_target(device, key) else {
            return false;
        };
        let handle = device.allocate(GpuObject::Texture(texture.clone()));
        self.resident.push(LayerResident {
            key,
            handle,
            texture,
            drawn: None,
        });
        true
    }

    fn evict(&mut self, key: LayerTargetKey, queue: &mut Queue, signal: u64) {
        let Some(index) = self.resident.iter().position(|entry| entry.key == key) else {
            return;
        };
        let entry = self.resident.swap_remove(index);
        queue.retire(signal, entry.handle);
    }
}

fn format_of(format: LayerFormat) -> MTLPixelFormat {
    match format {
        LayerFormat::Bgra8 => MTLPixelFormat::BGRA8Unorm_sRGB,
    }
}

fn create_target(
    device: &Device,
    key: LayerTargetKey,
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, EngineError> {
    let [width, height] = key.physical();
    let descriptor = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format_of(key.format()),
            width.max(1) as usize,
            height.max(1) as usize,
            false,
        )
    };
    descriptor.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
    descriptor.setStorageMode(MTLStorageMode::Private);
    device
        .raw()
        .newTextureWithDescriptor(&descriptor)
        .ok_or_else(|| init_error("newTextureWithDescriptor(layer target)", "returned nil"))
}
