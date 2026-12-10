use smol_str::SmolStr;
use ui_core::{
    color::Color,
    math::{LogicalEdges, px},
    style::{Cursor, GradientKind, GradientStyle, LayoutStyle, VisualStyle},
    text::TextAlign,
    tree::{FocusPolicy, NodeId},
};

use crate::{
    finance::NumericText,
    kit::{UiContext, attach_row_motion, wire_click_handler},
    theme::{SurfaceRole, TextRole},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepthSide {
    Bid,
    Ask,
}

pub struct DepthRow {
    pub price: SmolStr,
    pub size: SmolStr,
    pub total: SmolStr,
    pub depth_ratio: f32,
    pub side: DepthSide,
    pub flash: Option<bool>,
}

impl DepthRow {
    pub fn new(
        price: impl Into<SmolStr>,
        size: impl Into<SmolStr>,
        total: impl Into<SmolStr>,
        depth_ratio: f32,
        side: DepthSide,
    ) -> Self {
        Self {
            price: price.into(),
            size: size.into(),
            total: total.into(),
            depth_ratio,
            side,
            flash: None,
        }
    }

    pub const fn flash(mut self, positive: bool) -> Self {
        self.flash = Some(positive);
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let is_up = matches!(self.side, DepthSide::Bid);
        let side_col = ctx.theme.market_color(is_up);
        let row_h = ctx.theme.density.row_height;
        let row = ctx.mount_surface(
            parent,
            SurfaceRole::FlatRow,
            LayoutStyle::default()
                .row()
                .relative()
                .width_percent(1.0)
                .height(row_h)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .overflow_hidden(),
        );
        attach_row_motion(ctx, row, Color::TRANSPARENT, false);

        let pct = self.depth_ratio.clamp(0.0, 1.0);
        if pct > 0.005 {
            ctx.mount_box(
                row,
                LayoutStyle::default()
                    .absolute()
                    .inset_right_top(px(0.0), px(1.0))
                    .width_percent(pct)
                    .height(px((row_h.value() - 2.0).max(2.0))),
                VisualStyle::default().with_gradient(GradientStyle {
                    kind: GradientKind::Horizontal,
                    start: side_col.with_opacity(0.015),
                    end: side_col.with_opacity(0.095),
                }),
            );
        }

        NumericText::raw(self.price.clone())
            .role(TextRole::Numeric)
            .color(side_col)
            .align(TextAlign::Start)
            .mount(ctx, row, LayoutStyle::default().flex_grow(1.1));
        NumericText::raw(self.size.clone())
            .role(TextRole::Numeric)
            .color(ctx.theme.palette.text_primary)
            .align(TextAlign::End)
            .dim_trailing_zeros(true)
            .mount(ctx, row, LayoutStyle::default().flex_grow(1.0));
        NumericText::raw(self.total.clone())
            .role(TextRole::Numeric)
            .color(ctx.theme.palette.text_muted)
            .align(TextAlign::End)
            .mount(ctx, row, LayoutStyle::default().flex_grow(1.0));

        if let Some(pos) = self.flash {
            ctx.trigger_tick_flash(row, pos);
        }
        row
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: impl FnMut() + 'static,
    ) -> NodeId {
        let row = self.mount(ctx, parent);
        ctx.set_cursor(row, Cursor::Pointer);
        ctx.set_focusable(row, FocusPolicy::TabStop);
        wire_click_handler(ctx, row, false, on_click);
        row
    }
}
