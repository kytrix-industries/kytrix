use smol_str::SmolStr;

use crate::{
    color::Color,
    finance::numeric::NumericText,
    kit::{
        context::{UiContext, ls, row_bar},
        interactive::{attach_row_motion, wire_click_handler},
    },
    math::{LogicalEdges, px},
    style::{Cursor, GradientKind, GradientStyle, VisualStyle},
    text::shaper::TextAlign,
    theme::{SurfaceRole, clamp01},
    tree::{FocusPolicy, NodeId},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepthSide {
    Bid,
    Ask,
}

widget_struct! {
    pub struct DepthRow { flash: Option<bool> = None }
    new(
        price: impl Into<SmolStr> => price: SmolStr = price.into(),
        size: impl Into<SmolStr> => size: SmolStr = size.into(),
        total: impl Into<SmolStr> => total: SmolStr = total.into(),
        depth_ratio: f32 => depth_ratio: f32 = depth_ratio,
        side: DepthSide => side: DepthSide = side,
    )
    setters { const_some flash: bool; }
}

impl DepthRow {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let side_col = ctx.theme.market_color(matches!(self.side, DepthSide::Bid));
        let row_h = ctx.theme.chrome.compact_row_height;
        let row = ctx.mount_surface(
            parent,
            SurfaceRole::FlatRow,
            row_bar(row_h, px(8.0), 4.0)
                .padding(LogicalEdges::new(px(8.0), px(0.0), px(12.0), px(0.0)))
                .relative()
                .overflow_hidden(),
        );
        attach_row_motion(ctx, row, Color::TRANSPARENT, false);
        let pct = clamp01(self.depth_ratio);
        if pct > 0.005 {
            ctx.mount_box(
                row,
                ls().absolute()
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
            .color(side_col)
            .align(TextAlign::Start)
            .mount(
                ctx,
                row,
                ls().flex_grow(1.1).flex_basis(px(0.0)).min_width(px(0.0)),
            );
        NumericText::raw(self.size.clone())
            .color(ctx.theme.palette.text_primary)
            .dim_trailing_zeros(true)
            .mount(
                ctx,
                row,
                ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(0.0)),
            );
        NumericText::raw(self.total.clone())
            .color(ctx.theme.palette.text_muted)
            .mount(
                ctx,
                row,
                ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(0.0)),
            );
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
