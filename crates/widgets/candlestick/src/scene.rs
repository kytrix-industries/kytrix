use market_model::TimeFrame;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    chart::{BarInstance, ChartContent, ChartLayer, DiscInstance, PolylineLayer},
    color::Color,
    math::{LogicalPoint, px},
    theme::Theme,
};

use crate::{
    config::{
        CandlestickTabConfig, INDICATOR_PALETTE_LEN, MAX_PANES, PaneId, PriceScaleMode,
    },
    indicators::IndicatorEngine,
    simd_kernels,
    store::CandleStore,
    time_axis::{format_axis_tick, format_hover_timestamp},
    viewport::{
        ChartViewport, DirtyPanes, LOD_THRESHOLD_STEP_PX, LodBar, PaneLayout, PaneSlotRect,
        YTransform, allocate_panes, build_lod_bars,
    },
};

pub const SUB_BADGE_HEIGHT: f32 = 16.0;
pub const SUB_BADGE_GAP: f32 = 2.0;
pub const SUB_BADGE_SLOT_H: f32 = SUB_BADGE_HEIGHT + SUB_BADGE_GAP;

pub fn indicator_color(theme: &Theme, color_index: u8) -> Color {
    theme.palette.chart_series[usize::from(color_index) % INDICATOR_PALETTE_LEN]
}

pub fn contrast_fg_for_bg(bg: Color) -> Color {
    let [r, g, b, _] = bg.to_premul_linear();
    let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if lum > 0.36 {
        Color::rgb8(16, 18, 22)
    } else {
        Color::WHITE
    }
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

#[derive(Clone, Debug, PartialEq)]
pub struct PaneYTick {
    pub y: f32,
    pub label: SmolStr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct XTick {
    pub x: f32,
    pub label: SmolStr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LastPriceMarker {
    pub y: f32,
    pub label: SmolStr,
    pub is_up: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SubplotBadgeCandidate {
    pub y_raw: f32,
    pub label: SmolStr,
    pub bg: Color,
    pub fg: Color,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PaneValueBadge {
    pub y_raw: f32,
    pub y_placed: f32,
    pub label: SmolStr,
    pub bg: Color,
    pub fg: Color,
}

#[derive(Clone, Debug)]
pub struct PaneSceneOutput {
    pub pane: PaneId,
    pub content: ChartContent,
    pub transform: YTransform,
    pub y_ticks: Vec<PaneYTick>,
    pub last_price_marker: Option<LastPriceMarker>,
    pub sub_value_badges: Vec<PaneValueBadge>,
    pub rendered_bars: usize,
}

#[derive(Clone, Debug)]
pub struct MultiPaneSceneOutput {
    pub layout: PaneLayout,
    pub pane_scenes: [Option<PaneSceneOutput>; MAX_PANES],
    pub x_ticks: Option<Vec<XTick>>,
    pub visible_start: usize,
    pub visible_end: usize,
    pub lod_active: bool,
    pub rendered_bars: usize,
    pub rebuilt_panes: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CrosshairOutput {
    pub hovered_slot: usize,
    pub hovered_pane: PaneId,
    pub snapped_index: usize,
    pub snapped_x: f32,
    pub cursor_y_local: f32,
    pub y_label: SmolStr,
    pub x_label: SmolStr,
}

pub fn resolve_subplot_badges(
    candidates: &[SubplotBadgeCandidate],
    pane_h: f32,
) -> Vec<PaneValueBadge> {
    if candidates.is_empty() || pane_h < SUB_BADGE_HEIGHT + 4.0 {
        return Vec::new();
    }
    let margin = 2.0f32;
    let usable = (pane_h - margin * 2.0).max(0.0);
    let max_fit = if usable >= SUB_BADGE_HEIGHT {
        ((usable + SUB_BADGE_GAP) / SUB_BADGE_SLOT_H).floor() as usize
    } else {
        0
    };
    if max_fit == 0 {
        return Vec::new();
    }

    let mut kept: Vec<&SubplotBadgeCandidate> = candidates
        .iter()
        .filter(|c| c.y_raw.is_finite() && c.y_raw >= 0.0 && c.y_raw <= pane_h)
        .take(max_fit)
        .collect();
    if kept.is_empty() {
        return Vec::new();
    }

    kept.sort_by(|a, b| a.y_raw.total_cmp(&b.y_raw));

    let half = SUB_BADGE_HEIGHT * 0.5;
    let min_center = margin + half;
    let max_center = (pane_h - margin - half).max(min_center);

    let n = kept.len();
    let mut placed: Vec<f32> = kept
        .iter()
        .map(|c| c.y_raw.clamp(min_center, max_center))
        .collect();

    for i in 1..n {
        let floor = placed[i - 1] + SUB_BADGE_SLOT_H;
        if placed[i] < floor {
            placed[i] = floor;
        }
    }
    if placed[n - 1] > max_center {
        placed[n - 1] = max_center;
    }
    for i in (0..(n - 1)).rev() {
        let ceil = placed[i + 1] - SUB_BADGE_SLOT_H;
        if placed[i] > ceil {
            placed[i] = ceil;
        }
    }

    kept.into_iter()
        .zip(placed)
        .map(|(c, y_placed)| PaneValueBadge {
            y_raw: c.y_raw,
            y_placed: y_placed.clamp(min_center, max_center),
            label: c.label.clone(),
            bg: c.bg,
            fg: c.fg,
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn build_chart_panes_scene(
    store: &mut CandleStore,
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
    viewport: &ChartViewport,
    plot_w: f32,
    stack_h: f32,
    price_decimals: usize,
    offset: UtcOffset,
    theme: &Theme,
    dirty: DirtyPanes,
    rebuild_x_ticks: bool,
    scratch: &mut SceneScratch,
) -> MultiPaneSceneOutput {
    let (active_arr, active_count) = config.active_panes();
    let layout = allocate_panes(stack_h, &active_arr[..active_count], config.pane_weights);
    let len = store.len();

    if len == 0 || plot_w <= 2.0 || stack_h <= 2.0 || layout.count == 0 {
        let mut pane_scenes: [Option<PaneSceneOutput>; MAX_PANES] = std::array::from_fn(|_| None);
        let mut rebuilt = 0usize;
        for (slot, rect) in layout.active_panes().iter().enumerate() {
            if !dirty.contains(rect.pane) {
                continue;
            }
            let mode = if rect.pane.is_main() {
                config.price_scale
            } else {
                PriceScaleMode::Linear
            };
            pane_scenes[slot] = Some(PaneSceneOutput {
                pane: rect.pane,
                content: ChartContent::new(),
                transform: YTransform::new(mode, 0.0, 1.0, 1.0, rect.draw_top, rect.draw_height, false),
                y_ticks: Vec::new(),
                last_price_marker: None,
                sub_value_badges: Vec::new(),
                rendered_bars: 0,
            });
            rebuilt += 1;
        }
        return MultiPaneSceneOutput {
            layout,
            pane_scenes,
            x_ticks: rebuild_x_ticks.then(Vec::new),
            visible_start: 0,
            visible_end: 0,
            lod_active: false,
            rendered_bars: 0,
            rebuilt_panes: rebuilt,
        };
    }

    let (vis_start, vis_end) = viewport.visible_range(len, plot_w);
    let vis_count = vis_end.saturating_sub(vis_start);
    let max_direct_bars = (plot_w as usize).max(600);
    let lod_active = viewport.step_px < LOD_THRESHOLD_STEP_PX || vis_count > max_direct_bars;

    let need_lod = lod_active
        && layout
            .active_panes()
            .iter()
            .any(|r| dirty.contains(r.pane) && matches!(r.pane, PaneId::Main | PaneId::Vol));
    if need_lod {
        build_lod_bars(
            store,
            viewport,
            plot_w,
            vis_start,
            vis_end,
            &mut scratch.lod_bars,
        );
    }

    let mut pane_scenes: [Option<PaneSceneOutput>; MAX_PANES] = std::array::from_fn(|_| None);
    let mut rendered_bars = 0usize;
    let mut rebuilt_panes = 0usize;

    for (slot, rect) in layout.active_panes().iter().enumerate() {
        if !dirty.contains(rect.pane) {
            continue;
        }
        let scene = match rect.pane {
            PaneId::Main => build_main_pane_scene(
                store,
                indicators,
                config,
                viewport,
                rect,
                plot_w,
                vis_start,
                vis_end,
                lod_active,
                price_decimals,
                theme,
                scratch,
            ),
            PaneId::Vol => build_vol_pane_scene(
                store,
                viewport,
                rect,
                plot_w,
                vis_start,
                vis_end,
                lod_active,
                theme,
                &scratch.lod_bars,
            ),
            PaneId::Macd => build_macd_pane_scene(
                indicators,
                config,
                viewport,
                rect,
                len,
                plot_w,
                vis_start,
                vis_end,
                lod_active,
                price_decimals,
                theme,
                &mut scratch.y_line,
            ),
            PaneId::Rsi => build_rsi_pane_scene(
                indicators,
                viewport,
                rect,
                len,
                plot_w,
                vis_start,
                vis_end,
                lod_active,
                theme,
                &mut scratch.y_line,
            ),
            PaneId::Kdj => build_kdj_pane_scene(
                indicators,
                config,
                viewport,
                rect,
                len,
                plot_w,
                vis_start,
                vis_end,
                lod_active,
                theme,
                &mut scratch.y_line,
            ),
        };
        if rect.pane.is_main() {
            rendered_bars = scene.rendered_bars;
        }
        pane_scenes[slot] = Some(scene);
        rebuilt_panes += 1;
    }

    let x_ticks = rebuild_x_ticks.then(|| {
        build_x_ticks(
            store.timestamps(),
            viewport,
            plot_w,
            vis_start,
            vis_end,
            config.timeframe,
            offset,
        )
    });

    MultiPaneSceneOutput {
        layout,
        pane_scenes,
        x_ticks,
        visible_start: vis_start,
        visible_end: vis_end,
        lod_active,
        rendered_bars,
        rebuilt_panes,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_crosshair(
    hovered_slot: usize,
    hovered_pane: PaneId,
    hover_local: LogicalPoint,
    plot_w: f32,
    pane_h: f32,
    store: &CandleStore,
    viewport: &ChartViewport,
    transform: &YTransform,
    timeframe: TimeFrame,
    offset: UtcOffset,
    price_decimals: usize,
) -> Option<CrosshairOutput> {
    let len = store.len();
    if len == 0 || plot_w <= 1.0 || pane_h <= 1.0 {
        return None;
    }
    let lx = hover_local.x.value().clamp(0.0, plot_w);
    let ly = hover_local.y.value().clamp(0.0, pane_h);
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

    let domain_val = transform.y_to_domain(ly);
    let y_label = transform.format_pane_value(hovered_pane, domain_val, price_decimals);

    Some(CrosshairOutput {
        hovered_slot,
        hovered_pane,
        snapped_index,
        snapped_x,
        cursor_y_local: ly,
        y_label,
        x_label,
    })
}

fn push_nice_grid_and_ticks(
    content: &mut ChartContent,
    transform: &YTransform,
    pane: PaneId,
    pane_h: f32,
    plot_w: f32,
    price_decimals: usize,
    grid_color: Color,
) -> Vec<PaneYTick> {
    let nice = transform.nice_ticks(pane, pane_h, price_decimals);
    let mut y_ticks = Vec::with_capacity(nice.len());
    for tick in nice {
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(0.0), px(tick.y)),
                LogicalPoint::new(px(plot_w), px(tick.y)),
            ],
            px(1.0),
            grid_color,
        ));
        y_ticks.push(PaneYTick {
            y: tick.y,
            label: tick.label,
        });
    }
    y_ticks
}

#[allow(clippy::too_many_arguments)]
fn build_main_pane_scene(
    store: &mut CandleStore,
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
    viewport: &ChartViewport,
    rect: &PaneSlotRect,
    plot_w: f32,
    vis_start: usize,
    vis_end: usize,
    lod_active: bool,
    price_decimals: usize,
    theme: &Theme,
    scratch: &mut SceneScratch,
) -> PaneSceneOutput {
    let mut content = ChartContent::new();
    let len = store.len();
    let vis_count = vis_end.saturating_sub(vis_start);
    let mode = config.price_scale;
    let percent_base = store
        .open()
        .get(vis_start)
        .copied()
        .filter(|v| v.is_finite() && v.abs() > 1e-12)
        .unwrap_or(1.0);

    let transform = if let Some((lo, hi)) = viewport.y_manual_for(PaneId::Main) {
        YTransform::new(
            mode,
            lo,
            hi,
            percent_base,
            rect.draw_top,
            rect.draw_height,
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
            rect.draw_top,
            rect.draw_height,
            true,
        )
    };

    let p = theme.palette;
    let y_ticks = push_nice_grid_and_ticks(
        &mut content,
        &transform,
        PaneId::Main,
        rect.height,
        plot_w,
        price_decimals,
        p.grid_line,
    );

    let rendered_bars;
    if lod_active {
        rendered_bars = scratch.lod_bars.len();
        let mut bars = Vec::with_capacity(rendered_bars);
        let bw = 1.6f32;
        for lb in &scratch.lod_bars {
            let is_up = lb.agg.close >= lb.agg.open;
            let color = theme.market_color(is_up);
            let oy = transform.price_to_y(lb.agg.open);
            let cy = transform.price_to_y(lb.agg.close);
            let hy = transform.price_to_y(lb.agg.high);
            let ly = transform.price_to_y(lb.agg.low);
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

        let scale_y = transform.scale_y();
        let draw_y = f64::from(transform.draw_y);
        let dmax = transform.domain_max;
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
                &transform,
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
                &transform,
                indicator_color(theme, series.color_index),
                lod_active,
                &mut scratch.y_line,
            );
        }
    }

    let last_price_marker = store.latest_point().map(|last| {
        let y_raw = transform.price_to_y(last.close);
        let y_clamped = y_raw.clamp(8.0, (rect.height - 8.0).max(8.0));
        let is_up = last.is_up();
        let line_color = theme.market_color(is_up);
        if y_raw >= 0.0 && y_raw <= rect.height {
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
            label: transform.format_price_label(last.close, price_decimals),
            is_up,
        }
    });

    PaneSceneOutput {
        pane: PaneId::Main,
        content,
        transform,
        y_ticks,
        last_price_marker,
        sub_value_badges: Vec::new(),
        rendered_bars,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_vol_pane_scene(
    store: &CandleStore,
    viewport: &ChartViewport,
    rect: &PaneSlotRect,
    plot_w: f32,
    vis_start: usize,
    vis_end: usize,
    lod_active: bool,
    theme: &Theme,
    lod_bars: &[LodBar],
) -> PaneSceneOutput {
    let mut content = ChartContent::new();
    let tr = if let Some((_, hi)) = viewport.y_manual_for(PaneId::Vol) {
        YTransform::new(
            PriceScaleMode::Linear,
            0.0,
            hi.max(1e-6),
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    } else {
        let max_vol = if lod_active {
            lod_bars
                .iter()
                .fold(0.0f64, |acc, b| acc.max(b.agg.volume))
                .max(1e-6)
        } else {
            store.range_max_volume(vis_start, vis_end).max(1e-6)
        };
        YTransform::new(
            PriceScaleMode::Linear,
            0.0,
            max_vol * 1.08,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    };

    let y_ticks = push_nice_grid_and_ticks(
        &mut content,
        &tr,
        PaneId::Vol,
        rect.height,
        plot_w,
        2,
        theme.palette.grid_line,
    );

    let base_y = tr.domain_to_y(0.0);
    let up_col = theme.market_color(true).with_opacity(0.45);
    let dn_col = theme.market_color(false).with_opacity(0.45);
    let rendered_bars;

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
        rendered_bars = bars.len();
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
        rendered_bars = bars.len();
        content.push_bars(bars);
    }

    let mut candidates = Vec::with_capacity(1);
    if let Some(last) = store.latest_point()
        && last.volume.is_finite()
    {
        let bg = theme.market_color(last.is_up());
        candidates.push(SubplotBadgeCandidate {
            y_raw: tr.domain_to_y(last.volume),
            label: tr.format_pane_value(PaneId::Vol, last.volume, 2),
            bg,
            fg: contrast_fg_for_bg(bg),
        });
    }
    let sub_value_badges = resolve_subplot_badges(&candidates, rect.height);

    PaneSceneOutput {
        pane: PaneId::Vol,
        content,
        transform: tr,
        y_ticks,
        last_price_marker: None,
        sub_value_badges,
        rendered_bars,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_macd_pane_scene(
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
    viewport: &ChartViewport,
    rect: &PaneSlotRect,
    len: usize,
    plot_w: f32,
    vis_start: usize,
    vis_end: usize,
    lod_active: bool,
    price_decimals: usize,
    theme: &Theme,
    scratch_y: &mut Vec<f32>,
) -> PaneSceneOutput {
    let mut content = ChartContent::new();
    let Some(macd) = &indicators.macd else {
        let tr = YTransform::new(
            PriceScaleMode::Linear,
            -1.0,
            1.0,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        );
        return PaneSceneOutput {
            pane: PaneId::Macd,
            content,
            transform: tr,
            y_ticks: Vec::new(),
            last_price_marker: None,
            sub_value_badges: Vec::new(),
            rendered_bars: 0,
        };
    };

    let tr = if let Some((lo, hi)) = viewport.y_manual_for(PaneId::Macd) {
        YTransform::new(
            PriceScaleMode::Linear,
            lo,
            hi,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    } else {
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
        YTransform::new(
            PriceScaleMode::Linear,
            -lim,
            lim,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    };

    let y_ticks = push_nice_grid_and_ticks(
        &mut content,
        &tr,
        PaneId::Macd,
        rect.height,
        plot_w,
        price_decimals,
        theme.palette.grid_line,
    );

    let zero_y = tr.domain_to_y(0.0);
    if zero_y >= -2.0 && zero_y <= rect.height + 2.0 {
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(0.0), px(zero_y)),
                LogicalPoint::new(px(plot_w), px(zero_y)),
            ],
            px(1.0),
            theme.palette.divider,
        ));
    }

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
    let rendered_bars = bars.len();
    content.push_bars(bars);

    if config.indicator.macd.dif {
        push_sub_line_series(
            &mut content,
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
            &mut content,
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

    let mut candidates = Vec::with_capacity(3);
    if let Some(last_idx) = len.checked_sub(1) {
        if config.indicator.macd.dif
            && let Some(&v) = macd.dif.get(last_idx)
            && v.is_finite()
        {
            let bg = indicator_color(theme, 0);
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Macd, v, price_decimals),
                bg,
                fg: contrast_fg_for_bg(bg),
            });
        }
        if config.indicator.macd.dea
            && let Some(&v) = macd.dea.get(last_idx)
            && v.is_finite()
        {
            let bg = indicator_color(theme, 1);
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Macd, v, price_decimals),
                bg,
                fg: contrast_fg_for_bg(bg),
            });
        }
        if let Some(&v) = macd.hist.get(last_idx)
            && v.is_finite()
        {
            let bg = theme.market_color(v >= 0.0);
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Macd, v, price_decimals),
                bg,
                fg: contrast_fg_for_bg(bg),
            });
        }
    }
    let sub_value_badges = resolve_subplot_badges(&candidates, rect.height);

    PaneSceneOutput {
        pane: PaneId::Macd,
        content,
        transform: tr,
        y_ticks,
        last_price_marker: None,
        sub_value_badges,
        rendered_bars,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_rsi_pane_scene(
    indicators: &IndicatorEngine,
    viewport: &ChartViewport,
    rect: &PaneSlotRect,
    len: usize,
    plot_w: f32,
    vis_start: usize,
    vis_end: usize,
    lod_active: bool,
    theme: &Theme,
    scratch_y: &mut Vec<f32>,
) -> PaneSceneOutput {
    let mut content = ChartContent::new();
    let tr = if let Some((lo, hi)) = viewport.y_manual_for(PaneId::Rsi) {
        YTransform::new(
            PriceScaleMode::Linear,
            lo,
            hi,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    } else {
        YTransform::new(
            PriceScaleMode::Linear,
            0.0,
            100.0,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    };

    let y_ticks = push_nice_grid_and_ticks(
        &mut content,
        &tr,
        PaneId::Rsi,
        rect.height,
        plot_w,
        2,
        theme.palette.grid_line,
    );

    for level in [30.0, 70.0] {
        let y = tr.domain_to_y(level);
        if y >= -2.0 && y <= rect.height + 2.0 {
            content.push_polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(0.0), px(y)),
                        LogicalPoint::new(px(plot_w), px(y)),
                    ],
                    px(1.0),
                    theme.palette.divider,
                )
                .with_dash(3.0, 3.0),
            );
        }
    }

    let mut candidates = Vec::with_capacity(indicators.rsi.len());
    let last_idx = len.checked_sub(1);
    for series in &indicators.rsi {
        let color = indicator_color(theme, series.color_index);
        push_sub_line_series(
            &mut content,
            &series.values,
            vis_start,
            vis_end,
            len,
            plot_w,
            viewport,
            &tr,
            color,
            lod_active,
            scratch_y,
        );
        if let Some(li) = last_idx
            && let Some(&v) = series.values.get(li)
            && v.is_finite()
        {
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Rsi, v, 2),
                bg: color,
                fg: contrast_fg_for_bg(color),
            });
        }
    }
    let sub_value_badges = resolve_subplot_badges(&candidates, rect.height);

    PaneSceneOutput {
        pane: PaneId::Rsi,
        content,
        transform: tr,
        y_ticks,
        last_price_marker: None,
        sub_value_badges,
        rendered_bars: 0,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_kdj_pane_scene(
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
    viewport: &ChartViewport,
    rect: &PaneSlotRect,
    len: usize,
    plot_w: f32,
    vis_start: usize,
    vis_end: usize,
    lod_active: bool,
    theme: &Theme,
    scratch_y: &mut Vec<f32>,
) -> PaneSceneOutput {
    let mut content = ChartContent::new();
    let Some(kdj) = &indicators.kdj else {
        let tr = YTransform::new(
            PriceScaleMode::Linear,
            0.0,
            100.0,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        );
        return PaneSceneOutput {
            pane: PaneId::Kdj,
            content,
            transform: tr,
            y_ticks: Vec::new(),
            last_price_marker: None,
            sub_value_badges: Vec::new(),
            rendered_bars: 0,
        };
    };

    let tr = if let Some((lo, hi)) = viewport.y_manual_for(PaneId::Kdj) {
        YTransform::new(
            PriceScaleMode::Linear,
            lo,
            hi,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    } else {
        let mut lo = 0.0f64;
        let mut hi = 100.0f64;
        if config.indicator.kdj.j
            && let Some((jlo, jhi)) = simd_kernels::min_max_f64(&kdj.j[vis_start..vis_end])
        {
            lo = lo.min(jlo);
            hi = hi.max(jhi);
        }
        YTransform::new(
            PriceScaleMode::Linear,
            lo,
            hi,
            1.0,
            rect.draw_top,
            rect.draw_height,
            true,
        )
    };

    let y_ticks = push_nice_grid_and_ticks(
        &mut content,
        &tr,
        PaneId::Kdj,
        rect.height,
        plot_w,
        2,
        theme.palette.grid_line,
    );

    for level in [20.0, 80.0] {
        let y = tr.domain_to_y(level);
        if y >= -2.0 && y <= rect.height + 2.0 {
            content.push_polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(0.0), px(y)),
                        LogicalPoint::new(px(plot_w), px(y)),
                    ],
                    px(1.0),
                    theme.palette.divider,
                )
                .with_dash(3.0, 3.0),
            );
        }
    }

    let mut candidates = Vec::with_capacity(3);
    let last_idx = len.checked_sub(1);
    if config.indicator.kdj.k {
        let color = indicator_color(theme, 0);
        push_sub_line_series(
            &mut content,
            &kdj.k,
            vis_start,
            vis_end,
            len,
            plot_w,
            viewport,
            &tr,
            color,
            lod_active,
            scratch_y,
        );
        if let Some(li) = last_idx
            && let Some(&v) = kdj.k.get(li)
            && v.is_finite()
        {
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Kdj, v, 2),
                bg: color,
                fg: contrast_fg_for_bg(color),
            });
        }
    }
    if config.indicator.kdj.d {
        let color = indicator_color(theme, 1);
        push_sub_line_series(
            &mut content,
            &kdj.d,
            vis_start,
            vis_end,
            len,
            plot_w,
            viewport,
            &tr,
            color,
            lod_active,
            scratch_y,
        );
        if let Some(li) = last_idx
            && let Some(&v) = kdj.d.get(li)
            && v.is_finite()
        {
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Kdj, v, 2),
                bg: color,
                fg: contrast_fg_for_bg(color),
            });
        }
    }
    if config.indicator.kdj.j {
        let color = indicator_color(theme, 2);
        push_sub_line_series(
            &mut content,
            &kdj.j,
            vis_start,
            vis_end,
            len,
            plot_w,
            viewport,
            &tr,
            color,
            lod_active,
            scratch_y,
        );
        if let Some(li) = last_idx
            && let Some(&v) = kdj.j.get(li)
            && v.is_finite()
        {
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Kdj, v, 2),
                bg: color,
                fg: contrast_fg_for_bg(color),
            });
        }
    }
    let sub_value_badges = resolve_subplot_badges(&candidates, rect.height);

    PaneSceneOutput {
        pane: PaneId::Kdj,
        content,
        transform: tr,
        y_ticks,
        last_price_marker: None,
        sub_value_badges,
        rendered_bars: 0,
    }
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
