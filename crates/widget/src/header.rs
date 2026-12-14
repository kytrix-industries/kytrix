use ui::{
    kit::context::UiContext,
    math::px,
    style::{LayoutStyle, VisualStyle},
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneHeaderSlots {
    pub leading: NodeId,
    pub trailing: NodeId,
}

pub fn mount_split_header(ctx: &mut UiContext<'_>, header_slot: NodeId) -> PaneHeaderSlots {
    ctx.set_layout_style(
        header_slot,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .height_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(4.0), px(0.0))
            .overflow_hidden(),
    );
    let leading = ctx.mount_box(
        header_slot,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .height_percent(1.0)
            .align_center()
            .gap(px(4.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    let trailing = ctx.mount_box(
        header_slot,
        LayoutStyle::default()
            .row()
            .flex_shrink(0.0)
            .height_percent(1.0)
            .align_center()
            .gap(px(4.0), px(0.0)),
        VisualStyle::default(),
    );
    PaneHeaderSlots { leading, trailing }
}

pub fn mount_trailing_header(ctx: &mut UiContext<'_>, header_slot: NodeId) -> NodeId {
    ctx.set_layout_style(
        header_slot,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .height_percent(1.0)
            .align_center()
            .justify_end()
            .gap(px(4.0), px(0.0))
            .overflow_hidden(),
    );
    header_slot
}

pub fn mount_leading_header(ctx: &mut UiContext<'_>, header_slot: NodeId) -> NodeId {
    ctx.set_layout_style(
        header_slot,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .height_percent(1.0)
            .align_center()
            .gap(px(4.0), px(0.0))
            .overflow_hidden(),
    );
    header_slot
}
