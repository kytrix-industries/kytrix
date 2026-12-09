use crate::{
    app::pacer::PacerStats,
    color::Color,
    math::{ScaleFactor, px},
    render::RenderStats,
    scene::{DisplayList, GlyphQuad, GlyphRunMeta, SolidQuad},
    text::{GlyphAtlas, GlyphKey, RasterMode, TextShaper, TextStyle},
};

#[derive(Clone, Debug, Default)]
pub struct DebugHud {
    pub enabled: bool,
}

impl DebugHud {
    pub fn new(enabled: bool) -> Self {
        Self { enabled }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn emit_overlay(
        &self,
        dl: &mut DisplayList,
        shaper: &mut TextShaper,
        atlas: &mut GlyphAtlas,
        scale: ScaleFactor,
        pacer: PacerStats,
        last_render: RenderStats,
        gpu_fence: u64,
    ) {
        if !self.enabled {
            return;
        }
        let dpr = scale.value().max(1.0);
        let pad_x = 8.0 * dpr;
        let pad_y = 8.0 * dpr;
        let box_w = 270.0 * dpr;
        let box_h = 54.0 * dpr;

        dl.emit_solid_quad(SolidQuad {
            rect: [pad_x, pad_y, box_w, box_h],
            radii: [6.0 * dpr; 4],
            color: Color::rgba8(10, 14, 22, 215).to_premul_linear().0,
            clip_id: 0,
            motion_id: 0,
            flags: 0,
            _pad: 0,
        });

        let line1 = format!(
            "{} | {:.0}Hz | {:.2}ms | DC:{}",
            last_render.backend_name, pacer.refresh_hz, pacer.ema_frame_ms, last_render.draw_calls
        );
        let line2 = format!(
            "Q:{} E:{} G:{} T:{}",
            last_render.solid_quads,
            last_render.effect_quads,
            last_render.glyph_quads,
            last_render.chart_triangles
        );
        let text = format!("{line1}\n{line2}");
        let style = TextStyle {
            font_size: px(11.0),
            color: Color::hex(0x38BDF8),
            tabular_nums: true,
            ..Default::default()
        };
        let shaped = shaper.shape(&text, &[], &style, Some(254.0));
        let atlas_size = atlas.page_size() as f32;
        let ox = pad_x + 8.0 * dpr;
        let oy = pad_y + 6.0 * dpr;

        for line in &shaped.lines {
            for run in &line.runs {
                let run_id = dl.push_glyph_run_meta(GlyphRunMeta {
                    color: run.color.to_premul_linear().0,
                    clip_id: 0,
                    motion_id: 0,
                    atlas_size,
                    flags: 0,
                });
                let dev_font_size = run.font_size * dpr;
                for g in &run.glyphs {
                    let gx_dev = ox + g.x * dpr;
                    let gy_dev = oy + (run.baseline + g.y) * dpr;
                    let subpx_x = ((gx_dev.fract().rem_euclid(1.0) * 4.0).floor() as u8).min(3);
                    let key = GlyphKey::new(
                        run.font_key,
                        g.glyph_id,
                        dev_font_size,
                        subpx_x,
                        run.skew_deg,
                        RasterMode::Grayscale,
                    );
                    if let Some(entry) = atlas.get_or_rasterize(&run.font_data, key, gpu_fence) {
                        dl.emit_glyph_quad(GlyphQuad::new(
                            gx_dev.floor() + entry.bearing_x as f32,
                            gy_dev.round() - entry.bearing_y as f32,
                            entry.x,
                            entry.y,
                            entry.width,
                            entry.height,
                            run_id,
                            entry.page,
                            false,
                            false,
                        ));
                    }
                }
            }
        }
    }
}
