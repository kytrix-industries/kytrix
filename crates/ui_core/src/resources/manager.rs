use std::sync::{
    Arc,
    mpsc::{Receiver, Sender, channel},
};

use ahash::AHashMap;
use bytes::Bytes;
use sha2::{Digest, Sha256};

use crate::{
    error::ResourceError,
    resources::{
        image::{DecodedImage, decode_image_bytes},
        svg::ParsedSvg,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResourceId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceState {
    Pending,
    Ready,
    Failed,
}

#[derive(Clone)]
pub enum ResourcePayload {
    Image(Arc<DecodedImage>),
    Svg {
        parsed: ParsedSvg,
        raster_cache: AHashMap<(u32, u32), Arc<DecodedImage>>,
    },
}

struct ResourceEntry {
    hash: [u8; 32],
    state: ResourceState,
    payload: Option<ResourcePayload>,
    error: Option<ResourceError>,
    last_used_frame: u64,
    memory_bytes: usize,
    ref_count: u32,
}

struct RetiredResource {
    id: ResourceId,
    retire_fence: u64,
    memory_bytes: usize,
}

struct DecodeResult {
    id: ResourceId,
    outcome: Result<DecodedImage, ResourceError>,
}

pub struct ResourceManager {
    entries: Vec<Option<ResourceEntry>>,
    hash_index: AHashMap<[u8; 32], ResourceId>,
    retired: Vec<RetiredResource>,
    current_frame: u64,
    memory_budget_bytes: usize,
    total_memory_bytes: usize,
    decode_tx: Sender<DecodeResult>,
    decode_rx: Receiver<DecodeResult>,
}

impl Default for ResourceManager {
    fn default() -> Self {
        Self::new(128 * 1024 * 1024)
    }
}

impl ResourceManager {
    pub fn new(memory_budget_bytes: usize) -> Self {
        let (decode_tx, decode_rx) = channel();
        Self {
            entries: Vec::with_capacity(64),
            hash_index: AHashMap::with_capacity(64),
            retired: Vec::new(),
            current_frame: 1,
            memory_budget_bytes: memory_budget_bytes.max(1024 * 1024),
            total_memory_bytes: 0,
            decode_tx,
            decode_rx,
        }
    }

    pub fn begin_frame(&mut self, frame: u64, completed_gpu_fence: u64) {
        self.current_frame = frame;
        self.reclaim_retired(completed_gpu_fence);
        self.poll_async_decodes();
    }

    pub fn load_image_sync(&mut self, raw: Bytes) -> Result<ResourceId, ResourceError> {
        let hash = sha256_hash(raw.as_ref());
        if let Some(&existing) = self.hash_index.get(&hash) {
            self.retain(existing);
            return Ok(existing);
        }
        let decoded = decode_image_bytes(raw.as_ref())?;
        drop(raw);
        let mem = decoded.byte_len();
        let id = self.insert_entry(ResourceEntry {
            hash,
            state: ResourceState::Ready,
            payload: Some(ResourcePayload::Image(Arc::new(decoded))),
            error: None,
            last_used_frame: self.current_frame,
            memory_bytes: mem,
            ref_count: 1,
        });
        Ok(id)
    }

    pub fn load_image_async(&mut self, raw: Bytes) -> ResourceId {
        let hash = sha256_hash(raw.as_ref());
        if let Some(&existing) = self.hash_index.get(&hash) {
            self.retain(existing);
            return existing;
        }
        let id = self.insert_entry(ResourceEntry {
            hash,
            state: ResourceState::Pending,
            payload: None,
            error: None,
            last_used_frame: self.current_frame,
            memory_bytes: 0,
            ref_count: 1,
        });
        let tx = self.decode_tx.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || {
                let outcome = decode_image_bytes(raw.as_ref());
                drop(raw);
                let _ = tx.send(DecodeResult { id, outcome });
            });
        } else {
            std::thread::spawn(move || {
                let outcome = decode_image_bytes(raw.as_ref());
                drop(raw);
                let _ = tx.send(DecodeResult { id, outcome });
            });
        }
        id
    }

    pub fn register_decoded_image(&mut self, image: DecodedImage) -> ResourceId {
        let hash = sha256_hash(image.pixels.as_ref());
        if let Some(&existing) = self.hash_index.get(&hash) {
            self.retain(existing);
            return existing;
        }
        let mem = image.byte_len();
        self.insert_entry(ResourceEntry {
            hash,
            state: ResourceState::Ready,
            payload: Some(ResourcePayload::Image(Arc::new(image))),
            error: None,
            last_used_frame: self.current_frame,
            memory_bytes: mem,
            ref_count: 1,
        })
    }

    pub fn load_svg_sync(&mut self, raw: Bytes) -> Result<ResourceId, ResourceError> {
        let hash = sha256_hash(raw.as_ref());
        if let Some(&existing) = self.hash_index.get(&hash) {
            self.retain(existing);
            return Ok(existing);
        }
        let parsed = ParsedSvg::parse(raw.as_ref())?;
        drop(raw);
        let id = self.insert_entry(ResourceEntry {
            hash,
            state: ResourceState::Ready,
            payload: Some(ResourcePayload::Svg {
                parsed,
                raster_cache: AHashMap::new(),
            }),
            error: None,
            last_used_frame: self.current_frame,
            memory_bytes: 0,
            ref_count: 1,
        });
        Ok(id)
    }

    pub fn poll_async_decodes(&mut self) -> usize {
        let mut completed = 0;
        while let Ok(msg) = self.decode_rx.try_recv() {
            if let Some(Some(entry)) = self.entries.get_mut(msg.id.0 as usize) {
                match msg.outcome {
                    Ok(decoded) => {
                        let mem = decoded.byte_len();
                        entry.memory_bytes = mem;
                        self.total_memory_bytes += mem;
                        entry.payload = Some(ResourcePayload::Image(Arc::new(decoded)));
                        entry.state = ResourceState::Ready;
                        entry.error = None;
                    }
                    Err(err) => {
                        entry.state = ResourceState::Failed;
                        entry.error = Some(err);
                    }
                }
                completed += 1;
            }
        }
        completed
    }

    pub fn state(&self, id: ResourceId) -> Option<ResourceState> {
        self.entries
            .get(id.0 as usize)
            .and_then(Option::as_ref)
            .map(|e| e.state)
    }

    pub fn error(&self, id: ResourceId) -> Option<&ResourceError> {
        self.entries
            .get(id.0 as usize)
            .and_then(Option::as_ref)
            .and_then(|e| e.error.as_ref())
    }

    pub fn image(&mut self, id: ResourceId) -> Option<Arc<DecodedImage>> {
        let entry = self.entries.get_mut(id.0 as usize)?.as_mut()?;
        entry.last_used_frame = self.current_frame;
        match entry.payload.as_ref()? {
            ResourcePayload::Image(img) => Some(Arc::clone(img)),
            ResourcePayload::Svg { .. } => None,
        }
    }

    pub fn svg_raster(
        &mut self,
        id: ResourceId,
        width: u32,
        height: u32,
    ) -> Option<Arc<DecodedImage>> {
        let entry = self.entries.get_mut(id.0 as usize)?.as_mut()?;
        entry.last_used_frame = self.current_frame;
        let ResourcePayload::Svg {
            parsed,
            raster_cache,
        } = entry.payload.as_mut()?
        else {
            return None;
        };
        let key = (width.max(1), height.max(1));
        if let Some(existing) = raster_cache.get(&key) {
            return Some(Arc::clone(existing));
        }
        let img = parsed.rasterize(key.0, key.1).ok()?;
        let mem = img.byte_len();
        let arc = Arc::new(img);
        raster_cache.insert(key, Arc::clone(&arc));
        entry.memory_bytes += mem;
        self.total_memory_bytes += mem;
        Some(arc)
    }

    pub fn retain(&mut self, id: ResourceId) {
        if let Some(Some(entry)) = self.entries.get_mut(id.0 as usize) {
            entry.ref_count = entry.ref_count.saturating_add(1);
            entry.last_used_frame = self.current_frame;
        }
    }

    pub fn release(&mut self, id: ResourceId) {
        if let Some(Some(entry)) = self.entries.get_mut(id.0 as usize) {
            entry.ref_count = entry.ref_count.saturating_sub(1);
        }
    }

    pub fn evict_over_budget(&mut self, current_gpu_fence: u64) -> Vec<ResourceId> {
        if self.total_memory_bytes <= self.memory_budget_bytes {
            return Vec::new();
        }
        let mut candidates: Vec<(ResourceId, u64, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| {
                let entry = slot.as_ref()?;
                (entry.ref_count == 0 && entry.memory_bytes > 0).then_some((
                    ResourceId(idx as u32),
                    entry.last_used_frame,
                    entry.memory_bytes,
                ))
            })
            .collect();
        candidates.sort_by_key(|&(_, last_used, _)| last_used);
        let mut evicted = Vec::new();
        for (id, _, _) in candidates {
            if self.total_memory_bytes <= self.memory_budget_bytes {
                break;
            }
            if let Some(entry) = self.entries[id.0 as usize].take() {
                self.hash_index.remove(&entry.hash);
                let mem = entry.memory_bytes;
                self.retired.push(RetiredResource {
                    id,
                    retire_fence: current_gpu_fence,
                    memory_bytes: mem,
                });
                self.total_memory_bytes = self.total_memory_bytes.saturating_sub(mem);
                evicted.push(id);
            }
        }
        evicted
    }

    pub fn reclaim_retired(&mut self, completed_gpu_fence: u64) -> Vec<ResourceId> {
        let mut reclaimed = Vec::new();
        self.retired.retain(|r| {
            if r.retire_fence <= completed_gpu_fence {
                reclaimed.push(r.id);
                let _ = r.memory_bytes;
                false
            } else {
                true
            }
        });
        reclaimed
    }

    pub fn total_memory_bytes(&self) -> usize {
        self.total_memory_bytes
    }

    pub fn entry_count(&self) -> usize {
        self.entries.iter().filter(|e| e.is_some()).count()
    }

    fn insert_entry(&mut self, entry: ResourceEntry) -> ResourceId {
        let hash = entry.hash;
        self.total_memory_bytes += entry.memory_bytes;
        let id = ResourceId(self.entries.len() as u32);
        self.entries.push(Some(entry));
        self.hash_index.insert(hash, id);
        id
    }
}

fn sha256_hash(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}
