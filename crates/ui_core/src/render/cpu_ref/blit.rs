use crate::{
    animation::MotionTable,
    render::cpu_ref::sdf::{
        apply_motion, corner_radius_for, eval_clip, over_premul, sd_rounded_rect,
        sd_rounded_rect_normal, shadow_coverage, smoothstep, srgb_u8_to_linear,
    },
    scene::{
        BackdropBlurItem, ChartDrawItem, EffectQuad, GlyphQuad, GlyphRunMeta, GpuClipEntry,
        ImageDrawItem, SolidQuad,
    },
    text::GlyphAtlas,
};

pub struct LinearSurface {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[f32; 4]>,
}

impl LinearSurface {
    pub fn new(width: u32, height: u32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        Self {
            width: w,
            height: h,
            pixels: vec![[0.0; 4]; (w as usize) * (h as usize)],
        }
    }

    pub fn resize_and_clear(&mut self, width: u32, height: u32, clear: [f32; 4]) {
        let w = width.max(1);
        let h = height.max(1);
        let len = (w as usize) * (h as usize);
        self.width = w;
        self.height = h;
        if self.pixels.len() != len {
            self.pixels.resize(len, clear);
        }
        self.pixels.fill(clear);
    }

    #[inline]
    pub fn blend_pixel(&mut self, x: u32, y: u32, src: [f32; 4]) {
        if src[3] <= 0.0001 || x >= self.width || y >= self.height {
            return;
        }
        let idx = (y as usize) * (self.width as usize) + (x as usize);
        self.pixels[idx] = over_premul(src, self.pixels[idx]);
    }
}

pub fn raster_solid_quad(
    dst: &mut LinearSurface,
    q: &SolidQuad,
    clips: &[GpuClipEntry],
    motion: &MotionTable,
) {
    let m = motion.get(q.motion_id);
    let mut color = if m.params[1] > 0.5 {
        m.color_override
    } else {
        q.color
    };
    let op = m.params[0];
    color = [color[0] * op, color[1] * op, color[2] * op, color[3] * op];
    if color[3] <= 0.0001 {
        return;
    }

    let half_w = q.rect[2] * 0.5;
    let half_h = q.rect[3] * 0.5;
    let cx = q.rect[0] + half_w;
    let cy = q.rect[1] + half_h;

    let corners = [
        apply_motion(q.rect[0] - 1.0, q.rect[1] - 1.0, m),
        apply_motion(q.rect[0] + q.rect[2] + 1.0, q.rect[1] - 1.0, m),
        apply_motion(q.rect[0] + q.rect[2] + 1.0, q.rect[1] + q.rect[3] + 1.0, m),
        apply_motion(q.rect[0] - 1.0, q.rect[1] + q.rect[3] + 1.0, m),
    ];
    let min_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::INFINITY, f32::min)
        .floor()
        .max(0.0) as u32;
    let min_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::INFINITY, f32::min)
        .floor()
        .max(0.0) as u32;
    let max_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .min(dst.width as f32) as u32;
    let max_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .min(dst.height as f32) as u32;

    let inv_aff = m
        .affine()
        .inverse()
        .unwrap_or(crate::math::Affine2D::IDENTITY);
    for py in min_y..max_y {
        let wy = py as f32 + 0.5;
        for px in min_x..max_x {
            let wx = px as f32 + 0.5;
            let local_pt = inv_aff.transform_point(crate::math::LogicalPoint::new(
                crate::math::px(wx),
                crate::math::px(wy),
            ));
            let d = sd_rounded_rect(
                local_pt.x.value() - cx,
                local_pt.y.value() - cy,
                half_w,
                half_h,
                q.radii,
            );
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov <= 0.0001 {
                continue;
            }
            let clip_cov = eval_clip(wx, wy, q.clip_id, clips, motion);
            let total = cov * clip_cov;
            if total <= 0.0001 {
                continue;
            }
            dst.blend_pixel(
                px,
                py,
                [
                    color[0] * total,
                    color[1] * total,
                    color[2] * total,
                    color[3] * total,
                ],
            );
        }
    }
}

pub fn raster_effect_quad(
    dst: &mut LinearSurface,
    q: &EffectQuad,
    clips: &[GpuClipEntry],
    motion: &MotionTable,
) {
    let m = motion.get(q.motion_id);
    let half_w = q.rect[2] * 0.5;
    let half_h = q.rect[3] * 0.5;
    let cx = q.rect[0] + half_w;
    let cy = q.rect[1] + half_h;
    let shadow_ext = q.shadow_blur * 2.5
        + q.shadow_spread.abs()
        + q.shadow_offset[0].abs().max(q.shadow_offset[1].abs());
    let pad = (shadow_ext + 2.0).max(2.0);

    let corners = [
        apply_motion(q.rect[0] - pad, q.rect[1] - pad, m),
        apply_motion(q.rect[0] + q.rect[2] + pad, q.rect[1] - pad, m),
        apply_motion(q.rect[0] + q.rect[2] + pad, q.rect[1] + q.rect[3] + pad, m),
        apply_motion(q.rect[0] - pad, q.rect[1] + q.rect[3] + pad, m),
    ];
    let min_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::INFINITY, f32::min)
        .floor()
        .max(0.0) as u32;
    let min_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::INFINITY, f32::min)
        .floor()
        .max(0.0) as u32;
    let max_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .min(dst.width as f32) as u32;
    let max_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .min(dst.height as f32) as u32;

    let inv_aff = m
        .affine()
        .inverse()
        .unwrap_or(crate::math::Affine2D::IDENTITY);
    for py in min_y..max_y {
        let wy = py as f32 + 0.5;
        for px in min_x..max_x {
            let wx = px as f32 + 0.5;
            let clip_cov = eval_clip(wx, wy, q.clip_id, clips, motion);
            if clip_cov <= 0.0001 {
                continue;
            }
            let local_pt = inv_aff.transform_point(crate::math::LogicalPoint::new(
                crate::math::px(wx),
                crate::math::px(wy),
            ));
            let lx = local_pt.x.value() - cx;
            let ly = local_pt.y.value() - cy;

            let mut accum = [0.0f32; 4];
            if q.shadow_color[3] > 0.0001 {
                let sc = shadow_coverage(
                    lx - q.shadow_offset[0],
                    ly - q.shadow_offset[1],
                    half_w,
                    half_h,
                    q.radii,
                    q.shadow_blur,
                    q.shadow_spread,
                );
                if sc > 0.0001 {
                    accum = [
                        q.shadow_color[0] * sc,
                        q.shadow_color[1] * sc,
                        q.shadow_color[2] * sc,
                        q.shadow_color[3] * sc,
                    ];
                }
            }

            let outer_d = sd_rounded_rect(lx, ly, half_w, half_h, q.radii);
            let outer_cov = (0.5 - outer_d).clamp(0.0, 1.0);
            if outer_cov > 0.0001 {
                let mut fill_col = if q.gradient_kind == 1 || q.gradient_kind == 2 {
                    let t = if q.gradient_kind == 1 {
                        ((lx + half_w) / q.rect[2].max(1.0)).clamp(0.0, 1.0)
                    } else {
                        ((ly + half_h) / q.rect[3].max(1.0)).clamp(0.0, 1.0)
                    };
                    let base_grad = lerp4(q.fill_a, q.fill_b, t);
                    if m.params[1] > 0.5 {
                        let a = m.color_override[3];
                        [
                            (m.color_override[0] + base_grad[0]
                                - (q.fill_a[0] + q.fill_b[0]) * 0.5)
                                .clamp(0.0, a),
                            (m.color_override[1] + base_grad[1]
                                - (q.fill_a[1] + q.fill_b[1]) * 0.5)
                                .clamp(0.0, a),
                            (m.color_override[2] + base_grad[2]
                                - (q.fill_a[2] + q.fill_b[2]) * 0.5)
                                .clamp(0.0, a),
                            a,
                        ]
                    } else {
                        base_grad
                    }
                } else if m.params[1] > 0.5 {
                    m.color_override
                } else if q.gradient_kind == 3 {
                    let ux = lx / half_w.max(1.0);
                    let uy = (ly + half_h * 0.35) / half_h.max(1.0);
                    let raw_t = (ux.hypot(uy) * 0.85).clamp(0.0, 1.0);
                    let t = raw_t * raw_t * (3.0 - 2.0 * raw_t);
                    lerp4(q.fill_a, q.fill_b, t)
                } else {
                    q.fill_a
                };

                if q.inner_shadow_color[3] > 0.0001 {
                    let inner_sh = shadow_coverage(
                        lx - q.inner_shadow_params[0],
                        ly - q.inner_shadow_params[1],
                        half_w,
                        half_h,
                        q.radii,
                        q.inner_shadow_params[2],
                        -q.inner_shadow_params[3],
                    );
                    let inset_mask = (1.0 - inner_sh).clamp(0.0, 1.0);
                    if inset_mask > 0.0001 {
                        fill_col = over_premul(scale4(q.inner_shadow_color, inset_mask), fill_col);
                    }
                }

                let has_rim = q.rim_params[3] > 0.5;
                let rim_boost = m.params[3].max(0.0);
                let mut top_w = 0.0f32;
                let mut side_w = 0.0f32;
                if has_rim {
                    let v = ((ly + half_h) / q.rect[3].max(1.0)).clamp(0.0, 1.0);
                    let (nx, ny) = sd_rounded_rect_normal(lx, ly, half_w, half_h, q.radii);
                    top_w = (-ny).clamp(0.0, 1.0).powf(1.15);
                    side_w = nx.abs() * (1.0 - v).powf(2.4);
                    let top_dist = (ly + half_h).max(0.0);
                    if q.rim_sheen[3] > 0.0001 {
                        let sheen_k = ((-top_dist / q.rim_params[2].max(2.0)).exp()
                            * rim_boost.clamp(0.5, 1.5))
                        .clamp(0.0, 1.0);
                        fill_col =
                            over_premul(scale_premul_clamped(q.rim_sheen, sheen_k), fill_col);
                    }
                }

                if q.border_width > 0.0
                    && (q.border_color[3] > 0.0001 || m.params[2] > 0.5 || has_rim)
                {
                    let ihw = (half_w - q.border_width).max(0.0);
                    let ihh = (half_h - q.border_width).max(0.0);
                    let ir = [
                        (q.radii[0] - q.border_width).max(0.0),
                        (q.radii[1] - q.border_width).max(0.0),
                        (q.radii[2] - q.border_width).max(0.0),
                        (q.radii[3] - q.border_width).max(0.0),
                    ];
                    let inner_d = sd_rounded_rect(lx, ly, ihw, ihh, ir);
                    let inner_cov = (0.5 - inner_d).clamp(0.0, 1.0);
                    let border_cov = (outer_cov - inner_cov).max(0.0);
                    let mut bcol = if m.params[2] > 0.5 {
                        m.border_override
                    } else {
                        q.border_color
                    };
                    if has_rim {
                        bcol = over_premul(
                            scale_premul_clamped(q.rim_secondary, side_w * rim_boost),
                            bcol,
                        );
                        bcol = over_premul(
                            scale_premul_clamped(q.rim_primary, top_w * rim_boost),
                            bcol,
                        );
                    }
                    let border_comp = over_premul(bcol, fill_col);
                    let surface = [
                        fill_col[0] * inner_cov + border_comp[0] * border_cov,
                        fill_col[1] * inner_cov + border_comp[1] * border_cov,
                        fill_col[2] * inner_cov + border_comp[2] * border_cov,
                        fill_col[3] * inner_cov + border_comp[3] * border_cov,
                    ];
                    if surface[3] > 0.0001 {
                        accum = over_premul(surface, accum);
                    }
                } else if fill_col[3] > 0.0001 {
                    accum = over_premul(scale4(fill_col, outer_cov), accum);
                }
            }

            let final_col = scale4(accum, clip_cov * m.params[0]);
            dst.blend_pixel(px, py, final_col);
        }
    }
}

pub fn raster_glyph_quad(
    dst: &mut LinearSurface,
    g: &GlyphQuad,
    runs: &[GlyphRunMeta],
    clips: &[GpuClipEntry],
    motion: &MotionTable,
    atlas: &GlyphAtlas,
) {
    let Some(run) = runs.get(g.run_id as usize) else {
        return;
    };
    let Some((page_size, page_pixels)) = atlas.page_pixels(g.page()) else {
        return;
    };
    let m = motion.get(run.motion_id);
    let color = scale4(run.color, m.params[0]);
    let aw = g.atlas_w() as u32;
    let ah = g.atlas_h() as u32;
    if aw == 0 || ah == 0 {
        return;
    }
    let ax0 = g.atlas_x() as u32;
    let ay0 = g.atlas_y() as u32;
    let is_color = g.is_color();
    let is_subpixel = g.is_subpixel();

    for gy in 0..ah {
        let src_y = ay0 + gy;
        if src_y >= page_size as u32 {
            continue;
        }
        let local_y = g.y + gy as f32 + 0.5;
        for gx in 0..aw {
            let src_x = ax0 + gx;
            if src_x >= page_size as u32 {
                continue;
            }
            let local_x = g.x + gx as f32 + 0.5;
            let (wx, wy) = apply_motion(local_x, local_y, m);
            if wx < 0.0 || wy < 0.0 || wx >= dst.width as f32 || wy >= dst.height as f32 {
                continue;
            }
            let px = wx as u32;
            let py = wy as u32;
            let off = ((src_y as usize) * (page_size as usize) + (src_x as usize)) * 4;
            let r_u8 = page_pixels[off];
            let g_u8 = page_pixels[off + 1];
            let b_u8 = page_pixels[off + 2];
            let a_u8 = page_pixels[off + 3];
            if a_u8 == 0 && r_u8 == 0 && g_u8 == 0 && b_u8 == 0 {
                continue;
            }
            let clip_cov = eval_clip(wx, wy, run.clip_id, clips, motion);
            if clip_cov <= 0.0001 {
                continue;
            }
            if is_color {
                let a = a_u8 as f32 / 255.0;
                let (lr, lg, lb) = if a > 0.0 {
                    let sr = (r_u8 as f32 / 255.0 / a).clamp(0.0, 1.0);
                    let sg = (g_u8 as f32 / 255.0 / a).clamp(0.0, 1.0);
                    let sb = (b_u8 as f32 / 255.0 / a).clamp(0.0, 1.0);
                    let lin = |c: f32| {
                        if c <= 0.04045 {
                            c / 12.92
                        } else {
                            ((c + 0.055) / 1.055).powf(2.4)
                        }
                    };
                    (lin(sr) * a, lin(sg) * a, lin(sb) * a)
                } else {
                    (0.0, 0.0, 0.0)
                };
                let scale = color[3] * clip_cov;
                dst.blend_pixel(px, py, [lr * scale, lg * scale, lb * scale, a * scale]);
            } else if is_subpixel {
                let cr = (r_u8 as f32 / 255.0) * clip_cov;
                let cg = (g_u8 as f32 / 255.0) * clip_cov;
                let cb = (b_u8 as f32 / 255.0) * clip_cov;
                let ca = (a_u8 as f32 / 255.0) * clip_cov;
                let idx = (py as usize) * (dst.width as usize) + (px as usize);
                let prev = dst.pixels[idx];
                let a = color[3];
                dst.pixels[idx] = [
                    color[0] * cr + prev[0] * (1.0 - a * cr),
                    color[1] * cg + prev[1] * (1.0 - a * cg),
                    color[2] * cb + prev[2] * (1.0 - a * cb),
                    (a * ca + prev[3] * (1.0 - a * ca)).clamp(0.0, 1.0),
                ];
            } else {
                let mask = (a_u8 as f32 / 255.0) * clip_cov;
                dst.blend_pixel(px, py, scale4(color, mask));
            }
        }
    }
    let _ = srgb_u8_to_linear;
}

pub fn raster_chart(
    dst: &mut LinearSurface,
    chart: &ChartDrawItem,
    clips: &[GpuClipEntry],
    motion: &MotionTable,
) {
    let m = motion.get(chart.motion_id);
    for tri in chart.indices.as_chunks::<3>().0 {
        let v0 = chart.vertices[tri[0] as usize];
        let v1 = chart.vertices[tri[1] as usize];
        let v2 = chart.vertices[tri[2] as usize];
        let (x0, y0) = apply_motion(v0.pos[0], v0.pos[1], m);
        let (x1, y1) = apply_motion(v1.pos[0], v1.pos[1], m);
        let (x2, y2) = apply_motion(v2.pos[0], v2.pos[1], m);

        let area = edge_fn(x0, y0, x1, y1, x2, y2);
        if area.abs() <= 1e-6 {
            continue;
        }
        let inv_area = 1.0 / area;

        let min_x = x0.min(x1).min(x2).floor().max(0.0) as u32;
        let min_y = y0.min(y1).min(y2).floor().max(0.0) as u32;
        let max_x = x0.max(x1).max(x2).ceil().min(dst.width as f32) as u32;
        let max_y = y0.max(y1).max(y2).ceil().min(dst.height as f32) as u32;

        for py in min_y..max_y {
            let wy = py as f32 + 0.5;
            for px in min_x..max_x {
                let wx = px as f32 + 0.5;
                let w0 = edge_fn(x1, y1, x2, y2, wx, wy) * inv_area;
                let w1 = edge_fn(x2, y2, x0, y0, wx, wy) * inv_area;
                let w2 = edge_fn(x0, y0, x1, y1, wx, wy) * inv_area;
                if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                    continue;
                }
                let aa_coord = w0 * v0.aa_coord + w1 * v1.aa_coord + w2 * v2.aa_coord;
                let aa_feather = w0 * v0.aa_feather + w1 * v1.aa_feather + w2 * v2.aa_feather;
                let d = aa_coord.abs();
                let edge = if aa_feather < 0.0 {
                    (aa_feather * d * d).exp() * (1.0 - smoothstep(0.85, 1.0, d))
                } else {
                    1.0 - smoothstep((1.0 - aa_feather).max(0.0), 1.0, d)
                };
                if edge <= 0.0001 {
                    continue;
                }
                let clip_cov = eval_clip(wx, wy, chart.clip_id, clips, motion);
                let cov = edge * clip_cov * m.params[0];
                if cov <= 0.0001 {
                    continue;
                }
                let c = [
                    (w0 * v0.color[0] + w1 * v1.color[0] + w2 * v2.color[0]) * cov,
                    (w0 * v0.color[1] + w1 * v1.color[1] + w2 * v2.color[1]) * cov,
                    (w0 * v0.color[2] + w1 * v1.color[2] + w2 * v2.color[2]) * cov,
                    (w0 * v0.color[3] + w1 * v1.color[3] + w2 * v2.color[3]) * cov,
                ];
                dst.blend_pixel(px, py, c);
            }
        }
    }
}

pub fn raster_backdrop_blur(
    dst: &mut LinearSurface,
    item: &BackdropBlurItem,
    clips: &[GpuClipEntry],
    motion: &MotionTable,
) {
    let radius = (item.blur_px * 0.5).round().clamp(1.0, 24.0) as i32;
    let m = motion.get(item.motion_id);
    let half_w = item.rect[2] * 0.5;
    let half_h = item.rect[3] * 0.5;
    let cx = item.rect[0] + half_w;
    let cy = item.rect[1] + half_h;

    let corners = [
        apply_motion(item.rect[0] - 1.0, item.rect[1] - 1.0, m),
        apply_motion(item.rect[0] + item.rect[2] + 1.0, item.rect[1] - 1.0, m),
        apply_motion(
            item.rect[0] + item.rect[2] + 1.0,
            item.rect[1] + item.rect[3] + 1.0,
            m,
        ),
        apply_motion(item.rect[0] - 1.0, item.rect[1] + item.rect[3] + 1.0, m),
    ];
    let min_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::INFINITY, f32::min)
        .floor()
        .max(0.0) as u32;
    let min_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::INFINITY, f32::min)
        .floor()
        .max(0.0) as u32;
    let max_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .min(dst.width as f32) as u32;
    let max_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .min(dst.height as f32) as u32;
    if min_x >= max_x || min_y >= max_y {
        return;
    }

    let pad = (radius * 2) as u32;
    let sx0 = min_x.saturating_sub(pad);
    let sy0 = min_y.saturating_sub(pad);
    let sx1 = (max_x + pad).min(dst.width);
    let sy1 = (max_y + pad).min(dst.height);
    let rw = (sx1 - sx0) as usize;
    let rh = (sy1 - sy0) as usize;

    let mut buf_a = vec![[0.0f32; 4]; rw * rh];
    let mut buf_b = vec![[0.0f32; 4]; rw * rh];
    for y in 0..rh {
        let src_row = ((sy0 as usize) + y) * (dst.width as usize) + (sx0 as usize);
        let dst_row = y * rw;
        buf_a[dst_row..dst_row + rw].copy_from_slice(&dst.pixels[src_row..src_row + rw]);
    }

    for _ in 0..2 {
        box_blur_h(&buf_a, &mut buf_b, rw, rh, radius as usize);
        box_blur_v(&buf_b, &mut buf_a, rw, rh, radius as usize);
    }

    let inv_aff = m
        .affine()
        .inverse()
        .unwrap_or(crate::math::Affine2D::IDENTITY);
    let _ = corner_radius_for;
    for py in min_y..max_y {
        let wy = py as f32 + 0.5;
        for px in min_x..max_x {
            let wx = px as f32 + 0.5;
            let local_pt = inv_aff.transform_point(crate::math::LogicalPoint::new(
                crate::math::px(wx),
                crate::math::px(wy),
            ));
            let d = sd_rounded_rect(
                local_pt.x.value() - cx,
                local_pt.y.value() - cy,
                half_w,
                half_h,
                item.radii,
            );
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov <= 0.0001 {
                continue;
            }
            let mask =
                cov * eval_clip(wx, wy, item.clip_id, clips, motion) * m.params[0].clamp(0.0, 1.0);
            if mask <= 0.0001 {
                continue;
            }
            let blurred = buf_a[((py - sy0) as usize) * rw + ((px - sx0) as usize)];
            let idx = (py as usize) * (dst.width as usize) + (px as usize);
            dst.pixels[idx] = lerp4(dst.pixels[idx], blurred, mask);
        }
    }
}

fn box_blur_h(src: &[[f32; 4]], dst: &mut [[f32; 4]], w: usize, h: usize, r: usize) {
    let inv = 1.0 / (2 * r + 1) as f32;
    let r_i = r as isize;
    let w_i = w as isize;
    for y in 0..h {
        let row = y * w;
        let mut acc = [0.0f32; 4];
        for k in -r_i..=r_i {
            let cx = k.clamp(0, w_i - 1) as usize;
            let p = src[row + cx];
            acc[0] += p[0];
            acc[1] += p[1];
            acc[2] += p[2];
            acc[3] += p[3];
        }
        dst[row] = scale4(acc, inv);
        for x in 1..w {
            let add_x = (x as isize + r_i).min(w_i - 1) as usize;
            let sub_x = (x as isize - r_i - 1).max(0) as usize;
            let pa = src[row + add_x];
            let ps = src[row + sub_x];
            acc[0] += pa[0] - ps[0];
            acc[1] += pa[1] - ps[1];
            acc[2] += pa[2] - ps[2];
            acc[3] += pa[3] - ps[3];
            dst[row + x] = scale4(acc, inv);
        }
    }
}

fn box_blur_v(src: &[[f32; 4]], dst: &mut [[f32; 4]], w: usize, h: usize, r: usize) {
    let inv = 1.0 / (2 * r + 1) as f32;
    let r_i = r as isize;
    let h_i = h as isize;
    for x in 0..w {
        let mut acc = [0.0f32; 4];
        for k in -r_i..=r_i {
            let cy = k.clamp(0, h_i - 1) as usize;
            let p = src[cy * w + x];
            acc[0] += p[0];
            acc[1] += p[1];
            acc[2] += p[2];
            acc[3] += p[3];
        }
        dst[x] = scale4(acc, inv);
        for y in 1..h {
            let add_y = (y as isize + r_i).min(h_i - 1) as usize;
            let sub_y = (y as isize - r_i - 1).max(0) as usize;
            let pa = src[add_y * w + x];
            let ps = src[sub_y * w + x];
            acc[0] += pa[0] - ps[0];
            acc[1] += pa[1] - ps[1];
            acc[2] += pa[2] - ps[2];
            acc[3] += pa[3] - ps[3];
            dst[y * w + x] = scale4(acc, inv);
        }
    }
}

pub fn raster_image(
    dst: &mut LinearSurface,
    item: &ImageDrawItem,
    clips: &[GpuClipEntry],
    motion: &MotionTable,
) {
    if item.image.width == 0 || item.image.height == 0 || item.rect[2] <= 0.5 || item.rect[3] <= 0.5
    {
        return;
    }
    let m = motion.get(item.motion_id);
    let op = m.params[0];
    if op <= 0.0001 || item.tint[3] <= 0.0001 {
        return;
    }

    let half_w = item.rect[2] * 0.5;
    let half_h = item.rect[3] * 0.5;
    let cx = item.rect[0] + half_w;
    let cy = item.rect[1] + half_h;

    let corners = [
        apply_motion(item.rect[0] - 1.0, item.rect[1] - 1.0, m),
        apply_motion(item.rect[0] + item.rect[2] + 1.0, item.rect[1] - 1.0, m),
        apply_motion(
            item.rect[0] + item.rect[2] + 1.0,
            item.rect[1] + item.rect[3] + 1.0,
            m,
        ),
        apply_motion(item.rect[0] - 1.0, item.rect[1] + item.rect[3] + 1.0, m),
    ];
    let min_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::INFINITY, f32::min)
        .floor()
        .max(0.0) as u32;
    let min_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::INFINITY, f32::min)
        .floor()
        .max(0.0) as u32;
    let max_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .min(dst.width as f32) as u32;
    let max_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .min(dst.height as f32) as u32;

    let inv_aff = m
        .affine()
        .inverse()
        .unwrap_or(crate::math::Affine2D::IDENTITY);
    let iw = item.image.width as f32;
    let ih = item.image.height as f32;
    let src = item.image.pixels.as_ref();
    let sample_texel = |tx: u32, ty: u32| -> [f32; 4] {
        let x = tx.min(item.image.width - 1) as usize;
        let y = ty.min(item.image.height - 1) as usize;
        let off = (y * item.image.width as usize + x) * 4;
        if off + 3 >= src.len() {
            return [0.0; 4];
        }
        [
            src[off] as f32 / 255.0,
            src[off + 1] as f32 / 255.0,
            src[off + 2] as f32 / 255.0,
            src[off + 3] as f32 / 255.0,
        ]
    };

    for py in min_y..max_y {
        let wy = py as f32 + 0.5;
        for px in min_x..max_x {
            let wx = px as f32 + 0.5;
            let local_pt = inv_aff.transform_point(crate::math::LogicalPoint::new(
                crate::math::px(wx),
                crate::math::px(wy),
            ));
            let lx = local_pt.x.value();
            let ly = local_pt.y.value();
            let d = sd_rounded_rect(lx - cx, ly - cy, half_w, half_h, item.radii);
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov <= 0.0001 {
                continue;
            }
            let clip_cov = eval_clip(wx, wy, item.clip_id, clips, motion);
            let mask = cov * clip_cov * op;
            if mask <= 0.0001 {
                continue;
            }
            let u_norm = ((lx - item.rect[0]) / item.rect[2]).clamp(0.0, 1.0);
            let v_norm = ((ly - item.rect[1]) / item.rect[3]).clamp(0.0, 1.0);
            let u = item.uv[0] + (item.uv[2] - item.uv[0]) * u_norm;
            let v = item.uv[1] + (item.uv[3] - item.uv[1]) * v_norm;

            let fx = (u * iw - 0.5).clamp(0.0, (iw - 1.0).max(0.0));
            let fy = (v * ih - 0.5).clamp(0.0, (ih - 1.0).max(0.0));
            let x0 = fx.floor() as u32;
            let y0 = fy.floor() as u32;
            let x1 = (x0 + 1).min(item.image.width - 1);
            let y1 = (y0 + 1).min(item.image.height - 1);
            let tx = fx - x0 as f32;
            let ty = fy - y0 as f32;
            let c00 = sample_texel(x0, y0);
            let c10 = sample_texel(x1, y0);
            let c01 = sample_texel(x0, y1);
            let c11 = sample_texel(x1, y1);
            let top = lerp4(c00, c10, tx);
            let bot = lerp4(c01, c11, tx);
            let s = lerp4(top, bot, ty);
            let a = s[3].clamp(0.0, 1.0);
            if a <= 0.0001 {
                continue;
            }
            let sr = (s[0] / a).clamp(0.0, 1.0);
            let sg = (s[1] / a).clamp(0.0, 1.0);
            let sb = (s[2] / a).clamp(0.0, 1.0);
            let lin = [
                srgb_f32_to_linear(sr) * a,
                srgb_f32_to_linear(sg) * a,
                srgb_f32_to_linear(sb) * a,
                a,
            ];
            let tinted = [
                lin[0] * item.tint[0] * mask,
                lin[1] * item.tint[1] * mask,
                lin[2] * item.tint[2] * mask,
                lin[3] * item.tint[3] * mask,
            ];
            dst.blend_pixel(px, py, tinted);
        }
    }
}

#[inline]
fn srgb_f32_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub fn composite_layer(dst: &mut LinearSurface, layer: &LinearSurface, opacity: f32) {
    let op = opacity.clamp(0.0, 1.0);
    if op <= 0.0001 {
        return;
    }
    let w = dst.width.min(layer.width);
    let h = dst.height.min(layer.height);
    for y in 0..h {
        for x in 0..w {
            let idx = (y as usize) * (layer.width as usize) + (x as usize);
            let src = scale4(layer.pixels[idx], op);
            dst.blend_pixel(x, y, src);
        }
    }
}

#[inline]
fn edge_fn(ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32) -> f32 {
    (cx - ax) * (by - ay) - (cy - ay) * (bx - ax)
}

#[inline]
fn scale4(c: [f32; 4], s: f32) -> [f32; 4] {
    [c[0] * s, c[1] * s, c[2] * s, c[3] * s]
}

#[inline]
fn scale_premul_clamped(c: [f32; 4], k: f32) -> [f32; 4] {
    if c[3] <= 0.0001 || k <= 0.0001 {
        return [0.0; 4];
    }
    let eff_k = k.min(1.0 / c[3]);
    [
        (c[0] * eff_k).clamp(0.0, 1.0),
        (c[1] * eff_k).clamp(0.0, 1.0),
        (c[2] * eff_k).clamp(0.0, 1.0),
        (c[3] * eff_k).clamp(0.0, 1.0),
    ]
}

#[inline]
fn lerp4(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}
