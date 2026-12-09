use std::f32::consts::PI;

use smol_str::SmolStr;
use ui_core::{
    chart::{ChartContent, ChartLayer, ColoredMesh, ColoredVertex, DiscInstance},
    color::Color,
    math::{LogicalPoint, LogicalPx, px},
    style::{LayoutStyle, VisualStyle},
    tree::NodeId,
};

use crate::{kit::UiContext, theme::TextRole};

pub struct ArcGauge {
    pub score: u8,
    pub label: SmolStr,
    pub width: LogicalPx,
    pub height: LogicalPx,
    pub band_colors: [Color; 5],
}

impl ArcGauge {
    pub fn new(
        score: u8,
        label: impl Into<SmolStr>,
        width: LogicalPx,
        height: LogicalPx,
        band_colors: [Color; 5],
    ) -> Self {
        Self {
            score: score.min(100),
            label: label.into(),
            width,
            height,
            band_colors,
        }
    }

    pub fn build_chart(&self, ctx: &UiContext<'_>) -> ChartContent {
        let mut content = ChartContent::default();
        let w = self.width.value();
        let h = self.height.value();
        if w < 96.0 || h < 72.0 {
            return content;
        }
        let cx = w * 0.5;
        let cy = h * 0.80;
        let outer_r = (w * 0.42).min(h * 0.68).max(24.0);
        let thickness = (outer_r * 0.16).clamp(6.0, 14.0);
        let inner_r = (outer_r - thickness).max(8.0);
        let mid_r = (inner_r + outer_r) * 0.5;
        let gap_rad = 0.045f32;
        let band_span = PI / 5.0;

        for (i, &col) in self.band_colors.iter().enumerate() {
            let a0 = PI + i as f32 * band_span + gap_rad * 0.5;
            let a1 = PI + (i + 1) as f32 * band_span - gap_rad * 0.5;
            if a1 <= a0 {
                continue;
            }
            let steps = 16usize;
            let mut vertices = Vec::with_capacity((steps + 1) * 2);
            let mut indices = Vec::with_capacity(steps * 6);
            for s in 0..=steps {
                let t = s as f32 / steps as f32;
                let a = a0 + (a1 - a0) * t;
                let (sin_a, cos_a) = a.sin_cos();
                vertices.push(ColoredVertex::new(
                    cx + inner_r * cos_a,
                    cy + inner_r * sin_a,
                    col,
                ));
                vertices.push(ColoredVertex::new(
                    cx + outer_r * cos_a,
                    cy + outer_r * sin_a,
                    col,
                ));
            }
            for s in 0..steps {
                let base = (s * 2) as u32;
                indices.extend_from_slice(&[
                    base,
                    base + 1,
                    base + 2,
                    base + 2,
                    base + 1,
                    base + 3,
                ]);
            }
            content
                .layers
                .push(ChartLayer::Mesh(ColoredMesh { vertices, indices }));
            let cap_r = thickness * 0.5;
            content.layers.push(ChartLayer::Discs(vec![
                DiscInstance::new(
                    LogicalPoint::new(px(cx + mid_r * a0.cos()), px(cy + mid_r * a0.sin())),
                    cap_r,
                    col,
                ),
                DiscInstance::new(
                    LogicalPoint::new(px(cx + mid_r * a1.cos()), px(cy + mid_r * a1.sin())),
                    cap_r,
                    col,
                ),
            ]));
        }

        let frac = (self.score as f32 / 100.0).clamp(0.0, 1.0);
        let theta = PI + PI * frac;
        let dot_x = cx + mid_r * theta.cos();
        let dot_y = cy + mid_r * theta.sin();
        let dot_r = (thickness * 0.66).clamp(4.0, 9.0);
        let halo_r = (dot_r + 3.0).clamp(6.0, 14.0);
        let glow = ctx.theme.palette.glow;
        content.layers.push(ChartLayer::Discs(vec![
            DiscInstance::new(
                LogicalPoint::new(px(dot_x), px(dot_y)),
                halo_r,
                ctx.theme.palette.sunken,
            ),
            DiscInstance::new(
                LogicalPoint::new(px(dot_x), px(dot_y)),
                dot_r,
                ctx.theme.palette.text_primary,
            )
            .with_glow(glow.beacon_width, glow.beacon_alpha),
        ]));
        content
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let host = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .relative()
                .size(self.width, self.height)
                .align_center()
                .justify_end()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        if self.width.value() >= 96.0 && self.height.value() >= 72.0 {
            let chart = self.build_chart(ctx);
            ctx.mount_chart(
                host,
                chart,
                LayoutStyle::default()
                    .absolute()
                    .inset_all(px(0.0))
                    .size(self.width, self.height),
            );
        }
        let readout = ctx.mount_box(
            host,
            LayoutStyle::default()
                .column()
                .align_center()
                .padding(ui_core::math::LogicalEdges::xy(px(4.0), px(8.0)))
                .gap(px(0.0), px(2.0)),
            VisualStyle::default(),
        );
        let band_idx = ((self.score as usize) / 20).min(4);
        ctx.mount_text(
            readout,
            SmolStr::new(self.score.to_string()),
            TextRole::Kpi,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        ctx.mount_text(
            readout,
            self.label.clone(),
            TextRole::Label,
            self.band_colors[band_idx],
            LayoutStyle::default(),
        );
        host
    }
}
