use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::Window,
    color::Color,
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
    },
    math::{CornerRadii, LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, px},
    style::{Clip, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{TextRole, Theme, blend_over},
    tree::NodeId,
};

use crate::format::PriceDirection;

pub const HOVER_CARD_WIDTH_PX: f32 = 264.0;
const CARD_PAD_X_PX: f32 = 10.0;
const CARD_PAD_Y_PX: f32 = 8.0;
const CARD_BORDER_PX: f32 = 1.0;
const CARD_ROW_GAP_PX: f32 = 2.0;
const HEAD_HEIGHT_PX: f32 = 18.0;
const ROUTE_HEIGHT_PX: f32 = 14.0;
const DIVIDER_HEIGHT_PX: f32 = 1.0;
const KV_ROW_HEIGHT_PX: f32 = 16.0;
const KV_ROW_COUNT: usize = 12;
const CARD_CHILD_COUNT: usize = 3 + KV_ROW_COUNT;
const CARD_BOTTOM_SLACK_PX: f32 = 3.0;
pub const HOVER_CARD_HEIGHT_PX: f32 = CARD_PAD_Y_PX * 2.0
    + CARD_BORDER_PX * 2.0
    + HEAD_HEIGHT_PX
    + ROUTE_HEIGHT_PX
    + DIVIDER_HEIGHT_PX
    + (KV_ROW_COUNT as f32) * KV_ROW_HEIGHT_PX
    + ((CARD_CHILD_COUNT - 1) as f32) * CARD_ROW_GAP_PX
    + CARD_BOTTOM_SLACK_PX;
const LABEL_COL_WIDTH_PX: f32 = 80.0;
pub const RANGE_TRACK_WIDTH_PX: f32 = 136.0;
const RANGE_TRACK_HEIGHT_PX: f32 = 3.0;
const RANGE_DOT_SIZE_PX: f32 = 6.0;
const HOVER_CARD_Z_INDEX: i32 = 960;
const HOVER_CARD_MARGIN_PX: f32 = 6.0;
const HOVER_CARD_OUTSIDE_GAP_PX: f32 = 8.0;
const HOVER_CARD_INSIDE_GAP_PX: f32 = 6.0;

pub fn compute_card_origin(
    pane_rect: LogicalRect,
    hovered_row_rect: LogicalRect,
    viewport: LogicalSize,
    card_size: LogicalSize,
) -> LogicalPoint {
    let cw = card_size.width.value();
    let ch = card_size.height.value();
    let vw = viewport.width.value();
    let vh = viewport.height.value();
    let max_x = (vw - cw - HOVER_CARD_MARGIN_PX).max(HOVER_CARD_MARGIN_PX);
    let max_y = (vh - ch - HOVER_CARD_MARGIN_PX).max(HOVER_CARD_MARGIN_PX);

    let centered_y =
        (hovered_row_rect.origin.y.value() + hovered_row_rect.size.height.value() * 0.5 - ch * 0.5)
            .clamp(HOVER_CARD_MARGIN_PX, max_y);

    let left_x = pane_rect.origin.x.value() - cw - HOVER_CARD_OUTSIDE_GAP_PX;
    if left_x >= HOVER_CARD_MARGIN_PX {
        return LogicalPoint::new(px(left_x), px(centered_y));
    }

    let right_x =
        pane_rect.origin.x.value() + pane_rect.size.width.value() + HOVER_CARD_OUTSIDE_GAP_PX;
    if right_x + cw <= vw - HOVER_CARD_MARGIN_PX {
        return LogicalPoint::new(px(right_x), px(centered_y));
    }

    let inside_x = (pane_rect.origin.x.value() + (pane_rect.size.width.value() - cw) * 0.5)
        .clamp(HOVER_CARD_MARGIN_PX, max_x);
    let above_y = hovered_row_rect.origin.y.value() - ch - HOVER_CARD_INSIDE_GAP_PX;
    let below_y = hovered_row_rect.origin.y.value()
        + hovered_row_rect.size.height.value()
        + HOVER_CARD_INSIDE_GAP_PX;
    let inside_y = if above_y >= HOVER_CARD_MARGIN_PX {
        above_y
    } else {
        below_y.clamp(HOVER_CARD_MARGIN_PX, max_y)
    };
    LogicalPoint::new(px(inside_x), px(inside_y))
}

#[derive(Clone, Debug)]
pub struct HoverCardLabels {
    pub price: SmolStr,
    pub open: SmolStr,
    pub high: SmolStr,
    pub low: SmolStr,
    pub amplitude: SmolStr,
    pub range: SmolStr,
    pub volume: SmolStr,
    pub notional: SmolStr,
    pub mark_price: SmolStr,
    pub index_price: SmolStr,
    pub updated: SmolStr,
    pub status: SmolStr,
}

#[derive(Clone, Debug)]
pub struct HoverCardPayload {
    pub venue_icon: IconName,
    pub symbol: SmolStr,
    pub route_window: SmolStr,
    pub direction: PriceDirection,
    pub price_and_pct: SmolStr,
    pub open: SmolStr,
    pub high: SmolStr,
    pub low: SmolStr,
    pub amplitude: SmolStr,
    pub range_ratio: Option<f32>,
    pub volume: SmolStr,
    pub notional: SmolStr,
    pub mark_price: SmolStr,
    pub index_price: SmolStr,
    pub updated: SmolStr,
    pub status_text: SmolStr,
    pub status_is_error: bool,
    pub status_is_warn: bool,
}

fn card_visual(theme: &Theme, visible: bool) -> VisualStyle {
    let p = theme.palette;
    VisualStyle::default()
        .with_background(blend_over(p.glass_overlay, p.canvas))
        .with_border(px(CARD_BORDER_PX), Color::srgb(1.0, 1.0, 1.0, 0.09))
        .with_radius(theme.radius.overlay)
        .with_shadow(p.overlay_shadow)
        .with_opacity(if visible { 1.0 } else { 0.0 })
}

fn title_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Label, color);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn meta_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Micro, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn value_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Micro, color);
    ts.align = TextAlign::End;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn direction_color(theme: &Theme, dir: PriceDirection) -> Color {
    match dir {
        PriceDirection::Up => theme.palette.market_up,
        PriceDirection::Down => theme.palette.market_down,
        PriceDirection::Flat => theme.palette.text_primary,
    }
}

pub struct WatchListHoverCard {
    root: NodeId,
    venue_icon_node: NodeId,
    symbol_node: NodeId,
    route_node: NodeId,
    divider_node: NodeId,
    label_nodes: [NodeId; KV_ROW_COUNT],
    value_nodes: [NodeId; 11],
    range_track: NodeId,
    range_fill_clip: NodeId,
    range_fill: NodeId,
    range_dot: NodeId,
    range_na: NodeId,
    visible: bool,
    last_origin: Option<LogicalPoint>,
    last_icon: Option<IconName>,
    last_symbol: SmolStr,
    last_route: SmolStr,
    last_dir: Option<PriceDirection>,
    last_status_tone: u8,
    last_range: Option<f32>,
    last_labels: [SmolStr; KV_ROW_COUNT],
    last_values: [SmolStr; 11],
}

impl WatchListHoverCard {
    pub fn mount(ui: &mut UiContext<'_>) -> Self {
        let win_root = ui.root();
        let theme = ui.theme.clone();
        let root = ui.mount_box(
            win_root,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(HOVER_CARD_WIDTH_PX))
                .height(px(HOVER_CARD_HEIGHT_PX))
                .padding(LogicalEdges::xy(px(CARD_PAD_X_PX), px(CARD_PAD_Y_PX)))
                .gap(px(0.0), px(CARD_ROW_GAP_PX))
                .overflow_hidden(),
            card_visual(&theme, false),
        );
        ui.set_z_index(root, HOVER_CARD_Z_INDEX);
        ui.window.set_pointer_transparent(root, true);
        ui.set_a11y_hidden(root, true);
        ui.window
            .set_motion_scalar(root, PropertyKind::TranslateX, 0.0);
        ui.window
            .set_motion_scalar(root, PropertyKind::TranslateY, 0.0);

        let head = ui.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(HEAD_HEIGHT_PX))
                .flex_shrink(0.0)
                .align_center()
                .gap(px(6.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(head, true);
        ui.set_a11y_hidden(head, true);

        let venue_icon_node = Icon::new(IconName::BrandBinance)
            .size(px(13.0))
            .color(theme.palette.text_secondary)
            .mount(ui, head);
        ui.window.set_pointer_transparent(venue_icon_node, true);
        ui.set_a11y_hidden(venue_icon_node, true);

        let symbol_node = ui.mount_text_styled(
            head,
            SmolStr::new_static(""),
            title_style(&theme, theme.palette.text_primary),
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(symbol_node, true);
        ui.set_a11y_hidden(symbol_node, true);

        let route_node = ui.mount_text_styled(
            root,
            SmolStr::new_static(""),
            meta_style(&theme, theme.palette.text_muted, TextAlign::Start),
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(ROUTE_HEIGHT_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(route_node, true);
        ui.set_a11y_hidden(route_node, true);

        let divider_node = ui.mount_box(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(DIVIDER_HEIGHT_PX))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(theme.palette.divider),
        );
        ui.window.set_pointer_transparent(divider_node, true);
        ui.set_a11y_hidden(divider_node, true);

        let lbl_ts = meta_style(&theme, theme.palette.text_muted, TextAlign::Start);
        let val_ts = value_style(&theme, theme.palette.text_primary);

        let (l0, v0) = mount_kv_row(ui, root, &lbl_ts, &val_ts);
        let (l1, v1) = mount_kv_row(ui, root, &lbl_ts, &val_ts);
        let (l2, v2) = mount_kv_row(ui, root, &lbl_ts, &val_ts);
        let (l3, v3) = mount_kv_row(ui, root, &lbl_ts, &val_ts);
        let (l4, v4) = mount_kv_row(ui, root, &lbl_ts, &val_ts);

        let range_row = ui.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(KV_ROW_HEIGHT_PX))
                .flex_shrink(0.0)
                .align_center()
                .justify_between()
                .gap(px(6.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(range_row, true);
        ui.set_a11y_hidden(range_row, true);

        let l5 = ui.mount_text_styled(
            range_row,
            SmolStr::new_static(""),
            lbl_ts.clone(),
            LayoutStyle::default()
                .width(px(LABEL_COL_WIDTH_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(l5, true);
        ui.set_a11y_hidden(l5, true);

        let range_box = ui.mount_box(
            range_row,
            LayoutStyle::default()
                .row()
                .width(px(RANGE_TRACK_WIDTH_PX))
                .height(px(12.0))
                .flex_shrink(0.0)
                .relative()
                .align_center()
                .justify_end()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(range_box, true);
        ui.set_a11y_hidden(range_box, true);

        let track_top = (12.0 - RANGE_TRACK_HEIGHT_PX) * 0.5;
        let track_radius = RANGE_TRACK_HEIGHT_PX * 0.5;
        let range_track = ui.mount_box(
            range_box,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(track_top))
                .width(px(RANGE_TRACK_WIDTH_PX))
                .height(px(RANGE_TRACK_HEIGHT_PX)),
            VisualStyle::default()
                .with_background(theme.palette.divider)
                .with_radius(px(track_radius)),
        );
        ui.window.set_pointer_transparent(range_track, true);
        ui.set_a11y_hidden(range_track, true);

        let range_fill_clip = ui.mount_box(
            range_box,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(track_top))
                .width(px(RANGE_TRACK_WIDTH_PX))
                .height(px(RANGE_TRACK_HEIGHT_PX))
                .clip(Clip::Rounded(CornerRadii::all(px(track_radius)))),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(range_fill_clip, true);
        ui.set_a11y_hidden(range_fill_clip, true);

        let range_fill = ui.mount_box(
            range_fill_clip,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(RANGE_TRACK_WIDTH_PX))
                .height(px(RANGE_TRACK_HEIGHT_PX)),
            VisualStyle::default().with_background(theme.palette.accent),
        );
        ui.window.set_pointer_transparent(range_fill, true);
        ui.set_a11y_hidden(range_fill, true);
        ui.window
            .set_motion_scalar(range_fill, PropertyKind::Opacity, 0.0);
        ui.window
            .set_motion_scalar(range_fill, PropertyKind::TranslateX, -RANGE_TRACK_WIDTH_PX);

        let range_dot = ui.mount_box(
            range_box,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px((12.0 - RANGE_DOT_SIZE_PX) * 0.5))
                .size(px(RANGE_DOT_SIZE_PX), px(RANGE_DOT_SIZE_PX)),
            VisualStyle::default()
                .with_background(theme.palette.text_primary)
                .with_radius(px(RANGE_DOT_SIZE_PX * 0.5)),
        );
        ui.window.set_pointer_transparent(range_dot, true);
        ui.set_a11y_hidden(range_dot, true);
        ui.window
            .set_motion_scalar(range_dot, PropertyKind::Opacity, 0.0);

        let range_na = ui.mount_text_styled(
            range_box,
            SmolStr::new_static("--"),
            val_ts.clone(),
            LayoutStyle::default()
                .width_percent(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(range_na, true);
        ui.set_a11y_hidden(range_na, true);

        let (l6, v5) = mount_kv_row(ui, root, &lbl_ts, &val_ts);
        let (l7, v6) = mount_kv_row(ui, root, &lbl_ts, &val_ts);
        let (l8, v7) = mount_kv_row(ui, root, &lbl_ts, &val_ts);
        let (l9, v8) = mount_kv_row(ui, root, &lbl_ts, &val_ts);
        let (l10, v9) = mount_kv_row(ui, root, &lbl_ts, &val_ts);
        let (l11, v10) = mount_kv_row(ui, root, &lbl_ts, &val_ts);

        Self {
            root,
            venue_icon_node,
            symbol_node,
            route_node,
            divider_node,
            label_nodes: [l0, l1, l2, l3, l4, l5, l6, l7, l8, l9, l10, l11],
            value_nodes: [v0, v1, v2, v3, v4, v5, v6, v7, v8, v9, v10],
            range_track,
            range_fill_clip,
            range_fill,
            range_dot,
            range_na,
            visible: false,
            last_origin: None,
            last_icon: None,
            last_symbol: SmolStr::new_static(""),
            last_route: SmolStr::new_static(""),
            last_dir: None,
            last_status_tone: 0,
            last_range: None,
            last_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            last_values: std::array::from_fn(|_| SmolStr::new_static("")),
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn is_visible(&self) -> bool {
        self.visible
    }

    pub const fn label_nodes(&self) -> &[NodeId; KV_ROW_COUNT] {
        &self.label_nodes
    }

    pub const fn value_nodes(&self) -> &[NodeId; 11] {
        &self.value_nodes
    }

    pub const fn range_track_node(&self) -> NodeId {
        self.range_track
    }

    pub const fn range_fill_clip_node(&self) -> NodeId {
        self.range_fill_clip
    }

    pub const fn range_fill_node(&self) -> NodeId {
        self.range_fill
    }

    pub const fn range_dot_node(&self) -> NodeId {
        self.range_dot
    }

    pub fn update_labels(&mut self, window: &mut Window, theme: &Theme, labels: HoverCardLabels) {
        if !window.is_alive(self.root) {
            return;
        }
        let lbl_ts = meta_style(theme, theme.palette.text_muted, TextAlign::Start);
        let next = [
            labels.price,
            labels.open,
            labels.high,
            labels.low,
            labels.amplitude,
            labels.range,
            labels.volume,
            labels.notional,
            labels.mark_price,
            labels.index_price,
            labels.updated,
            labels.status,
        ];
        for (idx, text) in next.into_iter().enumerate() {
            if self.last_labels[idx] != text {
                self.last_labels[idx] = text.clone();
                window.set_text_content_paint_only(
                    self.label_nodes[idx],
                    TextContent::styled(text, lbl_ts.clone()),
                );
            }
        }
    }

    pub fn apply_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.root) {
            return;
        }
        let _ = window.set_visual_style(self.root, card_visual(theme, self.visible));
        let _ = window.set_visual_style(
            self.divider_node,
            VisualStyle::default().with_background(theme.palette.divider),
        );
        let _ = window.set_visual_style(
            self.range_track,
            VisualStyle::default()
                .with_background(theme.palette.divider)
                .with_radius(px(RANGE_TRACK_HEIGHT_PX * 0.5)),
        );
        let _ = window.set_visual_style(
            self.range_dot,
            VisualStyle::default()
                .with_background(theme.palette.text_primary)
                .with_radius(px(RANGE_DOT_SIZE_PX * 0.5)),
        );
        if let Some(icon) = self.last_icon {
            Icon::new(icon)
                .size(px(13.0))
                .color(theme.palette.text_secondary)
                .update_node(window, self.venue_icon_node, theme.palette.text_secondary);
        }
        window.set_text_content_paint_only(
            self.symbol_node,
            TextContent::styled(
                self.last_symbol.clone(),
                title_style(theme, theme.palette.text_primary),
            ),
        );
        window.set_text_content_paint_only(
            self.route_node,
            TextContent::styled(
                self.last_route.clone(),
                meta_style(theme, theme.palette.text_muted, TextAlign::Start),
            ),
        );
        let lbl_ts = meta_style(theme, theme.palette.text_muted, TextAlign::Start);
        for (idx, &node) in self.label_nodes.iter().enumerate() {
            window.set_text_content_paint_only(
                node,
                TextContent::styled(self.last_labels[idx].clone(), lbl_ts.clone()),
            );
        }
        self.last_dir = None;
        self.last_status_tone = u8::MAX;
        self.last_range = None;
        for v in &mut self.last_values {
            *v = SmolStr::new_static("");
        }
    }

    pub fn show(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        payload: HoverCardPayload,
        origin: LogicalPoint,
    ) {
        if !window.is_alive(self.root) {
            return;
        }
        if !self.visible {
            self.visible = true;
            let _ = window.set_visual_style(self.root, card_visual(theme, true));
        }
        let origin_changed = self.last_origin.is_none_or(|prev| {
            (prev.x.value() - origin.x.value()).abs() > 0.25
                || (prev.y.value() - origin.y.value()).abs() > 0.25
        });
        if origin_changed {
            self.last_origin = Some(origin);
            window.set_motion_scalar(self.root, PropertyKind::TranslateX, origin.x.value());
            window.set_motion_scalar(self.root, PropertyKind::TranslateY, origin.y.value());
        }

        if self.last_icon != Some(payload.venue_icon) {
            self.last_icon = Some(payload.venue_icon);
            Icon::new(payload.venue_icon)
                .size(px(13.0))
                .color(theme.palette.text_secondary)
                .update_node(window, self.venue_icon_node, theme.palette.text_secondary);
        }
        if self.last_symbol != payload.symbol {
            self.last_symbol = payload.symbol.clone();
            window.set_text_content_paint_only(
                self.symbol_node,
                TextContent::styled(
                    payload.symbol,
                    title_style(theme, theme.palette.text_primary),
                ),
            );
        }
        if self.last_route != payload.route_window {
            self.last_route = payload.route_window.clone();
            window.set_text_content_paint_only(
                self.route_node,
                TextContent::styled(
                    payload.route_window,
                    meta_style(theme, theme.palette.text_muted, TextAlign::Start),
                ),
            );
        }

        let dir_changed = self.last_dir != Some(payload.direction);
        let dir_col = direction_color(theme, payload.direction);
        if dir_changed {
            self.last_dir = Some(payload.direction);
            let _ = window.set_visual_style(
                self.range_fill,
                VisualStyle::default().with_background(dir_col),
            );
        }

        if dir_changed || self.last_values[0] != payload.price_and_pct {
            self.last_values[0] = payload.price_and_pct.clone();
            window.set_text_content_paint_only(
                self.value_nodes[0],
                TextContent::styled(payload.price_and_pct, value_style(theme, dir_col)),
            );
        }

        let prim_ts = value_style(theme, theme.palette.text_primary);
        let sec_ts = value_style(theme, theme.palette.text_secondary);
        let middle = [
            (1, payload.open, &sec_ts),
            (2, payload.high, &sec_ts),
            (3, payload.low, &sec_ts),
            (4, payload.amplitude, &sec_ts),
            (5, payload.volume, &prim_ts),
            (6, payload.notional, &prim_ts),
            (7, payload.mark_price, &sec_ts),
            (8, payload.index_price, &sec_ts),
            (9, payload.updated, &sec_ts),
        ];
        for (idx, text, ts) in middle {
            if self.last_values[idx] != text {
                self.last_values[idx] = text.clone();
                window.set_text_content_paint_only(
                    self.value_nodes[idx],
                    TextContent::styled(text, ts.clone()),
                );
            }
        }

        let range_changed = match (self.last_range, payload.range_ratio) {
            (Some(a), Some(b)) => (a - b).abs() > 0.002,
            (None, None) => false,
            _ => true,
        };
        if range_changed || dir_changed {
            self.last_range = payload.range_ratio;
            if let Some(ratio) = payload.range_ratio {
                let r = ratio.clamp(0.0, 1.0);
                let fill_w = (RANGE_TRACK_WIDTH_PX * r).clamp(2.0, RANGE_TRACK_WIDTH_PX);
                let fill_tx = fill_w - RANGE_TRACK_WIDTH_PX;
                let dot_x = ((RANGE_TRACK_WIDTH_PX - RANGE_DOT_SIZE_PX) * r)
                    .clamp(0.0, RANGE_TRACK_WIDTH_PX - RANGE_DOT_SIZE_PX);
                window.set_motion_scalar(self.range_track, PropertyKind::Opacity, 1.0);
                window.set_motion_scalar(self.range_fill, PropertyKind::Opacity, 1.0);
                window.set_motion_scalar(self.range_fill, PropertyKind::TranslateX, fill_tx);
                window.set_motion_scalar(self.range_dot, PropertyKind::TranslateX, dot_x);
                window.set_motion_scalar(self.range_dot, PropertyKind::Opacity, 1.0);
                window.set_text_paint_only(self.range_na, "");
            } else {
                window.set_motion_scalar(self.range_track, PropertyKind::Opacity, 0.0);
                window.set_motion_scalar(self.range_fill, PropertyKind::Opacity, 0.0);
                window.set_motion_scalar(self.range_dot, PropertyKind::Opacity, 0.0);
                window.set_text_content_paint_only(
                    self.range_na,
                    TextContent::styled(
                        SmolStr::new_static("--"),
                        value_style(theme, theme.palette.text_muted),
                    ),
                );
            }
        }

        let status_tone = if payload.status_is_error {
            2
        } else if payload.status_is_warn {
            1
        } else {
            0
        };
        if self.last_status_tone != status_tone || self.last_values[10] != payload.status_text {
            self.last_status_tone = status_tone;
            self.last_values[10] = payload.status_text.clone();
            let col = match status_tone {
                2 => theme.palette.danger,
                1 => theme.palette.warning,
                _ => theme.palette.market_up,
            };
            window.set_text_content_paint_only(
                self.value_nodes[10],
                TextContent::styled(payload.status_text, value_style(theme, col)),
            );
        }
    }

    pub fn hide(&mut self, window: &mut Window, theme: &Theme) {
        if !self.visible || !window.is_alive(self.root) {
            self.visible = false;
            return;
        }
        self.visible = false;
        let _ = window.set_visual_style(self.root, card_visual(theme, false));
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.visible = false;
        if window.is_alive(self.root) {
            window.remove_node(self.root);
        }
    }
}

fn mount_kv_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lbl_ts: &TextStyle,
    val_ts: &TextStyle,
) -> (NodeId, NodeId) {
    let row = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(KV_ROW_HEIGHT_PX))
            .flex_shrink(0.0)
            .align_center()
            .justify_between()
            .gap(px(6.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(row, true);
    ui.set_a11y_hidden(row, true);

    let label = ui.mount_text_styled(
        row,
        SmolStr::new_static(""),
        lbl_ts.clone(),
        LayoutStyle::default()
            .width(px(LABEL_COL_WIDTH_PX))
            .flex_shrink(0.0)
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(label, true);
    ui.set_a11y_hidden(label, true);

    let value = ui.mount_text_styled(
        row,
        SmolStr::new_static(""),
        val_ts.clone(),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(value, true);
    ui.set_a11y_hidden(value, true);

    (label, value)
}
