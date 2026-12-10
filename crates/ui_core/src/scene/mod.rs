pub mod batch;
pub mod display_list;

use std::sync::Arc;

use ahash::AHashMap;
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
    layout::snap_hairline_px,
    math::{Affine2D, CornerRadii, DeviceRect, LogicalRect, ScaleFactor, Vec2, dp, px},
    resources::{ImageFit, ImageStore},
    style::{Clip, Cursor, GradientKind, NodeStateStyle},
    text::{
        GlyphAtlas, GlyphKey, RasterMode, ShapedParagraph, TextAlign, TextEditor, TextShaper,
        TextStore, TextStyle,
    },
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
    pub editors: &'a mut AHashMap<NodeId, TextEditor>,
    pub editor_layouts: &'a mut AHashMap<NodeId, Arc<ShapedParagraph>>,
    pub state_styles: &'a AHashMap<NodeId, NodeStateStyle>,
    pub focused_node: Option<NodeId>,
    pub focus_visible: bool,
    pub caret_visible: bool,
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

#[derive(Clone, Copy)]
struct PaintWalk {
    scroll_offset: Vec2,
    parent_transform: Affine2D,
    inherited_opacity: f32,
    parent_inherit_slot: u32,
}

pub fn paint_scene(ctx: &mut PaintContext<'_>, dl: &mut DisplayList, hitboxes: &mut HitboxList) {
    dl.reset(ctx.viewport_px, ctx.clear_color);
    hitboxes.clear();
    ctx.motion.clear();
    let root = ctx.tree.root();
    let mut hit_clips = SmallVec::<[HitClip; 4]>::new();
    let walk = PaintWalk {
        scroll_offset: Vec2::ZERO,
        parent_transform: Affine2D::IDENTITY,
        inherited_opacity: 1.0,
        parent_inherit_slot: 0,
    };
    paint_node(ctx, dl, hitboxes, &mut hit_clips, root, walk);
}

fn editor_node_for_text_node(
    editors: &AHashMap<NodeId, TextEditor>,
    text_node: NodeId,
) -> Option<NodeId> {
    if let Some(ed) = editors.get(&text_node)
        && ed.target_text_node().unwrap_or(text_node) == text_node
    {
        return Some(text_node);
    }
    editors
        .iter()
        .find_map(|(&id, ed)| (ed.target_text_node() == Some(text_node)).then_some(id))
}

fn paint_node(
    ctx: &mut PaintContext<'_>,
    dl: &mut DisplayList,
    hitboxes: &mut HitboxList,
    hit_clips: &mut SmallVec<[HitClip; 4]>,
    node: NodeId,
    walk: PaintWalk,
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
    if node_opacity <= 0.0 || walk.inherited_opacity <= 0.0 {
        return;
    }

    let dpr = ctx.scale.value().max(1.0);
    let scroll_x_px = (walk.scroll_offset.x * dpr).round();
    let scroll_y_px = (walk.scroll_offset.y * dpr).round();
    let dev_rect = [
        geom.physical_rect.origin.x.value() - scroll_x_px,
        geom.physical_rect.origin.y.value() - scroll_y_px,
        geom.physical_rect.size.width.value(),
        geom.physical_rect.size.height.value(),
    ];
    let logical_rect = LogicalRect::new(
        px(dev_rect[0] / dpr),
        px(dev_rect[1] / dpr),
        px(dev_rect[2] / dpr),
        px(dev_rect[3] / dpr),
    );

    let snap = ctx.timeline.node_motion(node);
    let state_style = ctx.state_styles.get(&node);
    let has_own_motion =
        !snap.is_identity() || ctx.timeline.has_any_for(node) || state_style.is_some();

    let (own_slot, inherit_slot) = if has_own_motion {
        let pivot = Vec2::new(
            dev_rect[0] + dev_rect[2] * 0.5,
            dev_rect[1] + dev_rect[3] * 0.5,
        );
        ctx.motion
            .bind_node_with_parent(node, walk.parent_inherit_slot, pivot, dpr, snap)
    } else {
        (walk.parent_inherit_slot, walk.parent_inherit_slot)
    };

    let motion_slot = ctx.motion.get(own_slot);
    let local_motion_affine = if own_slot != 0 {
        let aff = motion_slot.affine();
        Affine2D {
            m00: aff.m00,
            m01: aff.m01,
            tx: aff.tx / dpr,
            m10: aff.m10,
            m11: aff.m11,
            ty: aff.ty / dpr,
        }
    } else {
        Affine2D::IDENTITY
    };
    let world_transform = if own_slot != walk.parent_inherit_slot {
        local_motion_affine
    } else {
        walk.parent_transform
    };

    let has_backdrop = visual.is_some_and(|v| v.backdrop_blur.value() > 0.0);
    let needs_layer = !has_backdrop && node_opacity < 0.999 && ctx.tree.child_count(node) > 0;
    let effective_opacity = if needs_layer {
        1.0
    } else {
        walk.inherited_opacity * node_opacity
    };

    if needs_layer {
        dl.push_layer(dev_rect, node_opacity * walk.inherited_opacity, 0);
    }

    let radii = visual.map_or(CornerRadii::ZERO, |v| v.corner_radius);
    let dev_radii = [
        radii.top_left.value() * dpr,
        radii.top_right.value() * dpr,
        radii.bottom_right.value() * dpr,
        radii.bottom_left.value() * dpr,
    ];

    let clip_id_before = dl.current_clip();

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
                motion_id: own_slot,
                _pad: 0,
            });
        }
        let has_shadow = vis.shadow.is_some_and(|s| {
            !s.color.is_transparent() && (s.blur.value() > 0.0 || s.spread.value() != 0.0)
        });
        let has_inner_shadow = vis.inner_shadow.is_some_and(|s| {
            !s.color.is_transparent()
                && (s.blur.value() > 0.0
                    || s.spread.value() != 0.0
                    || s.offset.x.value().abs() > 0.0
                    || s.offset.y.value().abs() > 0.0)
        });
        let has_border = vis.border.width.value() > 0.0 && !vis.border.color.is_transparent();
        let has_rim = vis.rim.is_some();
        let is_gradient = vis.gradient.is_some();
        let animates_border = snap.border_color.is_some()
            || state_style.is_some_and(|s| {
                s.rest.border_color.is_some()
                    || s.hover.is_some_and(|t| t.border_color.is_some())
                    || s.pressed.is_some_and(|t| t.border_color.is_some())
                    || s.focused.is_some_and(|t| t.border_color.is_some())
            });
        let animates_fill = snap.fill.is_some()
            || state_style.is_some_and(|s| {
                s.rest.fill.is_some()
                    || s.hover.is_some_and(|t| t.fill.is_some())
                    || s.pressed.is_some_and(|t| t.fill.is_some())
                    || s.focused.is_some_and(|t| t.fill.is_some())
            });

        if has_shadow || has_inner_shadow || has_border || has_rim || is_gradient || animates_border
        {
            let (fill_a, fill_b, grad_kind, grad_angle) = if let Some(g) = vis.gradient {
                let (k, angle) = match g.kind {
                    GradientKind::Horizontal => (1, 0.0),
                    GradientKind::Vertical => (2, std::f32::consts::FRAC_PI_2),
                    GradientKind::Radial => (3, 0.0),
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
                    let bw = if border.width.value() > 0.0 {
                        snap_hairline_px(border.width.value(), dpr)
                    } else {
                        snap_hairline_px(1.0, dpr)
                    };
                    (
                        rim.top_highlight
                            .with_opacity(effective_opacity)
                            .to_premul_linear()
                            .0,
                        rim.side_highlight
                            .with_opacity(effective_opacity)
                            .to_premul_linear()
                            .0,
                        rim.inner_top_sheen
                            .with_opacity(effective_opacity)
                            .to_premul_linear()
                            .0,
                        [0.0, 0.0, (rim.sheen_depth_px * dpr).max(2.0), 1.0],
                        rim.bottom_hairline
                            .with_opacity(effective_opacity)
                            .to_premul_linear()
                            .0,
                        bw,
                    )
                } else {
                    let bw = if border.width.value() > 0.0 {
                        snap_hairline_px(border.width.value(), dpr)
                    } else if animates_border {
                        snap_hairline_px(1.0, dpr)
                    } else {
                        0.0
                    };
                    (
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        border
                            .color
                            .with_opacity(effective_opacity)
                            .to_premul_linear()
                            .0,
                        bw,
                    )
                };
            let shadow = vis.shadow.unwrap_or_default();
            let shadow_color = shadow
                .color
                .with_opacity(effective_opacity)
                .to_premul_linear()
                .0;
            let inner_shadow = vis.inner_shadow.unwrap_or_default();
            let inner_shadow_color = inner_shadow
                .color
                .with_opacity(effective_opacity)
                .to_premul_linear()
                .0;
            let inner_shadow_params = [
                inner_shadow.offset.x.value() * dpr,
                inner_shadow.offset.y.value() * dpr,
                inner_shadow.blur.value() * dpr,
                inner_shadow.spread.value() * dpr,
            ];
            dl.emit_effect_quad(EffectQuad {
                rect: dev_rect,
                radii: dev_radii,
                fill_a,
                fill_b,
                border_color: base_border_color,
                shadow_color,
                inner_shadow_color,
                inner_shadow_params,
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
                motion_id: own_slot,
                flags: 0,
                _pad: [0; 2],
            });
        } else if !vis.background.is_transparent() || animates_fill {
            dl.emit_solid_quad(SolidQuad {
                rect: dev_rect,
                radii: dev_radii,
                color: vis
                    .background
                    .with_opacity(effective_opacity)
                    .to_premul_linear()
                    .0,
                clip_id: clip_id_before,
                motion_id: own_slot,
                flags: 0,
                _pad: 0,
            });
        }
    }

    let clip_pushed = match layout_style.clip {
        Clip::None => false,
        Clip::Bounds => {
            dl.push_clip_with_motion(dev_rect, [0.0; 4], inherit_slot);
            hit_clips.push(HitClip {
                rect: logical_rect,
                radii: CornerRadii::ZERO,
            });
            true
        }
        Clip::Rounded(r) => {
            dl.push_clip_with_motion(
                dev_rect,
                [
                    r.top_left.value() * dpr,
                    r.top_right.value() * dpr,
                    r.bottom_right.value() * dpr,
                    r.bottom_left.value() * dpr,
                ],
                inherit_slot,
            );
            hit_clips.push(HitClip {
                rect: logical_rect,
                radii: r,
            });
            true
        }
    };

    let kind = ctx.tree.kind(node).unwrap_or(NodeKind::Box);
    if matches!(kind, NodeKind::Text(_)) {
        let ed_node_opt = editor_node_for_text_node(ctx.editors, node);
        let content_opt = ctx.texts.get(node);
        let should_paint_text =
            content_opt.is_some_and(|c| !c.text.is_empty()) || ed_node_opt.is_some();
        if should_paint_text {
            let empty_text = smol_str::SmolStr::new_static("");
            let (text_str, spans, style_override) = match content_opt {
                Some(c) => (&c.text, c.spans.as_slice(), c.style_override.as_ref()),
                None => (&empty_text, &[][..], None),
            };
            let mut style = style_override.cloned().unwrap_or_else(|| {
                ctx.tree
                    .inherited_style(node)
                    .map(|s| TextStyle::from_inherited(s.as_ref()))
                    .unwrap_or_default()
            });
            if let Some(fg) = snap.foreground {
                style.color = fg;
            }
            style.color = style.color.with_opacity(effective_opacity);
            let layout_w = geom
                .local_rect
                .size
                .width
                .value()
                .max(logical_rect.size.width.value());
            let end_caret_reserve = if ed_node_opt.is_some() && style.align == TextAlign::End {
                3.0
            } else {
                0.0
            };
            let max_w = (layout_w > 0.0).then_some((layout_w - end_caret_reserve).max(1.0) + 0.01);
            let shaped = ctx.shaper.shape(text_str, spans, &style, max_w);

            if let Some(ed_node) = ed_node_opt {
                ctx.editor_layouts.insert(ed_node, Arc::clone(&shaped));
                let is_focused = ctx.focused_node == Some(ed_node);
                let (
                    is_multiline,
                    scroll_offset,
                    show_ph,
                    ph_text,
                    ph_color,
                    caret_col,
                    sel_col,
                    sel,
                    caret_byte,
                    d_lo,
                    d_hi,
                ) = {
                    let ed = ctx.editors.get_mut(&ed_node).expect("editor exists");
                    if is_focused {
                        ed.ensure_caret_visible(logical_rect.size, &shaped);
                    }
                    let (lo, hi) = ed.selection().range();
                    (
                        ed.is_multiline(),
                        ed.scroll_offset(),
                        ed.should_show_placeholder(),
                        if ed.should_show_placeholder() {
                            smol_str::SmolStr::from(ed.placeholder())
                        } else {
                            smol_str::SmolStr::new_static("")
                        },
                        ed.placeholder_color(),
                        ed.caret_color(),
                        ed.selection_color(),
                        ed.selection(),
                        ed.effective_caret_byte(),
                        ed.buffer_byte_to_display_byte(lo),
                        ed.buffer_byte_to_display_byte(hi),
                    )
                };

                let font_size = style.font_size;
                let text_align = style.align;
                let default_line_h =
                    (font_size.value() * style.line_height).max(font_size.value() + 2.0);
                let ph_shaped = if show_ph {
                    let mut ph_style = style;
                    ph_style.color = ph_color.with_opacity(effective_opacity);
                    Some(ctx.shaper.shape(ph_text.as_str(), &[], &ph_style, max_w))
                } else {
                    None
                };
                let ref_line = ph_shaped
                    .as_deref()
                    .and_then(|ps| ps.lines.first())
                    .or_else(|| shaped.lines.first());
                let content_h = ref_line.map_or(default_line_h, |l| (l.bottom - l.top).max(1.0));
                let (x_off_px, y_off_px) = if !is_multiline {
                    let optical_mid_y = ref_line.map_or(default_line_h * 0.5, |l| {
                        optical_line_center_y(l, font_size.value())
                    });
                    (
                        -(scroll_offset.x.value() * dpr).round(),
                        (dev_rect[3] * 0.5 - optical_mid_y * dpr).round(),
                    )
                } else {
                    (0.0, -(scroll_offset.y.value() * dpr).round())
                };
                let text_dev_rect = [
                    dev_rect[0] + x_off_px,
                    dev_rect[1] + y_off_px,
                    dev_rect[2],
                    dev_rect[3],
                ];

                if is_focused && d_lo < d_hi {
                    let sel_premul = sel_col.with_opacity(effective_opacity).to_premul_linear().0;
                    for srect in shaped.selection_rects(d_lo, d_hi) {
                        let (sel_y, sel_h) = if !is_multiline {
                            let h = (font_size.value() * 1.3 * dpr).round().clamp(
                                (font_size.value() * dpr).round(),
                                (dev_rect[3] - 4.0).max(1.0),
                            );
                            (dev_rect[1] + ((dev_rect[3] - h) * 0.5).round(), h)
                        } else {
                            (
                                (text_dev_rect[1] + srect.origin.y.value() * dpr).round(),
                                (srect.size.height.value() * dpr)
                                    .round()
                                    .max((font_size.value() * dpr).round()),
                            )
                        };
                        dl.emit_solid_quad(SolidQuad {
                            rect: [
                                (text_dev_rect[0] + srect.origin.x.value() * dpr).round(),
                                sel_y,
                                (srect.size.width.value() * dpr).round().max(2.0 * dpr),
                                sel_h,
                            ],
                            radii: [2.0 * dpr; 4],
                            color: sel_premul,
                            clip_id: dl.current_clip(),
                            motion_id: inherit_slot,
                            flags: 0,
                            _pad: 0,
                        });
                    }
                }
                if let Some(ref ps) = ph_shaped {
                    emit_shaped_glyphs(
                        ctx,
                        dl,
                        ps,
                        text_dev_rect,
                        dpr,
                        effective_opacity,
                        inherit_slot,
                    );
                } else if !text_str.is_empty() {
                    emit_shaped_glyphs(
                        ctx,
                        dl,
                        &shaped,
                        text_dev_rect,
                        dpr,
                        effective_opacity,
                        inherit_slot,
                    );
                }
                if is_focused && ctx.caret_visible {
                    let crect = if shaped.lines.is_empty() {
                        let cx = match text_align {
                            TextAlign::End => (logical_rect.size.width.value() - 1.5).max(0.0),
                            TextAlign::Center => (logical_rect.size.width.value() * 0.5).max(0.0),
                            _ => 0.0,
                        };
                        LogicalRect::new(px(cx), px(0.0), px(1.5), px(content_h))
                    } else {
                        let mut cr = shaped.caret_rect(caret_byte, sel.affinity);
                        if text_align == TextAlign::End && caret_byte == text_str.len() {
                            cr.origin.x = px(cr.origin.x.value() + 1.5);
                        }
                        cr
                    };
                    let caret_w = snap_hairline_px(1.5, dpr);
                    let (caret_y, caret_h) = if !is_multiline {
                        let h = (font_size.value() * 1.3 * dpr).round().clamp(
                            (font_size.value() * dpr).round(),
                            (dev_rect[3] - 4.0).max(1.0),
                        );
                        (dev_rect[1] + ((dev_rect[3] - h) * 0.5).round(), h)
                    } else {
                        (
                            (text_dev_rect[1] + crect.origin.y.value() * dpr).round(),
                            (crect.size.height.value() * dpr)
                                .round()
                                .max((font_size.value() * dpr).round()),
                        )
                    };
                    let max_cx = (dev_rect[0] + dev_rect[2] - caret_w).max(dev_rect[0]);
                    let caret_x = (text_dev_rect[0] + crect.origin.x.value() * dpr)
                        .round()
                        .clamp(dev_rect[0], max_cx);
                    dl.emit_solid_quad(SolidQuad {
                        rect: [caret_x, caret_y, caret_w, caret_h],
                        radii: [0.5 * dpr; 4],
                        color: caret_col
                            .with_opacity(effective_opacity)
                            .to_premul_linear()
                            .0,
                        clip_id: dl.current_clip(),
                        motion_id: inherit_slot,
                        flags: 0,
                        _pad: 0,
                    });
                }
            } else if !text_str.is_empty() {
                let mut text_rect = dev_rect;
                if shaped.lines.len() == 1 {
                    let line = &shaped.lines[0];
                    let line_h_px = (line.bottom - line.top).max(1.0) * dpr;
                    if (dev_rect[3] - line_h_px).abs() <= 2.0 * dpr {
                        let optical_mid_y = optical_line_center_y(line, style.font_size.value());
                        text_rect[1] += (dev_rect[3] * 0.5 - optical_mid_y * dpr).round();
                    }
                }
                emit_shaped_glyphs(
                    ctx,
                    dl,
                    &shaped,
                    text_rect,
                    dpr,
                    effective_opacity,
                    inherit_slot,
                );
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
            image: Arc::clone(&img.image),
            clip_id: dl.current_clip(),
            motion_id: inherit_slot,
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
                motion_id: inherit_slot,
                vertices: tess.vertices,
                indices: tess.indices,
            });
        }
    }

    let child_scroll = if let Some(s) = ctx.scroll.get(node) {
        Vec2::new(
            walk.scroll_offset.x + s.offset.x.value(),
            walk.scroll_offset.y + s.offset.y.value(),
        )
    } else {
        walk.scroll_offset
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

    let child_walk = PaintWalk {
        scroll_offset: child_scroll,
        parent_transform: world_transform,
        inherited_opacity: effective_opacity,
        parent_inherit_slot: inherit_slot,
    };
    for (_, _, child_id) in children {
        paint_node(ctx, dl, hitboxes, hit_clips, child_id, child_walk);
    }

    if clip_pushed {
        dl.pop_clip();
        hit_clips.pop();
    }

    let active_focus_ring = visual.and_then(|v| v.focus_ring).or_else(|| {
        if ctx.focus_visible
            && let Some(style) = ctx.state_styles.get(&node)
            && ctx.focused_node.is_some_and(|f| {
                f == node || (style.match_focus_within && ctx.tree.is_ancestor(node, f))
            })
        {
            style.focus_ring
        } else {
            None
        }
    });
    if let Some(ring) = active_focus_ring
        && ring.width.value() > 0.0
        && !ring.color.is_transparent()
        && dev_rect[2] > 0.5
        && dev_rect[3] > 0.5
    {
        let rw = ring.width.value() * dpr;
        let outset = (ring.offset.value() + ring.width.value()) * dpr;
        let ring_rect = [
            dev_rect[0] - outset,
            dev_rect[1] - outset,
            dev_rect[2] + outset * 2.0,
            dev_rect[3] + outset * 2.0,
        ];
        let ring_radii = [
            dev_radii[0] + outset,
            dev_radii[1] + outset,
            dev_radii[2] + outset,
            dev_radii[3] + outset,
        ];
        dl.emit_effect_quad(EffectQuad {
            rect: ring_rect,
            radii: ring_radii,
            fill_a: [0.0; 4],
            fill_b: [0.0; 4],
            border_color: ring
                .color
                .with_opacity(effective_opacity)
                .to_premul_linear()
                .0,
            shadow_color: [0.0; 4],
            inner_shadow_color: [0.0; 4],
            inner_shadow_params: [0.0; 4],
            rim_primary: [0.0; 4],
            rim_secondary: [0.0; 4],
            rim_sheen: [0.0; 4],
            rim_params: [0.0; 4],
            border_width: rw,
            shadow_blur: 0.0,
            shadow_spread: 0.0,
            gradient_angle: 0.0,
            shadow_offset: [0.0; 2],
            gradient_kind: 0,
            clip_id: dl.current_clip(),
            motion_id: inherit_slot,
            flags: 0,
            _pad: [0; 2],
        });
    }

    if needs_layer {
        dl.pop_layer();
    }
}

fn optical_line_center_y(line: &crate::text::ShapedLine, fallback_font_size: f32) -> f32 {
    if let Some(run) = line.runs.first() {
        run.baseline - run.cap_height * 0.5
    } else {
        line.baseline - fallback_font_size * 0.35
    }
}

fn emit_shaped_glyphs(
    ctx: &mut PaintContext<'_>,
    dl: &mut DisplayList,
    shaped: &ShapedParagraph,
    dev_rect: [f32; 4],
    dpr: f32,
    effective_opacity: f32,
    motion_id: u32,
) {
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
                if let Some(entry) = ctx
                    .atlas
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
                let ux = (dev_rect[0] + run.x_start * dpr).round();
                let uy = (dev_rect[1] + (run.baseline + run.descent * 0.35) * dpr).round();
                let uh = snap_hairline_px(1.0, dpr);
                dl.emit_solid_quad(SolidQuad {
                    rect: [ux, uy, (run.advance * dpr).round().max(1.0), uh],
                    radii: [0.0; 4],
                    color: run_color,
                    clip_id: dl.current_clip(),
                    motion_id,
                    flags: 0,
                    _pad: 0,
                });
            }
            if run.strikethrough && run.advance > 0.0 {
                let sx = (dev_rect[0] + run.x_start * dpr).round();
                let sy = (dev_rect[1] + (run.baseline - run.ascent * 0.35) * dpr).round();
                let sh = snap_hairline_px(1.0, dpr);
                dl.emit_solid_quad(SolidQuad {
                    rect: [sx, sy, (run.advance * dpr).round().max(1.0), sh],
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
