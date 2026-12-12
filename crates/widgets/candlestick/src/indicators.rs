use std::collections::VecDeque;

use crate::{config::CandlestickIndicatorConfig, simd_kernels, store::CandleStore};

#[derive(Clone, Debug)]
pub struct MaSeries {
    pub period: u16,
    pub color_index: u8,
    pub values: Vec<f64>,
    prefix_sum_before_last: f64,
}

#[derive(Clone, Debug)]
pub struct EmaSeries {
    pub period: u16,
    pub color_index: u8,
    pub values: Vec<f64>,
    prev_before_last: f64,
}

#[derive(Clone, Debug)]
pub struct MacdSeries {
    pub short_period: u16,
    pub long_period: u16,
    pub signal_period: u16,
    pub dif: Vec<f64>,
    pub dea: Vec<f64>,
    pub hist: Vec<f64>,
    short_last: f64,
    long_last: f64,
    short_before_last: f64,
    long_before_last: f64,
    dea_before_last: f64,
}

#[derive(Clone, Debug)]
pub struct RsiSeries {
    pub period: u16,
    pub color_index: u8,
    pub values: Vec<f64>,
    avg_gain_before_last: f64,
    avg_loss_before_last: f64,
    seed_gain_before_last: f64,
    seed_loss_before_last: f64,
    prev_avg_gain: f64,
    prev_avg_loss: f64,
}

#[derive(Clone, Debug)]
pub struct KdjSeries {
    pub period: u16,
    pub smoothing_1: u16,
    pub smoothing_2: u16,
    pub k: Vec<f64>,
    pub d: Vec<f64>,
    pub j: Vec<f64>,
    k_before_last: f64,
    d_before_last: f64,
    max_deque: VecDeque<(usize, f64)>,
    min_deque: VecDeque<(usize, f64)>,
}

#[derive(Clone, Debug, Default)]
pub struct IndicatorEngine {
    pub ma: Vec<MaSeries>,
    pub ema: Vec<EmaSeries>,
    pub macd: Option<MacdSeries>,
    pub rsi: Vec<RsiSeries>,
    pub kdj: Option<KdjSeries>,
    computed_len: usize,
}

impl IndicatorEngine {
    pub fn clear(&mut self) {
        self.ma.clear();
        self.ema.clear();
        self.macd = None;
        self.rsi.clear();
        self.kdj = None;
        self.computed_len = 0;
    }

    pub fn recompute_all(&mut self, store: &CandleStore, config: &CandlestickIndicatorConfig) {
        self.clear();
        let n = store.len();
        self.computed_len = n;
        if n == 0 {
            return;
        }
        let close = store.close();
        if config.ma.enabled {
            self.ma = config
                .ma
                .lines
                .iter()
                .map(|line| compute_sma_series(close, line.period, line.color_index))
                .collect();
        }
        if config.ema.enabled {
            self.ema = compute_ema_lines(close, &config.ema.lines);
        }
        if config.macd.enabled {
            self.macd = Some(compute_macd_series(
                close,
                config.macd.short_period,
                config.macd.long_period,
                config.macd.signal_period,
            ));
        }
        if config.rsi.enabled {
            self.rsi = config
                .rsi
                .lines
                .iter()
                .map(|line| compute_rsi_series(close, line.period, line.color_index))
                .collect();
        }
        if config.kdj.enabled {
            self.kdj = Some(compute_kdj_series(
                store.high(),
                store.low(),
                close,
                config.kdj.period,
                config.kdj.smoothing_1,
                config.kdj.smoothing_2,
            ));
        }
    }

    pub fn update_tail(
        &mut self,
        store: &CandleStore,
        config: &CandlestickIndicatorConfig,
        appended_new_bar: bool,
    ) {
        let n = store.len();
        let expected_prev = if appended_new_bar {
            n.saturating_sub(1)
        } else {
            n
        };
        if n == 0 || self.computed_len != expected_prev || self.computed_len == 0 {
            self.recompute_all(store, config);
            return;
        }
        self.computed_len = n;

        let close = store.close();
        let high = store.high();
        let low = store.low();

        for series in &mut self.ma {
            update_sma_tail(series, close, appended_new_bar);
        }
        for series in &mut self.ema {
            update_ema_tail(series, close, appended_new_bar);
        }
        if let Some(macd) = &mut self.macd {
            update_macd_tail(macd, close, appended_new_bar);
        }
        for series in &mut self.rsi {
            update_rsi_tail(series, close, appended_new_bar);
        }
        if let Some(kdj) = &mut self.kdj {
            update_kdj_tail(kdj, high, low, close, appended_new_bar);
        }
    }
}

fn compute_sma_series(close: &[f64], period: u16, color_index: u8) -> MaSeries {
    let p = usize::from(period).max(1);
    let n = close.len();
    let mut values = vec![f64::NAN; n];
    let mut prefix_sum_before_last = 0.0;

    if n >= p {
        let inv_p = 1.0 / (p as f64);
        let mut sum: f64 = close[0..p].iter().sum();
        values[p - 1] = sum * inv_p;
        for i in p..n {
            if (i & 1023) == 0 {
                sum = close[(i + 1 - p)..=i].iter().sum();
            } else {
                sum += close[i] - close[i - p];
            }
            values[i] = sum * inv_p;
        }
        prefix_sum_before_last = if p == 1 {
            0.0
        } else {
            close[(n - p)..(n - 1)].iter().sum()
        };
    }

    MaSeries {
        period,
        color_index,
        values,
        prefix_sum_before_last,
    }
}

fn update_sma_tail(series: &mut MaSeries, close: &[f64], appended: bool) {
    let p = usize::from(series.period).max(1);
    let n = close.len();
    if appended {
        series.values.push(f64::NAN);
        if n == p {
            series.prefix_sum_before_last = if p == 1 {
                0.0
            } else {
                close[0..(p - 1)].iter().sum()
            };
        } else if n > p {
            if p == 1 {
                series.prefix_sum_before_last = 0.0;
            } else {
                series.prefix_sum_before_last += close[n - 2] - close[n - 1 - p];
            }
        }
    }
    if n >= p {
        series.values[n - 1] = (series.prefix_sum_before_last + close[n - 1]) / (p as f64);
    } else {
        series.values[n - 1] = f64::NAN;
    }
}

fn compute_ema_lines(
    close: &[f64],
    lines: &[crate::config::IndicatorLineConfig],
) -> Vec<EmaSeries> {
    let n = close.len();
    let mut result = Vec::with_capacity(lines.len());
    let mut idx = 0usize;

    while idx + 4 <= lines.len() {
        let periods = [
            usize::from(lines[idx].period).max(1),
            usize::from(lines[idx + 1].period).max(1),
            usize::from(lines[idx + 2].period).max(1),
            usize::from(lines[idx + 3].period).max(1),
        ];
        let mut v0 = vec![0.0; n];
        let mut v1 = vec![0.0; n];
        let mut v2 = vec![0.0; n];
        let mut v3 = vec![0.0; n];
        simd_kernels::compute_ema_batch_4(close, periods, [&mut v0, &mut v1, &mut v2, &mut v3]);
        for (offset, values) in [v0, v1, v2, v3].into_iter().enumerate() {
            let line = &lines[idx + offset];
            let prev_before_last = if n >= 2 { values[n - 2] } else { close[0] };
            result.push(EmaSeries {
                period: line.period,
                color_index: line.color_index,
                values,
                prev_before_last,
            });
        }
        idx += 4;
    }

    for line in &lines[idx..] {
        let values = compute_ema_vec(close, usize::from(line.period).max(1));
        let prev_before_last = if n >= 2 { values[n - 2] } else { close[0] };
        result.push(EmaSeries {
            period: line.period,
            color_index: line.color_index,
            values,
            prev_before_last,
        });
    }

    result
}

fn compute_ema_vec(values: &[f64], period: usize) -> Vec<f64> {
    let p = period.max(1);
    let n = values.len();
    let mut out = Vec::with_capacity(n);
    if n == 0 {
        return out;
    }
    let alpha = 2.0 / (p as f64 + 1.0);
    let mut prev = values[0];
    out.push(prev);
    for &v in &values[1..] {
        prev = (v - prev).mul_add(alpha, prev);
        out.push(prev);
    }
    out
}

fn update_ema_tail(series: &mut EmaSeries, close: &[f64], appended: bool) {
    let n = close.len();
    if n == 1 {
        if appended {
            series.values.push(close[0]);
        } else {
            series.values[0] = close[0];
        }
        series.prev_before_last = close[0];
        return;
    }
    if appended {
        series.prev_before_last = series.values[n - 2];
        series.values.push(0.0);
    }
    let p = usize::from(series.period).max(1) as f64;
    let alpha = 2.0 / (p + 1.0);
    series.values[n - 1] =
        (close[n - 1] - series.prev_before_last).mul_add(alpha, series.prev_before_last);
}

fn compute_macd_series(
    close: &[f64],
    short_period: u16,
    long_period: u16,
    signal_period: u16,
) -> MacdSeries {
    let n = close.len();
    let sp = usize::from(short_period).max(1);
    let lp = usize::from(long_period).max(1);
    let sig_p = usize::from(signal_period).max(1);

    let short_ema = compute_ema_vec(close, sp);
    let long_ema = compute_ema_vec(close, lp);

    let mut dif = vec![0.0; n];
    simd_kernels::compute_sub_slice(&short_ema, &long_ema, &mut dif);

    let dea = compute_ema_vec(&dif, sig_p);

    let mut hist = vec![0.0; n];
    simd_kernels::compute_macd_hist(&dif, &dea, &mut hist);

    let short_last = short_ema[n - 1];
    let long_last = long_ema[n - 1];
    let short_before_last = if n >= 2 { short_ema[n - 2] } else { close[0] };
    let long_before_last = if n >= 2 { long_ema[n - 2] } else { close[0] };
    let dea_before_last = if n >= 2 { dea[n - 2] } else { dif[0] };

    MacdSeries {
        short_period,
        long_period,
        signal_period,
        dif,
        dea,
        hist,
        short_last,
        long_last,
        short_before_last,
        long_before_last,
        dea_before_last,
    }
}

fn update_macd_tail(macd: &mut MacdSeries, close: &[f64], appended: bool) {
    let n = close.len();
    if n == 1 {
        let d = 0.0;
        macd.short_last = close[0];
        macd.long_last = close[0];
        macd.short_before_last = close[0];
        macd.long_before_last = close[0];
        macd.dea_before_last = 0.0;
        if appended {
            macd.dif.push(d);
            macd.dea.push(d);
            macd.hist.push(d);
        } else {
            macd.dif[0] = d;
            macd.dea[0] = d;
            macd.hist[0] = d;
        }
        return;
    }

    if appended {
        macd.short_before_last = macd.short_last;
        macd.long_before_last = macd.long_last;
        macd.dea_before_last = macd.dea[n - 2];
        macd.dif.push(0.0);
        macd.dea.push(0.0);
        macd.hist.push(0.0);
    }

    let c = close[n - 1];
    let alpha_s = 2.0 / (usize::from(macd.short_period).max(1) as f64 + 1.0);
    let alpha_l = 2.0 / (usize::from(macd.long_period).max(1) as f64 + 1.0);
    let alpha_sig = 2.0 / (usize::from(macd.signal_period).max(1) as f64 + 1.0);

    let s = (c - macd.short_before_last).mul_add(alpha_s, macd.short_before_last);
    let l = (c - macd.long_before_last).mul_add(alpha_l, macd.long_before_last);
    let dif = s - l;
    let dea = (dif - macd.dea_before_last).mul_add(alpha_sig, macd.dea_before_last);
    let hist = 2.0 * (dif - dea);

    macd.short_last = s;
    macd.long_last = l;
    macd.dif[n - 1] = dif;
    macd.dea[n - 1] = dea;
    macd.hist[n - 1] = hist;
}

fn compute_rsi_series(close: &[f64], period: u16, color_index: u8) -> RsiSeries {
    let p = usize::from(period).max(1);
    let n = close.len();
    let mut values = vec![f64::NAN; n];
    let mut avg_gain_before_last = 0.0;
    let mut avg_loss_before_last = 0.0;
    let mut seed_gain_before_last = 0.0;
    let mut seed_loss_before_last = 0.0;
    let mut prev_avg_gain = 0.0;
    let mut prev_avg_loss = 0.0;

    if n > p {
        let mut gain_sum = 0.0;
        let mut loss_sum = 0.0;
        for i in 1..p {
            let delta = close[i] - close[i - 1];
            if delta > 0.0 {
                gain_sum += delta;
            } else {
                loss_sum += -delta;
            }
        }
        seed_gain_before_last = gain_sum;
        seed_loss_before_last = loss_sum;

        let last_seed_delta = close[p] - close[p - 1];
        if last_seed_delta > 0.0 {
            gain_sum += last_seed_delta;
        } else {
            loss_sum += -last_seed_delta;
        }

        let pf = p as f64;
        let mut avg_gain = gain_sum / pf;
        let mut avg_loss = loss_sum / pf;
        values[p] = rsi_from_avgs(avg_gain, avg_loss);

        for i in (p + 1)..n {
            avg_gain_before_last = avg_gain;
            avg_loss_before_last = avg_loss;
            let delta = close[i] - close[i - 1];
            let gain = delta.max(0.0);
            let loss = (-delta).max(0.0);
            avg_gain = (avg_gain * (pf - 1.0) + gain) / pf;
            avg_loss = (avg_loss * (pf - 1.0) + loss) / pf;
            values[i] = rsi_from_avgs(avg_gain, avg_loss);
        }
        prev_avg_gain = avg_gain;
        prev_avg_loss = avg_loss;
    }

    RsiSeries {
        period,
        color_index,
        values,
        avg_gain_before_last,
        avg_loss_before_last,
        seed_gain_before_last,
        seed_loss_before_last,
        prev_avg_gain,
        prev_avg_loss,
    }
}

fn update_rsi_tail(series: &mut RsiSeries, close: &[f64], appended: bool) {
    let p = usize::from(series.period).max(1);
    let n = close.len();
    if appended {
        series.values.push(f64::NAN);
    }
    if n <= p {
        series.values[n - 1] = f64::NAN;
        return;
    }
    let pf = p as f64;
    if n == p + 1 {
        if appended {
            let mut gain_sum = 0.0;
            let mut loss_sum = 0.0;
            for i in 1..p {
                let delta = close[i] - close[i - 1];
                if delta > 0.0 {
                    gain_sum += delta;
                } else {
                    loss_sum += -delta;
                }
            }
            series.seed_gain_before_last = gain_sum;
            series.seed_loss_before_last = loss_sum;
        }
        let delta = close[p] - close[p - 1];
        let g = series.seed_gain_before_last + delta.max(0.0);
        let l = series.seed_loss_before_last + (-delta).max(0.0);
        series.prev_avg_gain = g / pf;
        series.prev_avg_loss = l / pf;
        series.values[p] = rsi_from_avgs(series.prev_avg_gain, series.prev_avg_loss);
        return;
    }

    if appended {
        series.avg_gain_before_last = series.prev_avg_gain;
        series.avg_loss_before_last = series.prev_avg_loss;
    }
    let delta = close[n - 1] - close[n - 2];
    let gain = delta.max(0.0);
    let loss = (-delta).max(0.0);
    let avg_gain = (series.avg_gain_before_last * (pf - 1.0) + gain) / pf;
    let avg_loss = (series.avg_loss_before_last * (pf - 1.0) + loss) / pf;
    series.prev_avg_gain = avg_gain;
    series.prev_avg_loss = avg_loss;
    series.values[n - 1] = rsi_from_avgs(avg_gain, avg_loss);
}

#[inline]
fn rsi_from_avgs(avg_gain: f64, avg_loss: f64) -> f64 {
    if avg_loss <= 1e-12 && avg_gain <= 1e-12 {
        50.0
    } else if avg_loss <= 1e-12 {
        100.0
    } else {
        100.0 - 100.0 / (1.0 + avg_gain / avg_loss)
    }
}

fn compute_kdj_series(
    high: &[f64],
    low: &[f64],
    close: &[f64],
    period: u16,
    smoothing_1: u16,
    smoothing_2: u16,
) -> KdjSeries {
    let p = usize::from(period).max(1);
    let s1 = usize::from(smoothing_1).max(1) as f64;
    let s2 = usize::from(smoothing_2).max(1) as f64;
    let n = close.len();

    let mut k_out = Vec::with_capacity(n);
    let mut d_out = Vec::with_capacity(n);
    let mut max_deque: VecDeque<(usize, f64)> = VecDeque::with_capacity(p.min(n) + 1);
    let mut min_deque: VecDeque<(usize, f64)> = VecDeque::with_capacity(p.min(n) + 1);

    let mut k_val = 50.0;
    let mut d_val = 50.0;
    let mut k_before_last = 50.0;
    let mut d_before_last = 50.0;

    for i in 0..n {
        let min_idx = i.saturating_sub(p - 1);
        while let Some(&(idx, _)) = max_deque.front() {
            if idx < min_idx {
                max_deque.pop_front();
            } else {
                break;
            }
        }
        while let Some(&(idx, _)) = min_deque.front() {
            if idx < min_idx {
                min_deque.pop_front();
            } else {
                break;
            }
        }

        let is_last = i + 1 == n;
        let (hh, ll) = if is_last {
            k_before_last = k_val;
            d_before_last = d_val;
            let hh = max_deque.front().map_or(high[i], |&(_, v)| v.max(high[i]));
            let ll = min_deque.front().map_or(low[i], |&(_, v)| v.min(low[i]));
            (hh, ll)
        } else {
            push_max_deque(&mut max_deque, i, high[i]);
            push_min_deque(&mut min_deque, i, low[i]);
            (max_deque.front().unwrap().1, min_deque.front().unwrap().1)
        };

        let rsv = compute_rsv(close[i], ll, hh);
        k_val = (s1 - 1.0) / s1 * k_val + rsv / s1;
        d_val = (s2 - 1.0) / s2 * d_val + k_val / s2;
        k_out.push(k_val);
        d_out.push(d_val);
    }

    let mut j_out = vec![0.0; n];
    simd_kernels::compute_kdj_j(&k_out, &d_out, &mut j_out);

    KdjSeries {
        period,
        smoothing_1,
        smoothing_2,
        k: k_out,
        d: d_out,
        j: j_out,
        k_before_last,
        d_before_last,
        max_deque,
        min_deque,
    }
}

fn update_kdj_tail(kdj: &mut KdjSeries, high: &[f64], low: &[f64], close: &[f64], appended: bool) {
    let n = close.len();
    let last = n - 1;
    let p = usize::from(kdj.period).max(1);
    let s1 = usize::from(kdj.smoothing_1).max(1) as f64;
    let s2 = usize::from(kdj.smoothing_2).max(1) as f64;

    if appended {
        if n >= 2 {
            let prev_idx = n - 2;
            if p > 1 {
                push_max_deque(&mut kdj.max_deque, prev_idx, high[prev_idx]);
                push_min_deque(&mut kdj.min_deque, prev_idx, low[prev_idx]);
            }
            kdj.k_before_last = kdj.k[prev_idx];
            kdj.d_before_last = kdj.d[prev_idx];
        } else {
            kdj.k_before_last = 50.0;
            kdj.d_before_last = 50.0;
        }
        let min_idx = last.saturating_sub(p - 1);
        while let Some(&(idx, _)) = kdj.max_deque.front() {
            if idx < min_idx {
                kdj.max_deque.pop_front();
            } else {
                break;
            }
        }
        while let Some(&(idx, _)) = kdj.min_deque.front() {
            if idx < min_idx {
                kdj.min_deque.pop_front();
            } else {
                break;
            }
        }
        kdj.k.push(0.0);
        kdj.d.push(0.0);
        kdj.j.push(0.0);
    }

    let hh = if p == 1 {
        high[last]
    } else {
        kdj.max_deque
            .front()
            .map_or(high[last], |&(_, v)| v.max(high[last]))
    };
    let ll = if p == 1 {
        low[last]
    } else {
        kdj.min_deque
            .front()
            .map_or(low[last], |&(_, v)| v.min(low[last]))
    };

    let rsv = compute_rsv(close[last], ll, hh);
    let k_val = (s1 - 1.0) / s1 * kdj.k_before_last + rsv / s1;
    let d_val = (s2 - 1.0) / s2 * kdj.d_before_last + k_val / s2;
    let j_val = k_val.mul_add(3.0, -2.0 * d_val);

    kdj.k[last] = k_val;
    kdj.d[last] = d_val;
    kdj.j[last] = j_val;
}

#[inline]
fn push_max_deque(deque: &mut VecDeque<(usize, f64)>, idx: usize, val: f64) {
    while let Some(&(_, back)) = deque.back() {
        if back <= val {
            deque.pop_back();
        } else {
            break;
        }
    }
    deque.push_back((idx, val));
}

#[inline]
fn push_min_deque(deque: &mut VecDeque<(usize, f64)>, idx: usize, val: f64) {
    while let Some(&(_, back)) = deque.back() {
        if back >= val {
            deque.pop_back();
        } else {
            break;
        }
    }
    deque.push_back((idx, val));
}

#[inline]
fn compute_rsv(close: f64, ll: f64, hh: f64) -> f64 {
    if (hh - ll).abs() <= 1e-12 {
        50.0
    } else {
        ((close - ll) / (hh - ll) * 100.0).clamp(0.0, 100.0)
    }
}
