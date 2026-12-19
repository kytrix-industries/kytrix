use std::{
    collections::VecDeque,
    hash::{Hash, Hasher},
    path::PathBuf,
    ptr::NonNull,
};

use ahash::{AHashMap, AHasher};
use objc2_core_foundation::{
    CFArray, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL, CFURLPathStyle,
    CGAffineTransform, CGPoint,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGGlyph, CGImageAlphaInfo, CGTextDrawingMode,
};
use objc2_core_text::{
    CTFont, CTFontDescriptor, CTFontManagerCreateFontDescriptorsFromData, CTFontOrientation,
    kCTFontFamilyNameAttribute, kCTFontURLAttribute,
};

use crate::api::{
    CoreFontSpec, GenericFontRole, GlyphRasterRequest, GlyphRasterizer, RasterizedGlyphMetrics,
    SystemFontLocator,
};

const MAX_CACHED_DESCRIPTOR_SETS: usize = 64;
const MAX_CACHED_FONTS: usize = 128;

pub const CORE_MACOS_FAMILIES: [&str; 11] = [
    ".AppleSystemUIFont",
    "SF Pro Text",
    "Helvetica Neue",
    "Arial",
    "PingFang SC",
    "Hiragino Sans GB",
    "SF Mono",
    "Menlo",
    "Monaco",
    "Apple Color Emoji",
    "Apple Symbols",
];

pub const CORE_GENERIC_BINDINGS: [(GenericFontRole, &[&str]); 4] = [
    (
        GenericFontRole::SansSerif,
        &[
            ".SF NS",
            "SF Pro Text",
            "Helvetica Neue",
            "Arial",
            "PingFang SC",
            "Hiragino Sans GB",
        ],
    ),
    (
        GenericFontRole::SystemUi,
        &[".SF NS", "SF Pro Text", "Helvetica Neue", "PingFang SC"],
    ),
    (
        GenericFontRole::Monospace,
        &[".SF NS Mono", "SF Mono", "Menlo", "Monaco", "PingFang SC"],
    ),
    (GenericFontRole::Emoji, &["Apple Color Emoji"]),
];

#[derive(Clone, Copy, Debug, Default)]
pub struct MacOsFontLocator;

impl SystemFontLocator for MacOsFontLocator {
    fn core_spec(&self) -> CoreFontSpec {
        CoreFontSpec {
            families: &CORE_MACOS_FAMILIES,
            generic_bindings: &CORE_GENERIC_BINDINGS,
        }
    }

    fn resolve_font_paths(&self, families: &[&str]) -> Vec<PathBuf> {
        resolve_core_font_paths_for(families)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct MacFontCacheKey {
    font_id: u64,
    face_index: u32,
    size_q: u32,
    slant_q: i16,
    axis_hash: u64,
}

#[derive(Default)]
pub struct MacOsGlyphRasterizer {
    descriptor_sets: AHashMap<u64, Vec<CFRetained<CTFontDescriptor>>>,
    descriptor_order: VecDeque<u64>,
    fonts: AHashMap<MacFontCacheKey, CFRetained<CTFont>>,
    font_order: VecDeque<MacFontCacheKey>,
    gray_space: Option<CFRetained<CGColorSpace>>,
    buf: Vec<u8>,
    cap_w: usize,
    cap_h: usize,
    ctx: Option<CFRetained<CGContext>>,
}

fn hash_axis_values(axis_values: &[(u32, f32)]) -> u64 {
    let mut hasher = AHasher::default();
    axis_values.len().hash(&mut hasher);
    for &(tag, value) in axis_values {
        tag.hash(&mut hasher);
        value.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

impl MacOsGlyphRasterizer {
    fn get_or_load_descriptors(
        &mut self,
        req: &GlyphRasterRequest<'_>,
    ) -> Option<&[CFRetained<CTFontDescriptor>]> {
        let font_id = req.font.id;
        if !self.descriptor_sets.contains_key(&font_id) {
            let retained = req.font.retain.map(|f| f());
            let bytes: &[u8] = match retained.as_ref() {
                Some(arc) => (**arc).as_ref(),
                None => req.font.bytes,
            };
            if bytes.is_empty() {
                return None;
            }
            let cf_data = CFData::from_bytes(bytes);
            let raw_array = unsafe { CTFontManagerCreateFontDescriptorsFromData(&cf_data) };
            let descriptors: CFRetained<CFArray<CTFontDescriptor>> =
                unsafe { CFRetained::cast_unchecked(raw_array) };
            let mut list = Vec::with_capacity(descriptors.len());
            for idx in 0..descriptors.len() {
                if let Some(desc) = descriptors.get(idx) {
                    list.push(desc);
                }
            }
            if list.is_empty() {
                return None;
            }
            while self.descriptor_sets.len() >= MAX_CACHED_DESCRIPTOR_SETS {
                if let Some(evicted) = self.descriptor_order.pop_front() {
                    self.descriptor_sets.remove(&evicted);
                } else {
                    self.descriptor_sets.clear();
                }
            }
            self.descriptor_sets.insert(font_id, list);
            self.descriptor_order.push_back(font_id);
        }
        self.descriptor_sets.get(&font_id).map(Vec::as_slice)
    }

    fn get_or_create_font(&mut self, req: &GlyphRasterRequest<'_>) -> Option<CFRetained<CTFont>> {
        let size_q = (req.size_px.clamp(1.0, 1024.0) * 64.0).round() as u32;
        let slant_q = if req.skew_deg.is_finite() {
            (req.skew_deg.clamp(-45.0, 45.0) * 64.0).round() as i16
        } else {
            0
        };
        let axis_hash = hash_axis_values(req.axis_values);
        let key = MacFontCacheKey {
            font_id: req.font.id,
            face_index: req.font.face_index,
            size_q,
            slant_q,
            axis_hash,
        };
        if let Some(existing) = self.fonts.get(&key) {
            return Some(existing.clone());
        }

        let descriptors = self.get_or_load_descriptors(req)?;
        let face_idx = usize::try_from(req.font.face_index).ok()?;
        let mut desc = descriptors.get(face_idx)?.clone();
        for &(tag_be, value) in req.axis_values {
            let tag_num = CFNumber::new_i32(tag_be as i32);
            desc = unsafe { desc.copy_with_variation(&tag_num, f64::from(value)) };
        }

        let skew_matrix =
            (req.skew_deg.is_finite() && req.skew_deg != 0.0).then(|| CGAffineTransform {
                a: 1.0,
                b: 0.0,
                c: f64::from(req.skew_deg.to_radians().tan()),
                d: 1.0,
                tx: 0.0,
                ty: 0.0,
            });
        let matrix_ptr = skew_matrix
            .as_ref()
            .map_or(std::ptr::null(), std::ptr::from_ref);
        let font =
            unsafe { CTFont::with_font_descriptor(&desc, f64::from(req.size_px), matrix_ptr) };

        while self.fonts.len() >= MAX_CACHED_FONTS {
            if let Some(evicted) = self.font_order.pop_front() {
                self.fonts.remove(&evicted);
            } else {
                self.fonts.clear();
            }
        }
        self.fonts.insert(key, font.clone());
        self.font_order.push_back(key);
        Some(font)
    }

    fn ensure_context(&mut self, w: usize, h: usize) -> Option<()> {
        if self.ctx.is_none() || w > self.cap_w || h > self.cap_h {
            self.ctx = None;
            let new_w = self.cap_w.max(w).max(128);
            let new_h = self.cap_h.max(h).max(128);
            let needed = new_w.checked_mul(new_h)?;
            self.buf.resize(needed, 0);
            if self.gray_space.is_none() {
                self.gray_space = CGColorSpace::new_device_gray();
            }
            let space = self.gray_space.as_deref()?;
            let ctx = unsafe {
                CGBitmapContextCreate(
                    self.buf.as_mut_ptr().cast(),
                    new_w,
                    new_h,
                    8,
                    new_w,
                    Some(space),
                    CGImageAlphaInfo::None.0,
                )
            }?;
            CGContext::set_allows_antialiasing(Some(&ctx), true);
            CGContext::set_should_antialias(Some(&ctx), true);
            CGContext::set_allows_font_smoothing(Some(&ctx), true);
            CGContext::set_should_smooth_fonts(Some(&ctx), true);
            CGContext::set_allows_font_subpixel_positioning(Some(&ctx), true);
            CGContext::set_should_subpixel_position_fonts(Some(&ctx), true);
            CGContext::set_allows_font_subpixel_quantization(Some(&ctx), false);
            CGContext::set_should_subpixel_quantize_fonts(Some(&ctx), false);
            CGContext::set_gray_fill_color(Some(&ctx), 1.0, 1.0);
            CGContext::set_gray_stroke_color(Some(&ctx), 1.0, 1.0);
            self.cap_w = new_w;
            self.cap_h = new_h;
            self.ctx = Some(ctx);
        }
        Some(())
    }
}

impl GlyphRasterizer for MacOsGlyphRasterizer {
    fn rasterize(
        &mut self,
        req: &GlyphRasterRequest<'_>,
        out_alpha: &mut Vec<u8>,
    ) -> Option<RasterizedGlyphMetrics> {
        if !req.size_px.is_finite() || req.size_px <= 0.0 || req.font.bytes.is_empty() {
            return None;
        }
        let font = self.get_or_create_font(req)?;

        let mut glyph: CGGlyph = req.glyph_id;
        let bounds = unsafe {
            font.bounding_rects_for_glyphs(
                CTFontOrientation::Default,
                NonNull::from(&mut glyph),
                std::ptr::null_mut(),
                1,
            )
        };
        if !bounds.origin.x.is_finite()
            || !bounds.origin.y.is_finite()
            || !bounds.size.width.is_finite()
            || !bounds.size.height.is_finite()
            || bounds.size.width <= 0.0
            || bounds.size.height <= 0.0
        {
            out_alpha.clear();
            return Some(RasterizedGlyphMetrics {
                width: 0,
                height: 0,
                bearing_x: 0,
                bearing_y: 0,
            });
        }

        let subpx_offset = if req.hint_grid {
            0.0
        } else {
            f64::from(req.subpx_x.min(3)) * 0.25
        };
        let stroke_w = (f64::from(req.size_px) * 0.045).max(0.5);
        let pad = if req.embolden {
            (stroke_w * 0.5).ceil() + 1.0
        } else {
            1.0
        };

        let min_x = (bounds.origin.x + subpx_offset - pad).floor();
        let max_x = (bounds.origin.x + subpx_offset + bounds.size.width + pad).ceil();
        let min_y = (bounds.origin.y - pad).floor();
        let max_y = (bounds.origin.y + bounds.size.height + pad).ceil();

        let w_f64 = max_x - min_x;
        let h_f64 = max_y - min_y;
        if w_f64 <= 0.0
            || h_f64 <= 0.0
            || w_f64 > f64::from(u16::MAX)
            || h_f64 > f64::from(u16::MAX)
        {
            out_alpha.clear();
            return Some(RasterizedGlyphMetrics {
                width: 0,
                height: 0,
                bearing_x: 0,
                bearing_y: 0,
            });
        }

        let w = w_f64 as usize;
        let h = h_f64 as usize;
        let width = u16::try_from(w).ok()?;
        let height = u16::try_from(h).ok()?;
        let bearing_x = i16::try_from(min_x as i64).ok()?;
        let bearing_y = i16::try_from(max_y as i64).ok()?;

        self.ensure_context(w, h)?;
        let cap_w = self.cap_w;
        let cap_h = self.cap_h;
        self.buf[..h * cap_w].fill(0);

        let ctx = self.ctx.as_deref()?;
        if req.embolden {
            CGContext::set_text_drawing_mode(Some(ctx), CGTextDrawingMode::FillStroke);
            CGContext::set_line_width(Some(ctx), stroke_w);
        } else {
            CGContext::set_text_drawing_mode(Some(ctx), CGTextDrawingMode::Fill);
        }

        let mut pos = CGPoint {
            x: subpx_offset - min_x,
            y: cap_h as f64 - max_y,
        };
        unsafe {
            font.draw_glyphs(NonNull::from(&mut glyph), NonNull::from(&mut pos), 1, ctx);
        }

        out_alpha.clear();
        out_alpha.reserve(w * h);
        for row in 0..h {
            let start = row * cap_w;
            out_alpha.extend_from_slice(&self.buf[start..start + w]);
        }

        Some(RasterizedGlyphMetrics {
            width,
            height,
            bearing_x,
            bearing_y,
        })
    }
}

pub(crate) fn path_from_cfurl(url: &CFURL) -> Option<PathBuf> {
    url.file_system_path(CFURLPathStyle::CFURLPOSIXPathStyle)
        .map(|s| PathBuf::from(s.to_string()))
}

pub(crate) fn path_from_cf_value(value: CFRetained<CFType>) -> Option<PathBuf> {
    value
        .downcast::<CFURL>()
        .ok()
        .and_then(|url| path_from_cfurl(&url))
}

fn descriptor_font_path(descriptor: &CTFontDescriptor) -> Option<PathBuf> {
    let attr = unsafe { descriptor.attribute(kCTFontURLAttribute) }.or_else(|| {
        let font = unsafe { CTFont::with_font_descriptor(descriptor, 0.0, std::ptr::null()) };
        unsafe { font.attribute(kCTFontURLAttribute) }
    });
    attr.and_then(path_from_cf_value)
}

pub(crate) fn match_family_descriptors(
    family_name: &str,
) -> Option<CFRetained<CFArray<CTFontDescriptor>>> {
    let family_cf = CFString::from_str(family_name);
    let attrs = CFDictionary::from_slices(&[unsafe { kCTFontFamilyNameAttribute }], &[&*family_cf]);
    let descriptor = unsafe { CTFontDescriptor::with_attributes(attrs.as_opaque()) };
    let matched = unsafe { descriptor.matching_font_descriptors(None) }?;
    Some(unsafe { CFRetained::cast_unchecked(matched) })
}

pub(crate) fn collect_family_paths_with(
    count: usize,
    get_path: &mut dyn FnMut(usize) -> Option<PathBuf>,
    paths: &mut Vec<PathBuf>,
) {
    for idx in 0..count {
        if let Some(path) = get_path(idx)
            && !paths.iter().any(|existing| existing == &path)
        {
            paths.push(path);
        }
    }
}

pub(crate) fn resolve_core_font_paths_with(
    families: &[&str],
    match_descriptors: &mut dyn FnMut(&str) -> Option<CFRetained<CFArray<CTFontDescriptor>>>,
) -> Vec<PathBuf> {
    let mut paths = Vec::with_capacity(24);
    for &family_name in families {
        if let Some(descriptors) = match_descriptors(family_name) {
            collect_family_paths_with(
                descriptors.len(),
                &mut |idx| {
                    descriptors
                        .get(idx)
                        .and_then(|desc| descriptor_font_path(&desc))
                },
                &mut paths,
            );
        }
    }
    paths
}

pub(crate) fn resolve_core_font_paths_for(families: &[&str]) -> Vec<PathBuf> {
    resolve_core_font_paths_with(families, &mut match_family_descriptors)
}
