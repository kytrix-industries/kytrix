use std::{fmt, ops::Range};

use crate::{
    paint::instance::{
        CLIP_KIND_ROUNDED, FrameOp, GRADIENT_NONE, GpuClipEntry, GpuPrimitive, InstanceBuffer,
        KIND_IMAGE, KIND_MASK, KIND_QUAD, KIND_SHADOW, SHADOW_SIGMA_MIN, SHADOW_SIGMA_SCALE,
    },
    render::chain::Palettes,
};

const GPU_MAX_CLIP_ITEMS: u32 = 9;

const GPU_AA_EPSILON: f32 = 1.0e-5;

const SNAPSHOT_SCROLL_OFFSET: [f32; 2] = [0.0, 0.0];

const SRGB_ENCODE_THRESHOLD: f32 = 0.003_130_8;

#[cfg(test)]
const SRGB_DECODE_THRESHOLD: f32 = 0.040_45;

const SRGB_SLOPE: f32 = 12.92;

const SRGB_SCALE: f32 = 1.055;

const SRGB_OFFSET: f32 = 0.055;

#[cfg(test)]
const SRGB_DECODE_EXPONENT: f32 = 2.4;

const SRGB_ENCODE_EXPONENT: f32 = 1.0 / 2.4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RasterError {
    GlyphRun { op: u32 },
    Geometry { op: u32 },
    Image { instance: u32 },
    Gradient { instance: u32 },
    UnsupportedKind { kind: u32, instance: u32 },
    Layer { op: u32 },
    MissingInstance { instance: u32 },
}

impl fmt::Display for RasterError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GlyphRun { op } => write!(formatter, "op {op} draws a glyph run"),
            Self::Geometry { op } => write!(formatter, "op {op} draws geometry"),
            Self::Image { instance } => write!(formatter, "instance {instance} draws an image"),
            Self::Gradient { instance } => {
                write!(formatter, "instance {instance} draws a gradient quad")
            }
            Self::UnsupportedKind { kind, instance } => {
                write!(formatter, "instance {instance} has unsupported kind {kind}")
            }
            Self::Layer { op } => write!(formatter, "op {op} belongs to a composite layer"),
            Self::MissingInstance { instance } => {
                write!(formatter, "op range names missing instance {instance}")
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RasterStats {
    pub draw_ops: u32,
    pub quads: u32,
    pub shadows: u32,
    pub clipped_primitives: u32,
    pub rect_clip_items: u32,
    pub rounded_clip_items: u32,
    pub max_clip_depth: u32,
}

pub(crate) struct RasterImage {
    pub width: u32,
    pub height: u32,
    pub rgba8: Vec<u8>,
    pub stats: RasterStats,
}

pub(crate) fn rasterize(
    buffer: &InstanceBuffer,
    palettes: &Palettes,
    surface: (u32, u32),
) -> Result<RasterImage, RasterError> {
    let mut target = RasterTarget::new(surface);
    let mut clips = Vec::with_capacity(buffer.clips().len());
    buffer.write_clips_gpu(&mut clips);
    let mut stats = RasterStats::default();
    for (index, op) in buffer.ops().iter().enumerate() {
        let op_index = index as u32;
        if palettes.layer_of(op.effect()) != 0 {
            return Err(RasterError::Layer { op: op_index });
        }
        let alpha = palettes.alpha(op.effect());
        match *op {
            FrameOp::Instances { start, len, .. } => {
                stats.draw_ops = stats.draw_ops.saturating_add(1);
                for instance in start..start.saturating_add(len) {
                    let primitive = *buffer
                        .instances()
                        .get(instance as usize)
                        .ok_or(RasterError::MissingInstance { instance })?;
                    target.draw(&primitive, &clips, palettes, alpha, instance, &mut stats)?;
                }
            }
            FrameOp::GlyphRun { .. } => return Err(RasterError::GlyphRun { op: op_index }),
            FrameOp::Geometry { .. } => return Err(RasterError::Geometry { op: op_index }),
        }
    }
    Ok(target.finish(stats))
}

#[derive(Clone, Copy)]
struct ScreenMapping {
    translate: [f32; 2],
    scale: f32,
}

impl ScreenMapping {
    fn pre_at(self, x: i32, y: i32) -> [f32; 2] {
        [
            (x as f32 + 0.5 - self.translate[0]) / self.scale,
            (y as f32 + 0.5 - self.translate[1]) / self.scale,
        ]
    }

    fn span(self, axis: usize, start: f32, end: f32, pad: f32, limit: u32) -> Range<u32> {
        let translate = self.translate[axis];
        let low = start * self.scale + translate - pad * self.scale;
        let high = end * self.scale + translate + pad * self.scale;
        if !low.is_finite() || !high.is_finite() {
            return 0..0;
        }
        let limit = limit as f32;
        let low = (low - 0.5).ceil().clamp(0.0, limit) as u32;
        let high = (high - 0.5).ceil().clamp(0.0, limit) as u32;
        low.min(high)..high
    }
}

struct RasterTarget {
    width: u32,
    height: u32,
    linear: Vec<f32>,
}

impl RasterTarget {
    fn new(surface: (u32, u32)) -> Self {
        Self {
            width: surface.0,
            height: surface.1,
            linear: vec![0.0; surface.0 as usize * surface.1 as usize * 4],
        }
    }

    fn finish(self, stats: RasterStats) -> RasterImage {
        let mut rgba8 = vec![0u8; self.linear.len()];
        let (pixels, _) = self.linear.as_chunks::<4>();
        let (bytes, _) = rgba8.as_chunks_mut::<4>();
        for (pixel, out) in pixels.iter().zip(bytes.iter_mut()) {
            out[0] = linear_to_srgb_byte(pixel[0]);
            out[1] = linear_to_srgb_byte(pixel[1]);
            out[2] = linear_to_srgb_byte(pixel[2]);
            out[3] = unorm_byte(pixel[3]);
        }
        RasterImage {
            width: self.width,
            height: self.height,
            rgba8,
            stats,
        }
    }

    fn draw(
        &mut self,
        primitive: &GpuPrimitive,
        clips: &[GpuClipEntry],
        palettes: &Palettes,
        alpha: f32,
        instance: u32,
        stats: &mut RasterStats,
    ) -> Result<(), RasterError> {
        let kind = (primitive.params1[2] as u32) & KIND_MASK;
        let transform = palettes.slot_transform(primitive.params1[1] as u32);
        let scale = transform[2];
        if !scale.is_finite() || scale <= 0.0 {
            return Ok(());
        }
        let mapping = ScreenMapping {
            translate: [
                transform[0] + SNAPSHOT_SCROLL_OFFSET[0],
                transform[1] + SNAPSHOT_SCROLL_OFFSET[1],
            ],
            scale,
        };
        if kind == KIND_QUAD as u32 {
            self.draw_quad(primitive, clips, mapping, alpha, instance, stats)
        } else if kind == KIND_SHADOW as u32 {
            self.draw_shadow(primitive, clips, mapping, alpha, stats);
            Ok(())
        } else if kind == KIND_IMAGE as u32 {
            Err(RasterError::Image { instance })
        } else {
            Err(RasterError::UnsupportedKind { kind, instance })
        }
    }

    fn draw_quad(
        &mut self,
        primitive: &GpuPrimitive,
        clips: &[GpuClipEntry],
        mapping: ScreenMapping,
        alpha: f32,
        instance: u32,
        stats: &mut RasterStats,
    ) -> Result<(), RasterError> {
        if primitive.params0[2] != GRADIENT_NONE {
            return Err(RasterError::Gradient { instance });
        }
        stats.quads = stats.quads.saturating_add(1);
        let bounds = primitive.bounds;
        let half = [bounds[2].max(0.0) * 0.5, bounds[3].max(0.0) * 0.5];
        let center = [bounds[0] + half[0], bounds[1] + half[1]];
        let radii = primitive.corner_radius;
        let border = primitive.params0[0].max(0.0);
        let fill = primitive.color0;
        let ring_color = primitive.color1;
        let clip_index = primitive.params1[0] as u32;
        let clip_depth = primitive.params1[3] as u32;
        let pad = primitive.params0[3];
        let xs = mapping.span(0, bounds[0], bounds[0] + bounds[2], pad, self.width);
        let ys = mapping.span(1, bounds[1], bounds[1] + bounds[3], pad, self.height);
        let local_at = |x: i32, y: i32| {
            let pre = mapping.pre_at(x, y);
            [pre[0] - center[0], pre[1] - center[1]]
        };
        let outer = |x: i32, y: i32| sd_rounded_rect(local_at(x, y), half, radii);
        let inner_half = [(half[0] - border).max(0.0), (half[1] - border).max(0.0)];
        let inner_radii = radii.map(|radius| (radius - border).max(0.0));
        let inner = |x: i32, y: i32| sd_rounded_rect(local_at(x, y), inner_half, inner_radii);
        if clip_index != 0 {
            audit_clip_chain(clips, clip_index, clip_depth, stats);
        }
        for y in ys {
            for x in xs.clone() {
                let coverage = aa_coverage_at(outer, x as i32, y as i32);
                let mut color = [
                    fill[0] * coverage,
                    fill[1] * coverage,
                    fill[2] * coverage,
                    fill[3] * coverage,
                ];
                if border > 0.0 {
                    let inner_coverage = aa_coverage_at(inner, x as i32, y as i32);
                    let ring = (coverage - inner_coverage).max(0.0);
                    color[0] += (ring_color[0] - fill[0] * ring_color[3]) * ring;
                    color[1] += (ring_color[1] - fill[1] * ring_color[3]) * ring;
                    color[2] += (ring_color[2] - fill[2] * ring_color[3]) * ring;
                    color[3] += (ring_color[3] - fill[3] * ring_color[3]) * ring;
                }
                let mask = clip_mask(clips, mapping, x as i32, y as i32, clip_index, clip_depth);
                self.blend(x, y, scale_color(color, mask * alpha));
            }
        }
        Ok(())
    }

    fn draw_shadow(
        &mut self,
        primitive: &GpuPrimitive,
        clips: &[GpuClipEntry],
        mapping: ScreenMapping,
        alpha: f32,
        stats: &mut RasterStats,
    ) {
        stats.shadows = stats.shadows.saturating_add(1);
        let bounds = primitive.bounds;
        let half = [bounds[2].max(0.0) * 0.5, bounds[3].max(0.0) * 0.5];
        let center = [bounds[0] + half[0], bounds[1] + half[1]];
        let radii = primitive.corner_radius;
        let color = primitive.color0;
        let blur = primitive.params0[1];
        let clip_index = primitive.params1[0] as u32;
        let clip_depth = primitive.params1[3] as u32;
        let pad = primitive.params0[3];
        let xs = mapping.span(0, bounds[0], bounds[0] + bounds[2], pad, self.width);
        let ys = mapping.span(1, bounds[1], bounds[1] + bounds[3], pad, self.height);
        if clip_index != 0 {
            audit_clip_chain(clips, clip_index, clip_depth, stats);
        }
        for y in ys {
            for x in xs.clone() {
                let pre = mapping.pre_at(x as i32, y as i32);
                let local = [pre[0] - center[0], pre[1] - center[1]];
                let shade = analytic_shadow(local, half, radii, blur);
                let mask = clip_mask(clips, mapping, x as i32, y as i32, clip_index, clip_depth);
                let source = [
                    color[0] * shade,
                    color[1] * shade,
                    color[2] * shade,
                    color[3] * shade,
                ];
                self.blend(x, y, scale_color(source, mask * alpha));
            }
        }
    }

    fn blend(&mut self, x: u32, y: u32, source: [f32; 4]) {
        if source == [0.0; 4] {
            return;
        }
        let offset = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let inverse = 1.0 - source[3];
        for (index, value) in source.into_iter().enumerate() {
            self.linear[offset + index] = value + self.linear[offset + index] * inverse;
        }
    }
}

fn scale_color(color: [f32; 4], factor: f32) -> [f32; 4] {
    [
        color[0] * factor,
        color[1] * factor,
        color[2] * factor,
        color[3] * factor,
    ]
}

fn clip_mask(
    clips: &[GpuClipEntry],
    mapping: ScreenMapping,
    x: i32,
    y: i32,
    clip_index: u32,
    clip_depth: u32,
) -> f32 {
    if clip_index == 0 {
        return 1.0;
    }
    let mut mask = 1.0;
    let mut index = clip_index;
    let limit = clip_depth.min(GPU_MAX_CLIP_ITEMS);
    for _ in 0..limit {
        if index == 0 {
            break;
        }
        let Some(entry) = clips.get(index as usize) else {
            return 0.0;
        };
        if entry.rect[2] <= 0.0 || entry.rect[3] <= 0.0 {
            return 0.0;
        }
        if entry.meta[1] == CLIP_KIND_ROUNDED as u32 {
            let half = [entry.rect[2] * 0.5, entry.rect[3] * 0.5];
            let center = [entry.rect[0] + half[0], entry.rect[1] + half[1]];
            let d_at = |screen_x: i32, screen_y: i32| {
                let pre = mapping.pre_at(screen_x, screen_y);
                sd_rounded_rect(
                    [pre[0] - center[0], pre[1] - center[1]],
                    half,
                    entry.corner_radius,
                )
            };
            mask *= aa_coverage_at(d_at, x, y);
        } else {
            let pre = mapping.pre_at(x, y);
            let pixel = [pre[0].floor(), pre[1].floor()];
            let low = [entry.rect[0], entry.rect[1]];
            let high = [entry.rect[0] + entry.rect[2], entry.rect[1] + entry.rect[3]];
            if pixel[0] < low[0] || pixel[1] < low[1] || pixel[0] >= high[0] || pixel[1] >= high[1]
            {
                return 0.0;
            }
        }
        index = entry.meta[0];
    }
    mask
}

fn audit_clip_chain(
    clips: &[GpuClipEntry],
    clip_index: u32,
    clip_depth: u32,
    stats: &mut RasterStats,
) {
    stats.clipped_primitives = stats.clipped_primitives.saturating_add(1);
    stats.max_clip_depth = stats.max_clip_depth.max(clip_depth);
    let mut index = clip_index;
    let limit = clip_depth.min(GPU_MAX_CLIP_ITEMS);
    for _ in 0..limit {
        if index == 0 {
            break;
        }
        let Some(entry) = clips.get(index as usize) else {
            break;
        };
        if entry.meta[1] == CLIP_KIND_ROUNDED as u32 {
            stats.rounded_clip_items = stats.rounded_clip_items.saturating_add(1);
        } else {
            stats.rect_clip_items = stats.rect_clip_items.saturating_add(1);
        }
        index = entry.meta[0];
    }
}

fn sd_rounded_rect(point: [f32; 2], half: [f32; 2], radii: [f32; 4]) -> f32 {
    let radius = if point[0] > 0.0 {
        if point[1] > 0.0 { radii[2] } else { radii[1] }
    } else if point[1] > 0.0 {
        radii[3]
    } else {
        radii[0]
    };
    let radius = radius.clamp(0.0, half[0].min(half[1]));
    let q = [
        point[0].abs() - half[0] + radius,
        point[1].abs() - half[1] + radius,
    ];
    let outside = [q[0].max(0.0), q[1].max(0.0)];
    q[0].max(q[1]).min(0.0) + (outside[0] * outside[0] + outside[1] * outside[1]).sqrt() - radius
}

fn aa_coverage_at(d_at: impl Fn(i32, i32) -> f32, x: i32, y: i32) -> f32 {
    let base_x = x & !1;
    let base_y = y & !1;
    let d = d_at(x, y);
    let dx = d_at(base_x + 1, base_y) - d_at(base_x, base_y);
    let dy = d_at(base_x, base_y + 1) - d_at(base_x, base_y);
    let width = (dx * dx + dy * dy).sqrt().max(GPU_AA_EPSILON);
    (0.5 - d / width).clamp(0.0, 1.0)
}

fn analytic_shadow(point: [f32; 2], half: [f32; 2], radii: [f32; 4], blur: f32) -> f32 {
    let point = [f64::from(point[0]), f64::from(point[1])];
    let half = [f64::from(half[0]), f64::from(half[1])];
    let radii = radii.map(f64::from);
    let sigma = (f64::from(blur) * f64::from(SHADOW_SIGMA_SCALE)).max(f64::from(SHADOW_SIGMA_MIN));
    let ax = point[0].abs();
    let ay = point[1].abs();
    let dx = ax - half[0];
    let dy = ay - half[1];
    let axis_x = (shadow_cdf64(dx / sigma) - shadow_cdf64((ax + half[0]) / sigma)).clamp(0.0, 1.0);
    let axis_y = (shadow_cdf64(dy / sigma) - shadow_cdf64((ay + half[1]) / sigma)).clamp(0.0, 1.0);
    let rect_part = axis_x * axis_y;
    let corner_radius = radii
        .into_iter()
        .fold(0.0f64, f64::max)
        .clamp(0.0, half[0].min(half[1]));
    let sdf_part = shadow_cdf64(sd_rounded_rect64(point, half, radii) / sigma);
    let corner =
        ((dx + corner_radius).min(dy + corner_radius) / corner_radius.max(1.0e-4)).clamp(0.0, 1.0);
    let blend = corner * (corner_radius / (corner_radius + sigma));
    (rect_part + blend * (sdf_part - rect_part)) as f32
}

fn sd_rounded_rect64(point: [f64; 2], half: [f64; 2], radii: [f64; 4]) -> f64 {
    let radius = if point[0] > 0.0 {
        if point[1] > 0.0 { radii[2] } else { radii[1] }
    } else if point[1] > 0.0 {
        radii[3]
    } else {
        radii[0]
    };
    let radius = radius.clamp(0.0, half[0].min(half[1]));
    let q = [
        point[0].abs() - half[0] + radius,
        point[1].abs() - half[1] + radius,
    ];
    let outside = [q[0].max(0.0), q[1].max(0.0)];
    q[0].max(q[1]).min(0.0) + (outside[0] * outside[0] + outside[1] * outside[1]).sqrt() - radius
}

fn shadow_cdf64(x: f64) -> f64 {
    0.5 * (1.0 - erf_approx64(x * std::f64::consts::FRAC_1_SQRT_2))
}

fn erf_approx64(x: f64) -> f64 {
    let ax = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * ax);
    let poly = t
        * (0.254_829_6
            + t * (-0.284_496_72 + t * (1.421_413_8 + t * (-1.453_152_1 + t * 1.061_405_4))));
    let value = 1.0 - poly * (-ax * ax).exp();
    if x < 0.0 { -value } else { value }
}

#[cfg(test)]
fn srgb_to_linear(encoded: f32) -> f32 {
    if encoded <= SRGB_DECODE_THRESHOLD {
        encoded / SRGB_SLOPE
    } else {
        ((encoded + SRGB_OFFSET) / SRGB_SCALE).powf(SRGB_DECODE_EXPONENT)
    }
}

fn linear_to_srgb_byte(linear: f32) -> u8 {
    let linear = linear.clamp(0.0, 1.0);
    let encoded = if linear <= SRGB_ENCODE_THRESHOLD {
        SRGB_SLOPE * linear
    } else {
        SRGB_SCALE * linear.powf(SRGB_ENCODE_EXPONENT) - SRGB_OFFSET
    };
    unorm_byte(encoded)
}

fn unorm_byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

#[cfg(test)]
mod tests {
    use super::{
        CLIP_KIND_ROUNDED, GPU_MAX_CLIP_ITEMS, ScreenMapping, clip_mask, linear_to_srgb_byte,
        srgb_to_linear,
    };
    use crate::paint::instance::GpuClipEntry;

    fn rounded_clip(rect: [f32; 4]) -> GpuClipEntry {
        GpuClipEntry {
            rect,
            corner_radius: [0.0; 4],
            meta: [0, CLIP_KIND_ROUNDED as u32, 0, 0],
        }
    }

    fn mask_at(clips: &[GpuClipEntry], scale: f32, x: i32, y: i32) -> f32 {
        clip_mask(
            clips,
            ScreenMapping {
                translate: [0.0, 0.0],
                scale,
            },
            x,
            y,
            1,
            1,
        )
    }

    #[test]
    fn the_clip_item_limit_matches_the_encoder() {
        assert_eq!(
            GPU_MAX_CLIP_ITEMS,
            crate::paint::instance::MAX_CLIP_ITEMS as u32
        );
    }

    #[test]
    fn rounded_clip_coverage_keeps_a_one_device_pixel_width_under_a_palette_scale() {
        let clips = [
            rounded_clip([0.0; 4]),
            rounded_clip([10.2, 0.0, 40.0, 40.0]),
        ];
        let unity = mask_at(&clips, 1.0, 10, 20);
        assert!(
            (unity - 0.8).abs() < 0.02,
            "scale 1: the edge sits 0.3 px inside the pixel center, coverage must be 0.8, got {unity}"
        );
        let doubled = mask_at(&clips, 2.0, 20, 20);
        assert!(
            (doubled - 0.6).abs() < 0.02,
            "scale 2: the same edge sits 0.1 device px inside the pixel center, coverage must be 0.6, got {doubled}"
        );
    }

    #[test]
    fn the_srgb_transfer_round_trips_every_storable_byte() {
        for value in 0..=u8::MAX {
            let linear = srgb_to_linear(f32::from(value) / 255.0);
            assert_eq!(
                linear_to_srgb_byte(linear),
                value,
                "byte {value} must survive the linear blend round trip"
            );
        }
    }
}
