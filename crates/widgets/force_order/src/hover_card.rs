use market_model::PositionSide;
use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::Window,
    color::Color,
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
    },
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{TextRole, Theme, blend_over},
    tree::NodeId,
};

use crate::engine::LiquidationTier;

pub const HOVER_CARD_WIDTH_PX: f32 = 264.0;
pub const HOVER_CARD_HEIGHT_PX: f32 = 152.0;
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
    pub notional: SmolStr,
    pub quantity: SmolStr,
    pub contracts: SmolStr,
    pub time: SmolStr,
}

#[derive(Clone, Debug)]
pub struct HoverCardPayload {
    pub venue_icon: IconName,
    pub venue_name: SmolStr,
    pub symbol: SmolStr,
    pub position_side: PositionSide,
    pub side_text: SmolStr,
    pub tier: LiquidationTier,
    pub tier_badge_text: SmolStr,
    pub price: SmolStr,
    pub notional: SmolStr,
    pub quantity: SmolStr,
    pub contracts: SmolStr,
    pub time: SmolStr,
}

fn card_visual(theme: &Theme, visible: bool) -> VisualStyle {
    let p = theme.palette;
    VisualStyle::default()
        .with_background(blend_over(p.glass_overlay, p.canvas))
        .with_border(px(1.0), Color::srgb(1.0, 1.0, 1.0, 0.09))
        .with_radius(theme.radius.overlay)
        .with_shadow(p.overlay_shadow)
        .with_opacity(if visible { 1.0 } else { 0.0 })
}

fn badge_visual(theme: &Theme, is_positive_impact: bool, tier: LiquidationTier) -> VisualStyle {
    let col = theme.market_color(is_positive_impact);
    let (bg_a, border_a, opacity) = match tier {
        LiquidationTier::Normal => (0.0, 0.0, 0.0),
        LiquidationTier::Large => (0.16, 0.40, 1.0),
        LiquidationTier::Whale => (0.28, 0.65, 1.0),
    };
    VisualStyle::default()
        .with_background(col.with_opacity(bg_a))
        .with_border(px(1.0), col.with_opacity(border_a))
        .with_radius(theme.radius.micro)
        .with_opacity(opacity)
}

fn title_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Label, color);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn sub_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Micro, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn badge_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Micro, color);
    ts.align = TextAlign::Center;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn label_text_style(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Micro, theme.palette.text_muted);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn value_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Micro, color);
    ts.align = TextAlign::End;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

pub struct ForceOrderHoverCard {
    root: NodeId,
    venue_icon_node: NodeId,
    symbol_node: NodeId,
    tier_badge_box: NodeId,
    tier_badge_text: NodeId,
    side_node: NodeId,
    venue_name_node: NodeId,
    label_nodes: [NodeId; 5],
    value_nodes: [NodeId; 5],
    visible: bool,
    last_origin: Option<LogicalPoint>,
    last_icon: Option<IconName>,
    last_symbol: SmolStr,
    last_venue_name: SmolStr,
    last_side: Option<PositionSide>,
    last_side_text: SmolStr,
    last_tier: LiquidationTier,
    last_tier_text: SmolStr,
    last_labels: [SmolStr; 5],
    last_values: [SmolStr; 5],
}

impl ForceOrderHoverCard {
    pub fn mount(ui: &mut UiContext<'_>) -> Self {
        let win_root = ui.root();
        let vis = card_visual(&ui.theme, false);
        let root = ui.mount_box(
            win_root,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(HOVER_CARD_WIDTH_PX))
                .height(px(HOVER_CARD_HEIGHT_PX))
                .padding(LogicalEdges::xy(px(10.0), px(6.0)))
                .gap(px(0.0), px(2.0))
                .justify_center()
                .overflow_hidden(),
            vis,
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
                .height(px(20.0))
                .flex_shrink(0.0)
                .align_center()
                .gap(px(6.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(head, true);
        ui.set_a11y_hidden(head, true);

        let venue_icon_node = Icon::new(IconName::BrandBinance)
            .size(px(12.0))
            .color(ui.theme.palette.text_secondary)
            .mount(ui, head);
        ui.window.set_pointer_transparent(venue_icon_node, true);
        ui.set_a11y_hidden(venue_icon_node, true);

        let symbol_node = ui.mount_text_styled(
            head,
            SmolStr::new_static(""),
            title_text_style(&ui.theme, ui.theme.palette.text_primary),
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(symbol_node, true);
        ui.set_a11y_hidden(symbol_node, true);

        let tier_badge_box = ui.mount_box(
            head,
            LayoutStyle::default()
                .row()
                .width(px(46.0))
                .height(px(16.0))
                .flex_shrink(0.0)
                .align_center()
                .justify_center()
                .overflow_hidden(),
            badge_visual(&ui.theme, true, LiquidationTier::Normal),
        );
        ui.window.set_pointer_transparent(tier_badge_box, true);
        ui.set_a11y_hidden(tier_badge_box, true);

        let tier_badge_text = ui.mount_text_styled(
            tier_badge_box,
            SmolStr::new_static(""),
            badge_text_style(&ui.theme, ui.theme.market_color(true)),
            LayoutStyle::default()
                .width_percent(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(tier_badge_text, true);
        ui.set_a11y_hidden(tier_badge_text, true);

        let sub = ui.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(16.0))
                .flex_shrink(0.0)
                .align_center()
                .justify_between()
                .gap(px(6.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(sub, true);
        ui.set_a11y_hidden(sub, true);

        let side_node = ui.mount_text_styled(
            sub,
            SmolStr::new_static(""),
            sub_text_style(&ui.theme, ui.theme.market_color(true), TextAlign::Start),
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(side_node, true);
        ui.set_a11y_hidden(side_node, true);

        let venue_name_node = ui.mount_text_styled(
            sub,
            SmolStr::new_static(""),
            sub_text_style(&ui.theme, ui.theme.palette.text_muted, TextAlign::End),
            LayoutStyle::default()
                .width(px(76.0))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(venue_name_node, true);
        ui.set_a11y_hidden(venue_name_node, true);

        let lbl_ts = label_text_style(&ui.theme);
        let val_ts = value_text_style(&ui.theme, ui.theme.palette.text_primary);

        let (l0, v0) = mount_metric_row(ui, root, &lbl_ts, &val_ts);
        let (l1, v1) = mount_metric_row(ui, root, &lbl_ts, &val_ts);
        let (l2, v2) = mount_metric_row(ui, root, &lbl_ts, &val_ts);
        let (l3, v3) = mount_metric_row(ui, root, &lbl_ts, &val_ts);
        let (l4, v4) = mount_metric_row(ui, root, &lbl_ts, &val_ts);

        Self {
            root,
            venue_icon_node,
            symbol_node,
            tier_badge_box,
            tier_badge_text,
            side_node,
            venue_name_node,
            label_nodes: [l0, l1, l2, l3, l4],
            value_nodes: [v0, v1, v2, v3, v4],
            visible: false,
            last_origin: None,
            last_icon: None,
            last_symbol: SmolStr::new_static(""),
            last_venue_name: SmolStr::new_static(""),
            last_side: None,
            last_side_text: SmolStr::new_static(""),
            last_tier: LiquidationTier::Normal,
            last_tier_text: SmolStr::new_static(""),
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

    pub const fn last_origin(&self) -> Option<LogicalPoint> {
        self.last_origin
    }

    pub const fn symbol_node(&self) -> NodeId {
        self.symbol_node
    }

    pub const fn value_nodes(&self) -> &[NodeId; 5] {
        &self.value_nodes
    }

    pub fn update_labels(&mut self, window: &mut Window, theme: &Theme, labels: HoverCardLabels) {
        if !window.is_alive(self.root) {
            return;
        }
        let lbl_ts = label_text_style(theme);
        let next = [
            labels.price,
            labels.notional,
            labels.quantity,
            labels.contracts,
            labels.time,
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
        let is_pos = matches!(
            self.last_side.unwrap_or(PositionSide::Short),
            PositionSide::Short
        );
        let side_col = theme.market_color(is_pos);
        if let Some(icon) = self.last_icon {
            Icon::new(icon)
                .size(px(12.0))
                .color(theme.palette.text_secondary)
                .update_node(window, self.venue_icon_node, theme.palette.text_secondary);
        }
        window.set_text_content_paint_only(
            self.symbol_node,
            TextContent::styled(
                self.last_symbol.clone(),
                title_text_style(theme, theme.palette.text_primary),
            ),
        );
        let _ = window.set_visual_style(
            self.tier_badge_box,
            badge_visual(theme, is_pos, self.last_tier),
        );
        window.set_text_content_paint_only(
            self.tier_badge_text,
            TextContent::styled(
                self.last_tier_text.clone(),
                badge_text_style(theme, side_col),
            ),
        );
        window.set_text_content_paint_only(
            self.side_node,
            TextContent::styled(
                self.last_side_text.clone(),
                sub_text_style(theme, side_col, TextAlign::Start),
            ),
        );
        window.set_text_content_paint_only(
            self.venue_name_node,
            TextContent::styled(
                self.last_venue_name.clone(),
                sub_text_style(theme, theme.palette.text_muted, TextAlign::End),
            ),
        );

        let lbl_ts = label_text_style(theme);
        for (idx, &node) in self.label_nodes.iter().enumerate() {
            window.set_text_content_paint_only(
                node,
                TextContent::styled(self.last_labels[idx].clone(), lbl_ts.clone()),
            );
        }

        let price_ts = value_text_style(theme, side_col);
        let prim_ts = value_text_style(theme, theme.palette.text_primary);
        let sec_ts = value_text_style(theme, theme.palette.text_secondary);
        window.set_text_content_paint_only(
            self.value_nodes[0],
            TextContent::styled(self.last_values[0].clone(), price_ts),
        );
        window.set_text_content_paint_only(
            self.value_nodes[1],
            TextContent::styled(self.last_values[1].clone(), prim_ts.clone()),
        );
        window.set_text_content_paint_only(
            self.value_nodes[2],
            TextContent::styled(self.last_values[2].clone(), prim_ts),
        );
        window.set_text_content_paint_only(
            self.value_nodes[3],
            TextContent::styled(self.last_values[3].clone(), sec_ts.clone()),
        );
        window.set_text_content_paint_only(
            self.value_nodes[4],
            TextContent::styled(self.last_values[4].clone(), sec_ts),
        );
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
                .size(px(12.0))
                .color(theme.palette.text_secondary)
                .update_node(window, self.venue_icon_node, theme.palette.text_secondary);
        }
        if self.last_symbol != payload.symbol {
            self.last_symbol = payload.symbol.clone();
            window.set_text_content_paint_only(
                self.symbol_node,
                TextContent::styled(
                    payload.symbol,
                    title_text_style(theme, theme.palette.text_primary),
                ),
            );
        }
        if self.last_venue_name != payload.venue_name {
            self.last_venue_name = payload.venue_name.clone();
            window.set_text_content_paint_only(
                self.venue_name_node,
                TextContent::styled(
                    payload.venue_name,
                    sub_text_style(theme, theme.palette.text_muted, TextAlign::End),
                ),
            );
        }

        let is_pos = matches!(payload.position_side, PositionSide::Short);
        let side_changed = self.last_side != Some(payload.position_side);
        let side_col = theme.market_color(is_pos);
        if side_changed || self.last_side_text != payload.side_text {
            self.last_side = Some(payload.position_side);
            self.last_side_text = payload.side_text.clone();
            window.set_text_content_paint_only(
                self.side_node,
                TextContent::styled(
                    payload.side_text,
                    sub_text_style(theme, side_col, TextAlign::Start),
                ),
            );
        }

        let next_badge = if payload.tier == LiquidationTier::Normal {
            SmolStr::new_static("")
        } else {
            payload.tier_badge_text
        };
        if side_changed || self.last_tier != payload.tier {
            self.last_tier = payload.tier;
            let _ = window.set_visual_style(
                self.tier_badge_box,
                badge_visual(theme, is_pos, payload.tier),
            );
        }
        if side_changed || self.last_tier_text != next_badge {
            self.last_tier_text = next_badge.clone();
            window.set_text_content_paint_only(
                self.tier_badge_text,
                TextContent::styled(next_badge, badge_text_style(theme, side_col)),
            );
        }

        if side_changed || self.last_values[0] != payload.price {
            self.last_values[0] = payload.price.clone();
            window.set_text_content_paint_only(
                self.value_nodes[0],
                TextContent::styled(payload.price, value_text_style(theme, side_col)),
            );
        }
        if self.last_values[1] != payload.notional {
            self.last_values[1] = payload.notional.clone();
            window.set_text_content_paint_only(
                self.value_nodes[1],
                TextContent::styled(
                    payload.notional,
                    value_text_style(theme, theme.palette.text_primary),
                ),
            );
        }
        if self.last_values[2] != payload.quantity {
            self.last_values[2] = payload.quantity.clone();
            window.set_text_content_paint_only(
                self.value_nodes[2],
                TextContent::styled(
                    payload.quantity,
                    value_text_style(theme, theme.palette.text_primary),
                ),
            );
        }
        if self.last_values[3] != payload.contracts {
            self.last_values[3] = payload.contracts.clone();
            window.set_text_content_paint_only(
                self.value_nodes[3],
                TextContent::styled(
                    payload.contracts,
                    value_text_style(theme, theme.palette.text_secondary),
                ),
            );
        }
        if self.last_values[4] != payload.time {
            self.last_values[4] = payload.time.clone();
            window.set_text_content_paint_only(
                self.value_nodes[4],
                TextContent::styled(
                    payload.time,
                    value_text_style(theme, theme.palette.text_secondary),
                ),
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

fn mount_metric_row(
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
            .height(px(17.0))
            .flex_shrink(0.0)
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0))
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
            .width(px(92.0))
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
