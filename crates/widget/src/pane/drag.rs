use smol_str::SmolStr;
use ui::{
    animation::{AnalyticSpring, Easing, PropertyKind, RepeatMode, SpringConfig, TransitionCurve},
    app::Window,
    chart::{ChartContent, ChartLayer, DiscInstance},
    kit::{context::UiContext, icon::Icon},
    math::{CornerRadii, LogicalEdges, LogicalPoint, LogicalRect, px},
    style::{Clip, InheritValue, InheritedPatch, LayoutStyle, VisualStyle},
    theme::{TextRole, blend_over},
    tree::NodeId,
};

use crate::{
    contract::DetachPreview,
    identity::{PaneId, SplitId},
    pane::tree::DockZone,
    persistence::{SplitOrientation, SplitRatio},
    status::clear_children,
};

pub const DRAG_THRESHOLD_PX: f32 = 6.0;
pub const DROP_PREVIEW_Z_INDEX: i32 = 900;
pub const FLOATING_DRAG_Z_INDEX: i32 = 950;
pub const FLOATING_PANE_OPACITY: f32 = 0.80;
pub const FLOATING_TAB_OPACITY: f32 = 0.94;

const DROP_PREVIEW_INSET_PX: f32 = 4.0;
const PREVIEW_FADE_IN_S: f64 = 0.11;
const PREVIEW_FADE_OUT_S: f64 = 0.10;
const FLOATING_LIFT_FADE_S: f64 = 0.12;
const FLOATING_SETTLE_FADE_S: f64 = 0.16;
const TAB_FADE_IN_S: f64 = 0.09;
const TAB_FADE_OUT_S: f64 = 0.11;
const RECT_EPS_PX: f32 = 0.25;

pub fn preview_rect_spring() -> SpringConfig {
    let mut cfg = SpringConfig::critical(760.0, 1.0);
    cfg.rest_displacement = 0.35;
    cfg.rest_velocity = 4.0;
    cfg
}

pub fn settle_flight_spring() -> SpringConfig {
    let mut cfg = SpringConfig::critical(680.0, 1.0);
    cfg.rest_displacement = 0.35;
    cfg.rest_velocity = 4.0;
    cfg
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DragOrigin {
    Pane(PaneId),
    Detach {
        source_pane: PaneId,
        token: SmolStr,
        preview: DetachPreview,
        allow_split: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct CachedDropPane {
    pub pane_id: PaneId,
    pub pane_rect: LogicalRect,
    pub header_rect: LogicalRect,
    pub can_merge: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DropTarget {
    pub target_pane: PaneId,
    pub zone: DockZone,
    pub preview_rect: LogicalRect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaneDragPhase {
    #[default]
    Idle,
    Pending,
    DraggingPane,
    DraggingTab,
    SettlingCancel,
    SettlingSplit,
    SettlingSwap,
    SettlingTabCancel,
    SettlingTabSplit,
    SettlingTabMerge,
}

impl PaneDragPhase {
    pub const fn is_dragging(self) -> bool {
        matches!(self, Self::DraggingPane | Self::DraggingTab)
    }

    pub const fn is_settling(self) -> bool {
        matches!(
            self,
            Self::SettlingCancel
                | Self::SettlingSplit
                | Self::SettlingSwap
                | Self::SettlingTabCancel
                | Self::SettlingTabSplit
                | Self::SettlingTabMerge
        )
    }

    pub const fn is_visual_active(self) -> bool {
        !matches!(self, Self::Idle | Self::Pending)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PaneDragStateSnapshot {
    pub phase: PaneDragPhase,
    pub floating_rect: Option<LogicalRect>,
    pub floating_opacity: f32,
    pub preview_pane: Option<PaneId>,
    pub preview_zone: Option<DockZone>,
    pub preview_rect: Option<LogicalRect>,
    pub preview_opacity: f32,
    pub split_reflow_progress: Option<f32>,
    pub is_animating: bool,
}

#[derive(Clone, Debug)]
pub struct PaneDragSession {
    pub origin: DragOrigin,
    pub start_pos: LogicalPoint,
    pub last_pos: LogicalPoint,
    pub active: bool,
    pub drop_target: Option<DropTarget>,
}

#[derive(Clone, Debug)]
pub struct SashDragSession {
    pub split_id: SplitId,
    pub orientation: SplitOrientation,
    pub original_ratio: SplitRatio,
    pub start_pos: LogicalPoint,
    pub container_extent: f32,
    pub head_min: f32,
    pub tail_min: f32,
}

impl SashDragSession {
    pub fn compute_ratio(&self, current_pos: LogicalPoint) -> SplitRatio {
        if self.container_extent <= 1.0 {
            return self.original_ratio;
        }
        let delta = match self.orientation {
            SplitOrientation::Horizontal => current_pos.x.value() - self.start_pos.x.value(),
            SplitOrientation::Vertical => current_pos.y.value() - self.start_pos.y.value(),
        };
        let raw = self.original_ratio.get() + delta / self.container_extent;
        let min_r = (self.head_min / self.container_extent).clamp(0.05, 0.48);
        let max_r = (1.0 - self.tail_min / self.container_extent).clamp(0.52, 0.95);
        let clamped = if min_r <= max_r {
            raw.clamp(min_r, max_r)
        } else {
            raw.clamp(0.05, 0.95)
        };
        SplitRatio::clamped(clamped)
    }
}

#[derive(Default)]
pub struct PaneDragController {
    pub pane_drag: Option<PaneDragSession>,
    pub sash_drag: Option<SashDragSession>,
}

impl PaneDragController {
    pub fn begin_sash(&mut self, session: SashDragSession) {
        self.pane_drag = None;
        self.sash_drag = Some(session);
    }

    pub fn begin_pane_or_tab(&mut self, origin: DragOrigin, start_pos: LogicalPoint) {
        self.sash_drag = None;
        self.pane_drag = Some(PaneDragSession {
            origin,
            start_pos,
            last_pos: start_pos,
            active: false,
            drop_target: None,
        });
    }

    pub fn check_activation(&mut self, current_pos: LogicalPoint) -> Option<bool> {
        let session = self.pane_drag.as_mut()?;
        session.last_pos = current_pos;
        if session.active {
            return Some(false);
        }
        let dx = current_pos.x.value() - session.start_pos.x.value();
        let dy = current_pos.y.value() - session.start_pos.y.value();
        if dx * dx + dy * dy < DRAG_THRESHOLD_PX * DRAG_THRESHOLD_PX {
            return None;
        }
        session.active = true;
        Some(true)
    }

    pub fn evaluate_drop_target(
        &mut self,
        current_pos: LogicalPoint,
        pane_rects: &[(PaneId, LogicalRect)],
    ) -> Option<&DropTarget> {
        let session = self.pane_drag.as_mut()?;
        if !session.active {
            return None;
        }
        session.last_pos = current_pos;
        let DragOrigin::Pane(source_pane) = &session.origin else {
            return None;
        };
        session.drop_target = pane_rects.iter().find_map(|(pane_id, rect)| {
            if source_pane == pane_id {
                return None;
            }
            if !rect_contains(*rect, current_pos) {
                return None;
            }
            let zone = hit_test_drop_zone(current_pos, *rect, true);
            let preview_rect = zone_preview_rect(*rect, zone);
            Some(DropTarget {
                target_pane: pane_id.clone(),
                zone,
                preview_rect,
            })
        });
        session.drop_target.as_ref()
    }

    pub fn evaluate_detach_drop_target(
        &mut self,
        current_pos: LogicalPoint,
        cached_panes: &[CachedDropPane],
    ) -> Option<&DropTarget> {
        let session = self.pane_drag.as_mut()?;
        if !session.active {
            return None;
        }
        session.last_pos = current_pos;
        let DragOrigin::Detach {
            source_pane,
            allow_split,
            ..
        } = &session.origin
        else {
            return None;
        };
        session.drop_target =
            evaluate_detach_drop_target(current_pos, source_pane, *allow_split, cached_panes);
        session.drop_target.as_ref()
    }

    pub fn update_pane_drag(
        &mut self,
        current_pos: LogicalPoint,
        pane_rects: &[(PaneId, LogicalRect)],
    ) -> Option<&DropTarget> {
        self.check_activation(current_pos)?;
        self.evaluate_drop_target(current_pos, pane_rects)
    }

    pub fn cancel_sash(&mut self) -> Option<(SplitId, SplitRatio)> {
        let session = self.sash_drag.take()?;
        Some((session.split_id, session.original_ratio))
    }

    pub fn finish_sash(&mut self) -> Option<SplitId> {
        self.sash_drag.take().map(|s| s.split_id)
    }

    pub fn cancel_pane_drag(&mut self) -> Option<PaneDragSession> {
        self.pane_drag.take()
    }

    pub fn finish_pane_drag(&mut self) -> Option<PaneDragSession> {
        self.pane_drag.take()
    }

    pub fn is_dragging(&self) -> bool {
        self.sash_drag.is_some() || self.pane_drag.as_ref().is_some_and(|d| d.active)
    }
}

pub fn hit_test_drop_zone(
    point: LogicalPoint,
    rect: LogicalRect,
    allow_center_swap: bool,
) -> DockZone {
    let w = rect.size.width.value().max(1.0);
    let h = rect.size.height.value().max(1.0);
    let rx = ((point.x.value() - rect.origin.x.value()) / w).clamp(0.0, 1.0);
    let ry = ((point.y.value() - rect.origin.y.value()) / h).clamp(0.0, 1.0);
    if allow_center_swap && (0.25..=0.75).contains(&rx) && (0.25..=0.75).contains(&ry) {
        return DockZone::CenterSwap;
    }
    let dist_left = rx;
    let dist_right = 1.0 - rx;
    let dist_top = ry;
    let dist_bottom = 1.0 - ry;
    let min_dist = dist_left.min(dist_right).min(dist_top).min(dist_bottom);
    if (min_dist - dist_left).abs() < 1e-5 {
        DockZone::Left
    } else if (min_dist - dist_right).abs() < 1e-5 {
        DockZone::Right
    } else if (min_dist - dist_top).abs() < 1e-5 {
        DockZone::Top
    } else {
        DockZone::Bottom
    }
}

pub fn evaluate_detach_drop_target(
    current_pos: LogicalPoint,
    source_pane: &PaneId,
    allow_split: bool,
    cached_panes: &[CachedDropPane],
) -> Option<DropTarget> {
    cached_panes.iter().find_map(|pane| {
        if !rect_contains(pane.pane_rect, current_pos) {
            return None;
        }
        let is_self = &pane.pane_id == source_pane;
        if is_self {
            if !allow_split || rect_contains(pane.header_rect, current_pos) {
                return None;
            }
            let w = pane.pane_rect.size.width.value().max(1.0);
            let h = pane.pane_rect.size.height.value().max(1.0);
            let rx =
                ((current_pos.x.value() - pane.pane_rect.origin.x.value()) / w).clamp(0.0, 1.0);
            let ry =
                ((current_pos.y.value() - pane.pane_rect.origin.y.value()) / h).clamp(0.0, 1.0);
            if (0.20..=0.80).contains(&rx) && (0.20..=0.80).contains(&ry) {
                return None;
            }
            let zone = hit_test_drop_zone(current_pos, pane.pane_rect, false);
            return Some(DropTarget {
                target_pane: pane.pane_id.clone(),
                zone,
                preview_rect: zone_preview_rect(pane.pane_rect, zone),
            });
        }
        if pane.can_merge {
            if rect_contains(pane.header_rect, current_pos) {
                return Some(DropTarget {
                    target_pane: pane.pane_id.clone(),
                    zone: DockZone::MergeTab,
                    preview_rect: pane.header_rect,
                });
            }
            let w = pane.pane_rect.size.width.value().max(1.0);
            let h = pane.pane_rect.size.height.value().max(1.0);
            let rx =
                ((current_pos.x.value() - pane.pane_rect.origin.x.value()) / w).clamp(0.0, 1.0);
            let ry =
                ((current_pos.y.value() - pane.pane_rect.origin.y.value()) / h).clamp(0.0, 1.0);
            if !allow_split || ((0.20..=0.80).contains(&rx) && (0.20..=0.80).contains(&ry)) {
                return Some(DropTarget {
                    target_pane: pane.pane_id.clone(),
                    zone: DockZone::MergeTab,
                    preview_rect: zone_preview_rect(pane.pane_rect, DockZone::MergeTab),
                });
            }
            let zone = hit_test_drop_zone(current_pos, pane.pane_rect, false);
            return Some(DropTarget {
                target_pane: pane.pane_id.clone(),
                zone,
                preview_rect: zone_preview_rect(pane.pane_rect, zone),
            });
        }
        if allow_split {
            let zone = hit_test_drop_zone(current_pos, pane.pane_rect, false);
            return Some(DropTarget {
                target_pane: pane.pane_id.clone(),
                zone,
                preview_rect: zone_preview_rect(pane.pane_rect, zone),
            });
        }
        None
    })
}

pub fn zone_preview_rect(rect: LogicalRect, zone: DockZone) -> LogicalRect {
    let x = rect.origin.x.value();
    let y = rect.origin.y.value();
    let w = rect.size.width.value();
    let h = rect.size.height.value();
    match zone {
        DockZone::Left => LogicalRect::new(px(x), px(y), px(w * 0.5), px(h)),
        DockZone::Right => LogicalRect::new(px(x + w * 0.5), px(y), px(w * 0.5), px(h)),
        DockZone::Top => LogicalRect::new(px(x), px(y), px(w), px(h * 0.5)),
        DockZone::Bottom => LogicalRect::new(px(x), px(y + h * 0.5), px(w), px(h * 0.5)),
        DockZone::CenterSwap | DockZone::MergeTab => LogicalRect::new(
            px(x + 6.0),
            px(y + 6.0),
            px((w - 12.0).max(0.0)),
            px((h - 12.0).max(0.0)),
        ),
    }
}

fn inset_preview_rect(rect: LogicalRect) -> LogicalRect {
    LogicalRect::new(
        px(rect.origin.x.value() + DROP_PREVIEW_INSET_PX),
        px(rect.origin.y.value() + DROP_PREVIEW_INSET_PX),
        px((rect.size.width.value() - DROP_PREVIEW_INSET_PX * 2.0).max(0.0)),
        px((rect.size.height.value() - DROP_PREVIEW_INSET_PX * 2.0).max(0.0)),
    )
}

fn rects_close(a: LogicalRect, b: LogicalRect) -> bool {
    (a.origin.x.value() - b.origin.x.value()).abs() <= RECT_EPS_PX
        && (a.origin.y.value() - b.origin.y.value()).abs() <= RECT_EPS_PX
        && (a.size.width.value() - b.size.width.value()).abs() <= RECT_EPS_PX
        && (a.size.height.value() - b.size.height.value()).abs() <= RECT_EPS_PX
}

fn rect_contains(rect: LogicalRect, point: LogicalPoint) -> bool {
    let x = point.x.value();
    let y = point.y.value();
    let rx = rect.origin.x.value();
    let ry = rect.origin.y.value();
    x >= rx && x <= rx + rect.size.width.value() && y >= ry && y <= ry + rect.size.height.value()
}

pub struct DropPreviewOverlay {
    node: NodeId,
    mounted: bool,
    active_pane: Option<PaneId>,
    active_zone: Option<DockZone>,
    target_rect: Option<LogicalRect>,
    fading_out: bool,
}

impl DropPreviewOverlay {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId) -> Self {
        let node = ctx.mount_box(
            parent,
            LayoutStyle::default().absolute().display_none(),
            VisualStyle::default(),
        );
        ctx.set_z_index(node, DROP_PREVIEW_Z_INDEX);
        ctx.window.set_pointer_transparent(node, true);
        Self {
            node,
            mounted: false,
            active_pane: None,
            active_zone: None,
            target_rect: None,
            fading_out: false,
        }
    }

    pub const fn node(&self) -> NodeId {
        self.node
    }

    pub fn active_pane(&self) -> Option<&PaneId> {
        self.active_pane.as_ref()
    }

    pub const fn active_zone(&self) -> Option<DockZone> {
        self.active_zone
    }

    pub fn prepare_for_drag(&mut self, ctx: &mut UiContext<'_>) {
        let layout = LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .size(px(1.0), px(1.0));
        ctx.set_layout_style(self.node, layout);
        ctx.set_visual_style(self.node, preview_visual(ctx));
        ctx.window
            .set_motion_scalar(self.node, PropertyKind::RectX, 0.0);
        ctx.window
            .set_motion_scalar(self.node, PropertyKind::RectY, 0.0);
        ctx.window
            .set_motion_scalar(self.node, PropertyKind::RectW, 0.0);
        ctx.window
            .set_motion_scalar(self.node, PropertyKind::RectH, 0.0);
        ctx.window
            .set_motion_scalar(self.node, PropertyKind::Opacity, 0.0);
        self.mounted = true;
        self.active_pane = None;
        self.active_zone = None;
        self.target_rect = None;
        self.fading_out = false;
    }

    pub fn set_target(&mut self, window: &mut Window, target: Option<&DropTarget>) {
        if !self.mounted {
            return;
        }
        match target {
            Some(t) => {
                let next_rect = inset_preview_rect(t.preview_rect);
                if self.active_pane.as_ref() == Some(&t.target_pane) {
                    let same_target = self.active_zone == Some(t.zone)
                        && self
                            .target_rect
                            .is_some_and(|prev| rects_close(prev, next_rect));
                    if same_target {
                        if self.fading_out {
                            self.fading_out = false;
                            let cur_op = self.current_opacity(window);
                            window.animate_scalar(
                                Some(self.node),
                                PropertyKind::Opacity,
                                cur_op,
                                1.0,
                                TransitionCurve::Timed {
                                    duration_s: PREVIEW_FADE_IN_S,
                                    easing: Easing::EaseOut,
                                    repeat: RepeatMode::Once,
                                },
                                0.0,
                            );
                        }
                        return;
                    }
                    let snap = window.node_motion(self.node);
                    let cur = snap.rect_override().unwrap_or([
                        next_rect.origin.x.value(),
                        next_rect.origin.y.value(),
                        next_rect.size.width.value(),
                        next_rect.size.height.value(),
                    ]);
                    let curve = TransitionCurve::Spring(preview_rect_spring());
                    window.animate_scalar(
                        Some(self.node),
                        PropertyKind::RectX,
                        cur[0],
                        next_rect.origin.x.value(),
                        curve,
                        0.0,
                    );
                    window.animate_scalar(
                        Some(self.node),
                        PropertyKind::RectY,
                        cur[1],
                        next_rect.origin.y.value(),
                        curve,
                        0.0,
                    );
                    window.animate_scalar(
                        Some(self.node),
                        PropertyKind::RectW,
                        cur[2],
                        next_rect.size.width.value(),
                        curve,
                        0.0,
                    );
                    window.animate_scalar(
                        Some(self.node),
                        PropertyKind::RectH,
                        cur[3],
                        next_rect.size.height.value(),
                        curve,
                        0.0,
                    );
                    if self.fading_out {
                        self.fading_out = false;
                        let cur_op = self.current_opacity(window);
                        window.animate_scalar(
                            Some(self.node),
                            PropertyKind::Opacity,
                            cur_op,
                            1.0,
                            TransitionCurve::Timed {
                                duration_s: PREVIEW_FADE_IN_S,
                                easing: Easing::EaseOut,
                                repeat: RepeatMode::Once,
                            },
                            0.0,
                        );
                    }
                    self.active_zone = Some(t.zone);
                    self.target_rect = Some(next_rect);
                } else {
                    window.set_motion_scalar(
                        self.node,
                        PropertyKind::RectX,
                        next_rect.origin.x.value(),
                    );
                    window.set_motion_scalar(
                        self.node,
                        PropertyKind::RectY,
                        next_rect.origin.y.value(),
                    );
                    window.set_motion_scalar(
                        self.node,
                        PropertyKind::RectW,
                        next_rect.size.width.value(),
                    );
                    window.set_motion_scalar(
                        self.node,
                        PropertyKind::RectH,
                        next_rect.size.height.value(),
                    );
                    if window.reduce_motion() {
                        window.set_motion_scalar(self.node, PropertyKind::Opacity, 1.0);
                    } else {
                        window.set_motion_scalar(self.node, PropertyKind::Opacity, 0.0);
                        window.animate_scalar(
                            Some(self.node),
                            PropertyKind::Opacity,
                            0.0,
                            1.0,
                            TransitionCurve::Timed {
                                duration_s: PREVIEW_FADE_IN_S,
                                easing: Easing::EaseOut,
                                repeat: RepeatMode::Once,
                            },
                            0.0,
                        );
                    }
                    self.active_pane = Some(t.target_pane.clone());
                    self.active_zone = Some(t.zone);
                    self.target_rect = Some(next_rect);
                    self.fading_out = false;
                }
            }
            None => {
                if self.active_pane.is_some()
                    || (!self.fading_out && self.current_opacity(window) > 0.001)
                {
                    let cur_op = self.current_opacity(window);
                    self.active_pane = None;
                    self.active_zone = None;
                    self.target_rect = None;
                    self.fading_out = true;
                    window.animate_scalar(
                        Some(self.node),
                        PropertyKind::Opacity,
                        cur_op,
                        0.0,
                        TransitionCurve::Timed {
                            duration_s: PREVIEW_FADE_OUT_S,
                            easing: Easing::EaseOut,
                            repeat: RepeatMode::Once,
                        },
                        0.0,
                    );
                }
            }
        }
    }

    pub fn show_immediate(&mut self, ctx: &mut UiContext<'_>, rect: LogicalRect) {
        let next_rect = inset_preview_rect(rect);
        let layout = LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .size(px(1.0), px(1.0));
        ctx.set_layout_style(self.node, layout);
        ctx.set_visual_style(self.node, preview_visual(ctx));
        ctx.window
            .set_motion_scalar(self.node, PropertyKind::RectX, next_rect.origin.x.value());
        ctx.window
            .set_motion_scalar(self.node, PropertyKind::RectY, next_rect.origin.y.value());
        ctx.window
            .set_motion_scalar(self.node, PropertyKind::RectW, next_rect.size.width.value());
        ctx.window.set_motion_scalar(
            self.node,
            PropertyKind::RectH,
            next_rect.size.height.value(),
        );
        ctx.window
            .set_motion_scalar(self.node, PropertyKind::Opacity, 1.0);
        self.mounted = true;
        self.target_rect = Some(next_rect);
        self.fading_out = false;
    }

    pub fn refresh_theme(&self, ctx: &mut UiContext<'_>) {
        if self.mounted {
            ctx.set_visual_style(self.node, preview_visual(ctx));
        }
    }

    pub fn deactivate_immediate(&mut self, window: &mut Window) {
        window.cancel_node_animations(self.node);
        if self.mounted {
            let _ = window
                .set_layout_style(self.node, LayoutStyle::default().absolute().display_none());
            window.mark_scene_dirty();
        }
        self.mounted = false;
        self.active_pane = None;
        self.active_zone = None;
        self.target_rect = None;
        self.fading_out = false;
    }

    pub fn is_animating(&self, window: &Window) -> bool {
        self.mounted && window.has_active_animations_for(self.node)
    }

    pub fn current_opacity(&self, window: &Window) -> f32 {
        if !self.mounted {
            return 0.0;
        }
        window.node_motion(self.node).opacity.unwrap_or(0.0)
    }

    pub fn current_rect(&self, window: &Window) -> Option<LogicalRect> {
        if !self.mounted || self.current_opacity(window) <= 0.001 {
            return None;
        }
        let [x, y, w, h] = window.node_motion(self.node).rect_override()?;
        (w > 0.5 && h > 0.5).then_some(LogicalRect::new(px(x), px(y), px(w), px(h)))
    }
}

fn preview_visual(ctx: &UiContext<'_>) -> VisualStyle {
    VisualStyle::default()
        .with_background(ctx.theme.palette.accent.with_opacity(0.08))
        .with_border(px(1.5), ctx.theme.palette.accent.with_opacity(0.76))
        .with_radius(ctx.theme.radius.panel)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FloatingMode {
    #[default]
    None,
    Pane,
    Tab,
}

pub struct FloatingDragOverlay {
    pane_host: NodeId,
    tab_host: NodeId,
    capture_node: NodeId,
    mode: FloatingMode,
    base_local_rect: LogicalRect,
    detach_preview: Option<DetachPreview>,
}

impl FloatingDragOverlay {
    pub fn mount(ctx: &mut UiContext<'_>, stage_root: NodeId) -> Self {
        let pane_host = ctx.mount_box(
            stage_root,
            LayoutStyle::default()
                .absolute()
                .display_none()
                .clip(Clip::Rounded(CornerRadii::all(ctx.theme.radius.panel))),
            VisualStyle::default(),
        );
        ctx.set_z_index(pane_host, FLOATING_DRAG_Z_INDEX);
        let _ = ctx.window.set_inherited_patch(
            pane_host,
            InheritedPatch {
                pointer_events: InheritValue::Value(false),
                ..Default::default()
            },
        );

        let tab_host = ctx.mount_box(
            stage_root,
            LayoutStyle::default().absolute().display_none(),
            VisualStyle::default(),
        );
        ctx.set_z_index(tab_host, FLOATING_DRAG_Z_INDEX);
        ctx.window.set_pointer_transparent(tab_host, true);

        let capture_node = ctx.mount_box(
            stage_root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(0.0), px(0.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(capture_node, true);

        Self {
            pane_host,
            tab_host,
            capture_node,
            mode: FloatingMode::None,
            base_local_rect: LogicalRect::ZERO,
            detach_preview: None,
        }
    }

    pub const fn pane_host(&self) -> NodeId {
        self.pane_host
    }

    pub const fn tab_host(&self) -> NodeId {
        self.tab_host
    }

    pub const fn capture_node(&self) -> NodeId {
        self.capture_node
    }

    pub const fn mode(&self) -> FloatingMode {
        self.mode
    }

    pub const fn base_local_rect(&self) -> LogicalRect {
        self.base_local_rect
    }

    pub fn activate_pane(
        &mut self,
        ctx: &mut UiContext<'_>,
        local_rect: LogicalRect,
        init_translate: LogicalPoint,
    ) {
        self.mode = FloatingMode::Pane;
        self.base_local_rect = local_rect;
        self.detach_preview = None;
        ctx.set_layout_style(
            self.pane_host,
            LayoutStyle::default()
                .absolute()
                .inset_xy(local_rect.origin.x, local_rect.origin.y)
                .size(local_rect.size.width, local_rect.size.height)
                .clip(Clip::Rounded(CornerRadii::all(ctx.theme.radius.panel))),
        );
        ctx.window.set_motion_scalar(
            self.pane_host,
            PropertyKind::TranslateX,
            init_translate.x.value(),
        );
        ctx.window.set_motion_scalar(
            self.pane_host,
            PropertyKind::TranslateY,
            init_translate.y.value(),
        );
        if ctx.window.reduce_motion() {
            ctx.window.set_motion_scalar(
                self.pane_host,
                PropertyKind::Opacity,
                FLOATING_PANE_OPACITY,
            );
        } else {
            ctx.window
                .set_motion_scalar(self.pane_host, PropertyKind::Opacity, 1.0);
            ctx.window.animate_scalar(
                Some(self.pane_host),
                PropertyKind::Opacity,
                1.0,
                FLOATING_PANE_OPACITY,
                TransitionCurve::Timed {
                    duration_s: FLOATING_LIFT_FADE_S,
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
        }
    }

    pub fn activate_detach(
        &mut self,
        ctx: &mut UiContext<'_>,
        preview: &DetachPreview,
        local_origin: LogicalPoint,
        init_translate: LogicalPoint,
    ) {
        self.mode = FloatingMode::Tab;
        self.base_local_rect = LogicalRect::new(local_origin.x, local_origin.y, px(0.0), px(26.0));
        self.detach_preview = Some(preview.clone());
        self.rebuild_detach_capsule(ctx, preview);
        ctx.set_layout_style(
            self.tab_host,
            LayoutStyle::default()
                .absolute()
                .inset_xy(local_origin.x, local_origin.y),
        );
        ctx.window.set_motion_scalar(
            self.tab_host,
            PropertyKind::TranslateX,
            init_translate.x.value(),
        );
        ctx.window.set_motion_scalar(
            self.tab_host,
            PropertyKind::TranslateY,
            init_translate.y.value(),
        );
        if ctx.window.reduce_motion() {
            ctx.window.set_motion_scalar(
                self.tab_host,
                PropertyKind::Opacity,
                FLOATING_TAB_OPACITY,
            );
        } else {
            ctx.window
                .set_motion_scalar(self.tab_host, PropertyKind::Opacity, 0.0);
            ctx.window.animate_scalar(
                Some(self.tab_host),
                PropertyKind::Opacity,
                0.0,
                FLOATING_TAB_OPACITY,
                TransitionCurve::Timed {
                    duration_s: TAB_FADE_IN_S,
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
        }
    }

    pub fn refresh_theme(&self, ctx: &mut UiContext<'_>) {
        if self.mode == FloatingMode::Tab
            && let Some(preview) = &self.detach_preview
        {
            self.rebuild_detach_capsule(ctx, preview);
        }
    }

    fn rebuild_detach_capsule(&self, ctx: &mut UiContext<'_>, preview: &DetachPreview) {
        clear_children(ctx, self.tab_host);
        let p = ctx.theme.palette;
        let bg = blend_over(p.glass_overlay, p.canvas);
        let fg = if preview.accented {
            p.accent
        } else {
            p.text_primary
        };
        let pill = ctx.mount_box(
            self.tab_host,
            LayoutStyle::default()
                .row()
                .height(px(26.0))
                .padding(LogicalEdges::xy(px(10.0), px(0.0)))
                .align_center()
                .gap(px(6.0), px(0.0)),
            VisualStyle::default()
                .with_background(bg)
                .with_border(px(1.0), p.accent_border)
                .with_radius(ctx.theme.radius.control)
                .with_shadow(p.overlay_shadow),
        );
        ctx.window.set_pointer_transparent(pill, true);
        if preview.show_dot {
            let mut dot_chart = ChartContent::default();
            dot_chart
                .layers
                .push(ChartLayer::Discs(vec![DiscInstance::new(
                    LogicalPoint::new(px(2.5), px(2.5)),
                    2.0,
                    p.accent,
                )]));
            ctx.mount_chart(
                pill,
                dot_chart,
                LayoutStyle::default()
                    .size(px(5.0), px(5.0))
                    .flex_shrink(0.0),
            );
        }
        if let Some(icon_name) = preview.leading_icon {
            let icon = Icon::new(icon_name)
                .size(px(12.0))
                .color(fg)
                .mount(ctx, pill);
            ctx.window.set_pointer_transparent(icon, true);
        }
        let mut ts = ctx.theme.text_style(TextRole::Label, fg);
        ts.font_size = px(11.5);
        ts.tabular_nums = true;
        ctx.mount_text_styled(pill, preview.label.clone(), ts, LayoutStyle::default());
    }

    pub fn update_translate(&self, window: &mut Window, dx: f32, dy: f32) {
        let host = match self.mode {
            FloatingMode::Pane => self.pane_host,
            FloatingMode::Tab => self.tab_host,
            FloatingMode::None => return,
        };
        window.set_motion_scalar(host, PropertyKind::TranslateX, dx);
        window.set_motion_scalar(host, PropertyKind::TranslateY, dy);
    }

    pub fn set_pane_local_rect(
        &mut self,
        window: &mut Window,
        local_rect: LogicalRect,
        panel_radius: f32,
    ) {
        self.base_local_rect = local_rect;
        let _ = window.set_layout_style(
            self.pane_host,
            LayoutStyle::default()
                .absolute()
                .inset_xy(local_rect.origin.x, local_rect.origin.y)
                .size(local_rect.size.width, local_rect.size.height)
                .clip(Clip::Rounded(CornerRadii::all(px(panel_radius)))),
        );
    }

    pub fn start_pane_gpu_flight(&self, window: &mut Window, target_dx: f32, target_dy: f32) {
        let snap = window.node_motion(self.pane_host);
        let curve = TransitionCurve::Spring(settle_flight_spring());
        window.animate_scalar(
            Some(self.pane_host),
            PropertyKind::TranslateX,
            snap.translate.x,
            target_dx,
            curve,
            0.0,
        );
        window.animate_scalar(
            Some(self.pane_host),
            PropertyKind::TranslateY,
            snap.translate.y,
            target_dy,
            curve,
            0.0,
        );
        window.animate_scalar(
            Some(self.pane_host),
            PropertyKind::Opacity,
            snap.opacity.unwrap_or(FLOATING_PANE_OPACITY),
            1.0,
            TransitionCurve::Timed {
                duration_s: FLOATING_SETTLE_FADE_S,
                easing: Easing::EaseOut,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }

    pub fn start_pane_opacity_to_solid(&self, window: &mut Window) {
        let snap = window.node_motion(self.pane_host);
        window.animate_scalar(
            Some(self.pane_host),
            PropertyKind::Opacity,
            snap.opacity.unwrap_or(FLOATING_PANE_OPACITY),
            1.0,
            TransitionCurve::Timed {
                duration_s: FLOATING_SETTLE_FADE_S,
                easing: Easing::EaseOut,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }

    pub fn start_tab_fade_out(&self, window: &mut Window) {
        let cur_op = self.current_opacity(window);
        window.animate_scalar(
            Some(self.tab_host),
            PropertyKind::Opacity,
            cur_op,
            0.0,
            TransitionCurve::Timed {
                duration_s: TAB_FADE_OUT_S,
                easing: Easing::EaseOut,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }

    pub fn is_host_animating(&self, window: &Window) -> bool {
        match self.mode {
            FloatingMode::Pane => window.has_active_animations_for(self.pane_host),
            FloatingMode::Tab => window.has_active_animations_for(self.tab_host),
            FloatingMode::None => false,
        }
    }

    pub fn current_opacity(&self, window: &Window) -> f32 {
        let host = match self.mode {
            FloatingMode::Pane => self.pane_host,
            FloatingMode::Tab => self.tab_host,
            FloatingMode::None => return 0.0,
        };
        window.node_motion(host).opacity.unwrap_or(1.0)
    }

    pub fn current_local_rect(&self, window: &Window) -> Option<LogicalRect> {
        let host = match self.mode {
            FloatingMode::Pane => self.pane_host,
            FloatingMode::Tab => self.tab_host,
            FloatingMode::None => return None,
        };
        let tr = window.node_motion(host).translate;
        let size = match self.mode {
            FloatingMode::Pane => self.base_local_rect.size,
            FloatingMode::Tab => window
                .node_geometry(self.tab_host)
                .map_or(self.base_local_rect.size, |g| g.world_rect.size),
            FloatingMode::None => return None,
        };
        Some(LogicalRect::new(
            px(self.base_local_rect.origin.x.value() + tr.x),
            px(self.base_local_rect.origin.y.value() + tr.y),
            size.width,
            size.height,
        ))
    }

    pub fn current_world_rect(
        &self,
        window: &Window,
        stage_origin: LogicalPoint,
    ) -> Option<LogicalRect> {
        let local = self.current_local_rect(window)?;
        Some(LogicalRect::new(
            px(local.origin.x.value() + stage_origin.x.value()),
            px(local.origin.y.value() + stage_origin.y.value()),
            local.size.width,
            local.size.height,
        ))
    }

    pub fn deactivate_immediate(&mut self, window: &mut Window) {
        window.cancel_node_animations(self.pane_host);
        window.cancel_node_animations(self.tab_host);
        if self.mode != FloatingMode::None {
            let _ = window.set_layout_style(
                self.pane_host,
                LayoutStyle::default().absolute().display_none(),
            );
            let _ = window.set_layout_style(
                self.tab_host,
                LayoutStyle::default().absolute().display_none(),
            );
            window.clear_children(self.tab_host);
            window.mark_scene_dirty();
        }
        self.mode = FloatingMode::None;
        self.base_local_rect = LogicalRect::ZERO;
        self.detach_preview = None;
    }
}

#[derive(Clone, Debug)]
pub struct PaneRectMorph {
    start_s: f64,
    sx: AnalyticSpring,
    sy: AnalyticSpring,
    sw: AnalyticSpring,
    sh: AnalyticSpring,
    target: LogicalRect,
    finished: bool,
}

#[derive(Clone, Debug)]
pub enum PaneFlightAnim {
    GpuTranslate,
    RectMorph(Box<PaneRectMorph>),
}

impl PaneFlightAnim {
    pub fn start_morph(
        from_local: LogicalRect,
        to_local: LogicalRect,
        now_s: f64,
        reduce_motion: bool,
    ) -> Self {
        let cfg = settle_flight_spring();
        let sx = AnalyticSpring::new(
            cfg,
            f64::from(from_local.origin.x.value()),
            f64::from(to_local.origin.x.value()),
            0.0,
        );
        let sy = AnalyticSpring::new(
            cfg,
            f64::from(from_local.origin.y.value()),
            f64::from(to_local.origin.y.value()),
            0.0,
        );
        let sw = AnalyticSpring::new(
            cfg,
            f64::from(from_local.size.width.value()),
            f64::from(to_local.size.width.value()),
            0.0,
        );
        let sh = AnalyticSpring::new(
            cfg,
            f64::from(from_local.size.height.value()),
            f64::from(to_local.size.height.value()),
            0.0,
        );
        let max_dur = sx
            .settle_duration()
            .max(sy.settle_duration())
            .max(sw.settle_duration())
            .max(sh.settle_duration());
        Self::RectMorph(Box::new(PaneRectMorph {
            start_s: now_s,
            sx,
            sy,
            sw,
            sh,
            target: to_local,
            finished: reduce_motion || max_dur <= 0.0,
        }))
    }

    pub fn sample_morph(&mut self, now_s: f64, reduce_motion: bool) -> Option<(LogicalRect, bool)> {
        let Self::RectMorph(morph) = self else {
            return None;
        };
        if morph.finished || reduce_motion {
            morph.finished = true;
            return Some((morph.target, true));
        }
        let elapsed = (now_s - morph.start_s).max(0.0);
        let max_dur = morph
            .sx
            .settle_duration()
            .max(morph.sy.settle_duration())
            .max(morph.sw.settle_duration())
            .max(morph.sh.settle_duration());
        if elapsed >= max_dur {
            morph.finished = true;
            return Some((morph.target, true));
        }
        let rect = LogicalRect::new(
            px(morph.sx.sample(elapsed).0 as f32),
            px(morph.sy.sample(elapsed).0 as f32),
            px((morph.sw.sample(elapsed).0 as f32).max(1.0)),
            px((morph.sh.sample(elapsed).0 as f32).max(1.0)),
        );
        Some((rect, false))
    }

    pub const fn is_morph_finished(&self) -> bool {
        match self {
            Self::GpuTranslate => true,
            Self::RectMorph(morph) => morph.finished,
        }
    }
}
