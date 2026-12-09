use crate::{config::CandlestickIndicatorConfig, model::CandlePoint};

#[derive(Clone, Debug, Default)]
pub struct NamedSeries {
    pub period: u16,
    pub color_index: u8,
    pub values: Vec<Option<f64>>,
}

#[derive(Clone, Debug, Default)]
pub struct MacdSeries {
    pub dif: Vec<Option<f64>>,
    pub dea: Vec<Option<f64>>,
    pub hist: Vec<Option<f64>>,
}

#[derive(Clone, Debug, Default)]
pub struct KdjSeries {
    pub k: Vec<Option<f64>>,
    pub d: Vec<Option<f64>>,
    pub j: Vec<Option<f64>>,
}

#[derive(Clone, Debug, Default)]
pub struct ComputedIndicators {
    pub ma: Vec<NamedSeries>,
    pub ema: Vec<NamedSeries>,
    pub macd: Option<MacdSeries>,
    pub rsi: Vec<NamedSeries>,
    pub kdj: Option<KdjSeries>,
}

impl ComputedIndicators {
    pub fn compute(points: &[CandlePoint], config: &CandlestickIndicatorConfig) -> Self {
        let mut out = Self::default();
        if points.is_empty() {
            return out;
        }
        if config.ma.enabled {
            out.ma = config
                .ma
                .lines
                .iter()
                .map(|line| NamedSeries {
                    period: line.period,
                    color_index: line.color_index,
                    values: compute_sma(points, usize::from(line.period)),
                })
                .collect();
        }
        if config.ema.enabled {
            out.ema = config
                .ema
                .lines
                .iter()
                .map(|line| NamedSeries {
                    period: line.period,
                    color_index: line.color_index,
                    values: compute_ema_points(points, usize::from(line.period)),
                })
                .collect();
        }
        if config.macd.enabled {
            out.macd = Some(compute_macd(
                points,
                usize::from(config.macd.short_period),
                usize::from(config.macd.long_period),
                usize::from(config.macd.signal_period),
            ));
        }
        if config.rsi.enabled {
            out.rsi = config
                .rsi
                .lines
                .iter()
                .map(|line| NamedSeries {
                    period: line.period,
                    color_index: line.color_index,
                    values: compute_rsi(points, usize::from(line.period)),
                })
                .collect();
        }
        if config.kdj.enabled {
            out.kdj = Some(compute_kdj(
                points,
                usize::from(config.kdj.period),
                usize::from(config.kdj.smoothing_1),
                usize::from(config.kdj.smoothing_2),
            ));
        }
        out
    }
}

fn compute_sma(points: &[CandlePoint], period: usize) -> Vec<Option<f64>> {
    let p = period.max(1);
    let n = points.len();
    let mut out = vec![None; n];
    if n < p {
        return out;
    }
    for i in (p - 1)..n {
        let sum: f64 = points[(i + 1 - p)..=i].iter().map(|c| c.close).sum();
        out[i] = Some(sum / p as f64);
    }
    out
}

fn compute_ema_slice(values: &[f64], period: usize) -> Vec<f64> {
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
        prev = v * alpha + prev * (1.0 - alpha);
        out.push(prev);
    }
    out
}

fn compute_ema_points(points: &[CandlePoint], period: usize) -> Vec<Option<f64>> {
    let closes: Vec<f64> = points.iter().map(|c| c.close).collect();
    compute_ema_slice(&closes, period)
        .into_iter()
        .map(Some)
        .collect()
}

fn compute_macd(
    points: &[CandlePoint],
    short_period: usize,
    long_period: usize,
    signal_period: usize,
) -> MacdSeries {
    let n = points.len();
    let closes: Vec<f64> = points.iter().map(|c| c.close).collect();
    let short_ema = compute_ema_slice(&closes, short_period);
    let long_ema = compute_ema_slice(&closes, long_period);
    let mut dif_raw = Vec::with_capacity(n);
    for i in 0..n {
        dif_raw.push(short_ema[i] - long_ema[i]);
    }
    let dea_raw = compute_ema_slice(&dif_raw, signal_period);
    let mut dif = Vec::with_capacity(n);
    let mut dea = Vec::with_capacity(n);
    let mut hist = Vec::with_capacity(n);
    for i in 0..n {
        let d = dif_raw[i];
        let e = dea_raw[i];
        dif.push(Some(d));
        dea.push(Some(e));
        hist.push(Some(2.0 * (d - e)));
    }
    MacdSeries { dif, dea, hist }
}

fn compute_rsi(points: &[CandlePoint], period: usize) -> Vec<Option<f64>> {
    let p = period.max(1);
    let n = points.len();
    let mut out = vec![None; n];
    if n <= p {
        return out;
    }
    let mut gain_sum = 0.0;
    let mut loss_sum = 0.0;
    for i in 1..=p {
        let delta = points[i].close - points[i - 1].close;
        if delta > 0.0 {
            gain_sum += delta;
        } else {
            loss_sum += -delta;
        }
    }
    let mut avg_gain = gain_sum / p as f64;
    let mut avg_loss = loss_sum / p as f64;
    out[p] = Some(rsi_from_avgs(avg_gain, avg_loss));
    let pf = p as f64;
    for i in (p + 1)..n {
        let delta = points[i].close - points[i - 1].close;
        let gain = delta.max(0.0);
        let loss = (-delta).max(0.0);
        avg_gain = (avg_gain * (pf - 1.0) + gain) / pf;
        avg_loss = (avg_loss * (pf - 1.0) + loss) / pf;
        out[i] = Some(rsi_from_avgs(avg_gain, avg_loss));
    }
    out
}

fn rsi_from_avgs(avg_gain: f64, avg_loss: f64) -> f64 {
    if avg_loss <= 1e-12 && avg_gain <= 1e-12 {
        50.0
    } else if avg_loss <= 1e-12 {
        100.0
    } else {
        100.0 - 100.0 / (1.0 + avg_gain / avg_loss)
    }
}

fn compute_kdj(
    points: &[CandlePoint],
    period: usize,
    smoothing_1: usize,
    smoothing_2: usize,
) -> KdjSeries {
    let p = period.max(1);
    let s1 = smoothing_1.max(1) as f64;
    let s2 = smoothing_2.max(1) as f64;
    let n = points.len();
    let mut k_out = Vec::with_capacity(n);
    let mut d_out = Vec::with_capacity(n);
    let mut j_out = Vec::with_capacity(n);
    let mut k_val = 50.0;
    let mut d_val = 50.0;
    for i in 0..n {
        let start = i.saturating_sub(p - 1);
        let mut hh = f64::NEG_INFINITY;
        let mut ll = f64::INFINITY;
        for pt in &points[start..=i] {
            hh = hh.max(pt.high);
            ll = ll.min(pt.low);
        }
        let rsv = if (hh - ll).abs() <= 1e-12 {
            50.0
        } else {
            ((points[i].close - ll) / (hh - ll) * 100.0).clamp(0.0, 100.0)
        };
        k_val = (s1 - 1.0) / s1 * k_val + rsv / s1;
        d_val = (s2 - 1.0) / s2 * d_val + k_val / s2;
        let j_val = 3.0 * k_val - 2.0 * d_val;
        k_out.push(Some(k_val));
        d_out.push(Some(d_val));
        j_out.push(Some(j_val));
    }
    KdjSeries {
        k: k_out,
        d: d_out,
        j: j_out,
    }
}
