use std::{cell::RefCell, rc::Rc, sync::Arc};

use smol_str::SmolStr;
use ui_core::{
    animation::{AnimationHandle, Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    color::Color,
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{CornerRadii, LogicalPoint, LogicalRect, LogicalSize, px},
    style::{Clip, InheritValue, InheritedPatch, LayoutStyle, VisualStyle},
    tree::{FocusPolicy, NodeId},
};
use ui_kit::{
    kit::UiContext,
    theme::{SurfaceRole, Theme},
};

use crate::{
    descriptor::WidgetCategory,
    identity::{PaneId, WidgetId},
    pane::gallery::{
        GalleryAction, GalleryActionQueue, GalleryPhase, GalleryStateSnapshot,
        view::{GalleryRenderInput, GalleryView},
    },
    registry::WidgetRegistry,
    services::LanguageState,
    status::clear_children,
};

pub const OPEN_DURATION_S: f64 = 0.36;
pub const CLOSE_DURATION_S: f64 = 0.30;

const EASE_EXPAND: Easing = Easing::CubicBezier(0.05, 0.72, 0.10, 1.0);
const EASE_COLLAPSE: Easing = Easing::CubicBezier(0.22, 0.04, 0.08, 1.0);

pub struct GalleryOpenParams<'a> {
    pub pane_id: PaneId,
    pub current_widget: Option<WidgetId>,
    pub start_rect: LogicalRect,
    pub layout_size: LogicalSize,
    pub registry: &'a WidgetRegistry,
    pub lang: &'a LanguageState,
}

pub enum GalleryTickOutcome {
    Idle,
    Animating,
    Opened,
    Closed(Option<PaneId>),
}

pub struct GalleryOverlay {
    scrim: NodeId,
    morph_container: NodeId,
    morph_pane_layer: NodeId,
    morph_gallery_layer: NodeId,
    placeholder_well: Option<NodeId>,
    phase: GalleryPhase,
    pane_id: Option<PaneId>,
    current_widget: Option<WidgetId>,
    query: SmolStr,
    category_filter: Option<WidgetCategory>,
    view: Option<GalleryView>,
    anim_handle: Option<AnimationHandle>,
    from_rect: LogicalRect,
    to_rect: LogicalRect,
    current_rect: LogicalRect,
    layout_size: LogicalSize,
    progress: f32,
    pane_layer_opacity: f32,
    gallery_layer_opacity: f32,
    actions: GalleryActionQueue,
}

impl GalleryOverlay {
    pub fn mount(ctx: &mut UiContext<'_>, stage_root: NodeId) -> Self {
        let actions: GalleryActionQueue = Rc::new(RefCell::new(Vec::new()));

        let scrim = ctx.mount_box(
            stage_root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .fill()
                .display_none(),
            VisualStyle::default().with_background(Color::TRANSPARENT),
        );
        ctx.set_z_index(scrim, 180);
        let q_scrim = Rc::clone(&actions);
        ctx.window
            .interaction
            .on_event(scrim, EventPhase::Target, move |ev, _| {
                if let RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                } = ev.event
                {
                    q_scrim.borrow_mut().push(GalleryAction::Cancel);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let mut morph_layout = LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .size(px(0.0), px(0.0))
            .display_none();
        morph_layout.clip = Clip::Rounded(CornerRadii::all(ctx.theme.radius.overlay));
        let morph_container = ctx.mount_box(
            stage_root,
            morph_layout,
            ctx.theme.surface_visual(SurfaceRole::GlassOverlay),
        );
        ctx.set_z_index(morph_container, 185);
        ctx.set_focusable(morph_container, FocusPolicy::PointerOnly);

        let morph_pane_layer = ctx.mount_box(
            morph_container,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(0.0), px(0.0))
                .overflow_hidden()
                .display_none(),
            VisualStyle::default().with_opacity(1.0),
        );
        set_subtree_pointer_events(ctx.window, morph_pane_layer, false);

        let morph_gallery_layer = ctx.mount_box(
            morph_container,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(0.0), px(0.0))
                .overflow_hidden()
                .display_none(),
            VisualStyle::default().with_opacity(0.0),
        );

        Self {
            scrim,
            morph_container,
            morph_pane_layer,
            morph_gallery_layer,
            placeholder_well: None,
            phase: GalleryPhase::Closed,
            pane_id: None,
            current_widget: None,
            query: SmolStr::default(),
            category_filter: None,
            view: None,
            anim_handle: None,
            from_rect: LogicalRect::ZERO,
            to_rect: LogicalRect::ZERO,
            current_rect: LogicalRect::ZERO,
            layout_size: LogicalSize::ZERO,
            progress: 0.0,
            pane_layer_opacity: 0.0,
            gallery_layer_opacity: 0.0,
            actions,
        }
    }

    pub const fn phase(&self) -> GalleryPhase {
        self.phase
    }

    pub fn active_pane(&self) -> Option<&PaneId> {
        self.pane_id.as_ref()
    }

    pub fn morph_pane_layer(&self) -> NodeId {
        self.morph_pane_layer
    }

    pub fn morph_container(&self) -> NodeId {
        self.morph_container
    }

    pub fn mount_placeholder_well(&mut self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let p = ctx.theme.palette;
        let well = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0)),
            VisualStyle::default()
                .with_background(p.content)
                .with_border(px(1.0), p.content_border)
                .with_radius(ctx.theme.radius.panel),
        );
        self.placeholder_well = Some(well);
        well
    }

    pub fn snapshot(&self, registry: &WidgetRegistry) -> GalleryStateSnapshot {
        GalleryStateSnapshot {
            phase: self.phase,
            pane_id: self.pane_id.clone(),
            query: self.query.clone(),
            category_filter: self.category_filter,
            progress: self.progress,
            morph_rect: self.phase.is_active().then_some(self.current_rect),
            pane_layer_opacity: self.pane_layer_opacity,
            gallery_layer_opacity: self.gallery_layer_opacity,
            visible_widget_count: self.view.as_ref().map_or(0, |v| v.visible_count),
            total_widget_count: registry.len(),
        }
    }

    pub fn begin_open(&mut self, ctx: &mut UiContext<'_>, params: GalleryOpenParams<'_>) {
        self.cancel_anim(ctx.window);
        self.actions.borrow_mut().clear();

        let target_w = params.layout_size.width.value().max(1.0);
        let target_h = params.layout_size.height.value().max(1.0);
        let target_rect = LogicalRect::new(px(0.0), px(0.0), px(target_w), px(target_h));
        let clamped_start = if params.start_rect.size.width.value() > 1.0
            && params.start_rect.size.height.value() > 1.0
        {
            params.start_rect
        } else {
            target_rect
        };

        self.pane_id = Some(params.pane_id);
        self.current_widget = params.current_widget;
        self.query = SmolStr::default();
        self.category_filter = None;
        self.from_rect = clamped_start;
        self.to_rect = target_rect;
        self.current_rect = clamped_start;
        self.layout_size = LogicalSize::new(px(target_w), px(target_h));
        self.progress = 0.0;
        self.phase = GalleryPhase::Opening;

        clear_children(ctx, self.morph_gallery_layer);
        let render_input = GalleryRenderInput {
            registry: params.registry,
            lang: params.lang,
            current_widget: self.current_widget.as_ref(),
            query: "",
            category_filter: None,
            available_width: target_w,
        };
        let view = GalleryView::mount(
            ctx,
            self.morph_gallery_layer,
            &render_input,
            Rc::clone(&self.actions),
        );
        self.view = Some(view);

        let _ = ctx.window.tree.set_layout_style(
            self.morph_pane_layer,
            Arc::new(
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(clamped_start.size.width, clamped_start.size.height)
                    .overflow_hidden(),
            ),
        );
        let _ = ctx.window.tree.set_layout_style(
            self.morph_gallery_layer,
            Arc::new(
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(target_w), px(target_h))
                    .overflow_hidden(),
            ),
        );
        set_subtree_pointer_events(ctx.window, self.morph_gallery_layer, false);

        let handle = ctx.window.timeline.start_scalar(
            None,
            PropertyKind::CustomScalar,
            0.0,
            1.0,
            TransitionCurve::Timed {
                duration_s: OPEN_DURATION_S,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        self.anim_handle = Some(handle);

        let initial_raw = if ctx.window.timeline.is_finished(handle) {
            1.0
        } else {
            0.0
        };
        self.apply_open_frame(ctx, initial_raw);
        ctx.window
            .interaction
            .focus
            .focus(&ctx.window.tree, self.morph_container, false);
    }

    pub fn begin_close(
        &mut self,
        ctx: &mut UiContext<'_>,
        stage_root: NodeId,
        layout_root: NodeId,
        pane_container: Option<NodeId>,
    ) -> bool {
        if !matches!(self.phase, GalleryPhase::Open | GalleryPhase::Opening) {
            return false;
        }
        self.cancel_anim(ctx.window);

        let stage_origin = ctx
            .window
            .tree
            .geometry(stage_root)
            .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
        let live_layout = ctx
            .window
            .tree
            .geometry(layout_root)
            .map_or(self.layout_size, |g| g.world_rect.size);
        let layout_w = live_layout.width.value().max(1.0);
        let layout_h = live_layout.height.value().max(1.0);
        self.layout_size = LogicalSize::new(px(layout_w), px(layout_h));

        let from_rect = match self.phase {
            GalleryPhase::Open => LogicalRect::new(px(0.0), px(0.0), px(layout_w), px(layout_h)),
            _ => self.current_rect,
        };
        let target_rect = self
            .placeholder_well
            .and_then(|well| ctx.window.tree.geometry(well))
            .map(|g| {
                LogicalRect::new(
                    px(g.world_rect.origin.x.value() - stage_origin.x.value()),
                    px(g.world_rect.origin.y.value() - stage_origin.y.value()),
                    g.world_rect.size.width,
                    g.world_rect.size.height,
                )
            })
            .filter(|r| r.size.width.value() > 1.0 && r.size.height.value() > 1.0)
            .unwrap_or(self.from_rect);

        self.from_rect = from_rect;
        self.to_rect = target_rect;
        self.current_rect = from_rect;
        self.progress = 0.0;
        self.phase = GalleryPhase::Closing;

        ctx.window.interaction.focus.blur();
        set_subtree_pointer_events(ctx.window, self.morph_gallery_layer, false);

        let _ = ctx.window.tree.set_layout_style(
            self.morph_gallery_layer,
            Arc::new(
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(layout_w), px(layout_h))
                    .overflow_hidden(),
            ),
        );
        let _ = ctx.window.tree.set_layout_style(
            self.morph_pane_layer,
            Arc::new(
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(target_rect.size.width, target_rect.size.height)
                    .overflow_hidden(),
            ),
        );
        if let Some(container) = pane_container {
            let _ = ctx.window.tree.reparent(container, self.morph_pane_layer);
        }

        let handle = ctx.window.timeline.start_scalar(
            None,
            PropertyKind::CustomScalar,
            0.0,
            1.0,
            TransitionCurve::Timed {
                duration_s: CLOSE_DURATION_S,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        self.anim_handle = Some(handle);

        let initial_raw = if ctx.window.timeline.is_finished(handle) {
            1.0
        } else {
            0.0
        };
        self.apply_close_frame(ctx, initial_raw);
        true
    }

    pub(crate) fn drain_actions(&self) -> Vec<GalleryAction> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }

    pub fn sync_open_view(
        &mut self,
        ctx: &mut UiContext<'_>,
        layout_root: NodeId,
        registry: &WidgetRegistry,
        lang: &LanguageState,
    ) {
        if self.phase != GalleryPhase::Open {
            return;
        }
        let width = ctx
            .window
            .tree
            .geometry(layout_root)
            .map_or(self.layout_size.width.value(), |g| {
                g.world_rect.size.width.value()
            })
            .max(1.0);
        if let Some(view) = self.view.as_mut() {
            if let Some(live_query) = view.sync_search_editor(ctx, lang, self.query.as_str()) {
                self.query = live_query;
                let input = GalleryRenderInput {
                    registry,
                    lang,
                    current_widget: self.current_widget.as_ref(),
                    query: self.query.as_str(),
                    category_filter: self.category_filter,
                    available_width: width,
                };
                view.rebuild_body(ctx, &input, Rc::clone(&self.actions));
            } else {
                let input = GalleryRenderInput {
                    registry,
                    lang,
                    current_widget: self.current_widget.as_ref(),
                    query: self.query.as_str(),
                    category_filter: self.category_filter,
                    available_width: width,
                };
                view.maybe_update_columns_for_width(ctx, &input, Rc::clone(&self.actions));
            }
        }
    }

    pub(crate) fn handle_filter_action(
        &mut self,
        action: GalleryAction,
        ctx: &mut UiContext<'_>,
        layout_root: NodeId,
        registry: &WidgetRegistry,
        lang: &LanguageState,
    ) -> Option<GalleryAction> {
        let width = ctx
            .window
            .tree
            .geometry(layout_root)
            .map_or(self.layout_size.width.value(), |g| {
                g.world_rect.size.width.value()
            })
            .max(1.0);
        match action {
            GalleryAction::HoverNode { node, entered } => {
                if let Some(view) = self.view.as_ref() {
                    view.apply_hover(ctx, node, entered);
                }
                None
            }
            GalleryAction::SearchChanged(next) => {
                if self.query != next {
                    self.query = next;
                    if let Some(view) = self.view.as_mut() {
                        let input = GalleryRenderInput {
                            registry,
                            lang,
                            current_widget: self.current_widget.as_ref(),
                            query: self.query.as_str(),
                            category_filter: self.category_filter,
                            available_width: width,
                        };
                        view.rebuild_body(ctx, &input, Rc::clone(&self.actions));
                    }
                }
                None
            }
            GalleryAction::ClearSearch => {
                self.query = SmolStr::default();
                if let Some(view) = self.view.as_mut() {
                    view.clear_search_in_place(ctx, lang);
                    let input = GalleryRenderInput {
                        registry,
                        lang,
                        current_widget: self.current_widget.as_ref(),
                        query: "",
                        category_filter: self.category_filter,
                        available_width: width,
                    };
                    view.rebuild_body(ctx, &input, Rc::clone(&self.actions));
                    if let Some(search_node) = view.search_text_node {
                        ctx.window
                            .interaction
                            .focus
                            .focus(&ctx.window.tree, search_node, false);
                    }
                }
                None
            }
            GalleryAction::SelectCategory(cat) => {
                if self.category_filter != cat {
                    self.category_filter = cat;
                    if let Some(view) = self.view.as_mut() {
                        let input = GalleryRenderInput {
                            registry,
                            lang,
                            current_widget: self.current_widget.as_ref(),
                            query: self.query.as_str(),
                            category_filter: self.category_filter,
                            available_width: width,
                        };
                        view.rebuild_filter_bar(ctx, &input, Rc::clone(&self.actions));
                        view.rebuild_body(ctx, &input, Rc::clone(&self.actions));
                    }
                }
                None
            }
            other => Some(other),
        }
    }

    pub fn tick_animation(
        &mut self,
        ctx: &mut UiContext<'_>,
        hidden_park: NodeId,
        pane_container: Option<NodeId>,
    ) -> GalleryTickOutcome {
        let Some(handle) = self.anim_handle else {
            return GalleryTickOutcome::Idle;
        };
        let finished = ctx.window.timeline.is_finished(handle);
        let raw = if finished {
            1.0
        } else {
            ctx.window
                .timeline
                .value(handle)
                .map_or(1.0, |v| v.as_scalar())
                .clamp(0.0, 1.0)
        };

        match self.phase {
            GalleryPhase::Opening => {
                self.apply_open_frame(ctx, raw);
                if finished || raw >= 1.0 {
                    self.finish_open(ctx, hidden_park, pane_container);
                    GalleryTickOutcome::Opened
                } else {
                    GalleryTickOutcome::Animating
                }
            }
            GalleryPhase::Closing => {
                self.apply_close_frame(ctx, raw);
                if finished || raw >= 1.0 {
                    let pane_id = self.finish_close(ctx);
                    GalleryTickOutcome::Closed(pane_id)
                } else {
                    GalleryTickOutcome::Animating
                }
            }
            _ => {
                self.cancel_anim(ctx.window);
                GalleryTickOutcome::Idle
            }
        }
    }

    pub fn refresh_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        layout_root: NodeId,
        registry: &WidgetRegistry,
        lang: &LanguageState,
    ) {
        if !self.phase.is_active() {
            return;
        }
        let _ = ctx.window.tree.set_visual_style(
            self.morph_container,
            Arc::new(ctx.theme.surface_visual(SurfaceRole::GlassOverlay)),
        );
        if self.phase == GalleryPhase::Open {
            let _ = ctx.window.tree.set_visual_style(
                self.scrim,
                Arc::new(VisualStyle::default().with_background(ctx.theme.palette.scrim)),
            );
        }
        let width = ctx
            .window
            .tree
            .geometry(layout_root)
            .map_or(self.layout_size.width.value(), |g| {
                g.world_rect.size.width.value()
            })
            .max(1.0);
        if let Some(view) = self.view.as_mut() {
            let input = GalleryRenderInput {
                registry,
                lang,
                current_widget: self.current_widget.as_ref(),
                query: self.query.as_str(),
                category_filter: self.category_filter,
                available_width: width,
            };
            view.rebuild_all(ctx, &input, Rc::clone(&self.actions));
        }
    }

    pub fn force_close(&mut self, ctx: &mut UiContext<'_>) -> Option<PaneId> {
        if !self.phase.is_active() {
            return None;
        }
        self.finish_close(ctx)
    }

    fn apply_open_frame(&mut self, ctx: &mut UiContext<'_>, raw: f32) {
        let p = EASE_EXPAND.eval(raw);
        let rect = lerp_rect(self.from_rect, self.to_rect, p);
        self.progress = raw;
        self.current_rect = rect;

        let out_op = (1.0 - raw / 0.30).clamp(0.0, 1.0);
        let in_op = ((raw - 0.22) / 0.56).clamp(0.0, 1.0);
        let scrim_op = (raw * 1.4).clamp(0.0, 1.0);
        self.pane_layer_opacity = out_op;
        self.gallery_layer_opacity = in_op;

        apply_scrim_visual(ctx.window, &ctx.theme, self.scrim, scrim_op);
        apply_morph_rect(ctx.window, &ctx.theme, self.morph_container, rect, false);
        let _ = ctx.window.tree.set_visual_style(
            self.morph_pane_layer,
            Arc::new(VisualStyle::default().with_opacity(out_op)),
        );
        let _ = ctx.window.tree.set_visual_style(
            self.morph_gallery_layer,
            Arc::new(VisualStyle::default().with_opacity(in_op)),
        );
        ctx.window.mark_scene_dirty();
    }

    fn apply_close_frame(&mut self, ctx: &mut UiContext<'_>, raw: f32) {
        let p = EASE_COLLAPSE.eval(raw);
        let rect = lerp_rect(self.from_rect, self.to_rect, p);
        self.progress = raw;
        self.current_rect = rect;

        let gallery_out = (1.0 - raw / 0.36).clamp(0.0, 1.0);
        let pane_in = ((raw - 0.30) / 0.58).clamp(0.0, 1.0);
        let scrim_op = (1.0 - raw * 1.25).clamp(0.0, 1.0);
        self.gallery_layer_opacity = gallery_out;
        self.pane_layer_opacity = pane_in;

        apply_scrim_visual(ctx.window, &ctx.theme, self.scrim, scrim_op);
        apply_morph_rect(ctx.window, &ctx.theme, self.morph_container, rect, false);
        let _ = ctx.window.tree.set_visual_style(
            self.morph_gallery_layer,
            Arc::new(VisualStyle::default().with_opacity(gallery_out)),
        );
        let _ = ctx.window.tree.set_visual_style(
            self.morph_pane_layer,
            Arc::new(VisualStyle::default().with_opacity(pane_in)),
        );
        ctx.window.mark_scene_dirty();
    }

    fn finish_open(
        &mut self,
        ctx: &mut UiContext<'_>,
        hidden_park: NodeId,
        pane_container: Option<NodeId>,
    ) {
        self.cancel_anim(ctx.window);
        self.phase = GalleryPhase::Open;
        self.progress = 1.0;
        self.current_rect = self.to_rect;
        self.pane_layer_opacity = 0.0;
        self.gallery_layer_opacity = 1.0;

        apply_scrim_visual(ctx.window, &ctx.theme, self.scrim, 1.0);
        apply_morph_rect(
            ctx.window,
            &ctx.theme,
            self.morph_container,
            self.to_rect,
            true,
        );

        if let Some(container) = pane_container {
            let _ = ctx.window.tree.reparent(container, hidden_park);
        }
        let _ = ctx.window.tree.set_layout_style(
            self.morph_pane_layer,
            Arc::new(LayoutStyle::default().display_none()),
        );
        let _ = ctx.window.tree.set_visual_style(
            self.morph_pane_layer,
            Arc::new(VisualStyle::default().with_opacity(0.0)),
        );

        let _ = ctx.window.tree.set_layout_style(
            self.morph_gallery_layer,
            Arc::new(
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .fill()
                    .overflow_hidden(),
            ),
        );
        let _ = ctx.window.tree.set_visual_style(
            self.morph_gallery_layer,
            Arc::new(VisualStyle::default().with_opacity(1.0)),
        );
        set_subtree_pointer_events(ctx.window, self.morph_gallery_layer, true);

        if let Some(search_node) = self.view.as_ref().and_then(|v| v.search_text_node) {
            ctx.window
                .interaction
                .focus
                .focus(&ctx.window.tree, search_node, false);
        }
        ctx.window.mark_scene_dirty();
    }

    fn finish_close(&mut self, ctx: &mut UiContext<'_>) -> Option<PaneId> {
        self.cancel_anim(ctx.window);
        let pane_id = self.pane_id.take();
        self.current_widget = None;
        self.placeholder_well = None;
        self.view = None;
        self.query = SmolStr::default();
        self.category_filter = None;
        self.phase = GalleryPhase::Closed;
        self.progress = 0.0;
        self.pane_layer_opacity = 0.0;
        self.gallery_layer_opacity = 0.0;

        clear_children(ctx, self.morph_gallery_layer);
        let _ = ctx.window.tree.set_layout_style(
            self.scrim,
            Arc::new(
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .fill()
                    .display_none(),
            ),
        );
        let _ = ctx.window.tree.set_layout_style(
            self.morph_container,
            Arc::new(
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(0.0), px(0.0))
                    .display_none(),
            ),
        );
        let _ = ctx.window.tree.set_layout_style(
            self.morph_pane_layer,
            Arc::new(LayoutStyle::default().display_none()),
        );
        let _ = ctx.window.tree.set_layout_style(
            self.morph_gallery_layer,
            Arc::new(LayoutStyle::default().display_none()),
        );
        ctx.window.mark_scene_dirty();
        pane_id
    }

    fn cancel_anim(&mut self, window: &mut Window) {
        if let Some(handle) = self.anim_handle.take() {
            window.timeline.cancel(handle);
        }
    }
}

fn set_subtree_pointer_events(window: &mut Window, node: NodeId, enabled: bool) {
    let _ = window.tree.set_inherited_patch(
        node,
        InheritedPatch {
            pointer_events: InheritValue::Value(enabled),
            ..Default::default()
        },
    );
}

fn lerp_rect(a: LogicalRect, b: LogicalRect, p: f32) -> LogicalRect {
    let lerp = |u: f32, v: f32| u + (v - u) * p;
    LogicalRect::new(
        px(lerp(a.origin.x.value(), b.origin.x.value())),
        px(lerp(a.origin.y.value(), b.origin.y.value())),
        px(lerp(a.size.width.value(), b.size.width.value()).max(1.0)),
        px(lerp(a.size.height.value(), b.size.height.value()).max(1.0)),
    )
}

fn apply_scrim_visual(window: &mut Window, theme: &Theme, scrim: NodeId, factor: f32) {
    let _ = window.tree.set_layout_style(
        scrim,
        Arc::new(
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .fill(),
        ),
    );
    let color = theme.palette.scrim.with_opacity(factor.clamp(0.0, 1.0));
    let _ = window.tree.set_visual_style(
        scrim,
        Arc::new(VisualStyle::default().with_background(color)),
    );
}

fn apply_morph_rect(
    window: &mut Window,
    theme: &Theme,
    morph: NodeId,
    rect: LogicalRect,
    fill_stage: bool,
) {
    let mut layout = if fill_stage {
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .fill()
    } else {
        LayoutStyle::default()
            .absolute()
            .inset_xy(rect.origin.x, rect.origin.y)
            .size(rect.size.width, rect.size.height)
    };
    layout.clip = Clip::Rounded(CornerRadii::all(theme.radius.overlay));
    let _ = window.tree.set_layout_style(morph, Arc::new(layout));
    let _ = window.tree.set_visual_style(
        morph,
        Arc::new(theme.surface_visual(SurfaceRole::GlassOverlay)),
    );
}
