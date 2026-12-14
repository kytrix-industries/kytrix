use market_model::TradeSide;
use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::Window,
    color::Color,
    kit::context::UiContext,
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{TextRole, Theme, blend_over},
    tree::NodeId,
};

pub const HOVER_CARD_WIDTH_PX: f32 = 236.0;
pub const HOVER_CARD_HEIGHT_PX: f32 = 122.0;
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
    pub amount: SmolStr,
    pub notional: SmolStr,
    pub time: SmolStr,
    pub fills: SmolStr,
}

#[derive(Clone, Debug)]
pub struct HoverCardPayload {
    pub side: TradeSide,
    pub side_text: SmolStr,
    pub is_whale: bool,
    pub whale_badge_text: SmolStr,
    pub price: SmolStr,
    pub amount: SmolStr,
    pub notional: SmolStr,
    pub time: SmolStr,
    pub fills: SmolStr,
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

fn badge_visual(theme: &Theme, side: TradeSide, shown: bool) -> VisualStyle {
    let col = theme.market_color(side == TradeSide::Buy);
    VisualStyle::default()
        .with_background(col.with_opacity(0.18))
        .with_border(px(1.0), col.with_opacity(0.42))
        .with_radius(theme.radius.micro)
        .with_opacity(if shown { 1.0 } else { 0.0 })
}

fn header_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Micro, color);
    ts.align = TextAlign::Start;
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
    ts.overflow = TextOverflow::Clip;
    ts
}

pub struct HoverDetailCard {
    root: NodeId,
    side_node: NodeId,
    whale_badge_box: NodeId,
    whale_badge_text: NodeId,
    price_label: NodeId,
    price_value: NodeId,
    amount_label: NodeId,
    amount_value: NodeId,
    notional_label: NodeId,
    notional_value: NodeId,
    time_label: NodeId,
    time_value: NodeId,
    fills_label: NodeId,
    fills_value: NodeId,
    visible: bool,
    last_origin: Option<LogicalPoint>,
    last_side: Option<TradeSide>,
    last_side_text: SmolStr,
    last_whale: bool,
    last_whale_text: SmolStr,
    last_labels: [SmolStr; 5],
    last_values: [SmolStr; 5],
}

impl HoverDetailCard {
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
                .gap(px(0.0), px(1.5))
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
                .height(px(19.0))
                .flex_shrink(0.0)
                .align_center()
                .justify_between()
                .gap(px(6.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(head, true);
        ui.set_a11y_hidden(head, true);

        let side_node = ui.mount_text_styled(
            head,
            SmolStr::new_static(""),
            header_text_style(&ui.theme, ui.theme.palette.text_primary),
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(side_node, true);
        ui.set_a11y_hidden(side_node, true);

        let whale_badge_box = ui.mount_box(
            head,
            LayoutStyle::default()
                .row()
                .width(px(48.0))
                .height(px(16.0))
                .flex_shrink(0.0)
                .align_center()
                .justify_center()
                .overflow_hidden(),
            badge_visual(&ui.theme, TradeSide::Buy, false),
        );
        ui.window.set_pointer_transparent(whale_badge_box, true);
        ui.set_a11y_hidden(whale_badge_box, true);

        let whale_badge_text = ui.mount_text_styled(
            whale_badge_box,
            SmolStr::new_static(""),
            badge_text_style(&ui.theme, ui.theme.market_color(true)),
            LayoutStyle::default()
                .width_percent(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(whale_badge_text, true);
        ui.set_a11y_hidden(whale_badge_text, true);

        let lbl_ts = label_text_style(&ui.theme);
        let val_ts = value_text_style(&ui.theme, ui.theme.palette.text_primary);

        let (price_label, price_value) = mount_metric_row(ui, root, &lbl_ts, &val_ts);
        let (amount_label, amount_value) = mount_metric_row(ui, root, &lbl_ts, &val_ts);
        let (notional_label, notional_value) = mount_metric_row(ui, root, &lbl_ts, &val_ts);
        let (time_label, time_value) = mount_metric_row(ui, root, &lbl_ts, &val_ts);
        let (fills_label, fills_value) = mount_metric_row(ui, root, &lbl_ts, &val_ts);

        Self {
            root,
            side_node,
            whale_badge_box,
            whale_badge_text,
            price_label,
            price_value,
            amount_label,
            amount_value,
            notional_label,
            notional_value,
            time_label,
            time_value,
            fills_label,
            fills_value,
            visible: false,
            last_origin: None,
            last_side: None,
            last_side_text: SmolStr::new_static(""),
            last_whale: false,
            last_whale_text: SmolStr::new_static(""),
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

    pub fn update_labels(&mut self, window: &mut Window, theme: &Theme, labels: HoverCardLabels) {
        if !window.is_alive(self.root) {
            return;
        }
        let lbl_ts = label_text_style(theme);
        let nodes = [
            self.price_label,
            self.amount_label,
            self.notional_label,
            self.time_label,
            self.fills_label,
        ];
        let next = [
            labels.price,
            labels.amount,
            labels.notional,
            labels.time,
            labels.fills,
        ];
        for (idx, (node, text)) in nodes.into_iter().zip(next).enumerate() {
            if self.last_labels[idx] != text {
                self.last_labels[idx] = text.clone();
                window.set_text_content_paint_only(node, TextContent::styled(text, lbl_ts.clone()));
            }
        }
    }

    pub fn apply_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.root) {
            return;
        }
        let _ = window.set_visual_style(self.root, card_visual(theme, self.visible));
        let side = self.last_side.unwrap_or(TradeSide::Buy);
        let side_col = theme.market_color(side == TradeSide::Buy);
        let _ = window.set_visual_style(
            self.whale_badge_box,
            badge_visual(theme, side, self.last_whale),
        );
        window.set_text_content_paint_only(
            self.side_node,
            TextContent::styled(
                self.last_side_text.clone(),
                header_text_style(theme, side_col),
            ),
        );
        window.set_text_content_paint_only(
            self.whale_badge_text,
            TextContent::styled(
                self.last_whale_text.clone(),
                badge_text_style(theme, side_col),
            ),
        );

        let lbl_ts = label_text_style(theme);
        let prim_ts = value_text_style(theme, theme.palette.text_primary);
        let sec_ts = value_text_style(theme, theme.palette.text_secondary);
        let price_ts = value_text_style(theme, side_col);

        let label_nodes = [
            self.price_label,
            self.amount_label,
            self.notional_label,
            self.time_label,
            self.fills_label,
        ];
        for (idx, node) in label_nodes.into_iter().enumerate() {
            window.set_text_content_paint_only(
                node,
                TextContent::styled(self.last_labels[idx].clone(), lbl_ts.clone()),
            );
        }

        window.set_text_content_paint_only(
            self.price_value,
            TextContent::styled(self.last_values[0].clone(), price_ts),
        );
        window.set_text_content_paint_only(
            self.amount_value,
            TextContent::styled(self.last_values[1].clone(), prim_ts.clone()),
        );
        window.set_text_content_paint_only(
            self.notional_value,
            TextContent::styled(self.last_values[2].clone(), prim_ts),
        );
        window.set_text_content_paint_only(
            self.time_value,
            TextContent::styled(self.last_values[3].clone(), sec_ts.clone()),
        );
        window.set_text_content_paint_only(
            self.fills_value,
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

        let side_changed = self.last_side != Some(payload.side);
        let side_col = theme.market_color(payload.side == TradeSide::Buy);
        if side_changed || self.last_side_text != payload.side_text {
            self.last_side = Some(payload.side);
            self.last_side_text = payload.side_text.clone();
            window.set_text_content_paint_only(
                self.side_node,
                TextContent::styled(payload.side_text, header_text_style(theme, side_col)),
            );
        }

        let next_badge_text = if payload.is_whale {
            payload.whale_badge_text
        } else {
            SmolStr::new_static("")
        };
        if side_changed || self.last_whale != payload.is_whale {
            self.last_whale = payload.is_whale;
            let _ = window.set_visual_style(
                self.whale_badge_box,
                badge_visual(theme, payload.side, payload.is_whale),
            );
        }
        if side_changed || self.last_whale_text != next_badge_text {
            self.last_whale_text = next_badge_text.clone();
            window.set_text_content_paint_only(
                self.whale_badge_text,
                TextContent::styled(next_badge_text, badge_text_style(theme, side_col)),
            );
        }

        if side_changed || self.last_values[0] != payload.price {
            self.last_values[0] = payload.price.clone();
            window.set_text_content_paint_only(
                self.price_value,
                TextContent::styled(payload.price, value_text_style(theme, side_col)),
            );
        }
        if self.last_values[1] != payload.amount {
            self.last_values[1] = payload.amount.clone();
            window.set_text_content_paint_only(
                self.amount_value,
                TextContent::styled(
                    payload.amount,
                    value_text_style(theme, theme.palette.text_primary),
                ),
            );
        }
        if self.last_values[2] != payload.notional {
            self.last_values[2] = payload.notional.clone();
            window.set_text_content_paint_only(
                self.notional_value,
                TextContent::styled(
                    payload.notional,
                    value_text_style(theme, theme.palette.text_primary),
                ),
            );
        }
        if self.last_values[3] != payload.time {
            self.last_values[3] = payload.time.clone();
            window.set_text_content_paint_only(
                self.time_value,
                TextContent::styled(
                    payload.time,
                    value_text_style(theme, theme.palette.text_secondary),
                ),
            );
        }
        if self.last_values[4] != payload.fills {
            self.last_values[4] = payload.fills.clone();
            window.set_text_content_paint_only(
                self.fills_value,
                TextContent::styled(
                    payload.fills,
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
            .width(px(88.0))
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
