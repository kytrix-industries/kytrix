use std::{io::Cursor, sync::Arc};

use ahash::AHashMap;
use bytes::Bytes;
use image::{ImageDecoder, ImageReader, metadata::Orientation};
use moxcms::{ColorProfile, Layout as CmsLayout, TransformOptions};
use resvg::{tiny_skia, usvg};
use sha2::{Digest, Sha256};

use crate::{color::Color, error::ResourceError};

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
    pub fn from_rgba8_unpremultiplied(width: u32, height: u32, mut rgba: Vec<u8>) -> Self {
        premultiply_srgba8(&mut rgba);
        Self::checked(width, height, Bytes::from(rgba))
    }
    pub fn from_premul_rgba8(width: u32, height: u32, pixels: Bytes) -> Self {
        Self::checked(width, height, pixels)
    }
}

pub fn decode_image_bytes(bytes: &[u8]) -> Result<DecodedImage, ResourceError> {
    let err = |e: image::ImageError| ResourceError::Decode(e.to_string().into());
    let mut dec = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| ResourceError::Decode(e.to_string().into()))?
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
        if xf.transform(&raw, &mut conv).is_ok() {
            conv.as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(raw.as_chunks::<4>().0)
                .for_each(|(d, s)| d[3] = s[3]);
            raw = conv;
        }
    }
    premultiply_srgba8(&mut raw);
    Ok(DecodedImage {
        width,
        height,
        pixels: Bytes::from(raw),
    })
}

pub(crate) fn premultiply_srgba8(rgba: &mut [u8]) {
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = p[3] as u16;
        if a == 0 {
            p[..3].fill(0);
        } else if a < 255 {
            p[..3]
                .iter_mut()
                .for_each(|c| *c = ((*c as u16 * a + 127) / 255) as u8);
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
        let mut pm = tiny_skia::Pixmap::new(w, h)
            .ok_or_else(|| ResourceError::Svg("invalid pixmap".into()))?;
        let xf = tiny_skia::Transform::from_scale(
            w as f32 / self.natural_width,
            h as f32 / self.natural_height,
        );
        resvg::render(&self.tree, xf, &mut pm.as_mut());
        Ok(DecodedImage::from_premul_rgba8(
            w,
            h,
            Bytes::from(pm.take()),
        ))
    }
}

#[derive(Clone)]
enum ResourcePayload {
    Image(Arc<DecodedImage>),
    Svg(ParsedSvg, AHashMap<(u32, u32), Arc<DecodedImage>>),
}

#[derive(Default)]
pub struct ResourceManager {
    entries: Vec<ResourcePayload>,
    hash_index: AHashMap<[u8; 32], ResourceId>,
}

impl ResourceManager {
    pub fn new(_budget: usize) -> Self {
        Self::default()
    }
    fn insert_dedupe(
        &mut self,
        hash: [u8; 32],
        make: impl FnOnce() -> Result<ResourcePayload, ResourceError>,
    ) -> Result<ResourceId, ResourceError> {
        if let Some(&id) = self.hash_index.get(&hash) {
            return Ok(id);
        }
        let id = ResourceId(self.entries.len() as u32);
        self.entries.push(make()?);
        self.hash_index.insert(hash, id);
        Ok(id)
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
        self.insert_dedupe(hash, || Ok(ResourcePayload::Image(Arc::new(image))))
            .expect("infallible")
    }
    pub fn load_svg_sync(&mut self, raw: Bytes) -> Result<ResourceId, ResourceError> {
        let hash = sha256_tagged(b"svg", &[&raw]);
        self.insert_dedupe(hash, || {
            Ok(ResourcePayload::Svg(
                ParsedSvg::parse(&raw)?,
                AHashMap::new(),
            ))
        })
    }
    pub fn image(&mut self, id: ResourceId) -> Option<Arc<DecodedImage>> {
        match self.entries.get(id.0 as usize)? {
            ResourcePayload::Image(img) => Some(Arc::clone(img)),
            _ => None,
        }
    }
    pub fn svg_raster(
        &mut self,
        id: ResourceId,
        width: u32,
        height: u32,
    ) -> Option<Arc<DecodedImage>> {
        let ResourcePayload::Svg(parsed, cache) = self.entries.get_mut(id.0 as usize)? else {
            return None;
        };
        let key = (width.clamp(1, 4096), height.clamp(1, 4096));
        if let Some(hit) = cache.get(&key) {
            return Some(Arc::clone(hit));
        }
        let arc = Arc::new(parsed.rasterize(key.0, key.1).ok()?);
        cache.insert(key, Arc::clone(&arc));
        Some(arc)
    }
}

fn sha256_tagged(tag: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(tag);
    parts.iter().for_each(|p| h.update(p));
    h.finalize().into()
}
