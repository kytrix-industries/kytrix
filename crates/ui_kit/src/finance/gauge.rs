use std::f32::consts::PI;

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    chart::{ChartContent, ChartLayer, ColoredMesh, ColoredVertex, DiscInstance},
    color::Color,
    math::{LogicalEdges, LogicalPoint, LogicalPx, px},
    tree::NodeId,
};

use crate::{
    kit::context::{UiContext, col_g, ls},
    theme::TextRole,
};

widget_struct! {
    pub struct ArcGauge {}
    new(
        score: u8 => score: u8 = score.min(100),
        label: impl Into<SmolStr> => label: SmolStr = label.into(),
        width: LogicalPx => width: LogicalPx = width,
        height: LogicalPx => height: LogicalPx = height,
        band_colors: [Color; 5] => band_colors: [Color; 5] = band_colors,
    )
    setters {}
}

impl ArcGauge {
    pub fn build_chart(&self, ctx: &UiContext<'_>) -> ChartContent {
        let mut content = ChartContent::default();
        let (w, h) = (self.width.value(), self.height.value());
        if !(w >= 96.0 && h >= 72.0) {
            return content;
        }
        let (cx, cy) = (w * 0.5, h * 0.80);
        let outer_r = (w * 0.42).min(h * 0.68).max(24.0);
        let thick = (outer_r * 0.16).clamp(6.0, 14.0);
        let inner_r = (outer_r - thick).max(8.0);
        let (mid_r, cap_r, band_span, steps) =
            ((inner_r + outer_r) * 0.5, thick * 0.5, PI / 5.0, 16usize);
        let mut vertices = Vec::with_capacity(5 * (steps + 1) * 2);
        let mut indices = Vec::with_capacity(5 * steps * 6);
        let mut discs = Vec::with_capacity(12);
        for (i, &col) in self.band_colors.iter().enumerate() {
            let (a0, a1) = (
                PI + i as f32 * band_span + 0.0225,
                PI + (i + 1) as f32 * band_span - 0.0225,
            );
            let v_base = vertices.len() as u32;
            for s in 0..=steps {
                let (sa, ca) = (a0 + (a1 - a0) * (s as f32 / steps as f32)).sin_cos();
                vertices.push(ColoredVertex::new(
                    cx + inner_r * ca,
                    cy + inner_r * sa,
                    col,
                ));
                vertices.push(ColoredVertex::new(
                    cx + outer_r * ca,
                    cy + outer_r * sa,
                    col,
                ));
            }
            for s in 0..steps {
                let b = v_base + (s * 2) as u32;
                indices.extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
            }
            for a in [a0, a1] {
                let (sa, ca) = a.sin_cos();
                discs.push(DiscInstance::new(
                    LogicalPoint::new(px(cx + mid_r * ca), px(cy + mid_r * sa)),
                    cap_r,
                    col,
                ));
            }
        }
        let (st, ct) = (PI + PI * (self.score as f32 / 100.0)).sin_cos();
        let dot_pt = LogicalPoint::new(px(cx + mid_r * ct), px(cy + mid_r * st));
        let dot_r = (thick * 0.66).clamp(4.0, 9.0);
        let p = &ctx.theme.palette;
        discs.push(DiscInstance::new(
            dot_pt,
            (dot_r + 3.0).clamp(6.0, 14.0),
            p.content,
        ));
        discs.push(
            DiscInstance::new(dot_pt, dot_r, p.text_primary)
                .with_glow(p.glow.beacon_width, p.glow.beacon_alpha),
        );
        content
            .layers
            .push(ChartLayer::Mesh(ColoredMesh { vertices, indices }));
        content.layers.push(ChartLayer::Discs(discs));
        content
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let host = ctx.mount_box_plain(
            parent,
            ls().column()
                .relative()
                .size(self.width, self.height)
                .align_center()
                .justify_end()
                .overflow_hidden(),
        );
        if self.width.value() >= 96.0 && self.height.value() >= 72.0 {
            let chart = self.build_chart(ctx);
            ctx.mount_chart(
                host,
                chart,
                ls().absolute()
                    .inset_all(px(0.0))
                    .size(self.width, self.height),
            );
        }
        let readout = ctx.mount_box_plain(
            host,
            col_g(2.0)
                .align_center()
                .padding(LogicalEdges::xy(px(4.0), px(8.0))),
        );
        ctx.text(
            readout,
            format_smolstr!("{}", self.score),
            TextRole::Kpi,
            ctx.theme.palette.text_primary,
        );
        ctx.text(
            readout,
            self.label.clone(),
            TextRole::Label,
            self.band_colors[((self.score as usize) / 20).min(4)],
        );
        host
    }
}
