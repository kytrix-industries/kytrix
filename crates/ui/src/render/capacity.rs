use crate::error::RenderError;
#[cfg(target_os = "windows")]
use crate::render::types::RenderDamage;

#[cfg(any(test, target_os = "windows"))]
pub(crate) const SURFACE_CAPACITY_QUANTUM: u32 = 512;
#[cfg(any(test, target_os = "windows"))]
pub(crate) const SURFACE_CAPACITY_HEADROOM: u32 = 256;
pub(crate) const AUX_TARGET_QUANTUM: u32 = 512;
pub(crate) const MAX_IN_FLIGHT_FRAMES: usize = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackendMode {
    Hardware,
    Software,
    #[default]
    Auto,
}

pub(crate) fn select_adapter_mode<T, E>(
    mode: BackendMode,
    mut req: impl FnMut(bool) -> Result<T, E>,
) -> Result<T, RenderError> {
    match mode {
        BackendMode::Hardware => req(false),
        BackendMode::Software => req(true),
        BackendMode::Auto => req(false).or_else(|_| req(true)),
    }
    .map_err(|_| RenderError::NoAdapter)
}

#[cfg(any(test, target_os = "windows"))]
pub(crate) fn quantize_surface_capacity(
    requested: (u32, u32),
    floor: (u32, u32),
    max_dim: u32,
) -> (u32, u32) {
    let cap_limit = max_dim.max(1);
    let q = SURFACE_CAPACITY_QUANTUM;
    let quant = |req: u32, fl: u32| -> u32 {
        let need = req.saturating_add(SURFACE_CAPACITY_HEADROOM).max(fl).max(1);
        need.div_ceil(q).saturating_mul(q).min(cap_limit).max(1)
    };
    (quant(requested.0, floor.0), quant(requested.1, floor.1))
}

pub(crate) fn quantize_aux_capacity(active: (u32, u32), current_cap: (u32, u32)) -> (u32, u32) {
    let q = AUX_TARGET_QUANTUM;
    let grow = |need: u32, cur: u32| -> u32 {
        let need = need.max(1);
        if cur >= need {
            cur
        } else {
            need.div_ceil(q).saturating_mul(q).max(1)
        }
    };
    (grow(active.0, current_cap.0), grow(active.1, current_cap.1))
}

pub(crate) fn should_trim_capacity(cur: (u32, u32), target: (u32, u32), quantum: u32) -> bool {
    if cur.0 == 0 || cur.1 == 0 || cur == target {
        return false;
    }
    let cur_area = cur.0 as u64 * cur.1 as u64;
    let target_area = target.0.max(1) as u64 * target.1.max(1) as u64;
    cur.0 > target.0.saturating_add(quantum)
        || cur.1 > target.1.saturating_add(quantum)
        || cur_area > target_area.saturating_mul(2)
}

pub(crate) fn uv_subregion_params(
    active: (u32, u32),
    cap: (u32, u32),
) -> ([f32; 2], [f32; 2], [f32; 2]) {
    let (cw, ch) = (cap.0.max(1) as f32, cap.1.max(1) as f32);
    let (aw, ah) = (
        active.0.max(1).min(cap.0.max(1)) as f32,
        active.1.max(1).min(cap.1.max(1)) as f32,
    );
    (
        [aw / cw, ah / ch],
        [0.5 / cw, 0.5 / ch],
        [(aw - 0.5).max(0.5) / cw, (ah - 0.5).max(0.5) / ch],
    )
}

pub(crate) fn rects_overlap_padded(a: [f32; 4], b: [f32; 4], pad: f32) -> bool {
    let ax0 = a[0] - pad;
    let ay0 = a[1] - pad;
    let ax1 = a[0] + a[2] + pad;
    let ay1 = a[1] + a[3] + pad;
    let bx0 = b[0];
    let by0 = b[1];
    let bx1 = b[0] + b[2];
    let by1 = b[1] + b[3];
    ax0 < bx1 && ax1 > bx0 && ay0 < by1 && ay1 > by0
}

#[cfg(target_os = "windows")]
pub(crate) fn union_u32_rect(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    let x0 = a[0].min(b[0]);
    let y0 = a[1].min(b[1]);
    let x1 = a[0].saturating_add(a[2]).max(b[0].saturating_add(b[2]));
    let y1 = a[1].saturating_add(a[3]).max(b[1].saturating_add(b[3]));
    [x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)]
}

#[cfg(target_os = "windows")]
pub(crate) fn clamp_u32_rect(r: [u32; 4], bounds: (u32, u32)) -> Option<[u32; 4]> {
    let (bw, bh) = (bounds.0.max(1), bounds.1.max(1));
    let x0 = r[0].min(bw);
    let y0 = r[1].min(bh);
    let x1 = r[0].saturating_add(r[2]).min(bw);
    let y1 = r[1].saturating_add(r[3]).min(bh);
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

#[cfg(target_os = "windows")]
pub(crate) fn expand_u32_rect_for_f32(
    acc: [u32; 4],
    item: [f32; 4],
    pad: f32,
    bounds: (u32, u32),
) -> [u32; 4] {
    let (bw, bh) = (bounds.0.max(1), bounds.1.max(1));
    let ix0 = ((item[0] - pad).floor().max(0.0) as u32).min(bw);
    let iy0 = ((item[1] - pad).floor().max(0.0) as u32).min(bh);
    let ix1 = ((item[0] + item[2] + pad).ceil().max(0.0) as u32).min(bw);
    let iy1 = ((item[1] + item[3] + pad).ceil().max(0.0) as u32).min(bh);
    let expanded = [ix0, iy0, ix1.saturating_sub(ix0), iy1.saturating_sub(iy0)];
    union_u32_rect(acc, expanded)
}

#[cfg(target_os = "windows")]
pub(crate) fn rect_u32_overlaps_f32_padded(a: [u32; 4], b: [f32; 4], pad: f32) -> bool {
    rects_overlap_padded([a[0] as f32, a[1] as f32, a[2] as f32, a[3] as f32], b, pad)
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BufferDamage {
    Clean,
    Rect([u32; 4]),
    Full,
}

#[cfg(target_os = "windows")]
impl BufferDamage {
    pub(crate) fn union_with(&mut self, damage: RenderDamage) {
        *self = match (*self, damage) {
            (cur, RenderDamage::Empty) => cur,
            (_, RenderDamage::Full) | (Self::Full, _) => Self::Full,
            (cur, RenderDamage::Partial(r)) if r[2] == 0 || r[3] == 0 => cur,
            (Self::Clean, RenderDamage::Partial(r)) => Self::Rect(r),
            (Self::Rect(prev), RenderDamage::Partial(r)) => Self::Rect(union_u32_rect(prev, r)),
        };
    }

    pub(crate) fn into_render_damage(self, bounds: (u32, u32)) -> RenderDamage {
        match self {
            Self::Clean => RenderDamage::Empty,
            Self::Full => RenderDamage::Full,
            Self::Rect(r) => match clamp_u32_rect(r, bounds) {
                None => RenderDamage::Empty,
                Some(c) => {
                    let area = c[2] as u64 * c[3] as u64;
                    let total = bounds.0.max(1) as u64 * bounds.1.max(1) as u64;
                    if area.saturating_mul(4) < total.saturating_mul(3) {
                        RenderDamage::Partial(c)
                    } else {
                        RenderDamage::Full
                    }
                }
            },
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) struct DamageTracker {
    slots: [BufferDamage; 3],
    unpresented: BufferDamage,
    count: usize,
    full_presents_remaining: u32,
}

#[cfg(target_os = "windows")]
impl DamageTracker {
    pub(crate) fn new(buffer_count: usize) -> Self {
        let count = buffer_count.clamp(1, 3);
        Self {
            slots: [BufferDamage::Full; 3],
            unpresented: BufferDamage::Full,
            count,
            full_presents_remaining: count as u32,
        }
    }

    pub(crate) fn invalidate_all(&mut self) {
        self.slots = [BufferDamage::Full; 3];
        self.unpresented = BufferDamage::Full;
        self.full_presents_remaining = self.count as u32;
    }

    pub(crate) fn record_frame_damage(&mut self, damage: RenderDamage) {
        for slot in &mut self.slots[..self.count] {
            slot.union_with(damage);
        }
        self.unpresented.union_with(damage);
    }

    pub(crate) fn render_rect_for(
        &self,
        back_buffer_index: usize,
        bounds: (u32, u32),
    ) -> RenderDamage {
        self.slots[back_buffer_index % self.count].into_render_damage(bounds)
    }

    pub(crate) fn present_rect_for(&self, bounds: (u32, u32)) -> RenderDamage {
        if self.full_presents_remaining > 0 {
            RenderDamage::Full
        } else {
            self.unpresented.into_render_damage(bounds)
        }
    }

    pub(crate) fn mark_rendered(&mut self, back_buffer_index: usize) {
        self.slots[back_buffer_index % self.count] = BufferDamage::Clean;
        self.full_presents_remaining = self.full_presents_remaining.saturating_sub(1);
    }

    pub(crate) fn mark_presented(&mut self) {
        self.unpresented = BufferDamage::Clean;
    }
}

#[cfg(any(test, not(target_os = "windows")))]
pub(crate) fn device_init_err(e: impl std::fmt::Display) -> RenderError {
    RenderError::DeviceInit(e.to_string().into())
}

pub(crate) fn surface_err(e: impl std::fmt::Display) -> RenderError {
    RenderError::Surface(e.to_string().into())
}

#[cfg(any(test, not(target_os = "windows")))]
pub(crate) fn readback_err(e: impl std::fmt::Display) -> RenderError {
    RenderError::Readback(e.to_string().into())
}
