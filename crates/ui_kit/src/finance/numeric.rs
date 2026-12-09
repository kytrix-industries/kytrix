use std::sync::Arc;

use smol_str::SmolStr;
use ui_core::{
    color::Color,
    style::{LayoutStyle, VisualStyle},
    text::{TextAlign, TextContent, TextSpan},
    tree::{NodeId, NodeKind},
};

use crate::{
    controls::{Badge, BadgeTone},
    kit::{UiContext, format_percent, format_price, split_trailing_zeros},
    theme::TextRole,
};

pub struct NumericText {
    pub text: SmolStr,
    pub role: TextRole,
    pub color: Option<Color>,
    pub align: TextAlign,
    pub dim_trailing_zeros: bool,
    pub unit: Option<SmolStr>,
}

impl NumericText {
    pub fn from_price(value: f64, decimals: usize) -> Self {
        Self {
            text: format_price(value, decimals),
            role: TextRole::Numeric,
            color: None,
            align: TextAlign::End,
            dim_trailing_zeros: false,
            unit: None,
        }
    }

    pub fn raw(text: impl Into<SmolStr>) -> Self {
        Self {
            text: text.into(),
            role: TextRole::Numeric,
            color: None,
            align: TextAlign::End,
            dim_trailing_zeros: false,
            unit: None,
        }
    }

    pub const fn role(mut self, role: TextRole) -> Self {
        self.role = role;
        self
    }

    pub const fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    pub const fn align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }

    pub const fn dim_trailing_zeros(mut self, enabled: bool) -> Self {
        self.dim_trailing_zeros = enabled;
        self
    }

    pub fn unit(mut self, unit: impl Into<SmolStr>) -> Self {
        self.unit = Some(unit.into());
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId, layout: LayoutStyle) -> NodeId {
        let base_col = self.color.unwrap_or(ctx.theme.palette.text_primary);
        let mut style = ctx.theme.text_style(self.role, base_col);
        style.align = self.align;
        style.tabular_nums = true;

        let mut full = String::with_capacity(self.text.len() + 8);
        let mut spans = Vec::new();
        if self.dim_trailing_zeros {
            let parts = split_trailing_zeros(self.text.as_str());
            full.push_str(parts.main.as_str());
            if !parts.trailing_zeros.is_empty() {
                let start = full.len();
                full.push_str(parts.trailing_zeros.as_str());
                let end = full.len();
                spans.push(TextSpan {
                    start,
                    end,
                    color: Some(ctx.theme.palette.text_dim),
                    font_weight: None,
                    font_slant: None,
                    underline: None,
                });
            }
        } else {
            full.push_str(self.text.as_str());
        }

        if let Some(u) = &self.unit {
            let start = full.len();
            full.push(' ');
            full.push_str(u.as_str());
            let end = full.len();
            spans.push(TextSpan {
                start,
                end,
                color: Some(ctx.theme.palette.text_muted),
                font_weight: None,
                font_slant: None,
                underline: None,
            });
        }

        let node = ctx
            .window
            .tree
            .create_node(
                parent,
                NodeKind::Text(UiContext::alloc_text_id()),
                Arc::new(layout),
                VisualStyle::default_arc(),
            )
            .expect("numeric text node");
        ctx.window.texts.set(
            node,
            TextContent {
                text: full.into(),
                spans,
                style_override: Some(style),
                version: 1,
            },
        );
        ctx.window.mark_scene_dirty();
        node
    }
}

pub struct PriceDelta {
    pub percent: f64,
    pub decimals: usize,
    pub as_badge: bool,
    pub flash_on_mount: bool,
}

impl PriceDelta {
    pub const fn percent(percent: f64) -> Self {
        Self {
            percent,
            decimals: 2,
            as_badge: true,
            flash_on_mount: false,
        }
    }

    pub const fn decimals(mut self, decimals: usize) -> Self {
        self.decimals = decimals;
        self
    }

    pub const fn inline(mut self) -> Self {
        self.as_badge = false;
        self
    }

    pub const fn flash_on_mount(mut self, enabled: bool) -> Self {
        self.flash_on_mount = enabled;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let positive = self.percent >= 0.0;
        let text = format_percent(self.percent, self.decimals, true);
        let node = if self.as_badge {
            Badge::new(text)
                .tone(if positive {
                    BadgeTone::Up
                } else {
                    BadgeTone::Down
                })
                .mount(ctx, parent)
        } else {
            let host = ctx.mount_box(
                parent,
                LayoutStyle::default().row().align_center(),
                VisualStyle::default().with_radius(ctx.theme.radius.micro),
            );
            let mut ts = ctx
                .theme
                .text_style(TextRole::Numeric, ctx.theme.market_color(positive));
            ts.align = TextAlign::End;
            ctx.mount_text_styled(host, text, ts, LayoutStyle::default());
            host
        };
        if self.flash_on_mount {
            ctx.trigger_tick_flash(node, positive);
        }
        node
    }
}
