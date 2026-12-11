use smol_str::SmolStr;
use ui_core::{
    color::Color,
    style::LayoutStyle,
    text::shaper::{TextAlign, TextSpan},
    tree::NodeId,
};

use crate::{kit::context::UiContext, theme::TextRole};

widget_struct! {
    pub struct NumericText {
        role: TextRole = TextRole::Numeric,
        color: Option<Color> = None,
        align: TextAlign = TextAlign::End,
        dim_trailing_zeros: bool = false,
        unit: Option<SmolStr> = None,
    }
    new(text: impl Into<SmolStr> => text: SmolStr = text.into())
    setters {
        const role: TextRole;
        const_some color: Color;
        const align: TextAlign;
        const dim_trailing_zeros: bool;
        into_some unit: SmolStr;
    }
}

impl NumericText {
    pub fn raw(text: impl Into<SmolStr>) -> Self {
        Self::new(text)
    }
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId, layout: LayoutStyle) -> NodeId {
        let p = ctx.theme.palette;
        let mut style = ctx
            .theme
            .text_style(self.role, self.color.unwrap_or(p.text_primary));
        (style.align, style.tabular_nums) = (self.align, true);
        let mut spans = Vec::new();
        let col_span = |start, end, c| TextSpan {
            start,
            end,
            color: Some(c),
            font_weight: None,
            font_slant: None,
            underline: None,
        };
        if self.dim_trailing_zeros
            && let Some(dot) = self.text.find('.')
        {
            let frac = &self.text[dot + 1..];
            let trimmed = frac.trim_end_matches('0').len();
            if trimmed < frac.len() {
                spans.push(col_span(dot + 1 + trimmed, self.text.len(), p.text_dim));
            }
        }
        let text = if let Some(u) = &self.unit {
            let full = smol_str::format_smolstr!("{} {u}", self.text);
            spans.push(col_span(self.text.len(), full.len(), p.text_muted));
            full
        } else {
            self.text.clone()
        };
        ctx.mount_rich_text(parent, text, spans, style, layout)
    }
}
