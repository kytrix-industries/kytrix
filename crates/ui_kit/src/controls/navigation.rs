use ui_core::{
    style::LayoutStyle,
    tree::{NodeId, ScrollAxes},
};

use crate::kit::context::UiContext;

widget_struct! {
    pub struct ScrollArea { layout: LayoutStyle = LayoutStyle::default().column().fill(), axes: ScrollAxes = ScrollAxes::Vertical }
    new()
    setters { val layout: LayoutStyle; const axes: ScrollAxes; }
}

impl Default for ScrollArea {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollArea {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId) {
        let outer = ctx.mount_box_plain(parent, self.layout.clone().relative().overflow_hidden());
        let viewport = ctx.mount_box_plain(
            outer,
            LayoutStyle::default().column().fill().overflow_scroll(),
        );
        ctx.window.scroll.set_scroll(viewport, self.axes);
        ctx.set_a11y(viewport, accesskit::Role::ScrollView, "scroll area", None);
        (outer, viewport)
    }
}
