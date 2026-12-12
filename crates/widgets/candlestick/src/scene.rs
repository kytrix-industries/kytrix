use market_model::TimeFrame;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    chart::{BarInstance, ChartContent, ChartLayer, DiscInstance, PolylineLayer},
    color::Color,
    kit::format::{format_compact_volume, format_price},
    math::{LogicalPoint, px},
    theme::Theme,
};

use crate::{
    config::{CandlestickTabConfig, INDICATOR_PALETTE_LEN, IndicatorKind, PriceScaleMode},
    indicators::IndicatorEngine,
    simd_kernels,
    store::CandleStore,
    time_axis::{format_axis_tick, format_hover_timestamp},
    viewport::{
        BandLayout, ChartViewport, LOD_THRESHOLD_STEP_PX, LodBar, PlotBand, YTransform,
        allocate_bands, build_lod_bars,
    },
};

pub fn indicator_color(theme: &Theme, color_index: u8) -> Color {
    theme.palette.chart_series[usize::from(color_index) % INDICATOR_PALETTE_LEN]
}

#[derive(Clone, Debug, Default)]
pub struct SceneScratch {
    y_open: Vec<f32>,
    y_high: Vec<f32>,
    y_low: Vec<f32>,
    y_close: Vec<f32>,
    y_line: Vec<f32>,
    lod_bars: Vec<LodBar>,
}

#[derive(Clone, Debug)]
pub struct YTick {
    pub y: f32,
    pub label: SmolStr,
    pub is_main: bool,
}

#[derive(Clone, Debug)]
pub struct XTick {
    pub x: f32,
    pub label: SmolStr,
}

#[derive(Clone, Debug)]
pub struct LastPriceMarker {
    pub y: f32,
    pub label: SmolStr,
    pub is_up: bool,
}

#[derive(Clone, Debug)]
pub struct BaseSceneOutput {
    pub content: ChartContent,
    pub bands: BandLayout,
    pub main_transform: YTransform,
    pub sub_transforms: Vec<(IndicatorKind, YTransform)>,
    pub y_ticks: Vec<YTick>,
    pub x_ticks: Vec<XTick>,
    pub last_price_marker: Option<LastPriceMarker>,
    pub visible_start: usize,
    pub visible_end: usize,
    pub lod_active: bool,
    pub rendered_bars: usize,
}

#[derive(Clone, Debug)]
pub struct CrosshairOutput {
    pub snapped_index: usize,
    pub snapped_x: f32,
    pub cursor_y: f32,
    pub y_label: SmolStr,
    pub x_label: SmolStr,
}

#[allow(clippy::too_many_arguments)]
pub fn build_base_chart_scene(
    store: &mut CandleStore,
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
    viewport: &ChartViewport,
    plot_w: f32,
    plot_h: f32,
    price_decimals: usize,
    offset: UtcOffset,
    theme: &Theme,
    scratch: &mut SceneScratch,
) -> BaseSceneOutput {
    let bands = allocate_bands(plot_h, &config.indicator, config.subplot_weights);
    let mut content = ChartContent::new();
    let len = store.len();

    if len == 0 || plot_w <= 2.0 || plot_h <= 2.0 {
        let fallback = YTransform::new(
            config.price_scale,
            0.0,
            1.0,
            1.0,
            bands.main.draw_top,
            bands.main.draw_height,
            false,
        );
        return BaseSceneOutput {
            content,
            bands,
            main_transform: fallback,
            sub_transforms: Vec::new(),
            y_ticks: Vec::new(),
            x_ticks: Vec::new(),
            last_price_marker: None,
            visible_start: 0,
            visible_end: 0,
            lod_active: false,
            rendered_bars: 0,
        };
    }

    let (vis_start, vis_end) = viewport.visible_range(len, plot_w);
    let vis_count = vis_end.saturating_sub(vis_start);
    let mode = config.price_scale;
    let percent_base = store
        .open()
        .get(vis_start)
        .copied()
        .filter(|v| v.is_finite() && v.abs() > 1e-12)
        .unwrap_or(1.0);

    let main_transform = if let Some((lo, hi)) = viewport.y_manual {
        YTransform::new(
            mode,
            lo,
            hi,
            percent_base,
            bands.main.draw_top,
            bands.main.draw_height,
            false,
        )
    } else {
        let (mut dmin, mut dmax) = match mode {
            PriceScaleMode::Linear | PriceScaleMode::Percent => store
                .range_price_extrema(vis_start, vis_end)
                .unwrap_or((0.0, 1.0)),
            PriceScaleMode::Log => store
                .range_ln_extrema(vis_start, vis_end)
                .unwrap_or((0.0, 1.0)),
        };

        if config.indicator.ma.enabled {
            for s in &indicators.ma {
                if let Some((lo, hi)) = simd_kernels::min_max_f64(&s.values[vis_start..vis_end]) {
                    extend_domain(&mut dmin, &mut dmax, lo, hi, mode);
                }
            }
        }
        if config.indicator.ema.enabled {
            for s in &indicators.ema {
                if let Some((lo, hi)) = simd_kernels::min_max_f64(&s.values[vis_start..vis_end]) {
                    extend_domain(&mut dmin, &mut dmax, lo, hi, mode);
                }
            }
        }

        YTransform::new(
            mode,
            dmin,
            dmax,
            percent_base,
            bands.main.draw_top,
            bands.main.draw_height,
            true,
        )
    };

    let p = theme.palette;
    let grid_color = p.grid_line;

    let main_tick_count = ((bands.main.draw_height / 54.0).floor() as usize).clamp(3, 7);
    let mut y_ticks = Vec::with_capacity(main_tick_count + bands.subs.len() * 3);
    for domain_v in main_transform.tick_domains(main_tick_count) {
        let y = main_transform.domain_to_y(domain_v);
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(0.0), px(y)),
                LogicalPoint::new(px(plot_w), px(y)),
            ],
            px(1.0),
            grid_color,
        ));
        y_ticks.push(YTick {
            y,
            label: main_transform.format_domain_label(domain_v, price_decimals),
            is_main: true,
        });
    }

    let max_direct_bars = (plot_w as usize).max(600);
    let lod_active = viewport.step_px < LOD_THRESHOLD_STEP_PX || vis_count > max_direct_bars;
    let rendered_bars;

    if lod_active {
        build_lod_bars(
            store,
            viewport,
            plot_w,
            vis_start,
            vis_end,
            &mut scratch.lod_bars,
        );
        rendered_bars = scratch.lod_bars.len();
        let mut bars = Vec::with_capacity(rendered_bars);
        let bw = 1.6f32;
        for lb in &scratch.lod_bars {
            let is_up = lb.agg.close >= lb.agg.open;
            let color = theme.market_color(is_up);
            let oy = main_transform.price_to_y(lb.agg.open);
            let cy = main_transform.price_to_y(lb.agg.close);
            let hy = main_transform.price_to_y(lb.agg.high);
            let ly = main_transform.price_to_y(lb.agg.low);
            bars.push(BarInstance::candle(lb.x_center, bw, oy, cy, hy, ly, color));
        }
        content.push_bars(bars);
    } else {
        if mode == PriceScaleMode::Log {
            store.ensure_ln_cache();
        }
        let (src_o, src_h, src_l, src_c) = if mode == PriceScaleMode::Log {
            (
                &store.ln_open()[vis_start..vis_end],
                &store.ln_high()[vis_start..vis_end],
                &store.ln_low()[vis_start..vis_end],
                &store.ln_close()[vis_start..vis_end],
            )
        } else {
            (
                &store.open()[vis_start..vis_end],
                &store.high()[vis_start..vis_end],
                &store.low()[vis_start..vis_end],
                &store.close()[vis_start..vis_end],
            )
        };

        scratch.y_open.resize(vis_count, 0.0);
        scratch.y_high.resize(vis_count, 0.0);
        scratch.y_low.resize(vis_count, 0.0);
        scratch.y_close.resize(vis_count, 0.0);

        let scale_y = main_transform.scale_y();
        let draw_y = f64::from(main_transform.draw_y);
        let dmax = main_transform.domain_max;
        simd_kernels::project_linear_y_to_f32(src_o, dmax, scale_y, draw_y, &mut scratch.y_open);
        simd_kernels::project_linear_y_to_f32(src_h, dmax, scale_y, draw_y, &mut scratch.y_high);
        simd_kernels::project_linear_y_to_f32(src_l, dmax, scale_y, draw_y, &mut scratch.y_low);
        simd_kernels::project_linear_y_to_f32(src_c, dmax, scale_y, draw_y, &mut scratch.y_close);

        let bw = viewport.body_width();
        let open_raw = store.open();
        let close_raw = store.close();
        let last_idx = len - 1;
        let mut bars = Vec::with_capacity(vis_count);
        for local_i in 0..vis_count {
            let idx = vis_start + local_i;
            let x = viewport.index_to_x(idx, len, plot_w);
            let is_up = close_raw[idx] >= open_raw[idx];
            let color = theme.market_color(is_up);
            let mut bar = BarInstance::candle(
                x,
                bw,
                scratch.y_open[local_i],
                scratch.y_close[local_i],
                scratch.y_high[local_i],
                scratch.y_low[local_i],
                color,
            );
            if idx == last_idx && !p.glow.active_candle_alpha.is_nan() {
                bar = bar.with_glow(p.glow.active_candle_width, p.glow.active_candle_alpha);
            }
            bars.push(bar);
        }
        rendered_bars = bars.len();
        content.push_bars(bars);
    }

    if config.indicator.ma.enabled {
        for series in &indicators.ma {
            push_main_line_series(
                &mut content,
                &series.values,
                vis_start,
                vis_end,
                len,
                plot_w,
                viewport,
                &main_transform,
                indicator_color(theme, series.color_index),
                lod_active,
                &mut scratch.y_line,
            );
        }
    }
    if config.indicator.ema.enabled {
        for series in &indicators.ema {
            push_main_line_series(
                &mut content,
                &series.values,
                vis_start,
                vis_end,
                len,
                plot_w,
                viewport,
                &main_transform,
                indicator_color(theme, series.color_index),
                lod_active,
                &mut scratch.y_line,
            );
        }
    }

    let last_price_marker = store.latest_point().map(|last| {
        let y_raw = main_transform.price_to_y(last.close);
        let y_clamped = y_raw.clamp(
            bands.main.top + 8.0,
            (bands.main.bottom() - 8.0).max(bands.main.top + 8.0),
        );
        let is_up = last.is_up();
        let line_color = theme.market_color(is_up);
        if y_raw >= bands.main.top && y_raw <= bands.main.bottom() {
            content.push_polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(0.0), px(y_raw)),
                        LogicalPoint::new(px(plot_w), px(y_raw)),
                    ],
                    px(1.0),
                    line_color.with_opacity(0.65),
                )
                .with_dash(4.0, 4.0),
            );
            let last_x = viewport.index_to_x(len - 1, len, plot_w);
            if last_x >= 0.0 && last_x <= plot_w {
                let disc =
                    DiscInstance::new(LogicalPoint::new(px(last_x), px(y_raw)), 2.5, line_color)
                        .with_glow(p.glow.beacon_width, p.glow.beacon_alpha);
                content.layers.push(ChartLayer::Discs(vec![disc]));
                content.version = content.version.wrapping_add(1);
            }
        }
        LastPriceMarker {
            y: y_clamped,
            label: main_transform.format_price_label(last.close, price_decimals),
            is_up,
        }
    });

    let mut sub_transforms = Vec::with_capacity(bands.subs.len());
    for band in &bands.subs {
        let Some(kind) = band.kind else {
            continue;
        };
        let sub_tr = match kind {
            IndicatorKind::Vol => render_vol_subplot(
                &mut content,
                store,
                viewport,
                band,
                plot_w,
                vis_start,
                vis_end,
                lod_active,
                &scratch.lod_bars,
                theme,
                &mut y_ticks,
            ),
            IndicatorKind::Macd => render_macd_subplot(
                &mut content,
                indicators,
                config,
                viewport,
                band,
                len,
                plot_w,
                vis_start,
                vis_end,
                lod_active,
                theme,
                &mut scratch.y_line,
                &mut y_ticks,
            ),
            IndicatorKind::Rsi => render_rsi_subplot(
                &mut content,
                indicators,
                viewport,
                band,
                len,
                plot_w,
                vis_start,
                vis_end,
                lod_active,
                theme,
                &mut scratch.y_line,
                &mut y_ticks,
            ),
            IndicatorKind::Kdj => render_kdj_subplot(
                &mut content,
                indicators,
                config,
                viewport,
                band,
                len,
                plot_w,
                vis_start,
                vis_end,
                lod_active,
                theme,
                &mut scratch.y_line,
                &mut y_ticks,
            ),
            IndicatorKind::Ma | IndicatorKind::Ema => continue,
        };
        sub_transforms.push((kind, sub_tr));
    }

    let x_ticks = build_x_ticks(
        store.timestamps(),
        viewport,
        plot_w,
        vis_start,
        vis_end,
        config.timeframe,
        offset,
    );

    BaseSceneOutput {
        content,
        bands,
        main_transform,
        sub_transforms,
        y_ticks,
        x_ticks,
        last_price_marker,
        visible_start: vis_start,
        visible_end: vis_end,
        lod_active,
        rendered_bars,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_crosshair(
    hover_local: LogicalPoint,
    plot_w: f32,
    plot_h: f32,
    store: &CandleStore,
    viewport: &ChartViewport,
    bands: &BandLayout,
    main_transform: &YTransform,
    sub_transforms: &[(IndicatorKind, YTransform)],
    timeframe: TimeFrame,
    offset: UtcOffset,
    price_decimals: usize,
) -> Option<CrosshairOutput> {
    let len = store.len();
    if len == 0 || plot_w <= 1.0 || plot_h <= 1.0 {
        return None;
    }
    let lx = hover_local.x.value().clamp(0.0, plot_w);
    let ly = hover_local.y.value().clamp(0.0, plot_h);
    let snapped_index = viewport
        .x_to_index(lx, len, plot_w)
        .unwrap_or_else(|| {
            let (vs, ve) = viewport.visible_range(len, plot_w);
            if lx <= plot_w * 0.5 {
                vs
            } else {
                ve.saturating_sub(1)
            }
        })
        .min(len - 1);
    let snapped_x = viewport
        .index_to_x(snapped_index, len, plot_w)
        .clamp(0.0, plot_w);
    let ts = store.timestamps()[snapped_index];
    let x_label = format_hover_timestamp(ts, timeframe, offset);

    let mut y_label =
        main_transform.format_domain_label(main_transform.y_to_domain(ly), price_decimals);
    if !bands.main.contains_y(ly) {
        for (band, (kind, tr)) in bands.subs.iter().zip(sub_transforms.iter()) {
            if band.contains_y(ly) {
                let val = tr.y_to_domain(ly);
                y_label = match kind {
                    IndicatorKind::Vol => format_compact_volume(val.max(0.0)),
                    IndicatorKind::Macd => format_price(val, price_decimals.min(4)),
                    IndicatorKind::Rsi | IndicatorKind::Kdj => format_smolstr!("{val:.1}"),
                    IndicatorKind::Ma | IndicatorKind::Ema => {
                        main_transform.format_domain_label(val, price_decimals)
                    }
                };
                break;
            }
        }
    }

    Some(CrosshairOutput {
        snapped_index,
        snapped_x,
        cursor_y: ly,
        y_label,
        x_label,
    })
}

fn extend_domain(dmin: &mut f64, dmax: &mut f64, lo: f64, hi: f64, mode: PriceScaleMode) {
    match mode {
        PriceScaleMode::Linear | PriceScaleMode::Percent => {
            *dmin = (*dmin).min(lo);
            *dmax = (*dmax).max(hi);
        }
        PriceScaleMode::Log => {
            if lo > 0.0 {
                *dmin = (*dmin).min(lo.ln());
            }
            if hi > 0.0 {
                *dmax = (*dmax).max(hi.ln());
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_main_line_series(
    content: &mut ChartContent,
    values: &[f64],
    vis_start: usize,
    vis_end: usize,
    len: usize,
    plot_w: f32,
    viewport: &ChartViewport,
    transform: &YTransform,
    color: Color,
    lod_active: bool,
    scratch_y: &mut Vec<f32>,
) {
    let vis_count = vis_end.saturating_sub(vis_start);
    if vis_count < 2 || values.len() < vis_end {
        return;
    }

    let stride = if lod_active {
        (vis_count / (plot_w as usize).max(200)).max(1)
    } else {
        1
    };

    if stride == 1 && transform.mode != PriceScaleMode::Log {
        scratch_y.resize(vis_count, f32::NAN);
        simd_kernels::project_linear_y_to_f32(
            &values[vis_start..vis_end],
            transform.domain_max,
            transform.scale_y(),
            f64::from(transform.draw_y),
            scratch_y,
        );
        let mut pts = Vec::with_capacity(vis_count);
        for (local_i, &y) in scratch_y.iter().enumerate().take(vis_count) {
            if y.is_finite() {
                let x = viewport.index_to_x(vis_start + local_i, len, plot_w);
                pts.push(LogicalPoint::new(px(x), px(y)));
            } else if pts.len() >= 2 {
                content.push_polyline(PolylineLayer::new(
                    std::mem::take(&mut pts),
                    px(1.25),
                    color,
                ));
            } else {
                pts.clear();
            }
        }
        if pts.len() >= 2 {
            content.push_polyline(PolylineLayer::new(pts, px(1.25), color));
        }
        return;
    }

    let mut pts = Vec::with_capacity(vis_count / stride + 2);
    let mut i = vis_start;
    while i < vis_end {
        let v = values[i];
        let valid = v.is_finite() && (transform.mode != PriceScaleMode::Log || v > 0.0);
        if valid {
            let x = viewport.index_to_x(i, len, plot_w);
            let y = transform.price_to_y(v);
            pts.push(LogicalPoint::new(px(x), px(y)));
        } else if pts.len() >= 2 {
            content.push_polyline(PolylineLayer::new(
                std::mem::take(&mut pts),
                px(1.25),
                color,
            ));
        } else {
            pts.clear();
        }
        i += stride;
    }
    if pts.len() >= 2 {
        content.push_polyline(PolylineLayer::new(pts, px(1.25), color));
    }
}

#[allow(clippy::too_many_arguments)]
fn push_sub_line_series(
    content: &mut ChartContent,
    values: &[f64],
    vis_start: usize,
    vis_end: usize,
    len: usize,
    plot_w: f32,
    viewport: &ChartViewport,
    transform: &YTransform,
    color: Color,
    lod_active: bool,
    scratch_y: &mut Vec<f32>,
) {
    let vis_count = vis_end.saturating_sub(vis_start);
    if vis_count < 2 || values.len() < vis_end {
        return;
    }
    let stride = if lod_active {
        (vis_count / (plot_w as usize).max(200)).max(1)
    } else {
        1
    };

    if stride == 1 {
        scratch_y.resize(vis_count, f32::NAN);
        simd_kernels::project_linear_y_to_f32(
            &values[vis_start..vis_end],
            transform.domain_max,
            transform.scale_y(),
            f64::from(transform.draw_y),
            scratch_y,
        );
        let mut pts = Vec::with_capacity(vis_count);
        for (local_i, &y) in scratch_y.iter().enumerate().take(vis_count) {
            if y.is_finite() {
                let x = viewport.index_to_x(vis_start + local_i, len, plot_w);
                pts.push(LogicalPoint::new(px(x), px(y)));
            } else if pts.len() >= 2 {
                content.push_polyline(PolylineLayer::new(std::mem::take(&mut pts), px(1.2), color));
            } else {
                pts.clear();
            }
        }
        if pts.len() >= 2 {
            content.push_polyline(PolylineLayer::new(pts, px(1.2), color));
        }
    } else {
        let mut pts = Vec::with_capacity(vis_count / stride + 2);
        let mut i = vis_start;
        while i < vis_end {
            let v = values[i];
            if v.is_finite() {
                let x = viewport.index_to_x(i, len, plot_w);
                let y = transform.domain_to_y(v);
                pts.push(LogicalPoint::new(px(x), px(y)));
            } else if pts.len() >= 2 {
                content.push_polyline(PolylineLayer::new(std::mem::take(&mut pts), px(1.2), color));
            } else {
                pts.clear();
            }
            i += stride;
        }
        if pts.len() >= 2 {
            content.push_polyline(PolylineLayer::new(pts, px(1.2), color));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_vol_subplot(
    content: &mut ChartContent,
    store: &CandleStore,
    viewport: &ChartViewport,
    band: &PlotBand,
    plot_w: f32,
    vis_start: usize,
    vis_end: usize,
    lod_active: bool,
    lod_bars: &[LodBar],
    theme: &Theme,
    y_ticks: &mut Vec<YTick>,
) -> YTransform {
    let max_vol = if lod_active {
        lod_bars
            .iter()
            .fold(0.0f64, |acc, b| acc.max(b.agg.volume))
            .max(1e-6)
    } else {
        store.range_max_volume(vis_start, vis_end).max(1e-6)
    };
    let tr = YTransform::new(
        PriceScaleMode::Linear,
        0.0,
        max_vol * 1.08,
        1.0,
        band.draw_top,
        band.draw_height,
        false,
    );
    let base_y = tr.domain_to_y(0.0);
    let up_col = theme.market_color(true).with_opacity(0.45);
    let dn_col = theme.market_color(false).with_opacity(0.45);

    if lod_active {
        let mut bars = Vec::with_capacity(lod_bars.len());
        for lb in lod_bars {
            let col = if lb.agg.close >= lb.agg.open {
                up_col
            } else {
                dn_col
            };
            let top_y = tr.domain_to_y(lb.agg.volume);
            bars.push(BarInstance::volume_bar(
                lb.x_center,
                1.6,
                top_y,
                base_y,
                col,
            ));
        }
        content.push_bars(bars);
    } else {
        let len = store.len();
        let bw = viewport.body_width();
        let open = store.open();
        let close = store.close();
        let volume = store.volume();
        let mut bars = Vec::with_capacity(vis_end - vis_start);
        for idx in vis_start..vis_end {
            let x = viewport.index_to_x(idx, len, plot_w);
            let col = if close[idx] >= open[idx] {
                up_col
            } else {
                dn_col
            };
            let top_y = tr.domain_to_y(volume[idx]);
            bars.push(BarInstance::volume_bar(x, bw, top_y, base_y, col));
        }
        content.push_bars(bars);
    }

    y_ticks.push(YTick {
        y: tr.domain_to_y(max_vol),
        label: format_compact_volume(max_vol),
        is_main: false,
    });
    y_ticks.push(YTick {
        y: tr.domain_to_y(max_vol * 0.5),
        label: format_compact_volume(max_vol * 0.5),
        is_main: false,
    });
    tr
}

#[allow(clippy::too_many_arguments)]
fn render_macd_subplot(
    content: &mut ChartContent,
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
    viewport: &ChartViewport,
    band: &PlotBand,
    len: usize,
    plot_w: f32,
    vis_start: usize,
    vis_end: usize,
    lod_active: bool,
    theme: &Theme,
    scratch_y: &mut Vec<f32>,
    y_ticks: &mut Vec<YTick>,
) -> YTransform {
    let Some(macd) = &indicators.macd else {
        return YTransform::new(
            PriceScaleMode::Linear,
            -1.0,
            1.0,
            1.0,
            band.draw_top,
            band.draw_height,
            false,
        );
    };
    let mut abs_max = 1e-6f64;
    if let Some((lo, hi)) = simd_kernels::min_max_f64(&macd.hist[vis_start..vis_end]) {
        abs_max = abs_max.max(lo.abs()).max(hi.abs());
    }
    if config.indicator.macd.dif
        && let Some((lo, hi)) = simd_kernels::min_max_f64(&macd.dif[vis_start..vis_end])
    {
        abs_max = abs_max.max(lo.abs()).max(hi.abs());
    }
    if config.indicator.macd.dea
        && let Some((lo, hi)) = simd_kernels::min_max_f64(&macd.dea[vis_start..vis_end])
    {
        abs_max = abs_max.max(lo.abs()).max(hi.abs());
    }
    let lim = abs_max * 1.12;
    let tr = YTransform::new(
        PriceScaleMode::Linear,
        -lim,
        lim,
        1.0,
        band.draw_top,
        band.draw_height,
        false,
    );
    let zero_y = tr.domain_to_y(0.0);
    content.push_polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(0.0), px(zero_y)),
            LogicalPoint::new(px(plot_w), px(zero_y)),
        ],
        px(1.0),
        theme.palette.grid_line,
    ));

    let up_col = theme.market_color(true).with_opacity(0.55);
    let dn_col = theme.market_color(false).with_opacity(0.55);
    let vis_count = vis_end.saturating_sub(vis_start);
    let stride = if lod_active {
        (vis_count / (plot_w as usize).max(200)).max(1)
    } else {
        1
    };
    let bw = if stride > 1 {
        1.5
    } else {
        (viewport.body_width() * 0.75).max(1.0)
    };
    let mut bars = Vec::with_capacity(vis_count / stride + 1);
    let mut idx = vis_start;
    while idx < vis_end {
        let v = macd.hist[idx];
        if v.is_finite() {
            let x = viewport.index_to_x(idx, len, plot_w);
            let y = tr.domain_to_y(v);
            let col = if v >= 0.0 { up_col } else { dn_col };
            bars.push(BarInstance::volume_bar(x, bw, y, zero_y, col));
        }
        idx += stride;
    }
    content.push_bars(bars);

    if config.indicator.macd.dif {
        push_sub_line_series(
            content,
            &macd.dif,
            vis_start,
            vis_end,
            len,
            plot_w,
            viewport,
            &tr,
            indicator_color(theme, 0),
            lod_active,
            scratch_y,
        );
    }
    if config.indicator.macd.dea {
        push_sub_line_series(
            content,
            &macd.dea,
            vis_start,
            vis_end,
            len,
            plot_w,
            viewport,
            &tr,
            indicator_color(theme, 1),
            lod_active,
            scratch_y,
        );
    }

    y_ticks.push(YTick {
        y: tr.domain_to_y(abs_max),
        label: format_price(abs_max, 2),
        is_main: false,
    });
    y_ticks.push(YTick {
        y: zero_y,
        label: SmolStr::new_static("0"),
        is_main: false,
    });
    tr
}

#[allow(clippy::too_many_arguments)]
fn render_rsi_subplot(
    content: &mut ChartContent,
    indicators: &IndicatorEngine,
    viewport: &ChartViewport,
    band: &PlotBand,
    len: usize,
    plot_w: f32,
    vis_start: usize,
    vis_end: usize,
    lod_active: bool,
    theme: &Theme,
    scratch_y: &mut Vec<f32>,
    y_ticks: &mut Vec<YTick>,
) -> YTransform {
    let tr = YTransform::new(
        PriceScaleMode::Linear,
        0.0,
        100.0,
        1.0,
        band.draw_top,
        band.draw_height,
        false,
    );
    for level in [30.0, 70.0] {
        let y = tr.domain_to_y(level);
        content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(0.0), px(y)),
                    LogicalPoint::new(px(plot_w), px(y)),
                ],
                px(1.0),
                theme.palette.grid_line,
            )
            .with_dash(3.0, 3.0),
        );
        y_ticks.push(YTick {
            y,
            label: format_smolstr!("{level:.0}"),
            is_main: false,
        });
    }
    for series in &indicators.rsi {
        push_sub_line_series(
            content,
            &series.values,
            vis_start,
            vis_end,
            len,
            plot_w,
            viewport,
            &tr,
            indicator_color(theme, series.color_index),
            lod_active,
            scratch_y,
        );
    }
    tr
}

#[allow(clippy::too_many_arguments)]
fn render_kdj_subplot(
    content: &mut ChartContent,
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
    viewport: &ChartViewport,
    band: &PlotBand,
    len: usize,
    plot_w: f32,
    vis_start: usize,
    vis_end: usize,
    lod_active: bool,
    theme: &Theme,
    scratch_y: &mut Vec<f32>,
    y_ticks: &mut Vec<YTick>,
) -> YTransform {
    let Some(kdj) = &indicators.kdj else {
        return YTransform::new(
            PriceScaleMode::Linear,
            0.0,
            100.0,
            1.0,
            band.draw_top,
            band.draw_height,
            false,
        );
    };
    let mut lo = 0.0f64;
    let mut hi = 100.0f64;
    if config.indicator.kdj.j
        && let Some((jlo, jhi)) = simd_kernels::min_max_f64(&kdj.j[vis_start..vis_end])
    {
        lo = lo.min(jlo);
        hi = hi.max(jhi);
    }
    let tr = YTransform::new(
        PriceScaleMode::Linear,
        lo,
        hi,
        1.0,
        band.draw_top,
        band.draw_height,
        true,
    );
    for level in [20.0, 80.0] {
        let y = tr.domain_to_y(level);
        content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(0.0), px(y)),
                    LogicalPoint::new(px(plot_w), px(y)),
                ],
                px(1.0),
                theme.palette.grid_line,
            )
            .with_dash(3.0, 3.0),
        );
        y_ticks.push(YTick {
            y,
            label: format_smolstr!("{level:.0}"),
            is_main: false,
        });
    }
    if config.indicator.kdj.k {
        push_sub_line_series(
            content,
            &kdj.k,
            vis_start,
            vis_end,
            len,
            plot_w,
            viewport,
            &tr,
            indicator_color(theme, 0),
            lod_active,
            scratch_y,
        );
    }
    if config.indicator.kdj.d {
        push_sub_line_series(
            content,
            &kdj.d,
            vis_start,
            vis_end,
            len,
            plot_w,
            viewport,
            &tr,
            indicator_color(theme, 1),
            lod_active,
            scratch_y,
        );
    }
    if config.indicator.kdj.j {
        push_sub_line_series(
            content,
            &kdj.j,
            vis_start,
            vis_end,
            len,
            plot_w,
            viewport,
            &tr,
            indicator_color(theme, 2),
            lod_active,
            scratch_y,
        );
    }
    tr
}

fn build_x_ticks(
    timestamps: &[i64],
    viewport: &ChartViewport,
    plot_w: f32,
    vis_start: usize,
    vis_end: usize,
    timeframe: TimeFrame,
    offset: UtcOffset,
) -> Vec<XTick> {
    let len = timestamps.len();
    if len == 0 || vis_start >= vis_end || plot_w < 60.0 {
        return Vec::new();
    }
    let min_gap_px = 114.0f32;
    let bar_step = (min_gap_px / viewport.step_px.max(0.5)).ceil().max(1.0) as usize;
    let first = if vis_start == 0 {
        0
    } else {
        vis_start.div_ceil(bar_step) * bar_step
    };
    let mut ticks = Vec::with_capacity(((plot_w / min_gap_px) as usize) + 2);
    let mut prev_day = None;
    let mut idx = first;
    while idx < vis_end {
        let x = viewport.index_to_x(idx, len, plot_w);
        if x >= 52.0 && x <= plot_w - 52.0 {
            let (label, day) = format_axis_tick(timestamps[idx], timeframe, offset, prev_day);
            prev_day = day;
            ticks.push(XTick { x, label });
        }
        idx += bar_step;
    }
    ticks
}
