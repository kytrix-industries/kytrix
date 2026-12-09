use std::{io::Cursor, sync::Arc};

use ahash::AHashMap;
use bytes::Bytes;
use image::{ImageDecoder, ImageReader};
use moxcms::{ColorProfile, Layout as CmsLayout, TransformOptions};

use crate::{color::Color, error::ResourceError, resources::ResourceId, tree::NodeId};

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

#[derive(Default)]
pub struct ImageStore {
    entries: AHashMap<NodeId, ImageContent>,
}

impl ImageStore {
    pub fn new() -> Self {
        Self {
            entries: AHashMap::with_capacity(16),
        }
    }

    pub fn set(&mut self, node: NodeId, content: ImageContent) {
        self.entries.insert(node, content);
    }

    pub fn get(&self, node: NodeId) -> Option<&ImageContent> {
        self.entries.get(&node)
    }

    pub fn remove(&mut self, node: NodeId) {
        self.entries.remove(&node);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Bytes,
}

impl DecodedImage {
    pub fn from_rgba8_unpremultiplied(width: u32, height: u32, mut rgba: Vec<u8>) -> Self {
        premultiply_srgba8_in_place(&mut rgba);
        Self {
            width,
            height,
            pixels: Bytes::from(rgba),
        }
    }

    pub fn from_premul_rgba8(width: u32, height: u32, pixels: Bytes) -> Self {
        Self {
            width,
            height,
            pixels,
        }
    }

    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }

    pub fn fits_in_atlas(&self) -> bool {
        self.width <= 512 && self.height <= 512
    }

    pub fn downsample_2x_linear_premul(&self) -> Option<Self> {
        if self.width <= 1 && self.height <= 1 {
            return None;
        }
        let dst_w = (self.width / 2).max(1);
        let dst_h = (self.height / 2).max(1);
        let src_w = self.width as usize;
        let src_h = self.height as usize;
        let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
        let src = self.pixels.as_ref();

        for y in 0..(dst_h as usize) {
            let sy0 = (y * 2).min(src_h - 1);
            let sy1 = (y * 2 + 1).min(src_h - 1);
            for x in 0..(dst_w as usize) {
                let sx0 = (x * 2).min(src_w - 1);
                let sx1 = (x * 2 + 1).min(src_w - 1);
                let coords = [(sx0, sy0), (sx1, sy0), (sx0, sy1), (sx1, sy1)];
                let mut acc_r = 0.0f32;
                let mut acc_g = 0.0f32;
                let mut acc_b = 0.0f32;
                let mut acc_a = 0.0f32;
                for (px, py) in coords {
                    let off = (py * src_w + px) * 4;
                    let a = src[off + 3] as f32 / 255.0;
                    let (lr, lg, lb) = if a > 0.0 {
                        let r = (src[off] as f32 / 255.0 / a).clamp(0.0, 1.0);
                        let g = (src[off + 1] as f32 / 255.0 / a).clamp(0.0, 1.0);
                        let b = (src[off + 2] as f32 / 255.0 / a).clamp(0.0, 1.0);
                        (
                            srgb_to_linear(r) * a,
                            srgb_to_linear(g) * a,
                            srgb_to_linear(b) * a,
                        )
                    } else {
                        (0.0, 0.0, 0.0)
                    };
                    acc_r += lr;
                    acc_g += lg;
                    acc_b += lb;
                    acc_a += a;
                }
                let a = (acc_a * 0.25).clamp(0.0, 1.0);
                let dst_off = (y * (dst_w as usize) + x) * 4;
                if a > 0.0 {
                    let r = linear_to_srgb((acc_r * 0.25 / a).clamp(0.0, 1.0)) * a;
                    let g = linear_to_srgb((acc_g * 0.25 / a).clamp(0.0, 1.0)) * a;
                    let b = linear_to_srgb((acc_b * 0.25 / a).clamp(0.0, 1.0)) * a;
                    out[dst_off] = (r * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    out[dst_off + 1] = (g * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    out[dst_off + 2] = (b * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    out[dst_off + 3] = (a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                }
            }
        }
        Some(Self {
            width: dst_w,
            height: dst_h,
            pixels: Bytes::from(out),
        })
    }

    pub fn generate_mip_chain(&self) -> Vec<Self> {
        let mut chain = vec![self.clone()];
        while let Some(next) = chain.last().and_then(Self::downsample_2x_linear_premul) {
            chain.push(next);
        }
        chain
    }
}

pub fn decode_image_bytes(bytes: &[u8]) -> Result<DecodedImage, ResourceError> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| ResourceError::Decode(e.to_string().into()))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| ResourceError::Decode(e.to_string().into()))?;
    let icc_profile: Option<Vec<u8>> = decoder.icc_profile().ok().flatten();
    let dynamic = image::DynamicImage::from_decoder(decoder)
        .map_err(|e| ResourceError::Decode(e.to_string().into()))?;
    let rgba_img = dynamic.to_rgba8();
    let (width, height) = rgba_img.dimensions();
    let mut raw = rgba_img.into_raw();
    if let Some(ref icc) = icc_profile {
        apply_icc_to_srgb(icc.as_slice(), &mut raw);
    }
    premultiply_srgba8_in_place(&mut raw);
    Ok(DecodedImage {
        width,
        height,
        pixels: Bytes::from(raw),
    })
}

fn apply_icc_to_srgb(icc_bytes: &[u8], rgba: &mut [u8]) {
    let Ok(src_profile) = ColorProfile::new_from_slice(icc_bytes) else {
        return;
    };
    let dst_profile = ColorProfile::new_srgb();
    let Ok(transform) = src_profile.create_transform_8bit(
        CmsLayout::Rgba,
        &dst_profile,
        CmsLayout::Rgba,
        TransformOptions::default(),
    ) else {
        return;
    };
    let mut converted = vec![0u8; rgba.len()];
    if transform.transform(rgba, &mut converted).is_ok() {
        for (dst, src) in converted
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(rgba.as_chunks::<4>().0.iter())
        {
            dst[3] = src[3];
        }
        rgba.copy_from_slice(&converted);
    }
}

fn premultiply_srgba8_in_place(rgba: &mut [u8]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[3] as u16;
        if a == 255 {
            continue;
        }
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            continue;
        }
        px[0] = ((px[0] as u16 * a + 127) / 255) as u8;
        px[1] = ((px[1] as u16 * a + 127) / 255) as u8;
        px[2] = ((px[2] as u16 * a + 127) / 255) as u8;
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}
