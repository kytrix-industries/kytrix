use smol_str::SmolStr;
use ui::{
    chart::{BarInstance, ChartContent, DiscInstance, PolylineLayer},
    finance::plot_frame::{PlotRect, compute_nice_scale, push_horizontal_grid},
    math::{LogicalPoint, px},
};

use super::{
    BaseSceneInput, BuiltBaseScene, HoverEvalInput, HoverFrameData, HudSnapshot, HudToken,
    MetricAux, SceneScratch, YAxisGeometry, compute_padded_scale, compute_x_ticks,
    has_finite_visible_prices, push_horizontal_line, push_price_overlay_layer, scale_ticks,
    value_to_y_band, y_to_value_band,
};
use crate::{
    config::TakerVolumeViewMode,
    model::{
        TakerVolumeStore, format_axis_time, format_compact, format_full_time, format_price_f64,
        format_quantity_value, format_ratio, format_share, format_signed_compact,
    },
    viewport::{StatsXProjection, VisibleRange},
};

fn side_by_side_geometry(step_px: f64) -> (f32, f32) {
    let step = step_px as f32;
    let pair_gap = (step * 0.08).clamp(0.5, 3.0);
    let single_w = ((step * 0.74 - pair_gap) * 0.5).clamp(1.0, 14.0);
    let half_offset = (single_w + pair_gap) * 0.5;
    (single_w, half_offset)
}

pub fn build_scene(
    tv: &TakerVolumeStore,
    mode: TakerVolumeViewMode,
    input: &BaseSceneInput<'_>,
    plot: PlotRect,
    proj: StatsXProjection,
    visible: VisibleRange,
    scratch: &mut SceneScratch,
) -> BuiltBaseScene {
    let start = visible.start.min(tv.timestamps.len());
    let end = visible.end.clamp(start, tv.timestamps.len());
    let plot_bottom = plot.y + plot.height;
    let theme = input.theme;
    let col_buy = theme.market_color(true);
    let col_sell = theme.market_color(false);
    let col_cvd = theme.palette.chart_series[0];
    let glow = theme.palette.glow;
    let price_tick = input.meta.map(|m| m.price_tick);

    let mut content = ChartContent::new();
    let (left_axis, right_axis, latest_right_badge, delta_max_abs) = match mode {
        TakerVolumeViewMode::Volume => {
            let mut max_vol = 0.0f64;
            for i in start..end {
                let b = tv.buy_f64[i];
                let s = tv.sell_f64[i];
                if b.is_finite() {
                    max_vol = max_vol.max(b);
                }
                if s.is_finite() {
                    max_vol = max_vol.max(s);
                }
            }
            let vol_scale = compute_nice_scale(0.0, if max_vol > 0.0 { max_vol } else { 1.0 }, 5);

            for &tick_val in &vol_scale.ticks {
                scratch.grid_ys.push(value_to_y_band(
                    tick_val,
                    0.0,
                    vol_scale.max,
                    plot.y,
                    plot_bottom,
                ));
            }
            push_horizontal_grid(
                &mut content,
                plot,
                &scratch.grid_ys,
                theme.palette.grid_line,
                true,
            );

            let (single_w, half_offset) = side_by_side_geometry(proj.step_px);
            for i in start..end {
                let cx = proj.index_to_x(i);
                let buy_y = value_to_y_band(tv.buy_f64[i], 0.0, vol_scale.max, plot.y, plot_bottom);
                let sell_y =
                    value_to_y_band(tv.sell_f64[i], 0.0, vol_scale.max, plot.y, plot_bottom);
                scratch.bars.push(BarInstance::volume_bar(
                    cx - half_offset,
                    single_w,
                    buy_y,
                    plot_bottom,
                    col_buy.with_opacity(0.80),
                ));
                scratch.bars.push(BarInstance::volume_bar(
                    cx + half_offset,
                    single_w,
                    sell_y,
                    plot_bottom,
                    col_sell.with_opacity(0.80),
                ));
            }
            if !scratch.bars.is_empty() {
                content.push_bars(scratch.bars.clone());
            }

            let left_axis = if input.show_price_overlay {
                input.prices.and_then(|prices| {
                    push_price_overlay_layer(
                        &mut content,
                        prices,
                        &proj,
                        visible,
                        plot.y,
                        plot_bottom,
                        price_tick,
                        theme,
                        scratch,
                    )
                })
            } else {
                None
            };

            let ticks = scale_ticks(&vol_scale, plot.y, plot_bottom, format_compact);
            let badge = tv
                .buy_f64
                .last()
                .copied()
                .filter(|v| v.is_finite())
                .map(|v| {
                    let y = value_to_y_band(v, 0.0, vol_scale.max, plot.y, plot_bottom);
                    (y, format_compact(v, vol_scale.step), col_buy)
                });

            (
                left_axis,
                YAxisGeometry {
                    scale: vol_scale,
                    ticks,
                    accent_color: theme.palette.text_secondary,
                },
                badge,
                1.0,
            )
        }
        TakerVolumeViewMode::DeltaCvd => {
            let mut min_cvd = f64::INFINITY;
            let mut max_cvd = f64::NEG_INFINITY;
            let mut raw_max_abs = 0.0f64;
            for i in start..end {
                let cvd = tv.cvd_anchored(start, i);
                if cvd.is_finite() {
                    min_cvd = min_cvd.min(cvd);
                    max_cvd = max_cvd.max(cvd);
                }
                let d = tv.net_delta_f64[i];
                if d.is_finite() {
                    raw_max_abs = raw_max_abs.max(d.abs());
                }
            }
            let cvd_scale = if min_cvd.is_finite() && max_cvd.is_finite() {
                compute_padded_scale(min_cvd, max_cvd, false, 5)
            } else {
                compute_nice_scale(-1.0, 1.0, 5)
            };
            let max_abs = if raw_max_abs.is_finite() {
                raw_max_abs.max(1.0)
            } else {
                1.0
            };

            for &tick_val in &cvd_scale.ticks {
                scratch.grid_ys.push(value_to_y_band(
                    tick_val,
                    cvd_scale.min,
                    cvd_scale.max,
                    plot.y,
                    plot_bottom,
                ));
            }
            push_horizontal_grid(
                &mut content,
                plot,
                &scratch.grid_ys,
                theme.palette.grid_line,
                true,
            );

            let has_price =
                input.show_price_overlay && has_finite_visible_prices(input.prices, visible);
            let (left_axis, eff_delta_max) = if has_price {
                let d_top = plot.y + plot.height * 0.5;
                let d_bot = plot_bottom;
                let zero_y = (d_top + d_bot) * 0.5;
                push_horizontal_line(
                    &mut content,
                    plot.x,
                    plot.x + plot.width,
                    zero_y,
                    theme.palette.divider,
                    None,
                );
                let bar_w = (proj.step_px as f32 * 0.62).clamp(1.0, 18.0);
                for i in start..end {
                    let d = tv.net_delta_f64[i];
                    if d.is_finite() {
                        let x = proj.index_to_x(i);
                        let top_y = value_to_y_band(d, -max_abs, max_abs, d_top, d_bot);
                        scratch.bars.push(BarInstance::volume_bar(
                            x,
                            bar_w,
                            top_y,
                            zero_y,
                            theme.market_color(d >= 0.0).with_opacity(0.34),
                        ));
                    }
                }
                if !scratch.bars.is_empty() {
                    content.push_bars(scratch.bars.clone());
                }
                let price_axis = input.prices.and_then(|prices| {
                    push_price_overlay_layer(
                        &mut content,
                        prices,
                        &proj,
                        visible,
                        plot.y,
                        plot_bottom,
                        price_tick,
                        theme,
                        scratch,
                    )
                });
                (price_axis, max_abs)
            } else {
                let d_scale = compute_nice_scale(-max_abs, max_abs, 5);
                let zero_y = value_to_y_band(0.0, d_scale.min, d_scale.max, plot.y, plot_bottom);
                push_horizontal_line(
                    &mut content,
                    plot.x,
                    plot.x + plot.width,
                    zero_y,
                    theme.palette.divider,
                    None,
                );
                let bar_w = (proj.step_px as f32 * 0.62).clamp(1.0, 18.0);
                for i in start..end {
                    let d = tv.net_delta_f64[i];
                    if d.is_finite() {
                        let x = proj.index_to_x(i);
                        let top_y =
                            value_to_y_band(d, d_scale.min, d_scale.max, plot.y, plot_bottom);
                        scratch.bars.push(BarInstance::volume_bar(
                            x,
                            bar_w,
                            top_y,
                            zero_y,
                            theme.market_color(d >= 0.0).with_opacity(0.56),
                        ));
                    }
                }
                if !scratch.bars.is_empty() {
                    content.push_bars(scratch.bars.clone());
                }
                let d_ticks = scale_ticks(&d_scale, plot.y, plot_bottom, |v, _| {
                    format_signed_compact(v)
                });
                let sym_abs = d_scale.max.abs().max(d_scale.min.abs()).max(1.0);
                let left = YAxisGeometry {
                    scale: d_scale,
                    ticks: d_ticks,
                    accent_color: theme.palette.text_secondary,
                };
                (Some(left), sym_abs)
            };

            let draw_discs = proj.step_px >= 14.0;
            for i in start..end {
                let cvd = tv.cvd_anchored(start, i);
                if cvd.is_finite() {
                    let pt = LogicalPoint::new(
                        px(proj.index_to_x(i)),
                        px(value_to_y_band(
                            cvd,
                            cvd_scale.min,
                            cvd_scale.max,
                            plot.y,
                            plot_bottom,
                        )),
                    );
                    scratch.points_a.push(pt);
                    if draw_discs {
                        scratch.discs.push(DiscInstance::new(pt, 2.2, col_cvd));
                    }
                }
            }
            if scratch.points_a.len() >= 2 {
                content.push_polyline(
                    PolylineLayer::new(scratch.points_a.clone(), px(2.0), col_cvd)
                        .with_glow(glow.line_width, glow.line_alpha),
                );
            } else if scratch.points_a.len() == 1 && !draw_discs {
                content.push_discs(vec![DiscInstance::new(scratch.points_a[0], 2.2, col_cvd)]);
            }
            if !scratch.discs.is_empty() {
                content.push_discs(scratch.discs.clone());
            }

            let ticks = scale_ticks(&cvd_scale, plot.y, plot_bottom, |v, _| {
                format_signed_compact(v)
            });
            let last_cvd = (end > start).then(|| tv.cvd_anchored(start, end - 1));
            let badge = last_cvd.filter(|v| v.is_finite()).map(|v| {
                let y = value_to_y_band(v, cvd_scale.min, cvd_scale.max, plot.y, plot_bottom);
                (y, format_signed_compact(v), col_cvd)
            });

            (
                left_axis,
                YAxisGeometry {
                    scale: cvd_scale,
                    ticks,
                    accent_color: col_cvd,
                },
                badge,
                eff_delta_max,
            )
        }
    };

    let effective_show_price =
        input.show_price_overlay && has_finite_visible_prices(input.prices, visible);
    let rest_idx = end.saturating_sub(1);
    let rest_hud = build_hud(
        tv,
        mode,
        visible,
        rest_idx,
        effective_show_price,
        input.prices,
        input.meta,
        input.time_zone,
        false,
        theme,
        input.lang,
    );
    let x_ticks = compute_x_ticks(&tv.timestamps, &proj, visible, input.time_zone);

    BuiltBaseScene {
        content,
        left_axis,
        right_axis,
        x_ticks,
        latest_right_badge,
        rest_hud,
        proj,
        visible,
        plot,
        effective_show_price,
        aux: MetricAux::TakerVolume {
            mode,
            delta_max_abs,
        },
    }
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_hover(
    tv: &TakerVolumeStore,
    mode: TakerVolumeViewMode,
    hovered_index: usize,
    snapped_x: f32,
    crosshair_y: f32,
    input: &HoverEvalInput<'_>,
) -> HoverFrameData {
    let base = input.base;
    let theme = input.theme;
    let glow = theme.palette.glow;
    let col_buy = theme.market_color(true);
    let col_sell = theme.market_color(false);
    let col_cvd = theme.palette.chart_series[0];
    let plot_bottom = base.plot.y + base.plot.height;
    let price_tick = input.meta.map(|m| m.price_tick);

    let mut hover_content = ChartContent::new();
    let mut beacons = Vec::with_capacity(3);

    match mode {
        TakerVolumeViewMode::Volume => {
            let (single_w, half_offset) = side_by_side_geometry(base.proj.step_px);
            let _ = single_w;
            if let Some(&buy) = tv.buy_f64.get(hovered_index)
                && buy.is_finite()
            {
                let by = value_to_y_band(
                    buy,
                    base.right_axis.scale.min,
                    base.right_axis.scale.max,
                    base.plot.y,
                    plot_bottom,
                );
                beacons.push(
                    DiscInstance::new(
                        LogicalPoint::new(px(snapped_x - half_offset), px(by)),
                        3.5,
                        col_buy,
                    )
                    .with_glow(glow.beacon_width, glow.beacon_alpha),
                );
            }
            if let Some(&sell) = tv.sell_f64.get(hovered_index)
                && sell.is_finite()
            {
                let sy = value_to_y_band(
                    sell,
                    base.right_axis.scale.min,
                    base.right_axis.scale.max,
                    base.plot.y,
                    plot_bottom,
                );
                beacons.push(
                    DiscInstance::new(
                        LogicalPoint::new(px(snapped_x + half_offset), px(sy)),
                        3.5,
                        col_sell,
                    )
                    .with_glow(glow.beacon_width, glow.beacon_alpha),
                );
            }
        }
        TakerVolumeViewMode::DeltaCvd => {
            let cvd = tv.cvd_anchored(base.visible.start, hovered_index);
            if cvd.is_finite() {
                let cy = value_to_y_band(
                    cvd,
                    base.right_axis.scale.min,
                    base.right_axis.scale.max,
                    base.plot.y,
                    plot_bottom,
                );
                beacons.push(
                    DiscInstance::new(LogicalPoint::new(px(snapped_x), px(cy)), 4.0, col_cvd)
                        .with_glow(glow.beacon_width, glow.beacon_alpha),
                );
            }
        }
    }

    let left_pill = base.left_axis.as_ref().map(|left| {
        if base.effective_show_price {
            if let Some(price) = input.prices.and_then(|p| p.price_at(hovered_index)) {
                let py = value_to_y_band(
                    price,
                    left.scale.min,
                    left.scale.max,
                    base.plot.y,
                    plot_bottom,
                );
                beacons.push(
                    DiscInstance::new(
                        LogicalPoint::new(px(snapped_x), px(py)),
                        4.0,
                        left.accent_color,
                    )
                    .with_glow(glow.beacon_width, glow.beacon_alpha),
                );
            }
            let p_val = y_to_value_band(
                crosshair_y,
                left.scale.min,
                left.scale.max,
                base.plot.y,
                plot_bottom,
            );
            (
                crosshair_y,
                format_price_f64(p_val, price_tick),
                left.accent_color,
            )
        } else {
            let d_val = y_to_value_band(
                crosshair_y,
                left.scale.min,
                left.scale.max,
                base.plot.y,
                plot_bottom,
            );
            (
                crosshair_y,
                format_signed_compact(d_val),
                theme.market_color(d_val >= 0.0),
            )
        }
    });

    if !beacons.is_empty() {
        hover_content.push_discs(beacons);
    }

    let right_val = y_to_value_band(
        crosshair_y,
        base.right_axis.scale.min,
        base.right_axis.scale.max,
        base.plot.y,
        plot_bottom,
    );
    let right_pill = match mode {
        TakerVolumeViewMode::Volume => (
            crosshair_y,
            format_compact(right_val, base.right_axis.scale.step),
            base.right_axis.accent_color,
        ),
        TakerVolumeViewMode::DeltaCvd => (crosshair_y, format_signed_compact(right_val), col_cvd),
    };

    let x_pill = (
        snapped_x,
        format_axis_time(tv.timestamps[hovered_index], input.time_zone),
    );
    let hud = build_hud(
        tv,
        mode,
        base.visible,
        hovered_index,
        base.effective_show_price,
        input.prices,
        input.meta,
        input.time_zone,
        true,
        theme,
        input.lang,
    );

    HoverFrameData {
        hovered_index,
        snapped_x,
        crosshair_y,
        hover_content,
        left_pill,
        right_pill,
        x_pill,
        hud,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_hud(
    tv: &TakerVolumeStore,
    mode: TakerVolumeViewMode,
    visible: VisibleRange,
    idx: usize,
    effective_show_price: bool,
    prices: Option<&crate::model::AlignedPriceSeries>,
    meta: Option<&crate::model::ListingMeta>,
    time_zone: time::UtcOffset,
    has_time: bool,
    theme: &ui::theme::Theme,
    lang: &widget::prelude::LanguageState,
) -> HudSnapshot {
    let mut hud = HudSnapshot {
        has_time,
        time_label: if has_time {
            tv.timestamps.get(idx).map_or_else(
                || SmolStr::new_static("--"),
                |&ts| format_full_time(ts, time_zone),
            )
        } else {
            SmolStr::new_static("")
        },
        ..Default::default()
    };

    let Some(pt) = tv.points.get(idx) else {
        return hud;
    };

    let qty_tick = meta.map(|m| m.qty_step);
    let price_tick = meta.map(|m| m.price_tick);
    let col_buy = theme.market_color(true);
    let col_sell = theme.market_color(false);
    let col_cvd = theme.palette.chart_series[0];

    hud.push(HudToken {
        swatch: Some(col_buy),
        label: lang.text("widget.perpetual_statistics.buy_volume"),
        value: format_quantity_value(pt.buy_volume, qty_tick),
        color: col_buy,
    });

    hud.push(HudToken {
        swatch: Some(col_sell),
        label: lang.text("widget.perpetual_statistics.sell_volume"),
        value: format_quantity_value(pt.sell_volume, qty_tick),
        color: col_sell,
    });

    let net = tv.net_delta_f64[idx];
    hud.push(HudToken {
        swatch: None,
        label: lang.text("widget.perpetual_statistics.net_delta"),
        value: format_signed_compact(net),
        color: if net.is_finite() {
            theme.market_color(net >= 0.0)
        } else {
            theme.palette.text_muted
        },
    });

    let cvd = tv.cvd_anchored(visible.start, idx);
    hud.push(HudToken {
        swatch: (mode == TakerVolumeViewMode::DeltaCvd).then_some(col_cvd),
        label: lang.text("widget.perpetual_statistics.cvd"),
        value: format_signed_compact(cvd),
        color: if cvd.is_finite() {
            theme.market_color(cvd >= 0.0)
        } else {
            theme.palette.text_muted
        },
    });

    let (vis_buy, vis_sell) = tv.visible_totals(visible.start, visible.end);
    let bs_ratio =
        (vis_sell > 0.0 && vis_buy.is_finite() && vis_sell.is_finite()).then(|| vis_buy / vis_sell);
    hud.push(HudToken {
        swatch: None,
        label: lang.text("widget.perpetual_statistics.buy_sell_ratio"),
        value: bs_ratio.map_or_else(|| SmolStr::new_static("--"), format_ratio),
        color: bs_ratio.map_or(theme.palette.text_muted, |r| theme.market_color(r >= 1.0)),
    });

    let total_vis = vis_buy + vis_sell;
    let buy_pct = (total_vis > 0.0 && vis_buy.is_finite() && vis_sell.is_finite())
        .then(|| vis_buy / total_vis);
    hud.push(HudToken {
        swatch: None,
        label: lang.text("widget.perpetual_statistics.buy_share"),
        value: buy_pct.map_or_else(|| SmolStr::new_static("--"), format_share),
        color: theme.palette.text_secondary,
    });

    if effective_show_price {
        let price_str = prices.and_then(|p| p.price_at(idx)).map_or_else(
            || SmolStr::new_static("--"),
            |v| format_price_f64(v, price_tick),
        );
        hud.push(HudToken {
            swatch: Some(theme.palette.chart_series[1]),
            label: lang.text("widget.perpetual_statistics.price_overlay"),
            value: price_str,
            color: theme.palette.text_primary,
        });
    }

    hud
}
