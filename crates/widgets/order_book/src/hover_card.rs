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

use crate::book::BookSide;

pub const HOVER_CARD_WIDTH_PX: f32 = 224.0;
pub const HOVER_CARD_HEIGHT_PX: f32 = 76.0;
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

fn card_visual(theme: &Theme, visible: bool) -> VisualStyle {
    let p = theme.palette;
    VisualStyle::default()
        .with_background(blend_over(p.glass_overlay, p.canvas))
        .with_border(px(1.0), Color::srgb(1.0, 1.0, 1.0, 0.09))
        .with_radius(theme.radius.overlay)
        .with_shadow(p.overlay_shadow)
        .with_opacity(if visible { 1.0 } else { 0.0 })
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

pub struct HoverSummaryCard {
    root: NodeId,
    avg_label: NodeId,
    avg_value: NodeId,
    sum_label: NodeId,
    sum_value: NodeId,
    total_label: NodeId,
    total_value: NodeId,
    visible: bool,
    last_origin: Option<LogicalPoint>,
    last_avg_side: Option<BookSide>,
    last_labels: (SmolStr, SmolStr, SmolStr),
    last_values: (SmolStr, SmolStr, SmolStr),
}

impl HoverSummaryCard {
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

        let lbl_ts = label_text_style(&ui.theme);
        let val_ts = value_text_style(&ui.theme, ui.theme.palette.text_primary);

        let (avg_label, avg_value) = mount_metric_row(ui, root, &lbl_ts, &val_ts);
        let (sum_label, sum_value) = mount_metric_row(ui, root, &lbl_ts, &val_ts);
        let (total_label, total_value) = mount_metric_row(ui, root, &lbl_ts, &val_ts);

        Self {
            root,
            avg_label,
            avg_value,
            sum_label,
            sum_value,
            total_label,
            total_value,
            visible: false,
            last_origin: None,
            last_avg_side: None,
            last_labels: (
                SmolStr::new_static(""),
                SmolStr::new_static(""),
                SmolStr::new_static(""),
            ),
            last_values: (
                SmolStr::new_static(""),
                SmolStr::new_static(""),
                SmolStr::new_static(""),
            ),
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

    pub fn update_labels(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        avg: SmolStr,
        sum: SmolStr,
        total: SmolStr,
    ) {
        if !window.is_alive(self.root) {
            return;
        }
        let lbl_ts = label_text_style(theme);
        if self.last_labels.0 != avg {
            self.last_labels.0 = avg.clone();
            window.set_text_content_paint_only(
                self.avg_label,
                TextContent::styled(avg, lbl_ts.clone()),
            );
        }
        if self.last_labels.1 != sum {
            self.last_labels.1 = sum.clone();
            window.set_text_content_paint_only(
                self.sum_label,
                TextContent::styled(sum, lbl_ts.clone()),
            );
        }
        if self.last_labels.2 != total {
            self.last_labels.2 = total.clone();
            window
                .set_text_content_paint_only(self.total_label, TextContent::styled(total, lbl_ts));
        }
    }

    pub fn apply_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.root) {
            return;
        }
        let _ = window.set_visual_style(self.root, card_visual(theme, self.visible));
        let lbl_ts = label_text_style(theme);
        let prim_ts = value_text_style(theme, theme.palette.text_primary);
        let avg_col = match self.last_avg_side {
            Some(side) => theme.market_color(matches!(side, BookSide::Bid)),
            None => theme.palette.text_primary,
        };
        let avg_ts = value_text_style(theme, avg_col);
        window.set_text_content_paint_only(
            self.avg_label,
            TextContent::styled(self.last_labels.0.clone(), lbl_ts.clone()),
        );
        window.set_text_content_paint_only(
            self.sum_label,
            TextContent::styled(self.last_labels.1.clone(), lbl_ts.clone()),
        );
        window.set_text_content_paint_only(
            self.total_label,
            TextContent::styled(self.last_labels.2.clone(), lbl_ts),
        );
        window.set_text_content_paint_only(
            self.avg_value,
            TextContent::styled(self.last_values.0.clone(), avg_ts),
        );
        window.set_text_content_paint_only(
            self.sum_value,
            TextContent::styled(self.last_values.1.clone(), prim_ts.clone()),
        );
        window.set_text_content_paint_only(
            self.total_value,
            TextContent::styled(self.last_values.2.clone(), prim_ts),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        side: BookSide,
        avg: SmolStr,
        sum: SmolStr,
        total: SmolStr,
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
        let side_changed = self.last_avg_side != Some(side);
        if self.last_values.0 != avg || side_changed {
            self.last_values.0 = avg.clone();
            self.last_avg_side = Some(side);
            let avg_col = theme.market_color(matches!(side, BookSide::Bid));
            window.set_text_content_paint_only(
                self.avg_value,
                TextContent::styled(avg, value_text_style(theme, avg_col)),
            );
        }
        if self.last_values.1 != sum {
            self.last_values.1 = sum.clone();
            window.set_text_content_paint_only(
                self.sum_value,
                TextContent::styled(sum, value_text_style(theme, theme.palette.text_primary)),
            );
        }
        if self.last_values.2 != total {
            self.last_values.2 = total.clone();
            window.set_text_content_paint_only(
                self.total_value,
                TextContent::styled(total, value_text_style(theme, theme.palette.text_primary)),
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
            .height(px(19.0))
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
            .width(px(86.0))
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
