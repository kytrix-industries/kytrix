use crate::scene::display_list::{DisplayList, DrawItem, EffectQuad, GlyphQuad, SolidQuad};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RenderBatch {
    SolidQuads {
        start: u32,
        count: u32,
    },
    EffectQuads {
        start: u32,
        count: u32,
    },
    GlyphQuads {
        start: u32,
        count: u32,
        page: u16,
        is_color: bool,
        is_subpixel: bool,
    },
    Chart(u32),
    Image(u32),
    BackdropBlur(u32),
    PushLayer {
        bounds: [f32; 4],
        opacity: f32,
        clip_id: u32,
        motion_id: u32,
    },
    PopLayer,
}

#[derive(Clone, Debug, Default)]
pub struct BatchPlan {
    pub solid_quads: Vec<SolidQuad>,
    pub effect_quads: Vec<EffectQuad>,
    pub glyph_quads: Vec<GlyphQuad>,
    pub batches: Vec<RenderBatch>,
    pub draw_call_count: usize,
}

impl BatchPlan {
    pub fn build(dl: &DisplayList) -> Self {
        let mut plan = Self {
            solid_quads: Vec::with_capacity(dl.solid_quads.len()),
            effect_quads: Vec::with_capacity(dl.effect_quads.len()),
            glyph_quads: Vec::with_capacity(dl.glyph_quads.len()),
            batches: Vec::with_capacity(64),
            draw_call_count: 0,
        };

        type PendingGlyphBucket = ((u16, bool, bool), Vec<GlyphQuad>, [f32; 4]);
        let mut pending_solids: Vec<(SolidQuad, [f32; 4])> = Vec::new();
        let mut pending_effects: Vec<(EffectQuad, [f32; 4])> = Vec::new();
        let mut pending_glyphs: Vec<PendingGlyphBucket> = Vec::new();

        let flush_all = |plan: &mut Self,
                         pending_solids: &mut Vec<(SolidQuad, [f32; 4])>,
                         pending_effects: &mut Vec<(EffectQuad, [f32; 4])>,
                         pending_glyphs: &mut Vec<PendingGlyphBucket>| {
            if !pending_solids.is_empty() {
                let start = plan.solid_quads.len() as u32;
                let count = pending_solids.len() as u32;
                for (q, _) in pending_solids.drain(..) {
                    plan.solid_quads.push(q);
                }
                plan.batches.push(RenderBatch::SolidQuads { start, count });
                plan.draw_call_count += 1;
            }
            if !pending_effects.is_empty() {
                let start = plan.effect_quads.len() as u32;
                let count = pending_effects.len() as u32;
                for (q, _) in pending_effects.drain(..) {
                    plan.effect_quads.push(q);
                }
                plan.batches.push(RenderBatch::EffectQuads { start, count });
                plan.draw_call_count += 1;
            }
            for ((page, is_color, is_subpixel), quads, _) in pending_glyphs.drain(..) {
                if quads.is_empty() {
                    continue;
                }
                let start = plan.glyph_quads.len() as u32;
                let count = quads.len() as u32;
                plan.glyph_quads.extend(quads);
                plan.batches.push(RenderBatch::GlyphQuads {
                    start,
                    count,
                    page,
                    is_color,
                    is_subpixel,
                });
                plan.draw_call_count += 1;
            }
        };

        for &item in &dl.items {
            match item {
                DrawItem::SolidQuad(idx) => {
                    let q = dl.solid_quads[idx as usize];
                    let bounds = q.rect;
                    let overlaps_effect = pending_effects
                        .iter()
                        .any(|(_, b)| rects_overlap(*b, bounds));
                    let overlaps_glyph = pending_glyphs
                        .iter()
                        .any(|(_, _, b)| rects_overlap(*b, bounds));
                    if overlaps_effect || overlaps_glyph {
                        flush_all(
                            &mut plan,
                            &mut pending_solids,
                            &mut pending_effects,
                            &mut pending_glyphs,
                        );
                    }
                    pending_solids.push((q, bounds));
                }
                DrawItem::EffectQuad(idx) => {
                    let q = dl.effect_quads[idx as usize];
                    let pad = q.shadow_blur * 2.5
                        + q.shadow_spread.abs()
                        + q.shadow_offset[0].abs().max(q.shadow_offset[1].abs());
                    let bounds = [
                        q.rect[0] - pad,
                        q.rect[1] - pad,
                        q.rect[2] + pad * 2.0,
                        q.rect[3] + pad * 2.0,
                    ];
                    let overlaps_glyph = pending_glyphs
                        .iter()
                        .any(|(_, _, b)| rects_overlap(*b, bounds));
                    if overlaps_glyph {
                        flush_all(
                            &mut plan,
                            &mut pending_solids,
                            &mut pending_effects,
                            &mut pending_glyphs,
                        );
                    }
                    pending_effects.push((q, bounds));
                }
                DrawItem::GlyphRange {
                    start,
                    count,
                    page,
                    is_color,
                    is_subpixel,
                } => {
                    let slice = &dl.glyph_quads[start as usize..(start + count) as usize];
                    let mut bbox = [
                        f32::INFINITY,
                        f32::INFINITY,
                        f32::NEG_INFINITY,
                        f32::NEG_INFINITY,
                    ];
                    for g in slice {
                        bbox[0] = bbox[0].min(g.x);
                        bbox[1] = bbox[1].min(g.y);
                        bbox[2] = bbox[2].max(g.x + g.atlas_w() as f32);
                        bbox[3] = bbox[3].max(g.y + g.atlas_h() as f32);
                    }
                    let rect = [
                        bbox[0],
                        bbox[1],
                        (bbox[2] - bbox[0]).max(0.0),
                        (bbox[3] - bbox[1]).max(0.0),
                    ];
                    let key = (page, is_color, is_subpixel);
                    if let Some((_, existing_quads, existing_rect)) =
                        pending_glyphs.iter_mut().find(|(k, _, _)| *k == key)
                    {
                        existing_quads.extend_from_slice(slice);
                        *existing_rect = rect_union(*existing_rect, rect);
                    } else {
                        pending_glyphs.push((key, slice.to_vec(), rect));
                    }
                }
                DrawItem::Chart(idx) => {
                    flush_all(
                        &mut plan,
                        &mut pending_solids,
                        &mut pending_effects,
                        &mut pending_glyphs,
                    );
                    plan.batches.push(RenderBatch::Chart(idx));
                    plan.draw_call_count += 1;
                }
                DrawItem::Image(idx) => {
                    flush_all(
                        &mut plan,
                        &mut pending_solids,
                        &mut pending_effects,
                        &mut pending_glyphs,
                    );
                    plan.batches.push(RenderBatch::Image(idx));
                    plan.draw_call_count += 1;
                }
                DrawItem::BackdropBlur(idx) => {
                    flush_all(
                        &mut plan,
                        &mut pending_solids,
                        &mut pending_effects,
                        &mut pending_glyphs,
                    );
                    plan.batches.push(RenderBatch::BackdropBlur(idx));
                    plan.draw_call_count += 1;
                }
                DrawItem::PushLayer {
                    bounds,
                    opacity,
                    clip_id,
                    motion_id,
                } => {
                    flush_all(
                        &mut plan,
                        &mut pending_solids,
                        &mut pending_effects,
                        &mut pending_glyphs,
                    );
                    plan.batches.push(RenderBatch::PushLayer {
                        bounds,
                        opacity,
                        clip_id,
                        motion_id,
                    });
                }
                DrawItem::PopLayer => {
                    flush_all(
                        &mut plan,
                        &mut pending_solids,
                        &mut pending_effects,
                        &mut pending_glyphs,
                    );
                    plan.batches.push(RenderBatch::PopLayer);
                    plan.draw_call_count += 1;
                }
            }
        }

        flush_all(
            &mut plan,
            &mut pending_solids,
            &mut pending_effects,
            &mut pending_glyphs,
        );
        plan
    }
}

fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}

fn rect_union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let x0 = a[0].min(b[0]);
    let y0 = a[1].min(b[1]);
    let x1 = (a[0] + a[2]).max(b[0] + b[2]);
    let y1 = (a[1] + a[3]).max(b[1] + b[3]);
    [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)]
}
