use std::{io::Cursor, sync::Arc};

use ahash::AHashMap;
use bytes::Bytes;
use image::{ImageDecoder, ImageReader, metadata::Orientation};
use moxcms::{ColorProfile, Layout as CmsLayout, TransformOptions};
use resvg::{tiny_skia, usvg};
use sha2::{Digest, Sha256};

use crate::{
    color::{Color, linear_to_srgb_u8, srgb_f32_to_linear, srgb_u8_to_linear},
    error::ResourceError,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResourceId(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageFit {
    #[default]
    Contain,
    Cover,
    Fill,
}

#[derive(Clone, Debug)]
pub struct ImageContent {
    pub resource_id: ResourceId,
    pub image: Arc<DecodedImage>,
    pub fit: ImageFit,
    pub tint: Color,
}

impl ImageContent {
    pub fn new(resource_id: ResourceId, image: Arc<DecodedImage>) -> Self {
        Self {
            resource_id,
            image,
            fit: ImageFit::Contain,
            tint: Color::WHITE,
        }
    }
    pub const fn with_fit(mut self, fit: ImageFit) -> Self {
        self.fit = fit;
        self
    }
    pub const fn with_tint(mut self, tint: Color) -> Self {
        self.tint = tint;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Bytes,
}

impl DecodedImage {
    fn checked(width: u32, height: u32, pixels: Bytes) -> Self {
        let ok = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            == Some(pixels.len());
        if ok {
            Self {
                width,
                height,
                pixels,
            }
        } else {
            Self {
                width: 0,
                height: 0,
                pixels: Bytes::new(),
            }
        }
    }
    pub fn from_srgb_rgba8(width: u32, height: u32, mut rgba: Vec<u8>) -> Self {
        premultiply_linear_srgba8(&mut rgba);
        Self::checked(width, height, Bytes::from(rgba))
    }
    pub fn from_linear_premul_srgba8(width: u32, height: u32, pixels: Bytes) -> Self {
        Self::checked(width, height, pixels)
    }
    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }
}

pub fn decode_image_bytes(bytes: &[u8]) -> Result<DecodedImage, ResourceError> {
    let err = |e: image::ImageError| ResourceError::Decode(e.to_string().into());
    let mut dec = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .expect("in-memory cursor")
        .into_decoder()
        .map_err(err)?;
    let icc = dec.icc_profile().ok().flatten();
    let ori = dec.orientation().unwrap_or(Orientation::NoTransforms);
    let mut dyn_img = image::DynamicImage::from_decoder(dec).map_err(err)?;
    if ori != Orientation::NoTransforms {
        dyn_img.apply_orientation(ori);
    }
    let rgba = dyn_img.to_rgba8();
    let (width, height, mut raw) = (rgba.width(), rgba.height(), rgba.into_raw());
    if let Some(ref icc) = icc
        && let Ok(src_p) = ColorProfile::new_from_slice(icc)
        && let Ok(xf) = src_p.create_transform_8bit(
            CmsLayout::Rgba,
            &ColorProfile::new_srgb(),
            CmsLayout::Rgba,
            TransformOptions::default(),
        )
    {
        let mut conv = vec![0u8; raw.len()];
        raw = xf
            .transform(&raw, &mut conv)
            .map(|()| {
                conv.as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(raw.as_chunks::<4>().0)
                    .for_each(|(d, s)| d[3] = s[3]);
                conv
            })
            .unwrap_or(raw);
    }
    premultiply_linear_srgba8(&mut raw);
    Ok(DecodedImage {
        width,
        height,
        pixels: Bytes::from(raw),
    })
}

pub(crate) fn premultiply_linear_srgba8(rgba: &mut [u8]) {
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = p[3];
        if a == 0 {
            p[..3].fill(0);
        } else if a < 255 {
            let af = a as f32 / 255.0;
            p[0] = linear_to_srgb_u8(srgb_u8_to_linear(p[0]) * af);
            p[1] = linear_to_srgb_u8(srgb_u8_to_linear(p[1]) * af);
            p[2] = linear_to_srgb_u8(srgb_u8_to_linear(p[2]) * af);
        }
    }
}

pub(crate) fn srgb_premul_to_linear_premul_srgba8(rgba: &mut [u8]) {
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = p[3];
        if a == 0 {
            p[..3].fill(0);
        } else if a < 255 {
            let inv_a = 1.0 / a as f32;
            let af = a as f32 / 255.0;
            p[0] = linear_to_srgb_u8(srgb_f32_to_linear(p[0] as f32 * inv_a) * af);
            p[1] = linear_to_srgb_u8(srgb_f32_to_linear(p[1] as f32 * inv_a) * af);
            p[2] = linear_to_srgb_u8(srgb_f32_to_linear(p[2] as f32 * inv_a) * af);
        }
    }
}

#[derive(Clone)]
pub struct ParsedSvg {
    tree: Arc<usvg::Tree>,
    natural_width: f32,
    natural_height: f32,
}

impl ParsedSvg {
    pub fn parse(bytes: &[u8]) -> Result<Self, ResourceError> {
        let tree = usvg::Tree::from_data(bytes, &usvg::Options::default())
            .map_err(|e| ResourceError::Svg(e.to_string().into()))?;
        let sz = tree.size();
        Ok(Self {
            tree: Arc::new(tree),
            natural_width: sz.width().max(1.0),
            natural_height: sz.height().max(1.0),
        })
    }
    pub fn rasterize(&self, width: u32, height: u32) -> Result<DecodedImage, ResourceError> {
        let (w, h) = (width.clamp(1, 4096), height.clamp(1, 4096));
        let mut pm = tiny_skia::Pixmap::new(w, h).expect("clamped pixmap dimensions");
        let xf = tiny_skia::Transform::from_scale(
            w as f32 / self.natural_width,
            h as f32 / self.natural_height,
        );
        resvg::render(&self.tree, xf, &mut pm.as_mut());
        let mut pixels = pm.take();
        srgb_premul_to_linear_premul_srgba8(&mut pixels);
        Ok(DecodedImage::from_linear_premul_srgba8(
            w,
            h,
            Bytes::from(pixels),
        ))
    }
}

#[derive(Clone)]
struct CachedRaster {
    image: Arc<DecodedImage>,
    last_access: u64,
}

#[derive(Clone)]
enum ResourcePayload {
    Image(Option<Arc<DecodedImage>>, u64),
    Svg(ParsedSvg, AHashMap<(u32, u32), CachedRaster>),
}

impl ResourcePayload {
    fn image_slot_mut(&mut self) -> Option<(&mut Option<Arc<DecodedImage>>, &mut u64)> {
        match self {
            Self::Image(slot, ts) => Some((slot, ts)),
            Self::Svg(..) => None,
        }
    }
}

const DEFAULT_RESOURCE_BUDGET_BYTES: usize = 64 * 1024 * 1024;

pub struct ResourceManager {
    entries: Vec<ResourcePayload>,
    hash_index: AHashMap<[u8; 32], ResourceId>,
    budget_bytes: usize,
    used_bytes: usize,
    access_clock: u64,
    evictions: u64,
}

impl Default for ResourceManager {
    fn default() -> Self {
        Self::new(DEFAULT_RESOURCE_BUDGET_BYTES)
    }
}

impl ResourceManager {
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            entries: Vec::new(),
            hash_index: AHashMap::new(),
            budget_bytes: budget_bytes.max(1),
            used_bytes: 0,
            access_clock: 0,
            evictions: 0,
        }
    }
    pub fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }
    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }
    pub fn eviction_count(&self) -> u64 {
        self.evictions
    }
    fn next_tick(&mut self) -> u64 {
        self.access_clock = self.access_clock.wrapping_add(1).max(1);
        self.access_clock
    }
    fn evict_to_budget(&mut self, protected: Option<(u32, Option<(u32, u32)>)>) {
        while self.used_bytes > self.budget_bytes {
            let mut oldest: Option<(u64, usize, Option<(u32, u32)>)> = None;
            for (idx, payload) in self.entries.iter().enumerate() {
                match payload {
                    ResourcePayload::Image(Some(_), ts) => {
                        if protected != Some((idx as u32, None))
                            && oldest.is_none_or(|(best, _, _)| *ts < best)
                        {
                            oldest = Some((*ts, idx, None));
                        }
                    }
                    ResourcePayload::Svg(_, cache) => {
                        for (&k, entry) in cache {
                            if protected != Some((idx as u32, Some(k)))
                                && oldest.is_none_or(|(best, _, _)| entry.last_access < best)
                            {
                                oldest = Some((entry.last_access, idx, Some(k)));
                            }
                        }
                    }
                    ResourcePayload::Image(None, _) => {}
                }
            }
            let Some((_, idx, sub_key)) = oldest else {
                break;
            };
            let removed_bytes = match &mut self.entries[idx] {
                ResourcePayload::Svg(_, cache) => cache
                    .remove(&sub_key.expect("svg sub_key"))
                    .expect("cached svg")
                    .image
                    .byte_len(),
                ResourcePayload::Image(slot, _) => slot.take().expect("cached image").byte_len(),
            };
            self.used_bytes = self.used_bytes.saturating_sub(removed_bytes);
            self.evictions += 1;
        }
    }
    fn insert_dedupe(
        &mut self,
        hash: [u8; 32],
        make: &mut dyn FnMut() -> Result<ResourcePayload, ResourceError>,
    ) -> Result<(ResourceId, bool), ResourceError> {
        if let Some(&id) = self.hash_index.get(&hash) {
            return Ok((id, false));
        }
        let id = ResourceId(self.entries.len() as u32);
        self.entries.push(make()?);
        self.hash_index.insert(hash, id);
        Ok((id, true))
    }
    pub fn register_decoded_image(&mut self, image: DecodedImage) -> ResourceId {
        let hash = sha256_tagged(
            b"dec",
            &[
                &image.width.to_le_bytes(),
                &image.height.to_le_bytes(),
                &image.pixels,
            ],
        );
        let bytes = image.byte_len();
        let tick = self.next_tick();
        let img = Arc::new(image);
        let (id, inserted) = self
            .insert_dedupe(hash, &mut || {
                Ok(ResourcePayload::Image(Some(Arc::clone(&img)), tick))
            })
            .expect("infallible");
        if inserted {
            self.used_bytes += bytes;
        } else {
            let (slot, ts) = self.entries[id.0 as usize]
                .image_slot_mut()
                .expect("image entry");
            *ts = tick;
            if slot.is_none() {
                *slot = Some(img);
                self.used_bytes += bytes;
            }
        }
        self.evict_to_budget(Some((id.0, None)));
        id
    }
    pub fn load_svg_sync(&mut self, raw: Bytes) -> Result<ResourceId, ResourceError> {
        let hash = sha256_tagged(b"svg", &[&raw]);
        let (id, _) = self.insert_dedupe(hash, &mut || {
            Ok(ResourcePayload::Svg(
                ParsedSvg::parse(&raw)?,
                AHashMap::new(),
            ))
        })?;
        Ok(id)
    }
    pub fn image(&mut self, id: ResourceId) -> Option<Arc<DecodedImage>> {
        let tick = self.next_tick();
        let (slot, ts) = self.entries.get_mut(id.0 as usize)?.image_slot_mut()?;
        let img = slot.as_ref()?;
        *ts = tick;
        Some(Arc::clone(img))
    }
    pub fn svg_raster(
        &mut self,
        id: ResourceId,
        width: u32,
        height: u32,
    ) -> Option<Arc<DecodedImage>> {
        let tick = self.next_tick();
        let key = (width.clamp(1, 4096), height.clamp(1, 4096));
        let ResourcePayload::Svg(parsed, cache) = self.entries.get_mut(id.0 as usize)? else {
            return None;
        };
        if let Some(hit) = cache.get_mut(&key) {
            hit.last_access = tick;
            return Some(Arc::clone(&hit.image));
        }
        let arc = Arc::new(parsed.rasterize(key.0, key.1).expect("clamped svg raster"));
        let bytes = arc.byte_len();
        cache.insert(
            key,
            CachedRaster {
                image: Arc::clone(&arc),
                last_access: tick,
            },
        );
        self.used_bytes += bytes;
        self.evict_to_budget(Some((id.0, Some(key))));
        Some(arc)
    }
}

fn sha256_tagged(tag: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(tag);
    parts.iter().for_each(|p| h.update(p));
    h.finalize().into()
}
