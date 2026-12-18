use ahash::AHashMap;
use data_core::decimal::Decimal;
use market_model::{
    hyperliquid::{HyperliquidFillDirection, HyperliquidUserFill},
    instrument::{InstrumentKind, ListingKey},
    market::TradeSide,
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    chart::{BarInstance, ChartContent, PolylineLayer},
    color::Color,
    controls::overlay::HoverCard,
    kit::context::UiContext,
    math::{LogicalEdges, LogicalPoint, LogicalRect, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::model::{DisplayPrecision, TimelineSnapshot, format_absolute_time, format_clock_time};

pub const TIMELINE_HEIGHT: f32 = 136.0;
pub const WINDOW_MILLIS: i64 = 6 * 60 * 60 * 1_000;
pub const BUCKET_WIDTH: f32 = 24.0;

const AXIS_LEFT_INSET: f32 = 56.0;
const AXIS_RIGHT_INSET: f32 = 48.0;
const AXIS_Y: f32 = TIMELINE_HEIGHT * 0.5;
const AXIS_TICK_HALF: f32 = 4.0;
const MARKER_GAP: f32 = 6.0;
const MARKER_MIN_WIDTH: f32 = 14.0;
const MARKER_MAX_WIDTH: f32 = 18.0;
const MARKER_MIN_HEIGHT: f32 = 16.0;
const MARKER_MAX_HEIGHT: f32 = 34.0;
const MARKER_AXIS_GAP: f32 = 5.0;
const HIT_PADDING: f32 = 6.0;
const MAX_TOOLTIP_ROWS: usize = 5;
const TOOLTIP_WIDTH: f32 = 248.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineBucket {
    pub side: TradeSide,
    pub index: usize,
    pub fill_indices: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillDirection {
    Long,
    Short,
    LongToShort,
    ShortToLong,
    Liquidated,
    AutoDeleveraged,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkerGeometry {
    pub side: TradeSide,
    pub bucket_index: usize,
    pub fill_count: usize,
    pub bounds: LogicalRect,
    pub center_x: f32,
}

#[derive(Clone, Debug)]
pub struct TimelineTooltipLine {
    pub left: SmolStr,
    pub right: SmolStr,
    pub color: Color,
}

#[derive(Clone, Debug)]
pub struct TimelineTooltipData {
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub title: SmolStr,
    pub lines: Vec<TimelineTooltipLine>,
}

#[derive(Clone, Debug)]
pub struct BuiltTimelineChart {
    pub content: ChartContent,
    pub markers: Vec<MarkerGeometry>,
    pub hovered: Option<(TradeSide, usize)>,
    pub tooltip: Option<TimelineTooltipData>,
}

pub struct TimelineChartInput<'a> {
    pub snapshot: &'a TimelineSnapshot,
    pub precision: &'a DisplayPrecision,
    pub canvas_w: f32,
    pub canvas_h: f32,
    pub pointer_local: Option<LogicalPoint>,
    pub time_zone: UtcOffset,
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
}

pub fn plot_width(canvas_w: f32) -> f32 {
    if !canvas_w.is_finite() || canvas_w <= 0.0 {
        return 24.0;
    }
    (canvas_w - AXIS_LEFT_INSET - AXIS_RIGHT_INSET).max(24.0)
}

pub fn bucket_count(width: f32) -> usize {
    if !width.is_finite() || width <= 0.0 {
        return 1;
    }
    (width / BUCKET_WIDTH).floor().max(1.0) as usize
}

pub fn build_buckets(snapshot: &TimelineSnapshot, width: f32) -> Vec<TimelineBucket> {
    let count = bucket_count(width);
    let clamped_count = count.min(WINDOW_MILLIS as usize) as i64;
    let bucket_ms = (WINDOW_MILLIS + clamped_count - 1) / clamped_count;
    let window = snapshot.window_end.saturating_sub(snapshot.window_start);
    if window <= 0 {
        return Vec::new();
    }
    let mut map: AHashMap<(TradeSide, usize), Vec<usize>> =
        AHashMap::with_capacity(snapshot.fills.len().min(count.saturating_mul(2)));
    for (fill_idx, fill) in snapshot.fills.iter().enumerate() {
        let ts = fill.timestamp.as_i64();
        if ts < snapshot.window_start || ts > snapshot.window_end {
            continue;
        }
        let offset = ts - snapshot.window_start;
        let idx = (offset / bucket_ms).min((count - 1) as i64) as usize;
        map.entry((fill.side, idx)).or_default().push(fill_idx);
    }
    let mut result: Vec<TimelineBucket> = map
        .into_iter()
        .map(|((side, index), fill_indices)| TimelineBucket {
            side,
            index,
            fill_indices,
        })
        .collect();
    result.sort_unstable_by(|left, right| {
        left.index
            .cmp(&right.index)
            .then_with(|| side_rank(left.side).cmp(&side_rank(right.side)))
    });
    result
}

pub fn build_timeline_chart(input: TimelineChartInput<'_>) -> BuiltTimelineChart {
    let p_width = plot_width(input.canvas_w);
    let count = bucket_count(p_width);
    let slot_width = p_width / count as f32;
    let marker_w = (slot_width - MARKER_GAP)
        .max(4.0)
        .clamp(MARKER_MIN_WIDTH.min(slot_width), MARKER_MAX_WIDTH);
    let axis_left = AXIS_LEFT_INSET;
    let axis_right = axis_left + p_width;
    let axis_y = (input.canvas_h * 0.5).clamp(40.0, AXIS_Y);

    let buckets = build_buckets(input.snapshot, p_width);
    let max_bucket_fills = buckets
        .iter()
        .map(|b| b.fill_indices.len())
        .max()
        .unwrap_or(1)
        .max(1);

    let mut markers = Vec::with_capacity(buckets.len());
    for bucket in &buckets {
        if bucket.index >= count {
            continue;
        }
        let center_x = axis_left + slot_width * (bucket.index as f32 + 0.5);
        let left = (center_x - marker_w * 0.5)
            .max(axis_left)
            .min((axis_right - marker_w).max(axis_left));
        let ratio = (bucket.fill_indices.len() as f32 / max_bucket_fills as f32).clamp(0.0, 1.0);
        let bar_h = MARKER_MIN_HEIGHT + (MARKER_MAX_HEIGHT - MARKER_MIN_HEIGHT) * ratio;
        let top = match bucket.side {
            TradeSide::Buy => axis_y - MARKER_AXIS_GAP - bar_h,
            TradeSide::Sell => axis_y + MARKER_AXIS_GAP,
        };
        markers.push(MarkerGeometry {
            side: bucket.side,
            bucket_index: bucket.index,
            fill_count: bucket.fill_indices.len(),
            bounds: LogicalRect::new(px(left), px(top), px(marker_w), px(bar_h)),
            center_x,
        });
    }

    let hovered_marker = input.pointer_local.and_then(|pt| {
        markers.iter().rev().find(|marker| {
            let r = marker.bounds;
            let x = pt.x.value();
            let y = pt.y.value();
            x >= r.origin.x.value() - HIT_PADDING
                && x <= r.origin.x.value() + r.size.width.value() + HIT_PADDING
                && y >= r.origin.y.value() - HIT_PADDING
                && y <= r.origin.y.value() + r.size.height.value() + HIT_PADDING
        })
    });
    let hovered = hovered_marker.map(|m| (m.side, m.bucket_index));

    let palette = input.theme.palette;
    let mut content = ChartContent::new();

    content.push_polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(axis_left), px(axis_y)),
            LogicalPoint::new(px(axis_right), px(axis_y)),
        ],
        px(1.2),
        palette.grid_line,
    ));
    content.push_polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(axis_left), px(axis_y - AXIS_TICK_HALF)),
            LogicalPoint::new(px(axis_left), px(axis_y + AXIS_TICK_HALF)),
        ],
        px(1.2),
        palette.grid_line,
    ));
    content.push_polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(axis_right), px(axis_y - AXIS_TICK_HALF)),
            LogicalPoint::new(px(axis_right), px(axis_y + AXIS_TICK_HALF)),
        ],
        px(1.2),
        palette.grid_line,
    ));

    let mut bars = Vec::with_capacity(markers.len());
    for marker in &markers {
        let is_hovered = hovered == Some((marker.side, marker.bucket_index));
        let base_color = match marker.side {
            TradeSide::Buy => palette.market_up,
            TradeSide::Sell => palette.market_down,
        };
        let stem_end_y = match marker.side {
            TradeSide::Buy => marker.bounds.origin.y.value() + marker.bounds.size.height.value(),
            TradeSide::Sell => marker.bounds.origin.y.value(),
        };
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(marker.center_x), px(axis_y)),
                LogicalPoint::new(px(marker.center_x), px(stem_end_y)),
            ],
            px(if is_hovered { 1.6 } else { 1.0 }),
            base_color.with_opacity(if is_hovered { 0.95 } else { 0.55 }),
        ));

        let mut bar = BarInstance::volume_bar(
            marker.center_x,
            marker.bounds.size.width.value(),
            marker.bounds.origin.y.value(),
            marker.bounds.origin.y.value() + marker.bounds.size.height.value(),
            if is_hovered {
                base_color
            } else {
                base_color.with_opacity(0.86)
            },
        );
        if is_hovered {
            bar = bar.with_glow(palette.glow.beacon_width, palette.glow.beacon_alpha);
        }
        bars.push(bar);
    }
    if !bars.is_empty() {
        content.push_bars(bars);
    }

    let tooltip = hovered_marker.and_then(|marker| {
        let bucket = buckets
            .iter()
            .find(|b| b.side == marker.side && b.index == marker.bucket_index)?;
        Some(build_tooltip_data(
            input.snapshot,
            bucket,
            marker,
            input.precision,
            input.time_zone,
            input.theme,
            input.lang,
        ))
    });

    BuiltTimelineChart {
        content,
        markers,
        hovered,
        tooltip,
    }
}

pub fn mount_timeline_tooltip(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    container_w: f32,
    container_h: f32,
    tooltip: &TimelineTooltipData,
) -> NodeId {
    let tip_w = TOOLTIP_WIDTH.min((container_w - 12.0).max(150.0));
    let tip_h = 26.0 + tooltip.lines.len() as f32 * 18.0;
    let x = if tooltip.anchor_x + 14.0 + tip_w <= container_w - 6.0 {
        tooltip.anchor_x + 14.0
    } else {
        (tooltip.anchor_x - 14.0 - tip_w).max(6.0)
    };
    let y = tooltip
        .anchor_y
        .clamp(4.0, (container_h - tip_h - 4.0).max(4.0));
    let parent_rect = ctx.window.node_screen_rect(parent);

    let handle = HoverCard::new()
        .width(px(tip_w))
        .padding(LogicalEdges::all(px(7.0)))
        .animate_enter(false)
        .open_anchored(ctx, parent, |ctx, card| {
            let mut title_style = ctx
                .theme
                .text_style(TextRole::Meta, ctx.theme.palette.text_muted);
            title_style.wrap = TextWrap::NoWrap;
            title_style.overflow = TextOverflow::Ellipsis;
            title_style.max_lines = Some(1);
            ctx.mount_text_styled(
                card,
                tooltip.title.clone(),
                title_style,
                LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
            );

            for line in &tooltip.lines {
                let row = ctx.mount_box(
                    card,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .justify_between()
                        .align_center()
                        .gap(px(6.0), px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                let mut left_style = ctx.theme.text_style(TextRole::Meta, line.color);
                left_style.wrap = TextWrap::NoWrap;
                left_style.overflow = TextOverflow::Ellipsis;
                left_style.max_lines = Some(1);
                ctx.mount_text_styled(
                    row,
                    line.left.clone(),
                    left_style,
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .min_width(px(0.0))
                        .flex_shrink(1.0),
                );

                let mut right_style = ctx
                    .theme
                    .text_style(TextRole::Numeric, ctx.theme.palette.text_primary);
                right_style.align = TextAlign::End;
                right_style.wrap = TextWrap::NoWrap;
                right_style.overflow = TextOverflow::Ellipsis;
                right_style.max_lines = Some(1);
                ctx.mount_text_styled(
                    row,
                    line.right.clone(),
                    right_style,
                    LayoutStyle::default().flex_shrink(0.0),
                );
            }
        });
    let card = handle.root();
    if parent_rect.size.width.0 > 1.0 && parent_rect.size.height.0 > 1.0 {
        let vp = ctx.window.viewport();
        let sx = (parent_rect.origin.x.0 + x).clamp(4.0, (vp.width.0 - tip_w - 4.0).max(4.0));
        let sy = (parent_rect.origin.y.0 + y).clamp(4.0, (vp.height.0 - tip_h - 4.0).max(4.0));
        ctx.set_layout_style(
            card,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_xy(px(sx), px(sy))
                .width(px(tip_w))
                .padding(LogicalEdges::all(px(7.0)))
                .gap(px(0.0), px(3.0))
                .overflow_hidden(),
        );
    }
    ctx.window.set_pointer_transparent(card, true);
    ctx.set_a11y(card, accesskit::Role::Tooltip, tooltip.title.clone(), None);
    card
}

#[derive(Clone, Debug)]
struct TooltipFillEntry {
    timestamp: i64,
    listing: ListingKey,
    kind: InstrumentKind,
    quantity: Decimal,
    price: Decimal,
    direction: FillDirection,
}

fn build_tooltip_data(
    snapshot: &TimelineSnapshot,
    bucket: &TimelineBucket,
    marker: &MarkerGeometry,
    precision: &DisplayPrecision,
    time_zone: UtcOffset,
    theme: &Theme,
    lang: &LanguageState,
) -> TimelineTooltipData {
    let mut indices = bucket.fill_indices.clone();
    indices.sort_by(|left, right| {
        snapshot.fills[*right]
            .timestamp
            .cmp(&snapshot.fills[*left].timestamp)
            .then_with(|| snapshot.fills[*right].tid.cmp(&snapshot.fills[*left].tid))
    });

    let latest_ts = indices.first().map_or(snapshot.window_end, |&idx| {
        snapshot.fills[idx].timestamp.as_i64()
    });
    let side_text = match bucket.side {
        TradeSide::Buy => lang.text("widget.hyperliquid_wallet.buy"),
        TradeSide::Sell => lang.text("widget.hyperliquid_wallet.sell"),
    };
    let marker_summary = if indices.len() == 1 {
        i18n::t!(
            lang.translate(),
            "widget.hyperliquid_wallet.timeline_marker_one",
            side = side_text,
            value = 1usize
        )
    } else {
        i18n::t!(
            lang.translate(),
            "widget.hyperliquid_wallet.timeline_marker",
            side = side_text,
            value = indices.len()
        )
    };
    let title = format_smolstr!(
        "{} · {}",
        format_absolute_time(latest_ts, time_zone),
        marker_summary
    );

    let lines: Vec<TimelineTooltipLine> = indices
        .into_iter()
        .take(MAX_TOOLTIP_ROWS)
        .map(|idx| {
            let fill = &snapshot.fills[idx];
            let entry = TooltipFillEntry {
                timestamp: fill.timestamp.as_i64(),
                listing: fill.listing.clone(),
                kind: precision.listing_kind(&fill.listing),
                quantity: fill.quantity,
                price: fill.price,
                direction: perpetual_direction(fill),
            };
            let coin = precision.listing_label(&entry.listing);
            let (dir_label, tone) = fill_direction_label(&entry, bucket.side, lang);
            let qty = precision
                .format_listing_quantity(&entry.listing, entry.quantity)
                .unwrap_or_else(|_| format_smolstr!("{}", entry.quantity));
            let price = precision
                .format_listing_price(&entry.listing, entry.price)
                .unwrap_or_else(|_| format_smolstr!("{}", entry.price));
            let clock = format_clock_time(entry.timestamp, time_zone);
            let color = match tone {
                FillTone::Up => theme.palette.market_up,
                FillTone::Down => theme.palette.market_down,
                FillTone::Neutral => theme.palette.text_secondary,
            };
            TimelineTooltipLine {
                left: format_smolstr!("{clock} {coin} {dir_label}"),
                right: format_smolstr!("{qty} @ {price}"),
                color,
            }
        })
        .collect();

    let anchor_y = match marker.side {
        TradeSide::Buy => marker.bounds.origin.y.value(),
        TradeSide::Sell => marker.bounds.origin.y.value() - 10.0,
    };

    TimelineTooltipData {
        anchor_x: marker.center_x,
        anchor_y,
        title,
        lines,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FillTone {
    Up,
    Down,
    Neutral,
}

fn fill_direction_label(
    entry: &TooltipFillEntry,
    side: TradeSide,
    lang: &LanguageState,
) -> (SmolStr, FillTone) {
    match entry.kind {
        InstrumentKind::Spot => (
            lang.text("widget.hyperliquid_wallet.spot"),
            FillTone::Neutral,
        ),
        InstrumentKind::Perpetual | InstrumentKind::Future | InstrumentKind::Option => {
            match (side, entry.direction) {
                (_, FillDirection::LongToShort) => (
                    lang.text("widget.hyperliquid_wallet.long_to_short"),
                    FillTone::Down,
                ),
                (_, FillDirection::ShortToLong) => (
                    lang.text("widget.hyperliquid_wallet.short_to_long"),
                    FillTone::Up,
                ),
                (_, FillDirection::Liquidated) => (
                    lang.text("widget.hyperliquid_wallet.liquidated"),
                    FillTone::Down,
                ),
                (_, FillDirection::AutoDeleveraged) => (
                    lang.text("widget.hyperliquid_wallet.auto_deleveraged"),
                    FillTone::Neutral,
                ),
                (TradeSide::Buy, FillDirection::Long) => (
                    lang.text("widget.hyperliquid_wallet.open_long"),
                    FillTone::Up,
                ),
                (TradeSide::Buy, FillDirection::Short) => (
                    lang.text("widget.hyperliquid_wallet.close_short"),
                    FillTone::Down,
                ),
                (TradeSide::Sell, FillDirection::Long) => (
                    lang.text("widget.hyperliquid_wallet.close_long"),
                    FillTone::Up,
                ),
                (TradeSide::Sell, FillDirection::Short) => (
                    lang.text("widget.hyperliquid_wallet.open_short"),
                    FillTone::Down,
                ),
                (_, FillDirection::Unknown) => (
                    lang.text("widget.hyperliquid_wallet.unknown"),
                    FillTone::Neutral,
                ),
            }
        }
        InstrumentKind::Outcome => (
            lang.text("widget.hyperliquid_wallet.unknown"),
            FillTone::Neutral,
        ),
    }
}

fn perpetual_direction(fill: &HyperliquidUserFill) -> FillDirection {
    match fill.direction.as_ref() {
        Some(HyperliquidFillDirection::OpenLong | HyperliquidFillDirection::CloseLong) => {
            FillDirection::Long
        }
        Some(HyperliquidFillDirection::OpenShort | HyperliquidFillDirection::CloseShort) => {
            FillDirection::Short
        }
        Some(HyperliquidFillDirection::LongToShort) => FillDirection::LongToShort,
        Some(HyperliquidFillDirection::ShortToLong) => FillDirection::ShortToLong,
        Some(
            HyperliquidFillDirection::LiquidatedCrossLong
            | HyperliquidFillDirection::LiquidatedCrossShort
            | HyperliquidFillDirection::LiquidatedIsolatedLong
            | HyperliquidFillDirection::LiquidatedIsolatedShort
            | HyperliquidFillDirection::PartialBorrowLiquidation
            | HyperliquidFillDirection::BackstopBorrowLiquidation,
        ) => FillDirection::Liquidated,
        Some(HyperliquidFillDirection::AutoDeleveraging) => FillDirection::AutoDeleveraged,
        Some(
            HyperliquidFillDirection::Settlement
            | HyperliquidFillDirection::NetChildVaults
            | HyperliquidFillDirection::Buy
            | HyperliquidFillDirection::Sell
            | HyperliquidFillDirection::SpotDustConversion,
        )
        | None => {
            if fill.start_position > Decimal::ZERO {
                FillDirection::Long
            } else if fill.start_position < Decimal::ZERO {
                FillDirection::Short
            } else {
                FillDirection::Unknown
            }
        }
    }
}

const fn side_rank(side: TradeSide) -> u8 {
    match side {
        TradeSide::Buy => 0,
        TradeSide::Sell => 1,
    }
}
