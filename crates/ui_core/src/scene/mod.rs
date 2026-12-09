pub mod batch;
pub mod display_list;

pub use batch::{BatchPlan, RenderBatch};
pub use display_list::{
    BackdropBlurItem, ChartDrawItem, DisplayList, DrawItem, EffectQuad, GlyphQuad, GlyphRunMeta,
    GpuClipEntry, ImageDrawItem, SolidQuad,
};
use smallvec::SmallVec;

use crate::{
    animation::{AnimationTimeline, MotionTable},
    chart::{ChartStore, TessellatedChart},
    color::Color,
    math::{Affine2D, CornerRadii, DeviceRect, LogicalRect, ScaleFactor, Vec2, dp, px},
    resources::{ImageFit, ImageStore},
    style::{Clip, Cursor, GradientKind},
    text::{GlyphAtlas, GlyphKey, RasterMode, TextShaper, TextStore, TextStyle},
    tree::{
        DomTree, NodeId, NodeKind,
        hitbox::{HitClip, Hitbox, HitboxList},
        scroll::ScrollStore,
    },
};

pub struct PaintContext<'a> {
    pub tree: &'a DomTree,
    pub scroll: &'a ScrollStore,
    pub texts: &'a TextStore,
    pub charts: &'a ChartStore,
    pub images: &'a ImageStore,
    pub shaper: &'a mut TextShaper,
    pub atlas: &'a mut GlyphAtlas,
    pub timeline: &'a AnimationTimeline,
    pub motion: &'a mut MotionTable,
    pub scale: ScaleFactor,
    pub viewport_px: [u32; 2],
    pub clear_color: Color,
    pub gpu_fence: u64,
    pub raster_mode: RasterMode,
}

pub fn paint_scene(ctx: &mut PaintContext<'_>, dl: &mut DisplayList, hitboxes: &mut HitboxList) {
    dl.reset(ctx.viewport_px, ctx.clear_color);
    hitboxes.clear();
    ctx.motion.clear();
    let root = ctx.tree.root();
    let mut hit_clips = SmallVec::<[HitClip; 4]>::new();
    paint_node(
        ctx,
        dl,
        hitboxes,
        &mut hit_clips,
        root,
        Vec2::ZERO,
        Affine2D::IDENTITY,
        1.0,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_node(
    ctx: &mut PaintContext<'_>,
    dl: &mut DisplayList,
    hitboxes: &mut HitboxList,
    hit_clips: &mut SmallVec<[HitClip; 4]>,
    node: NodeId,
    scroll_offset: Vec2,
    parent_transform: Affine2D,
    inherited_opacity: f32,
) {
    let Some(layout_style) = ctx.tree.layout_style(node) else {
        return;
    };
    if layout_style.taffy.display == taffy::style::Display::None {
        return;
    }
    let Some(geom) = ctx.tree.geometry(node) else {
        return;
    };
    let visual = ctx.tree.visual_style(node);
    let node_opacity = visual.map_or(1.0, |v| v.opacity).clamp(0.0, 1.0);
    if node_opacity <= 0.0 || inherited_opacity <= 0.0 {
        return;
    }

    let dpr = ctx.scale.value().max(1.0);
    let logical_rect = LogicalRect::new(
        px(geom.world_rect.origin.x.value() - scroll_offset.x),
        px(geom.world_rect.origin.y.value() - scroll_offset.y),
        geom.world_rect.size.width,
        geom.world_rect.size.height,
    );
    let dev_rect = [
        logical_rect.origin.x.value() * dpr,
        logical_rect.origin.y.value() * dpr,
        logical_rect.size.width.value() * dpr,
        logical_rect.size.height.value() * dpr,
    ];

    let snap = ctx.timeline.node_motion(node);
    let has_motion = snap.opacity.is_some()
        || snap.translate != Vec2::ZERO
        || snap.scale != Vec2::ONE
        || snap.rotate_rad != 0.0
        || snap.fill.is_some()
        || snap.border_color.is_some();
    let motion_id = if has_motion {
        let pivot = Vec2::new(
            dev_rect[0] + dev_rect[2] * 0.5,
            dev_rect[1] + dev_rect[3] * 0.5,
        );
        ctx.motion.bind_node(node, pivot, snap)
    } else {
        0
    };

    let motion_slot = ctx.motion.get(motion_id);
    let world_transform = parent_transform.then(motion_slot.affine());
    let local_opacity = snap.opacity.unwrap_or(node_opacity);
    let needs_layer = local_opacity < 0.999 && ctx.tree.child_count(node) > 0;
    let effective_opacity = if needs_layer {
        1.0
    } else {
        inherited_opacity * local_opacity
    };

    if needs_layer {
        dl.push_layer(dev_rect, local_opacity * inherited_opacity, motion_id);
    }

    let radii = visual.map_or(CornerRadii::ZERO, |v| v.corner_radius);
    let dev_radii = [
        radii.top_left.value() * dpr,
        radii.top_right.value() * dpr,
        radii.bottom_right.value() * dpr,
        radii.bottom_left.value() * dpr,
    ];

    let clip_id_before = dl.current_clip();
    let clip_pushed = match layout_style.clip {
        Clip::None => false,
        Clip::Bounds => {
            dl.push_clip(dev_rect, [0.0; 4]);
            hit_clips.push(HitClip {
                rect: logical_rect,
                radii: CornerRadii::ZERO,
            });
            true
        }
        Clip::Rounded(r) => {
            dl.push_clip(
                dev_rect,
                [
                    r.top_left.value() * dpr,
                    r.top_right.value() * dpr,
                    r.bottom_right.value() * dpr,
                    r.bottom_left.value() * dpr,
                ],
            );
            hit_clips.push(HitClip {
                rect: logical_rect,
                radii: r,
            });
            true
        }
    };

    let inherited_style = ctx.tree.inherited_style(node);
    let pointer_transparent = ctx.tree.rare(node).is_some_and(|r| r.pointer_transparent);
    let pointer_events = !pointer_transparent && inherited_style.is_none_or(|s| s.pointer_events);
    let enabled = inherited_style.is_none_or(|s| s.enabled);
    let cursor = inherited_style.map_or(Cursor::Default, |s| s.cursor);
    if pointer_events {
        let world_aabb = if world_transform.is_identity() {
            logical_rect
        } else {
            world_transform.transform_rect(logical_rect)
        };
        hitboxes.push(Hitbox {
            node,
            local_rect: logical_rect,
            world_aabb,
            world_transform,
            corner_radii: radii,
            clips: hit_clips.clone(),
            pointer_events,
            enabled,
            cursor,
            opaque: true,
        });
    }

    if let Some(vis) = visual {
        if vis.backdrop_blur.value() > 0.0 && dev_rect[2] > 0.5 && dev_rect[3] > 0.5 {
            dl.emit_backdrop_blur(BackdropBlurItem {
                rect: dev_rect,
                radii: dev_radii,
                blur_px: vis.backdrop_blur.value() * dpr,
                clip_id: clip_id_before,
                motion_id,
                _pad: 0,
            });
        }
        let has_shadow = vis.shadow.is_some_and(|s| {
            !s.color.is_transparent() && (s.blur.value() > 0.0 || s.spread.value() != 0.0)
        });
        let has_border = vis.border.width.value() > 0.0 && !vis.border.color.is_transparent();
        let has_rim = vis.rim.is_some();
        let is_gradient = vis.gradient.is_some();
        let fill_override = snap.fill;

        if has_shadow || has_border || has_rim || is_gradient {
            let (fill_a, fill_b, grad_kind, grad_angle) = if let Some(c) = fill_override {
                (
                    c.with_opacity(effective_opacity).to_premul_linear().0,
                    [0.0; 4],
                    0,
                    0.0,
                )
            } else if let Some(g) = vis.gradient {
                let (k, angle) = match g.kind {
                    GradientKind::Horizontal => (1, 0.0),
                    GradientKind::Vertical => (2, std::f32::consts::FRAC_PI_2),
                    GradientKind::Radial => (3, std::f32::consts::FRAC_PI_4),
                };
                (
                    g.start.with_opacity(effective_opacity).to_premul_linear().0,
                    g.end.with_opacity(effective_opacity).to_premul_linear().0,
                    k,
                    angle,
                )
            } else if !vis.background.is_transparent() {
                (
                    vis.background
                        .with_opacity(effective_opacity)
                        .to_premul_linear()
                        .0,
                    [0.0; 4],
                    0,
                    0.0,
                )
            } else {
                ([0.0; 4], [0.0; 4], 0, 0.0)
            };

            let border = vis.border;
            let (rim_primary, rim_secondary, rim_sheen, rim_params, base_border_color, bw_px) =
                if let Some(rim) = vis.rim {
                    let dir = rim.light_dir();
                    let bw = if border.width.value() > 0.0 {
                        border.width.value() * dpr
                    } else {
                        1.0 * dpr
                    };
                    (
                        rim.peak_primary
                            .with_opacity(effective_opacity)
                            .to_premul_linear()
                            .0,
                        rim.peak_secondary
                            .with_opacity(effective_opacity)
                            .to_premul_linear()
                            .0,
                        rim.interior_sheen
                            .with_opacity(effective_opacity)
                            .to_premul_linear()
                            .0,
                        [dir.x, dir.y, (rim.falloff_px * dpr).max(4.0), 1.0],
                        snap.border_color
                            .unwrap_or(rim.base_hairline)
                            .with_opacity(effective_opacity)
                            .to_premul_linear()
                            .0,
                        bw,
                    )
                } else {
                    (
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        snap.border_color
                            .unwrap_or(border.color)
                            .with_opacity(effective_opacity)
                            .to_premul_linear()
                            .0,
                        border.width.value() * dpr,
                    )
                };
            let shadow = vis.shadow.unwrap_or_default();
            let shadow_color = shadow
                .color
                .with_opacity(effective_opacity)
                .to_premul_linear()
                .0;
            dl.emit_effect_quad(EffectQuad {
                rect: dev_rect,
                radii: dev_radii,
                fill_a,
                fill_b,
                border_color: base_border_color,
                shadow_color,
                rim_primary,
                rim_secondary,
                rim_sheen,
                rim_params,
                border_width: bw_px,
                shadow_blur: shadow.blur.value() * dpr,
                shadow_spread: shadow.spread.value() * dpr,
                gradient_angle: grad_angle,
                shadow_offset: [shadow.offset.x.value() * dpr, shadow.offset.y.value() * dpr],
                gradient_kind: grad_kind,
                clip_id: clip_id_before,
                motion_id,
                flags: 0,
                _pad: [0; 2],
            });
        } else {
            let solid_color = fill_override
                .or_else(|| (!vis.background.is_transparent()).then_some(vis.background));
            if let Some(c) = solid_color
                && !c.is_transparent()
            {
                dl.emit_solid_quad(SolidQuad {
                    rect: dev_rect,
                    radii: dev_radii,
                    color: c.with_opacity(effective_opacity).to_premul_linear().0,
                    clip_id: clip_id_before,
                    motion_id,
                    flags: 0,
                    _pad: 0,
                });
            }
        }
    }

    let kind = ctx.tree.kind(node).unwrap_or(NodeKind::Box);
    if matches!(kind, NodeKind::Text(_))
        && let Some(content) = ctx.texts.get(node)
        && !content.text.is_empty()
    {
        let mut style = content.style_override.clone().unwrap_or_else(|| {
            ctx.tree
                .inherited_style(node)
                .map(|s| TextStyle::from_inherited(s.as_ref()))
                .unwrap_or_default()
        });
        if let Some(fg) = snap.foreground {
            style.color = fg;
        }
        style.color = style.color.with_opacity(effective_opacity);
        let max_w =
            (logical_rect.size.width.value() > 0.0).then_some(logical_rect.size.width.value());
        let shaped = ctx
            .shaper
            .shape(&content.text, &content.spans, &style, max_w);
        let atlas_size = ctx.atlas.page_size() as f32;
        for line in &shaped.lines {
            for run in &line.runs {
                let run_color = run
                    .color
                    .with_opacity(effective_opacity)
                    .to_premul_linear()
                    .0;
                let run_id = dl.push_glyph_run_meta(GlyphRunMeta {
                    color: run_color,
                    clip_id: dl.current_clip(),
                    motion_id,
                    atlas_size,
                    flags: 0,
                });
                let dev_font_size = run.font_size * dpr;
                for g in &run.glyphs {
                    let gx_dev = dev_rect[0] + g.x * dpr;
                    let gy_dev = dev_rect[1] + (run.baseline + g.y) * dpr;
                    let subpx_x = ((gx_dev.fract().rem_euclid(1.0) * 4.0).floor() as u8).min(3);
                    let key = GlyphKey::new(
                        run.font_key,
                        g.glyph_id,
                        dev_font_size,
                        subpx_x,
                        run.skew_deg,
                        ctx.raster_mode,
                    );
                    if let Some(entry) =
                        ctx.atlas
                            .get_or_rasterize(&run.font_data, key, ctx.gpu_fence)
                    {
                        let px_x = gx_dev.floor() + entry.bearing_x as f32;
                        let px_y = gy_dev.round() - entry.bearing_y as f32;
                        dl.emit_glyph_quad(GlyphQuad::new(
                            px_x,
                            px_y,
                            entry.x,
                            entry.y,
                            entry.width,
                            entry.height,
                            run_id,
                            entry.page,
                            entry.kind == crate::text::AtlasKind::Color,
                            entry.is_subpixel,
                        ));
                    }
                }
                if run.underline && run.advance > 0.0 {
                    let ux = dev_rect[0] + run.x_start * dpr;
                    let uy = dev_rect[1] + (run.baseline + run.descent * 0.35) * dpr;
                    dl.emit_solid_quad(SolidQuad {
                        rect: [ux, uy, run.advance * dpr, (1.0 * dpr).max(1.0)],
                        radii: [0.0; 4],
                        color: run_color,
                        clip_id: dl.current_clip(),
                        motion_id,
                        flags: 0,
                        _pad: 0,
                    });
                }
                if run.strikethrough && run.advance > 0.0 {
                    let sx = dev_rect[0] + run.x_start * dpr;
                    let sy = dev_rect[1] + (run.baseline - run.ascent * 0.35) * dpr;
                    dl.emit_solid_quad(SolidQuad {
                        rect: [sx, sy, run.advance * dpr, (1.0 * dpr).max(1.0)],
                        radii: [0.0; 4],
                        color: run_color,
                        clip_id: dl.current_clip(),
                        motion_id,
                        flags: 0,
                        _pad: 0,
                    });
                }
            }
        }
    }

    if matches!(kind, NodeKind::Image(_))
        && let Some(img) = ctx.images.get(node)
        && img.image.width > 0
        && img.image.height > 0
        && dev_rect[2] > 0.5
        && dev_rect[3] > 0.5
    {
        let iw = img.image.width as f32;
        let ih = img.image.height as f32;
        let bw = dev_rect[2];
        let bh = dev_rect[3];
        let (draw_rect, uv) = match img.fit {
            ImageFit::Fill => (dev_rect, [0.0, 0.0, 1.0, 1.0]),
            ImageFit::Contain => {
                let s = (bw / iw).min(bh / ih);
                let rw = iw * s;
                let rh = ih * s;
                let rx = dev_rect[0] + (bw - rw) * 0.5;
                let ry = dev_rect[1] + (bh - rh) * 0.5;
                ([rx, ry, rw, rh], [0.0, 0.0, 1.0, 1.0])
            }
            ImageFit::Cover => {
                let s = (bw / iw).max(bh / ih);
                let rw = iw * s;
                let rh = ih * s;
                let u_span = (bw / rw).clamp(0.0, 1.0);
                let v_span = (bh / rh).clamp(0.0, 1.0);
                let u0 = (1.0 - u_span) * 0.5;
                let v0 = (1.0 - v_span) * 0.5;
                (dev_rect, [u0, v0, u0 + u_span, v0 + v_span])
            }
        };
        let tint_lin = img
            .tint
            .with_opacity(effective_opacity)
            .to_premul_linear()
            .0;
        dl.emit_image(ImageDrawItem {
            rect: draw_rect,
            radii: dev_radii,
            uv,
            tint: tint_lin,
            resource_id: img.resource_id,
            image: std::sync::Arc::clone(&img.image),
            clip_id: dl.current_clip(),
            motion_id,
        });
    }

    if matches!(kind, NodeKind::Chart(_))
        && let Some(chart_content) = ctx.charts.get(node)
    {
        let mut tess = TessellatedChart::default();
        tess.build_from_content(chart_content, logical_rect.origin, ctx.scale);
        if !tess.is_empty() {
            let bounds = DeviceRect::from_origin_size(
                dp(dev_rect[0].floor() as i32),
                dp(dev_rect[1].floor() as i32),
                dev_rect[2].ceil() as i32,
                dev_rect[3].ceil() as i32,
            );
            dl.emit_chart(ChartDrawItem {
                bounds,
                clip_id: dl.current_clip(),
                motion_id,
                vertices: tess.vertices,
                indices: tess.indices,
            });
        }
    }

    let child_scroll = if let Some(s) = ctx.scroll.get(node) {
        Vec2::new(
            scroll_offset.x + s.offset.x.value(),
            scroll_offset.y + s.offset.y.value(),
        )
    } else {
        scroll_offset
    };

    let mut children: Vec<(i32, usize, NodeId)> = Vec::new();
    let mut c = ctx.tree.first_child(node);
    let mut order = 0usize;
    while let Some(child_id) = c {
        let z = ctx.tree.rare(child_id).map_or(0, |r| r.z_index);
        children.push((z, order, child_id));
        order += 1;
        c = ctx.tree.next_sibling(child_id);
    }
    if children.iter().any(|(z, _, _)| *z != 0) {
        children.sort_by_key(|&(z, ord, _)| (z, ord));
    }

    for (_, _, child_id) in children {
        paint_node(
            ctx,
            dl,
            hitboxes,
            hit_clips,
            child_id,
            child_scroll,
            world_transform,
            effective_opacity,
        );
    }

    if clip_pushed {
        dl.pop_clip();
        hit_clips.pop();
    }
    if needs_layer {
        dl.pop_layer();
    }
}
