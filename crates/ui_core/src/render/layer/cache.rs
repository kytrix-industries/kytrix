use crate::render::{
    chain::EffectId,
    layer::{LayerFormat, plan::LayerTargetKey},
};

pub(crate) const CACHE_GROUP_BUDGET_BYTES: u64 = 32 * 1024 * 1024;

pub(crate) const CACHE_SCALE_BUCKET_RATIO: f32 = 1.25;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

pub(crate) fn mix_hash(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(FNV_PRIME)
}

pub(crate) fn seed_hash() -> u64 {
    FNV_OFFSET
}

#[must_use]
pub(crate) fn scale_bucket(scale: f32) -> u8 {
    if !scale.is_finite() || scale <= 0.0 {
        return 0;
    }
    let mut bucket = 0u8;
    let mut step = 1.0f32;
    while scale >= step * CACHE_SCALE_BUCKET_RATIO && bucket < u8::MAX {
        step *= CACHE_SCALE_BUCKET_RATIO;
        bucket = bucket.saturating_add(1);
    }
    bucket
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CacheKey {
    structure_epoch: u32,
    content_epoch: u32,
    scale_bucket: u8,
    clip_hash: u64,
    dpr_bits: u32,
    format: LayerFormat,
}

impl CacheKey {
    pub(crate) const fn new(
        structure_epoch: u32,
        content_epoch: u32,
        scale_bucket: u8,
        clip_hash: u64,
        dpr_bits: u32,
        format: LayerFormat,
    ) -> Self {
        Self {
            structure_epoch,
            content_epoch,
            scale_bucket,
            clip_hash,
            dpr_bits,
            format,
        }
    }

    #[cfg(test)]
    pub(crate) const fn structure_epoch(self) -> u32 {
        self.structure_epoch
    }

    #[cfg(test)]
    pub(crate) const fn content_epoch(self) -> u32 {
        self.content_epoch
    }

    #[cfg(test)]
    pub(crate) const fn scale_bucket(self) -> u8 {
        self.scale_bucket
    }

    #[cfg(test)]
    pub(crate) const fn clip_hash(self) -> u64 {
        self.clip_hash
    }

    #[cfg(test)]
    pub(crate) const fn dpr_bits(self) -> u32 {
        self.dpr_bits
    }

    #[cfg(test)]
    pub(crate) const fn format(self) -> LayerFormat {
        self.format
    }

    pub(crate) fn fingerprint(self) -> u64 {
        let mut hash = seed_hash();
        hash = mix_hash(hash, u64::from(self.structure_epoch));
        hash = mix_hash(hash, u64::from(self.content_epoch));
        hash = mix_hash(hash, u64::from(self.scale_bucket));
        hash = mix_hash(hash, self.clip_hash);
        hash = mix_hash(hash, u64::from(self.dpr_bits));
        mix_hash(hash, u64::from(self.format as u32))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CachedGroup {
    pub effect: EffectId,
    pub target: LayerTargetKey,
    pub key: CacheKey,
    pub last_used: u64,
    pub bytes: u64,
}

impl CachedGroup {
    pub(crate) fn new(effect: EffectId, target: LayerTargetKey, key: CacheKey) -> Self {
        Self {
            effect,
            target,
            key,
            last_used: 0,
            bytes: target.bytes(),
        }
    }

    pub(crate) const fn renew(self, last_used: u64) -> Self {
        Self { last_used, ..self }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CacheFrameStats {
    pub hits: u32,
    pub misses: u32,
    pub content_draws: u32,
    pub evictions: u32,
}

impl CacheFrameStats {
    #[cfg(test)]
    pub(crate) fn absorb(&mut self, other: Self) {
        self.hits = self.hits.saturating_add(other.hits);
        self.misses = self.misses.saturating_add(other.misses);
        self.content_draws = self.content_draws.saturating_add(other.content_draws);
        self.evictions = self.evictions.saturating_add(other.evictions);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PoolMemoryReport {
    pub layer_bytes: u64,
    pub cache_bytes: u64,
    pub total_bytes: u64,
    pub layer_peak_bytes: u64,
    pub cache_peak_bytes: u64,
    pub total_peak_bytes: u64,
}

impl PoolMemoryReport {
    pub(crate) fn observe(&mut self, layer_bytes: u64, cache_bytes: u64) {
        self.layer_bytes = layer_bytes;
        self.cache_bytes = cache_bytes;
        self.total_bytes = layer_bytes.saturating_add(cache_bytes);
        self.layer_peak_bytes = self.layer_peak_bytes.max(layer_bytes);
        self.cache_peak_bytes = self.cache_peak_bytes.max(cache_bytes);
        self.total_peak_bytes = self.total_peak_bytes.max(self.total_bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CACHE_GROUP_BUDGET_BYTES, CacheFrameStats, CacheKey, PoolMemoryReport, scale_bucket,
    };
    use crate::render::layer::LayerFormat;

    #[test]
    fn the_cache_sub_budget_is_the_32mb_share_of_the_layer_pool() {
        assert_eq!(CACHE_GROUP_BUDGET_BYTES, 32 * 1024 * 1024);
        assert_eq!(CACHE_GROUP_BUDGET_BYTES * 2, 64 * 1024 * 1024);
    }

    #[test]
    fn the_scale_bucket_steps_by_one_and_a_quarter() {
        assert_eq!(scale_bucket(1.0), 0);
        assert_eq!(scale_bucket(1.2), 0);
        assert_eq!(scale_bucket(1.25), 1);
        assert_eq!(scale_bucket(1.5), 1);
        assert_eq!(scale_bucket(1.5625), 2);
        assert_eq!(scale_bucket(2.0), 3);
        assert_eq!(scale_bucket(0.8), 0);
        assert_eq!(scale_bucket(0.64), 0);
        assert_eq!(scale_bucket(0.0), 0);
        assert_eq!(scale_bucket(f32::NAN), 0);
    }

    #[test]
    fn the_key_fingerprint_covers_every_component() {
        let base = CacheKey::new(1, 2, 3, 4, 5, LayerFormat::Bgra8);
        assert_eq!(
            base.fingerprint(),
            CacheKey::new(1, 2, 3, 4, 5, LayerFormat::Bgra8).fingerprint()
        );
        assert_ne!(
            base.fingerprint(),
            CacheKey::new(9, 2, 3, 4, 5, LayerFormat::Bgra8).fingerprint()
        );
        assert_ne!(
            base.fingerprint(),
            CacheKey::new(1, 9, 3, 4, 5, LayerFormat::Bgra8).fingerprint()
        );
        assert_ne!(
            base.fingerprint(),
            CacheKey::new(1, 2, 9, 4, 5, LayerFormat::Bgra8).fingerprint()
        );
        assert_ne!(
            base.fingerprint(),
            CacheKey::new(1, 2, 3, 9, 5, LayerFormat::Bgra8).fingerprint()
        );
        assert_ne!(
            base.fingerprint(),
            CacheKey::new(1, 2, 3, 4, 9, LayerFormat::Bgra8).fingerprint()
        );
        assert_eq!(base.structure_epoch(), 1);
        assert_eq!(base.content_epoch(), 2);
        assert_eq!(base.scale_bucket(), 3);
        assert_eq!(base.clip_hash(), 4);
        assert_eq!(base.dpr_bits(), 5);
        assert_eq!(base.format(), LayerFormat::Bgra8);
    }

    #[test]
    fn the_pool_memory_report_tracks_layer_cache_and_total_peaks() {
        let mut report = PoolMemoryReport::default();
        report.observe(8, 4);
        assert_eq!(
            (report.layer_bytes, report.cache_bytes, report.total_bytes),
            (8, 4, 12)
        );
        report.observe(2, 10);
        assert_eq!(
            (report.layer_bytes, report.cache_bytes, report.total_bytes),
            (2, 10, 12)
        );
        assert_eq!(report.layer_peak_bytes, 8);
        assert_eq!(report.cache_peak_bytes, 10);
        assert_eq!(report.total_peak_bytes, 12);
    }

    #[test]
    fn frame_stats_accumulate_without_overflow() {
        let mut stats = CacheFrameStats {
            hits: 1,
            misses: 2,
            content_draws: 3,
            evictions: 4,
        };
        stats.absorb(CacheFrameStats {
            hits: 10,
            misses: 20,
            content_draws: 30,
            evictions: 40,
        });
        assert_eq!(stats.hits, 11);
        assert_eq!(stats.misses, 22);
        assert_eq!(stats.content_draws, 33);
        assert_eq!(stats.evictions, 44);
    }
}
