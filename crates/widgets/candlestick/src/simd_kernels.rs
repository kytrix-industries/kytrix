use std::sync::LazyLock;

use fearless_simd::{Level, Select, Simd, SimdBase, SimdFloat, dispatch, f64x4};

static SIMD_LEVEL: LazyLock<Level> = LazyLock::new(Level::new);

#[inline]
pub fn active_simd_level() -> Level {
    *SIMD_LEVEL
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LodAggregate {
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

pub fn min_max_f64_scalar(values: &[f64]) -> Option<(f64, f64)> {
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for &v in values {
        if v.is_finite() {
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
    }
    if min_v <= max_v {
        Some((min_v, max_v))
    } else {
        None
    }
}

pub fn min_max_f64(values: &[f64]) -> Option<(f64, f64)> {
    min_max_f64_with_level(active_simd_level(), values)
}

pub fn min_max_f64_with_level(level: Level, values: &[f64]) -> Option<(f64, f64)> {
    if values.len() < 8 {
        return min_max_f64_scalar(values);
    }
    dispatch!(level, simd => min_max_f64_impl(simd, values))
}

fn min_max_f64_impl<S: Simd>(simd: S, values: &[f64]) -> Option<(f64, f64)> {
    simd.vectorize(
        #[inline(always)]
        || {
            let lanes = S::f64s::LEN;
            let chunks = values.len() / lanes;
            let nan = S::f64s::splat(simd, f64::NAN);
            let mut vmin = nan;
            let mut vmax = nan;
            let mut idx = 0usize;
            for _ in 0..chunks {
                let v = S::f64s::from_slice(simd, &values[idx..idx + lanes]);
                let clean = v.is_finite().select(v, nan);
                vmin = vmin.min_precise(clean);
                vmax = vmax.max_precise(clean);
                idx += lanes;
            }
            let mut min_v = vmin.reduce_min_precise();
            let mut max_v = vmax.reduce_max_precise();
            if !min_v.is_finite() {
                min_v = f64::INFINITY;
                max_v = f64::NEG_INFINITY;
            }
            for &v in &values[idx..] {
                if v.is_finite() {
                    min_v = min_v.min(v);
                    max_v = max_v.max(v);
                }
            }
            if min_v <= max_v {
                Some((min_v, max_v))
            } else {
                None
            }
        },
    )
}

pub fn max_f64_scalar(values: &[f64]) -> Option<f64> {
    let mut max_v = f64::NEG_INFINITY;
    let mut found = false;
    for &v in values {
        if v.is_finite() {
            max_v = max_v.max(v);
            found = true;
        }
    }
    found.then_some(max_v)
}

pub fn max_f64(values: &[f64]) -> Option<f64> {
    max_f64_with_level(active_simd_level(), values)
}

pub fn max_f64_with_level(level: Level, values: &[f64]) -> Option<f64> {
    if values.len() < 8 {
        return max_f64_scalar(values);
    }
    dispatch!(level, simd => max_f64_impl(simd, values))
}

fn max_f64_impl<S: Simd>(simd: S, values: &[f64]) -> Option<f64> {
    simd.vectorize(
        #[inline(always)]
        || {
            let lanes = S::f64s::LEN;
            let chunks = values.len() / lanes;
            let nan = S::f64s::splat(simd, f64::NAN);
            let mut vmax = nan;
            let mut idx = 0usize;
            for _ in 0..chunks {
                let v = S::f64s::from_slice(simd, &values[idx..idx + lanes]);
                let clean = v.is_finite().select(v, nan);
                vmax = vmax.max_precise(clean);
                idx += lanes;
            }
            let mut max_v = vmax.reduce_max_precise();
            let mut found = max_v.is_finite();
            if !found {
                max_v = f64::NEG_INFINITY;
            }
            for &v in &values[idx..] {
                if v.is_finite() {
                    max_v = max_v.max(v);
                    found = true;
                }
            }
            found.then_some(max_v)
        },
    )
}

pub fn lod_aggregate_ohlcv_scalar(
    open: &[f64],
    high: &[f64],
    low: &[f64],
    close: &[f64],
    volume: &[f64],
    start: usize,
    end: usize,
) -> LodAggregate {
    debug_assert!(start < end && end <= open.len());
    let mut hi = f64::NEG_INFINITY;
    let mut lo = f64::INFINITY;
    let mut vol = 0.0;
    for i in start..end {
        let h = high[i];
        let l = low[i];
        let v = volume[i];
        if h.is_finite() {
            hi = hi.max(h);
        }
        if l.is_finite() {
            lo = lo.min(l);
        }
        if v.is_finite() {
            vol += v;
        }
    }
    LodAggregate {
        open: open[start],
        high: hi,
        low: lo,
        close: close[end - 1],
        volume: vol,
    }
}

pub fn lod_aggregate_ohlcv(
    open: &[f64],
    high: &[f64],
    low: &[f64],
    close: &[f64],
    volume: &[f64],
    start: usize,
    end: usize,
) -> LodAggregate {
    lod_aggregate_ohlcv_with_level(
        active_simd_level(),
        open,
        high,
        low,
        close,
        volume,
        start,
        end,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn lod_aggregate_ohlcv_with_level(
    level: Level,
    open: &[f64],
    high: &[f64],
    low: &[f64],
    close: &[f64],
    volume: &[f64],
    start: usize,
    end: usize,
) -> LodAggregate {
    debug_assert!(start < end && end <= open.len());
    if end - start < 8 {
        return lod_aggregate_ohlcv_scalar(open, high, low, close, volume, start, end);
    }
    let (hi, lo, vol) = dispatch!(level, simd => {
        lod_hlv_impl(simd, &high[start..end], &low[start..end], &volume[start..end])
    });
    LodAggregate {
        open: open[start],
        high: hi,
        low: lo,
        close: close[end - 1],
        volume: vol,
    }
}

fn lod_hlv_impl<S: Simd>(simd: S, high: &[f64], low: &[f64], volume: &[f64]) -> (f64, f64, f64) {
    simd.vectorize(
        #[inline(always)]
        || {
            let lanes = S::f64s::LEN;
            let len = high.len().min(low.len()).min(volume.len());
            let chunks = len / lanes;
            let nan = S::f64s::splat(simd, f64::NAN);
            let zero = S::f64s::splat(simd, 0.0);
            let mut vhi = nan;
            let mut vlo = nan;
            let mut vvol = zero;
            let mut idx = 0usize;
            for _ in 0..chunks {
                let h = S::f64s::from_slice(simd, &high[idx..idx + lanes]);
                let l = S::f64s::from_slice(simd, &low[idx..idx + lanes]);
                let v = S::f64s::from_slice(simd, &volume[idx..idx + lanes]);
                vhi = vhi.max_precise(h.is_finite().select(h, nan));
                vlo = vlo.min_precise(l.is_finite().select(l, nan));
                vvol += v.is_finite().select(v, zero);
                idx += lanes;
            }
            let mut hi = vhi.reduce_max_precise();
            if !hi.is_finite() {
                hi = f64::NEG_INFINITY;
            }
            let mut lo = vlo.reduce_min_precise();
            if !lo.is_finite() {
                lo = f64::INFINITY;
            }
            let mut vol = vvol.reduce_sum();
            for i in idx..len {
                let h = high[i];
                let l = low[i];
                let v = volume[i];
                if h.is_finite() {
                    hi = hi.max(h);
                }
                if l.is_finite() {
                    lo = lo.min(l);
                }
                if v.is_finite() {
                    vol += v;
                }
            }
            (hi, lo, vol)
        },
    )
}

pub fn project_linear_y_to_f32_scalar(
    values: &[f64],
    y_max: f64,
    scale_y: f64,
    draw_y: f64,
    out: &mut [f32],
) {
    let n = values.len().min(out.len());
    let neg_scale = -scale_y;
    let offset = y_max.mul_add(scale_y, draw_y);
    for i in 0..n {
        out[i] = values[i].mul_add(neg_scale, offset) as f32;
    }
}

pub fn project_linear_y_to_f32(
    values: &[f64],
    y_max: f64,
    scale_y: f64,
    draw_y: f64,
    out: &mut [f32],
) {
    project_linear_y_to_f32_with_level(active_simd_level(), values, y_max, scale_y, draw_y, out);
}

pub fn project_linear_y_to_f32_with_level(
    level: Level,
    values: &[f64],
    y_max: f64,
    scale_y: f64,
    draw_y: f64,
    out: &mut [f32],
) {
    let n = values.len().min(out.len());
    if n < 8 {
        project_linear_y_to_f32_scalar(&values[..n], y_max, scale_y, draw_y, &mut out[..n]);
        return;
    }
    dispatch!(level, simd => project_linear_y_impl(simd, &values[..n], y_max, scale_y, draw_y, &mut out[..n]));
}

fn project_linear_y_impl<S: Simd>(
    simd: S,
    values: &[f64],
    y_max: f64,
    scale_y: f64,
    draw_y: f64,
    out: &mut [f32],
) {
    simd.vectorize(
        #[inline(always)]
        || {
            let lanes = S::f64s::LEN;
            let chunks = values.len() / lanes;
            let neg_scale = -scale_y;
            let offset = y_max.mul_add(scale_y, draw_y);
            let v_neg_scale = S::f64s::splat(simd, neg_scale);
            let v_offset = S::f64s::splat(simd, offset);
            let mut idx = 0usize;
            for _ in 0..chunks {
                let v = S::f64s::from_slice(simd, &values[idx..idx + lanes]);
                let projected = v.mul_add(v_neg_scale, v_offset);
                let slice = projected.as_slice();
                for lane in 0..lanes {
                    out[idx + lane] = slice[lane] as f32;
                }
                idx += lanes;
            }
            for i in idx..values.len() {
                out[i] = values[i].mul_add(neg_scale, offset) as f32;
            }
        },
    );
}

pub fn compute_ema_batch_4_scalar(close: &[f64], periods: [usize; 4], out: [&mut [f64]; 4]) {
    let n = close.len();
    if n == 0 {
        return;
    }
    let mut alphas = [0.0f64; 4];
    let mut prev = [close[0]; 4];
    for lane in 0..4 {
        let p = periods[lane].max(1) as f64;
        alphas[lane] = 2.0 / (p + 1.0);
        out[lane][0] = prev[lane];
    }
    for i in 1..n {
        let c = close[i];
        for lane in 0..4 {
            let next = (c - prev[lane]).mul_add(alphas[lane], prev[lane]);
            prev[lane] = next;
            out[lane][i] = next;
        }
    }
}

pub fn compute_ema_batch_4(close: &[f64], periods: [usize; 4], out: [&mut [f64]; 4]) {
    compute_ema_batch_4_with_level(active_simd_level(), close, periods, out);
}

pub fn compute_ema_batch_4_with_level(
    level: Level,
    close: &[f64],
    periods: [usize; 4],
    out: [&mut [f64]; 4],
) {
    if close.is_empty() {
        return;
    }
    dispatch!(level, simd => compute_ema_batch_4_impl(simd, close, periods, out));
}

fn compute_ema_batch_4_impl<S: Simd>(
    simd: S,
    close: &[f64],
    periods: [usize; 4],
    mut out: [&mut [f64]; 4],
) {
    simd.vectorize(
        #[inline(always)]
        || {
            let n = close.len();
            let alpha_arr = [
                2.0 / (periods[0].max(1) as f64 + 1.0),
                2.0 / (periods[1].max(1) as f64 + 1.0),
                2.0 / (periods[2].max(1) as f64 + 1.0),
                2.0 / (periods[3].max(1) as f64 + 1.0),
            ];
            let alpha = f64x4::load_array(simd, alpha_arr);
            let mut prev = f64x4::splat(simd, close[0]);
            out[0][0] = close[0];
            out[1][0] = close[0];
            out[2][0] = close[0];
            out[3][0] = close[0];
            for i in 1..n {
                let c = f64x4::splat(simd, close[i]);
                prev = (c - prev).mul_add(alpha, prev);
                let arr = prev.to_array();
                out[0][i] = arr[0];
                out[1][i] = arr[1];
                out[2][i] = arr[2];
                out[3][i] = arr[3];
            }
        },
    );
}

pub fn compute_sub_slice_scalar(a: &[f64], b: &[f64], out: &mut [f64]) {
    let n = a.len().min(b.len()).min(out.len());
    for i in 0..n {
        out[i] = a[i] - b[i];
    }
}

pub fn compute_sub_slice(a: &[f64], b: &[f64], out: &mut [f64]) {
    compute_sub_slice_with_level(active_simd_level(), a, b, out);
}

pub fn compute_sub_slice_with_level(level: Level, a: &[f64], b: &[f64], out: &mut [f64]) {
    let n = a.len().min(b.len()).min(out.len());
    if n < 8 {
        compute_sub_slice_scalar(&a[..n], &b[..n], &mut out[..n]);
        return;
    }
    dispatch!(level, simd => compute_sub_slice_impl(simd, &a[..n], &b[..n], &mut out[..n]));
}

fn compute_sub_slice_impl<S: Simd>(simd: S, a: &[f64], b: &[f64], out: &mut [f64]) {
    simd.vectorize(
        #[inline(always)]
        || {
            let lanes = S::f64s::LEN;
            let chunks = a.len() / lanes;
            let mut idx = 0usize;
            for _ in 0..chunks {
                let va = S::f64s::from_slice(simd, &a[idx..idx + lanes]);
                let vb = S::f64s::from_slice(simd, &b[idx..idx + lanes]);
                (va - vb).store_slice(&mut out[idx..idx + lanes]);
                idx += lanes;
            }
            for i in idx..a.len() {
                out[i] = a[i] - b[i];
            }
        },
    );
}

pub fn compute_macd_hist_scalar(dif: &[f64], dea: &[f64], out: &mut [f64]) {
    let n = dif.len().min(dea.len()).min(out.len());
    for i in 0..n {
        out[i] = 2.0 * (dif[i] - dea[i]);
    }
}

pub fn compute_macd_hist(dif: &[f64], dea: &[f64], out: &mut [f64]) {
    compute_macd_hist_with_level(active_simd_level(), dif, dea, out);
}

pub fn compute_macd_hist_with_level(level: Level, dif: &[f64], dea: &[f64], out: &mut [f64]) {
    let n = dif.len().min(dea.len()).min(out.len());
    if n < 8 {
        compute_macd_hist_scalar(&dif[..n], &dea[..n], &mut out[..n]);
        return;
    }
    dispatch!(level, simd => compute_macd_hist_impl(simd, &dif[..n], &dea[..n], &mut out[..n]));
}

fn compute_macd_hist_impl<S: Simd>(simd: S, dif: &[f64], dea: &[f64], out: &mut [f64]) {
    simd.vectorize(
        #[inline(always)]
        || {
            let lanes = S::f64s::LEN;
            let chunks = dif.len() / lanes;
            let two = S::f64s::splat(simd, 2.0);
            let mut idx = 0usize;
            for _ in 0..chunks {
                let vd = S::f64s::from_slice(simd, &dif[idx..idx + lanes]);
                let ve = S::f64s::from_slice(simd, &dea[idx..idx + lanes]);
                ((vd - ve) * two).store_slice(&mut out[idx..idx + lanes]);
                idx += lanes;
            }
            for i in idx..dif.len() {
                out[i] = 2.0 * (dif[i] - dea[i]);
            }
        },
    );
}

pub fn compute_kdj_j_scalar(k: &[f64], d: &[f64], out: &mut [f64]) {
    let n = k.len().min(d.len()).min(out.len());
    for i in 0..n {
        out[i] = k[i].mul_add(3.0, -2.0 * d[i]);
    }
}

pub fn compute_kdj_j(k: &[f64], d: &[f64], out: &mut [f64]) {
    compute_kdj_j_with_level(active_simd_level(), k, d, out);
}

pub fn compute_kdj_j_with_level(level: Level, k: &[f64], d: &[f64], out: &mut [f64]) {
    let n = k.len().min(d.len()).min(out.len());
    if n < 8 {
        compute_kdj_j_scalar(&k[..n], &d[..n], &mut out[..n]);
        return;
    }
    dispatch!(level, simd => compute_kdj_j_impl(simd, &k[..n], &d[..n], &mut out[..n]));
}

fn compute_kdj_j_impl<S: Simd>(simd: S, k: &[f64], d: &[f64], out: &mut [f64]) {
    simd.vectorize(
        #[inline(always)]
        || {
            let lanes = S::f64s::LEN;
            let chunks = k.len() / lanes;
            let three = S::f64s::splat(simd, 3.0);
            let two = S::f64s::splat(simd, 2.0);
            let mut idx = 0usize;
            for _ in 0..chunks {
                let vk = S::f64s::from_slice(simd, &k[idx..idx + lanes]);
                let vd = S::f64s::from_slice(simd, &d[idx..idx + lanes]);
                vk.mul_sub(three, vd * two)
                    .store_slice(&mut out[idx..idx + lanes]);
                idx += lanes;
            }
            for i in idx..k.len() {
                out[i] = k[i].mul_add(3.0, -2.0 * d[i]);
            }
        },
    );
}

pub fn compute_ln_slice(src: &[f64], dst: &mut Vec<f64>) {
    dst.clear();
    dst.reserve(src.len());
    for &v in src {
        dst.push(if v > 0.0 && v.is_finite() {
            v.ln()
        } else {
            f64::NAN
        });
    }
}
