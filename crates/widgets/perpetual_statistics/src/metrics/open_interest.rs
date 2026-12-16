use smol_str::{SmolStr, format_smolstr};
use ui::{
    chart::{BarInstance, ChartContent, ColoredMesh, DiscInstance, PolylineLayer},
    finance::plot_frame::{PlotRect, compute_nice_scale, push_horizontal_grid},
    math::{LogicalPoint, px},
};

use super::{
    BaseSceneInput, BuiltBaseScene, HoverEvalInput, HoverFrameData, HudSnapshot, HudToken,
    MetricAux, SceneScratch, YAxisGeometry, compute_padded_scale, compute_x_ticks,
    push_horizontal_line, push_price_overlay_layer, scale_ticks, unit_text, value_to_y_band,
    y_to_value_band,
};
use crate::{
    config::OpenInterestUnit,
    model::{
        OpenInterestStore, format_axis_time, format_compact, format_full_time, format_price_f64,
        format_price_value, format_quantity_value, format_signed_compact, format_signed_percent,
    },
    viewport::{StatsXProjection, VisibleRange},
};

pub const fn effective_unit(requested: OpenInterestUnit, has_notional: bool) -> OpenInterestUnit {
    if has_notional {
        requested
    } else {
        OpenInterestUnit::Coin
    }
}

fn sub_bands(plot: PlotRect) -> (f32, f32, f32, f32) {
    let main_top = plot.y;
    let main_bottom = (plot.y + plot.height * 0.72).max(main_top + 4.0);
    let delta_top = plot.y + plot.height * 0.78;
    let delta_bottom = (plot.y + plot.height - 2.0).max(delta_top + 2.0);
    (main_top, main_bottom, delta_top, delta_bottom)
}

pub fn build_scene(
    oi: &OpenInterestStore,
    requested_unit: OpenInterestUnit,
    input: &BaseSceneInput<'_>,
    plot: PlotRect,
    proj: StatsXProjection,
    visible: VisibleRange,
    scratch: &mut SceneScratch,
) -> BuiltBaseScene {
    let unit = effective_unit(requested_unit, oi.has_notional);
    let (main_vals, delta_vals): (&[f64], &[f64]) = match unit {
        OpenInterestUnit::Coin => (&oi.qty_f64, &oi.qty_delta_f64),
        OpenInterestUnit::Usd => (&oi.notional_f64, &oi.notional_delta_f64),
    };

    let start = visible.start.min(main_vals.len());
    let end = visible.end.clamp(start, main_vals.len());
    let (main_top, main_bottom, delta_top, delta_bottom) = sub_bands(plot);

    let mut min_oi = f64::INFINITY;
    let mut max_oi = f64::NEG_INFINITY;
    let mut valid_count = 0usize;
    let mut first_oi = None;
    let mut last_oi = None;
    let mut raw_max_abs = 0.0f64;

    for (offset, &v) in main_vals[start..end].iter().enumerate() {
        let i = start + offset;
        if v.is_finite() {
            min_oi = min_oi.min(v);
            max_oi = max_oi.max(v);
            valid_count += 1;
            if first_oi.is_none() {
                first_oi = Some(v);
            }
            last_oi = Some(v);
        }
        let d = delta_vals[i];
        if d.is_finite() {
            raw_max_abs = raw_max_abs.max(d.abs());
        }
    }

    let right_scale = if valid_count > 0 {
        compute_padded_scale(min_oi, max_oi, true, 5)
    } else {
        compute_nice_scale(0.0, 1.0, 5)
    };
    let delta_max_abs = if raw_max_abs > 0.0 && raw_max_abs.is_finite() {
        raw_max_abs.max(1e-6)
    } else {
        1.0
    };
    let range_change_pct = match (first_oi, last_oi) {
        (Some(f), Some(l)) if f > 0.0 && l.is_finite() => Some(((l - f) / f) * 100.0),
        _ => None,
    };

    let theme = input.theme;
    let col_oi = theme.palette.chart_series[0];
    let glow = theme.palette.glow;
    let mut content = ChartContent::new();

    for &tick_val in &right_scale.ticks {
        scratch.grid_ys.push(value_to_y_band(
            tick_val,
            right_scale.min,
            right_scale.max,
            main_top,
            main_bottom,
        ));
    }
    push_horizontal_grid(
        &mut content,
        plot,
        &scratch.grid_ys,
        theme.palette.grid_line,
        true,
    );

    let draw_discs = proj.step_px >= 14.0;
    for (offset, &v) in main_vals[start..end].iter().enumerate() {
        let i = start + offset;
        if v.is_finite() {
            let pt = LogicalPoint::new(
                px(proj.index_to_x(i)),
                px(value_to_y_band(
                    v,
                    right_scale.min,
                    right_scale.max,
                    main_top,
                    main_bottom,
                )),
            );
            scratch.points_a.push(pt);
            if draw_discs {
                scratch.discs.push(DiscInstance::new(pt, 2.2, col_oi));
            }
        } else {
            flush_oi_segment(
                &mut content,
                &mut scratch.points_a,
                main_bottom,
                col_oi,
                glow.line_width,
                glow.line_alpha,
            );
        }
    }
    flush_oi_segment(
        &mut content,
        &mut scratch.points_a,
        main_bottom,
        col_oi,
        glow.line_width,
        glow.line_alpha,
    );
    if !scratch.discs.is_empty() {
        content.push_discs(scratch.discs.clone());
    }

    let zero_y = (delta_top + delta_bottom) * 0.5;
    push_horizontal_line(
        &mut content,
        plot.x,
        plot.x + plot.width,
        zero_y,
        theme.palette.divider,
        None,
    );

    let bar_w = (proj.step_px as f32 * 0.62).clamp(1.0, 18.0);
    for (offset, &d) in delta_vals[start..end].iter().enumerate() {
        let i = start + offset;
        if d.is_finite() {
            let x = proj.index_to_x(i);
            let top_y = value_to_y_band(d, -delta_max_abs, delta_max_abs, delta_top, delta_bottom);
            let color = theme.market_color(d >= 0.0).with_opacity(0.64);
            scratch
                .bars
                .push(BarInstance::volume_bar(x, bar_w, top_y, zero_y, color));
        }
    }
    if !scratch.bars.is_empty() {
        content.push_bars(scratch.bars.clone());
    }

    let price_tick = input.meta.map(|m| m.price_tick);
    let left_axis = if input.show_price_overlay {
        input.prices.and_then(|prices| {
            push_price_overlay_layer(
                &mut content,
                prices,
                &proj,
                visible,
                main_top,
                main_bottom,
                price_tick,
                theme,
                scratch,
            )
        })
    } else {
        None
    };
    let effective_show_price = left_axis.is_some();

    let right_ticks = scale_ticks(&right_scale, main_top, main_bottom, format_compact);
    let right_axis = YAxisGeometry {
        scale: right_scale.clone(),
        ticks: right_ticks,
        accent_color: col_oi,
    };

    let latest_right_badge = main_vals
        .iter()
        .rev()
        .copied()
        .find(|v| v.is_finite())
        .map(|val| {
            let y = value_to_y_band(val, right_scale.min, right_scale.max, main_top, main_bottom);
            (y, format_compact(val, right_scale.step), col_oi)
        });

    let rest_idx = end.saturating_sub(1);
    let rest_hud = build_hud(
        oi,
        unit,
        rest_idx,
        range_change_pct,
        effective_show_price,
        input.prices,
        input.meta,
        input.time_zone,
        false,
        theme,
        input.lang,
    );

    let x_ticks = compute_x_ticks(&oi.timestamps, &proj, visible, input.time_zone);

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
        aux: MetricAux::OpenInterest {
            unit,
            delta_max_abs,
            range_change_pct,
        },
    }
}

fn flush_oi_segment(
    content: &mut ChartContent,
    pts: &mut Vec<LogicalPoint>,
    base_y: f32,
    color: ui::color::Color,
    glow_width: f32,
    glow_alpha: f32,
) {
    if pts.len() >= 2 {
        content.push_mesh(ColoredMesh::area_strip(
            pts,
            base_y,
            color.with_opacity(0.14),
            color.with_opacity(0.0),
        ));
        content.push_polyline(
            PolylineLayer::new(pts.clone(), px(2.0), color).with_glow(glow_width, glow_alpha),
        );
    } else if pts.len() == 1 {
        content.push_discs(vec![DiscInstance::new(pts[0], 2.2, color)]);
    }
    pts.clear();
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_hover(
    oi: &OpenInterestStore,
    unit: OpenInterestUnit,
    delta_max_abs: f64,
    range_change_pct: Option<f64>,
    hovered_index: usize,
    snapped_x: f32,
    crosshair_y: f32,
    input: &HoverEvalInput<'_>,
) -> HoverFrameData {
    let base = input.base;
    let theme = input.theme;
    let glow = theme.palette.glow;
    let col_oi = theme.palette.chart_series[0];
    let (main_top, main_bottom, delta_top, delta_bottom) = sub_bands(base.plot);

    let main_vals: &[f64] = match unit {
        OpenInterestUnit::Coin => &oi.qty_f64,
        OpenInterestUnit::Usd => &oi.notional_f64,
    };

    let mut hover_content = ChartContent::new();
    let mut beacons = Vec::with_capacity(2);
    if let Some(&val) = main_vals.get(hovered_index)
        && val.is_finite()
    {
        let y = value_to_y_band(
            val,
            base.right_axis.scale.min,
            base.right_axis.scale.max,
            main_top,
            main_bottom,
        );
        beacons.push(
            DiscInstance::new(LogicalPoint::new(px(snapped_x), px(y)), 4.0, col_oi)
                .with_glow(glow.beacon_width, glow.beacon_alpha),
        );
    }

    let price_tick = input.meta.map(|m| m.price_tick);
    let left_pill = base.left_axis.as_ref().map(|left| {
        if let Some(price) = input.prices.and_then(|p| p.price_at(hovered_index)) {
            let py = value_to_y_band(price, left.scale.min, left.scale.max, main_top, main_bottom);
            beacons.push(
                DiscInstance::new(
                    LogicalPoint::new(px(snapped_x), px(py)),
                    4.0,
                    left.accent_color,
                )
                .with_glow(glow.beacon_width, glow.beacon_alpha),
            );
        }
        let clamped_y = crosshair_y.clamp(main_top, main_bottom);
        let p_val = y_to_value_band(
            clamped_y,
            left.scale.min,
            left.scale.max,
            main_top,
            main_bottom,
        );
        (
            crosshair_y,
            format_price_f64(p_val, price_tick),
            left.accent_color,
        )
    });

    if !beacons.is_empty() {
        hover_content.push_discs(beacons);
    }

    let right_pill = if crosshair_y >= delta_top {
        let d_val = y_to_value_band(
            crosshair_y,
            -delta_max_abs,
            delta_max_abs,
            delta_top,
            delta_bottom,
        );
        (
            crosshair_y,
            format_signed_compact(d_val),
            theme.market_color(d_val >= 0.0),
        )
    } else {
        let clamped_y = crosshair_y.clamp(main_top, main_bottom);
        let oi_val = y_to_value_band(
            clamped_y,
            base.right_axis.scale.min,
            base.right_axis.scale.max,
            main_top,
            main_bottom,
        );
        (
            crosshair_y,
            format_compact(oi_val, base.right_axis.scale.step),
            col_oi,
        )
    };

    let x_pill = (
        snapped_x,
        format_axis_time(oi.timestamps[hovered_index], input.time_zone),
    );
    let hud = build_hud(
        oi,
        unit,
        hovered_index,
        range_change_pct,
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
    oi: &OpenInterestStore,
    unit: OpenInterestUnit,
    idx: usize,
    range_change_pct: Option<f64>,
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
            oi.timestamps.get(idx).map_or_else(
                || SmolStr::new_static("--"),
                |&ts| format_full_time(ts, time_zone),
            )
        } else {
            SmolStr::new_static("")
        },
        ..Default::default()
    };

    let Some(pt) = oi.points.get(idx) else {
        return hud;
    };

    let (base_unit, _) = unit_text(meta, lang);
    let qty_tick = meta.map(|m| m.qty_step);
    let price_tick = meta.map(|m| m.price_tick);
    let col_oi = theme.palette.chart_series[0];

    let coin_label = if base_unit.is_empty() {
        lang.text("widget.perpetual_statistics.amount")
    } else {
        base_unit
    };
    hud.push(HudToken {
        swatch: Some(col_oi),
        label: coin_label,
        value: format_quantity_value(pt.quantity, qty_tick),
        color: theme.palette.text_primary,
    });

    if oi.has_notional {
        let usd_val = pt.notional.map_or_else(
            || SmolStr::new_static("--"),
            |n| format_price_value(n, price_tick),
        );
        hud.push(HudToken {
            swatch: None,
            label: lang.text("widget.perpetual_statistics.unit_usd"),
            value: usd_val,
            color: theme.palette.text_primary,
        });
    }

    let (delta_val, prev_val) = match unit {
        OpenInterestUnit::Coin => (
            oi.qty_delta_f64[idx],
            if idx > 0 {
                oi.qty_f64[idx - 1]
            } else {
                f64::NAN
            },
        ),
        OpenInterestUnit::Usd => (
            oi.notional_delta_f64[idx],
            if idx > 0 {
                oi.notional_f64[idx - 1]
            } else {
                f64::NAN
            },
        ),
    };
    let (delta_str, delta_color) = if delta_val.is_finite() {
        let text = if idx > 0 && prev_val.is_finite() && prev_val > 0.0 {
            let pct = (delta_val / prev_val) * 100.0;
            format_smolstr!(
                "{} ({})",
                format_signed_compact(delta_val),
                format_signed_percent(pct)
            )
        } else {
            format_signed_compact(delta_val)
        };
        (text, theme.market_color(delta_val >= 0.0))
    } else {
        (SmolStr::new_static("--"), theme.palette.text_muted)
    };
    hud.push(HudToken {
        swatch: None,
        label: lang.text("widget.perpetual_statistics.oi_delta"),
        value: delta_str,
        color: delta_color,
    });

    let (range_str, range_color) = match range_change_pct {
        Some(pct) => (format_signed_percent(pct), theme.market_color(pct >= 0.0)),
        None => (SmolStr::new_static("--"), theme.palette.text_muted),
    };
    hud.push(HudToken {
        swatch: None,
        label: lang.text("widget.perpetual_statistics.range_change"),
        value: range_str,
        color: range_color,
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
