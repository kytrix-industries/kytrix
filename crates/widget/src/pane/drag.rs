use std::sync::Arc;

use app_config::workspace::{SplitOrientation, SplitRatio};
use ui_core::{
    math::{LogicalPoint, LogicalRect, px},
    style::{LayoutStyle, VisualStyle},
    tree::NodeId,
};
use ui_kit::kit::UiContext;

use crate::{
    identity::{PaneId, SplitId, TabId},
    pane::tree::DockZone,
};

pub const DRAG_THRESHOLD_PX: f32 = 6.0;
pub const DROP_PREVIEW_Z_INDEX: i32 = 900;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DragOrigin {
    Pane(PaneId),
    Tab { pane_id: PaneId, tab_id: TabId },
}

#[derive(Clone, Debug, PartialEq)]
pub struct DropTarget {
    pub target_pane: PaneId,
    pub zone: DockZone,
    pub preview_rect: LogicalRect,
}

#[derive(Clone, Debug)]
pub struct PaneDragSession {
    pub origin: DragOrigin,
    pub start_pos: LogicalPoint,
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
            active: false,
            drop_target: None,
        });
    }

    pub fn update_pane_drag(
        &mut self,
        current_pos: LogicalPoint,
        pane_rects: &[(PaneId, LogicalRect)],
    ) -> Option<&DropTarget> {
        let session = self.pane_drag.as_mut()?;
        if !session.active {
            let dx = current_pos.x.value() - session.start_pos.x.value();
            let dy = current_pos.y.value() - session.start_pos.y.value();
            if dx * dx + dy * dy < DRAG_THRESHOLD_PX * DRAG_THRESHOLD_PX {
                return None;
            }
            session.active = true;
        }
        let allow_center_swap = matches!(session.origin, DragOrigin::Pane(_));
        let source_pane = match &session.origin {
            DragOrigin::Pane(id) => Some(id),
            DragOrigin::Tab { .. } => None,
        };
        session.drop_target = pane_rects.iter().find_map(|(pane_id, rect)| {
            if source_pane == Some(pane_id) {
                return None;
            }
            if !rect_contains(*rect, current_pos) {
                return None;
            }
            let zone = hit_test_drop_zone(current_pos, *rect, allow_center_swap);
            let preview_rect = zone_preview_rect(*rect, zone);
            Some(DropTarget {
                target_pane: pane_id.clone(),
                zone,
                preview_rect,
            })
        });
        session.drop_target.as_ref()
    }

    pub fn cancel_sash(&mut self) -> Option<(SplitId, SplitRatio)> {
        let session = self.sash_drag.take()?;
        Some((session.split_id, session.original_ratio))
    }

    pub fn finish_sash(&mut self) -> Option<SplitId> {
        self.sash_drag.take().map(|s| s.split_id)
    }

    pub fn cancel_pane_drag(&mut self) -> bool {
        self.pane_drag.take().is_some()
    }

    pub fn finish_pane_drag(&mut self) -> Option<(DragOrigin, DropTarget)> {
        let session = self.pane_drag.take()?;
        if !session.active {
            return None;
        }
        let target = session.drop_target?;
        Some((session.origin, target))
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
        DockZone::CenterSwap => LogicalRect::new(
            px(x + 6.0),
            px(y + 6.0),
            px((w - 12.0).max(0.0)),
            px((h - 12.0).max(0.0)),
        ),
    }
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
    visible: bool,
}

impl DropPreviewOverlay {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId) -> Self {
        let node = ctx.mount_box(
            parent,
            LayoutStyle::default().absolute().display_none(),
            VisualStyle::default(),
        );
        ctx.set_z_index(node, DROP_PREVIEW_Z_INDEX);
        if let Ok(rare) = ctx.window.tree.rare_mut(node) {
            rare.pointer_transparent = true;
        }
        Self {
            node,
            visible: false,
        }
    }

    pub const fn node(&self) -> NodeId {
        self.node
    }

    pub fn show(&mut self, ctx: &mut UiContext<'_>, rect: LogicalRect, stage_origin: LogicalPoint) {
        let local_x = rect.origin.x.value() - stage_origin.x.value();
        let local_y = rect.origin.y.value() - stage_origin.y.value();
        let layout = LayoutStyle::default()
            .absolute()
            .inset_xy(px(local_x + 4.0), px(local_y + 4.0))
            .size(
                px((rect.size.width.value() - 8.0).max(0.0)),
                px((rect.size.height.value() - 8.0).max(0.0)),
            );
        let fill_alpha = match ctx.theme.config.appearance {
            ui_kit::theme::Appearance::Dark => 0.08,
            ui_kit::theme::Appearance::Light => 0.14,
        };
        let visual = VisualStyle::default()
            .with_background(ctx.theme.palette.info.with_opacity(fill_alpha))
            .with_border(px(1.5), ctx.theme.palette.info.with_opacity(0.78))
            .with_radius(ctx.theme.radius.panel);
        let _ = ctx
            .window
            .tree
            .set_layout_style(self.node, Arc::new(layout));
        let _ = ctx
            .window
            .tree
            .set_visual_style(self.node, Arc::new(visual));
        self.visible = true;
        ctx.window.mark_scene_dirty();
    }

    pub fn hide(&mut self, ctx: &mut UiContext<'_>) {
        if !self.visible {
            return;
        }
        let _ = ctx.window.tree.set_layout_style(
            self.node,
            Arc::new(LayoutStyle::default().absolute().display_none()),
        );
        self.visible = false;
        ctx.window.mark_scene_dirty();
    }
}
