use smol_str::SmolStr;

use crate::{app::Window, kit::context::UiContext, tooltip::TooltipContent, tree::NodeId};

#[derive(Clone, Debug, PartialEq)]
pub struct Tooltip {
    content: TooltipContent,
}

impl Tooltip {
    pub fn plain(text: impl Into<SmolStr>) -> Self {
        Self {
            content: TooltipContent::plain(text),
        }
    }

    pub fn rich(content: TooltipContent) -> Self {
        Self { content }
    }

    pub fn tabular_nums(mut self, enabled: bool) -> Self {
        self.content = self.content.with_tabular_nums(enabled);
        self
    }

    pub fn attach(&self, ctx: &mut UiContext<'_>, target: NodeId) {
        ctx.set_tooltip_content(target, self.content.clone());
    }

    pub fn attach_dynamic(
        ctx: &mut UiContext<'_>,
        target: NodeId,
        builder: impl Fn() -> Option<TooltipContent> + 'static,
    ) {
        ctx.set_dynamic_tooltip(target, builder);
    }

    pub fn clear(window: &mut Window, target: NodeId) {
        window.clear_tooltip(target);
    }
}
