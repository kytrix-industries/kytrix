use crate::{
    animation::{GpuMotionSlot, MotionTable},
    scene::GpuClipEntry,
};

pub fn corner_radius_for(px: f32, py: f32, radii: [f32; 4]) -> f32 {
    if px >= 0.0 {
        if py >= 0.0 { radii[2] } else { radii[1] }
    } else if py >= 0.0 {
        radii[3]
    } else {
        radii[0]
    }
}

pub fn sd_rounded_rect(px: f32, py: f32, half_w: f32, half_h: f32, radii: [f32; 4]) -> f32 {
    let max_r = half_w.min(half_h).max(0.0);
    let r = corner_radius_for(px, py, radii).clamp(0.0, max_r);
    let qx = px.abs() - half_w + r;
    let qy = py.abs() - half_h + r;
    qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - r
}

pub fn sd_rounded_rect_normal(
    px: f32,
    py: f32,
    half_w: f32,
    half_h: f32,
    radii: [f32; 4],
) -> (f32, f32) {
    let sx = if px < 0.0 { -1.0 } else { 1.0 };
    let sy = if py < 0.0 { -1.0 } else { 1.0 };
    let max_r = half_w.min(half_h).max(0.0);
    let r = corner_radius_for(px, py, radii).clamp(0.0, max_r);
    let qx = px.abs() - half_w + r;
    let qy = py.abs() - half_h + r;
    if qx > 0.0 && qy > 0.0 {
        let gx = sx * qx;
        let gy = sy * qy;
        let len = gx.hypot(gy);
        if len > 0.0001 {
            return (gx / len, gy / len);
        }
    }
    if qx > qy { (sx, 0.0) } else { (0.0, sy) }
}

pub fn apply_motion(x: f32, y: f32, slot: GpuMotionSlot) -> (f32, f32) {
    (
        slot.affine_row0[0] * x + slot.affine_row0[1] * y + slot.affine_row0[2],
        slot.affine_row1[0] * x + slot.affine_row1[1] * y + slot.affine_row1[2],
    )
}

pub fn eval_clip(
    world_x: f32,
    world_y: f32,
    start_clip: u32,
    clips: &[GpuClipEntry],
    motion: &MotionTable,
) -> f32 {
    let mut cov = 1.0f32;
    let mut cid = start_clip as i32;
    let mut guard = 0u32;
    while cid >= 0 && guard < 32 {
        let Some(c) = clips.get(cid as usize) else {
            break;
        };
        let half_w = c.rect[2] * 0.5;
        let half_h = c.rect[3] * 0.5;
        let cx = c.rect[0] + half_w;
        let cy = c.rect[1] + half_h;
        let (px, py) = if c.motion_id != 0 {
            let cm = motion.get(c.motion_id);
            let a = cm.affine_row0[0];
            let b = cm.affine_row0[1];
            let tx = cm.affine_row0[2];
            let c1 = cm.affine_row1[0];
            let d1 = cm.affine_row1[1];
            let ty = cm.affine_row1[2];
            let det = a * d1 - b * c1;
            if det.abs() > 0.00001 {
                let inv_det = 1.0 / det;
                let dx = world_x - tx;
                let dy = world_y - ty;
                ((d1 * dx - b * dy) * inv_det, (-c1 * dx + a * dy) * inv_det)
            } else {
                (world_x, world_y)
            }
        } else {
            (world_x, world_y)
        };
        let d = sd_rounded_rect(px - cx, py - cy, half_w, half_h, c.radii);
        cov *= (0.5 - d).clamp(0.0, 1.0);
        if cov <= 0.0001 {
            return 0.0;
        }
        cid = c.parent;
        guard += 1;
    }
    cov
}

pub fn erf_approx(x: f32) -> f32 {
    let s = x.signum();
    let a = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * a);
    let y = 1.0
        - (((((1.061_405_4 * t - 1.453_152) * t) + 1.421_413_7) * t - 0.284_496_74) * t
            + 0.254_829_6)
            * t
            * (-a * a).exp();
    s * y
}

pub fn shadow_coverage(
    px: f32,
    py: f32,
    half_w: f32,
    half_h: f32,
    radii: [f32; 4],
    blur: f32,
    spread: f32,
) -> f32 {
    let sh_hw = (half_w + spread).max(0.5);
    let sh_hh = (half_h + spread).max(0.5);
    let sh_r = [
        (radii[0] + spread).max(0.0),
        (radii[1] + spread).max(0.0),
        (radii[2] + spread).max(0.0),
        (radii[3] + spread).max(0.0),
    ];
    let d = sd_rounded_rect(px, py, sh_hw, sh_hh, sh_r);
    if blur <= 0.5 {
        return (0.5 - d).clamp(0.0, 1.0);
    }
    let sigma = (blur * 0.5).max(0.5);
    (0.5 * (1.0 - erf_approx(d / (sigma * std::f32::consts::SQRT_2)))).clamp(0.0, 1.0)
}

pub fn over_premul(src: [f32; 4], dst: [f32; 4]) -> [f32; 4] {
    let inv = (1.0 - src[3]).max(0.0);
    [
        src[0] + dst[0] * inv,
        src[1] + dst[1] * inv,
        src[2] + dst[2] * inv,
        src[3] + dst[3] * inv,
    ]
}

pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() <= 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn linear_to_srgb_u8(v: f32) -> u8 {
    let c = v.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

pub fn srgb_u8_to_linear(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}
