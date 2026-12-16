use smol_str::{SmolStr, format_smolstr};
use ui::{
    chart::{BarInstance, ChartContent, ColoredMesh, ColoredVertex, DiscInstance, PolylineLayer},
    color::Color,
    finance::plot_frame::{NiceScale, PlotRect, compute_nice_scale, push_horizontal_grid},
    math::{LogicalPoint, px},
};

use super::{
    AxisTick, BaseSceneInput, BuiltBaseScene, HoverEvalInput, HoverFrameData, HudSnapshot,
    HudToken, MetricAux, SceneScratch, YAxisGeometry, compute_x_ticks, push_horizontal_line,
    push_price_overlay_layer, scale_ticks, value_to_y_band, y_to_value_band,
};
use crate::{
    config::RatioViewMode,
    model::{
        LongShortRatioStore, format_axis_time, format_full_time, format_price_f64, format_ratio,
        format_share,
    },
    viewport::{StatsXProjection, VisibleRange},
};

pub fn build_equilibrium_split_mesh(
    points: &[LogicalPoint],
    eq_y: f32,
    up_color: Color,
    down_color: Color,
) -> ColoredMesh {
    if points.len() < 2 || !eq_y.is_finite() {
        return ColoredMesh::default();
    }

    let up_curve = up_color.with_opacity(0.22);
    let up_base = up_color.with_opacity(0.02);
    let dn_curve = down_color.with_opacity(0.22);
    let dn_base = down_color.with_opacity(0.02);

    let mut vertices = Vec::with_capacity(points.len() * 4);
    let mut indices = Vec::with_capacity(points.len() * 6);

    for pair in points.windows(2) {
        let p0 = pair[0];
        let p1 = pair[1];
        if !p0.is_finite() || !p1.is_finite() {
            continue;
        }
        let (x0, y0) = (p0.x.0, p0.y.0);
        let (x1, y1) = (p1.x.0, p1.y.0);
        let above0 = y0 <= eq_y;
        let above1 = y1 <= eq_y;

        if above0 == above1 {
            if (y0 - eq_y).abs() == 0.0 && (y1 - eq_y).abs() == 0.0 {
                continue;
            }
            let (curve_col, base_col) = if above0 {
                (up_curve, up_base)
            } else {
                (dn_curve, dn_base)
            };
            let base = vertices.len() as u32;
            vertices.push(ColoredVertex::new(x0, y0, curve_col));
            vertices.push(ColoredVertex::new(x0, eq_y, base_col));
            vertices.push(ColoredVertex::new(x1, y1, curve_col));
            vertices.push(ColoredVertex::new(x1, eq_y, base_col));
            indices.extend_from_slice(&[base, base + 1, base + 2, base + 2, base + 1, base + 3]);
        } else {
            let dy = y1 - y0;
            let x_cross = if dy.abs() > 1e-12 {
                x0 + ((eq_y - y0) / dy) * (x1 - x0)
            } else {
                x0
            };
            if above0 {
                if y0 < eq_y {
                    let b = vertices.len() as u32;
                    vertices.push(ColoredVertex::new(x0, y0, up_curve));
                    vertices.push(ColoredVertex::new(x0, eq_y, up_base));
                    vertices.push(ColoredVertex::new(x_cross, eq_y, up_base));
                    indices.extend_from_slice(&[b, b + 1, b + 2]);
                }
                if y1 > eq_y {
                    let b = vertices.len() as u32;
                    vertices.push(ColoredVertex::new(x_cross, eq_y, dn_base));
                    vertices.push(ColoredVertex::new(x1, y1, dn_curve));
                    vertices.push(ColoredVertex::new(x1, eq_y, dn_base));
                    indices.extend_from_slice(&[b, b + 1, b + 2]);
                }
            } else {
                if y0 > eq_y {
                    let b = vertices.len() as u32;
                    vertices.push(ColoredVertex::new(x0, y0, dn_curve));
                    vertices.push(ColoredVertex::new(x0, eq_y, dn_base));
                    vertices.push(ColoredVertex::new(x_cross, eq_y, dn_base));
                    indices.extend_from_slice(&[b, b + 1, b + 2]);
                }
                if y1 < eq_y {
                    let b = vertices.len() as u32;
                    vertices.push(ColoredVertex::new(x_cross, eq_y, up_base));
                    vertices.push(ColoredVertex::new(x1, y1, up_curve));
                    vertices.push(ColoredVertex::new(x1, eq_y, up_base));
                    indices.extend_from_slice(&[b, b + 1, b + 2]);
                }
            }
        }
    }

    ColoredMesh { vertices, indices }
}

pub fn build_scene(
    ls: &LongShortRatioStore,
    mode: RatioViewMode,
    input: &BaseSceneInput<'_>,
    plot: PlotRect,
    proj: StatsXProjection,
    visible: VisibleRange,
    scratch: &mut SceneScratch,
) -> BuiltBaseScene {
    let start = visible.start.min(ls.timestamps.len());
    let end = visible.end.clamp(start, ls.timestamps.len());
    let plot_bottom = plot.y + plot.height;
    let theme = input.theme;
    let col_long = theme.market_color(true);
    let col_short = theme.market_color(false);
    let col_ratio = theme.palette.text_primary;
    let glow = theme.palette.glow;

    let mut min_r = f64::INFINITY;
    let mut max_r = f64::NEG_INFINITY;
    let mut valid_count = 0usize;
    for &r in &ls.ratio_f64[start..end] {
        if r.is_finite() {
            min_r = min_r.min(r);
            max_r = max_r.max(r);
            valid_count += 1;
        }
    }
    let visible_high = (valid_count > 0).then_some(max_r);
    let visible_low = (valid_count > 0).then_some(min_r);
    let visible_mean = ls.visible_mean(start, end);

    let mut content = ChartContent::new();
    let (right_axis, latest_right_badge) = match mode {
        RatioViewMode::Ratio => {
            let (raw_min, raw_max) = if valid_count == 0 {
                (0.5, 1.5)
            } else {
                let lo = min_r.min(1.0);
                let hi = max_r.max(1.0);
                let span = (hi - lo).abs();
                let pad = if span < 1e-6 { 0.1 } else { span * 0.08 };
                ((lo - pad).max(0.0), hi + pad)
            };
            let right_scale = compute_nice_scale(raw_min, raw_max, 5);

            for &tick_val in &right_scale.ticks {
                scratch.grid_ys.push(value_to_y_band(
                    tick_val,
                    right_scale.min,
                    right_scale.max,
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

            let eq_y = value_to_y_band(1.0, right_scale.min, right_scale.max, plot.y, plot_bottom);
            let draw_discs = proj.step_px >= 14.0;
            for i in start..end {
                let r = ls.ratio_f64[i];
                if r.is_finite() {
                    let pt = LogicalPoint::new(
                        px(proj.index_to_x(i)),
                        px(value_to_y_band(
                            r,
                            right_scale.min,
                            right_scale.max,
                            plot.y,
                            plot_bottom,
                        )),
                    );
                    scratch.points_a.push(pt);
                    if draw_discs {
                        scratch.discs.push(DiscInstance::new(pt, 2.2, col_ratio));
                    }
                } else {
                    scratch
                        .points_a
                        .push(LogicalPoint::new(px(f32::NAN), px(f32::NAN)));
                }
            }

            let split_mesh =
                build_equilibrium_split_mesh(&scratch.points_a, eq_y, col_long, col_short);
            if !split_mesh.indices.is_empty() {
                content.push_mesh(split_mesh);
            }

            push_horizontal_line(
                &mut content,
                plot.x,
                plot.x + plot.width,
                eq_y,
                theme.palette.text_muted.with_opacity(0.45),
                Some((4.0, 3.0)),
            );

            if let Some(mean) = visible_mean {
                let mean_y =
                    value_to_y_band(mean, right_scale.min, right_scale.max, plot.y, plot_bottom);
                push_horizontal_line(
                    &mut content,
                    plot.x,
                    plot.x + plot.width,
                    mean_y,
                    theme.palette.chart_series[2].with_opacity(0.72),
                    Some((5.0, 3.0)),
                );
            }

            for seg in scratch.points_a.split(|p| !p.is_finite()) {
                if seg.len() >= 2 {
                    content.push_polyline(
                        PolylineLayer::new(seg.to_vec(), px(2.0), col_ratio)
                            .with_glow(glow.line_width * 0.8, glow.line_alpha),
                    );
                } else if seg.len() == 1 && !draw_discs {
                    content.push_discs(vec![DiscInstance::new(seg[0], 2.2, col_ratio)]);
                }
            }
            if !scratch.discs.is_empty() {
                content.push_discs(scratch.discs.clone());
            }

            let ticks = scale_ticks(&right_scale, plot.y, plot_bottom, |v, _| format_ratio(v));
            let badge = ls
                .ratio_f64
                .iter()
                .rev()
                .copied()
                .find(|v| v.is_finite())
                .map(|r| {
                    let y =
                        value_to_y_band(r, right_scale.min, right_scale.max, plot.y, plot_bottom);
                    (y, format_ratio(r), theme.market_color(r >= 1.0))
                });
            (
                YAxisGeometry {
                    scale: right_scale,
                    ticks,
                    accent_color: col_ratio,
                },
                badge,
            )
        }
        RatioViewMode::Share => {
            let share_scale = NiceScale {
                min: 0.0,
                max: 1.0,
                step: 0.25,
                ticks: vec![0.0, 0.25, 0.5, 0.75, 1.0],
            };
            const SHARE_TICKS: [(f64, &str); 5] = [
                (1.0, "100%"),
                (0.75, "75%"),
                (0.5, "50%"),
                (0.25, "25%"),
                (0.0, "0%"),
            ];
            for &(v, _) in &SHARE_TICKS {
                scratch
                    .grid_ys
                    .push(value_to_y_band(v, 0.0, 1.0, plot.y, plot_bottom));
            }
            push_horizontal_grid(
                &mut content,
                plot,
                &scratch.grid_ys,
                theme.palette.grid_line,
                true,
            );

            let bar_w = (proj.step_px as f32 * 0.62).clamp(1.0, 22.0);
            let gap = if plot.height > 40.0 { 1.0 } else { 0.0 };
            for i in start..end {
                let ls_val = ls.long_share_f64[i];
                if !ls_val.is_finite() {
                    continue;
                }
                let cx = proj.index_to_x(i);
                let split_y = value_to_y_band(ls_val, 0.0, 1.0, plot.y, plot_bottom);
                let long_top = (split_y + gap * 0.5).min(plot_bottom);
                let short_bottom = (split_y - gap * 0.5).max(plot.y);
                scratch.bars.push(BarInstance::volume_bar(
                    cx,
                    bar_w,
                    long_top,
                    plot_bottom,
                    col_long.with_opacity(0.78),
                ));
                scratch.bars.push(BarInstance::volume_bar(
                    cx,
                    bar_w,
                    plot.y,
                    short_bottom,
                    col_short.with_opacity(0.78),
                ));
            }
            if !scratch.bars.is_empty() {
                content.push_bars(scratch.bars.clone());
            }

            let eq_y = value_to_y_band(0.5, 0.0, 1.0, plot.y, plot_bottom);
            push_horizontal_line(
                &mut content,
                plot.x,
                plot.x + plot.width,
                eq_y,
                theme.palette.text_muted.with_opacity(0.45),
                Some((4.0, 3.0)),
            );

            let ticks = SHARE_TICKS
                .iter()
                .map(|&(v, label)| AxisTick {
                    y: value_to_y_band(v, 0.0, 1.0, plot.y, plot_bottom),
                    label: SmolStr::new_static(label),
                })
                .collect();
            let badge = ls
                .long_share_f64
                .iter()
                .rev()
                .copied()
                .find(|v| v.is_finite())
                .map(|s| {
                    let y = value_to_y_band(s, 0.0, 1.0, plot.y, plot_bottom);
                    (y, format_share(s), theme.market_color(s >= 0.5))
                });
            (
                YAxisGeometry {
                    scale: share_scale,
                    ticks,
                    accent_color: col_long,
                },
                badge,
            )
        }
    };

    let price_tick = input.meta.map(|m| m.price_tick);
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
    let effective_show_price = left_axis.is_some();

    let rest_idx = end.saturating_sub(1);
    let rest_hud = build_hud(
        input.metric,
        ls,
        mode,
        rest_idx,
        visible_mean,
        visible_high,
        visible_low,
        effective_show_price,
        input.prices,
        price_tick,
        input.time_zone,
        false,
        theme,
        input.lang,
    );
    let x_ticks = compute_x_ticks(&ls.timestamps, &proj, visible, input.time_zone);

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
        aux: MetricAux::LongShortRatio {
            mode,
            visible_mean,
            visible_high,
            visible_low,
        },
    }
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_hover(
    ls: &LongShortRatioStore,
    mode: RatioViewMode,
    visible_mean: Option<f64>,
    visible_high: Option<f64>,
    visible_low: Option<f64>,
    hovered_index: usize,
    snapped_x: f32,
    crosshair_y: f32,
    input: &HoverEvalInput<'_>,
) -> HoverFrameData {
    let base = input.base;
    let theme = input.theme;
    let glow = theme.palette.glow;
    let plot_bottom = base.plot.y + base.plot.height;
    let price_tick = input.meta.map(|m| m.price_tick);

    let mut hover_content = ChartContent::new();
    let mut beacons = Vec::with_capacity(2);

    match mode {
        RatioViewMode::Ratio => {
            if let Some(&r) = ls.ratio_f64.get(hovered_index)
                && r.is_finite()
            {
                let y = value_to_y_band(
                    r,
                    base.right_axis.scale.min,
                    base.right_axis.scale.max,
                    base.plot.y,
                    plot_bottom,
                );
                beacons.push(
                    DiscInstance::new(
                        LogicalPoint::new(px(snapped_x), px(y)),
                        4.0,
                        theme.palette.text_primary,
                    )
                    .with_glow(glow.beacon_width, glow.beacon_alpha),
                );
            }
        }
        RatioViewMode::Share => {
            if let Some(&s) = ls.long_share_f64.get(hovered_index)
                && s.is_finite()
            {
                let y = value_to_y_band(s, 0.0, 1.0, base.plot.y, plot_bottom);
                beacons.push(
                    DiscInstance::new(
                        LogicalPoint::new(px(snapped_x), px(y)),
                        4.0,
                        theme.market_color(s >= 0.5),
                    )
                    .with_glow(glow.beacon_width, glow.beacon_alpha),
                );
            }
        }
    }

    let left_pill = base.left_axis.as_ref().map(|left| {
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
        RatioViewMode::Ratio => (
            crosshair_y,
            format_ratio(right_val),
            base.right_axis.accent_color,
        ),
        RatioViewMode::Share => (
            crosshair_y,
            format_share(right_val),
            theme.market_color(right_val >= 0.5),
        ),
    };

    let x_pill = (
        snapped_x,
        format_axis_time(ls.timestamps[hovered_index], input.time_zone),
    );
    let hud = build_hud(
        input.metric,
        ls,
        mode,
        hovered_index,
        visible_mean,
        visible_high,
        visible_low,
        base.effective_show_price,
        input.prices,
        price_tick,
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
    metric: crate::model::MetricKind,
    ls: &LongShortRatioStore,
    mode: RatioViewMode,
    idx: usize,
    visible_mean: Option<f64>,
    visible_high: Option<f64>,
    visible_low: Option<f64>,
    effective_show_price: bool,
    prices: Option<&crate::model::AlignedPriceSeries>,
    price_tick: Option<data_core::Decimal>,
    time_zone: time::UtcOffset,
    has_time: bool,
    theme: &ui::theme::Theme,
    lang: &widget::prelude::LanguageState,
) -> HudSnapshot {
    let mut hud = HudSnapshot {
        has_time,
        time_label: if has_time {
            ls.timestamps.get(idx).map_or_else(
                || SmolStr::new_static("--"),
                |&ts| format_full_time(ts, time_zone),
            )
        } else {
            SmolStr::new_static("")
        },
        ..Default::default()
    };

    let (long_key, short_key, ratio_key) = metric.ratio_label_keys().unwrap_or((
        "widget.perpetual_statistics.long_accounts",
        "widget.perpetual_statistics.short_accounts",
        "widget.perpetual_statistics.account_ratio",
    ));
    let col_long = theme.market_color(true);
    let col_short = theme.market_color(false);

    let r_opt = ls.ratio_f64.get(idx).copied().filter(|v| v.is_finite());
    let ls_opt = ls
        .long_share_f64
        .get(idx)
        .copied()
        .filter(|v| v.is_finite());

    hud.push(HudToken {
        swatch: Some(theme.palette.text_primary),
        label: lang.text(ratio_key),
        value: r_opt.map_or_else(|| SmolStr::new_static("--"), format_ratio),
        color: theme.palette.text_primary,
    });

    hud.push(HudToken {
        swatch: Some(col_long),
        label: lang.text(long_key),
        value: ls_opt.map_or_else(|| SmolStr::new_static("--"), format_share),
        color: col_long,
    });

    hud.push(HudToken {
        swatch: Some(col_short),
        label: lang.text(short_key),
        value: ls_opt.map_or_else(|| SmolStr::new_static("--"), |s| format_share(1.0 - s)),
        color: col_short,
    });

    hud.push(HudToken {
        swatch: (mode == RatioViewMode::Ratio).then_some(theme.palette.chart_series[2]),
        label: lang.text("widget.perpetual_statistics.mean"),
        value: visible_mean.map_or_else(|| SmolStr::new_static("--"), format_ratio),
        color: theme.palette.text_secondary,
    });

    let hl_str = match (visible_high, visible_low) {
        (Some(h), Some(l)) => format_smolstr!("{}/{}", format_ratio(h), format_ratio(l)),
        _ => SmolStr::new_static("--"),
    };
    hud.push(HudToken {
        swatch: None,
        label: lang.text("widget.perpetual_statistics.range_hl"),
        value: hl_str,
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
