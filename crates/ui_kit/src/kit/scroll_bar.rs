use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::App,
    error::EngineError,
    event::{Action, ActionSource},
    interaction::{ActionCtx, AnimationSpec, AnimationTarget, DragPhase, ScrollHandle},
    layout::LayoutOverride,
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize, px},
    node::{
        builder::NodeBuilder,
        id::NodeId,
        signal::{Signal, SignalScope, Transient},
        tree::NodeTree,
    },
    paint::{
        style::StylePatch,
        style_builder::{PaintBuilder, StyleBuilder},
    },
    window::WindowId,
};

use crate::theme::handle::ThemeHandle;

const MIN_THUMB_TRACK_SHARE: f32 = 0.5;

const MIN_THUMB_LENGTH: LogicalPx = px(2.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollbarAxis {
    Vertical,
    Horizontal,
}

impl ScrollbarAxis {
    fn length(self, size: LogicalSize) -> LogicalPx {
        match self {
            Self::Vertical => size.height,
            Self::Horizontal => size.width,
        }
    }

    fn component(self, point: LogicalPoint) -> LogicalPx {
        match self {
            Self::Vertical => point.y,
            Self::Horizontal => point.x,
        }
    }

    fn point(self, current: LogicalPoint, offset: LogicalPx) -> LogicalPoint {
        match self {
            Self::Vertical => LogicalPoint::new(current.x, offset),
            Self::Horizontal => LogicalPoint::new(offset, current.y),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollbarMode {
    Always,
    Hover,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarOptions {
    pub thickness: LogicalPx,
    pub corner_radius: LogicalPx,
    pub min_thumb: LogicalPx,
    pub mode: ScrollbarMode,
    pub inset: LogicalPx,
}

impl Default for ScrollbarOptions {
    fn default() -> Self {
        Self {
            thickness: px(4.0),
            corner_radius: px(1.0),
            min_thumb: px(20.0),
            mode: ScrollbarMode::Always,
            inset: LogicalPx::ZERO,
        }
    }
}

impl ScrollbarOptions {
    #[must_use]
    pub fn hover(mut self) -> Self {
        self.mode = ScrollbarMode::Hover;
        self
    }

    #[must_use]
    pub fn thickness(mut self, thickness: LogicalPx) -> Self {
        self.thickness = thickness.max(px(1.0));
        self
    }

    #[must_use]
    pub fn inset(mut self, inset: LogicalPx) -> Self {
        self.inset = inset.max(LogicalPx::ZERO);
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct DragStart {
    start_offset: LogicalPx,
    max: LogicalPx,
    usable: LogicalPx,
}

struct ScrollBarInner {
    key: SmolStr,
    theme: ThemeHandle,
    axis: ScrollbarAxis,
    options: ScrollbarOptions,
    scope: SignalScope,
    observed_hover: Cell<bool>,
    scrollable: Signal<bool>,
    opacity: Signal<f32>,
    drag: Transient<Option<DragStart>>,
    geometry: RefCell<Geometry>,
    track_action: Action,
    thumb_action: Action,
    drag_action: Action,
}

#[derive(Default)]
struct Geometry {
    window: Option<WindowId>,
    track: Option<NodeId>,
    thumb: Option<NodeId>,
    handle: Option<ScrollHandle>,
}

#[derive(Clone)]
pub struct ScrollBar {
    inner: Rc<ScrollBarInner>,
}

impl ScrollBar {
    pub fn new(
        app: &mut App,
        theme: ThemeHandle,
        key: impl Into<SmolStr>,
        axis: ScrollbarAxis,
        options: ScrollbarOptions,
    ) -> Self {
        let key = key.into();
        let initial_fade = if options.mode == ScrollbarMode::Always {
            1.0
        } else {
            0.0
        };
        let scope = app.signal_scope();
        Self {
            inner: Rc::new(ScrollBarInner {
                scope,
                observed_hover: Cell::new(false),
                scrollable: app.signal_scoped(scope, false),
                opacity: app.signal_scoped(scope, initial_fade),
                drag: app.transient_scoped(scope, None),
                geometry: RefCell::new(Geometry::default()),
                track_action: Action::Custom(format_smolstr!("{key}.track")),
                thumb_action: Action::Custom(format_smolstr!("{key}.thumb")),
                drag_action: Action::Custom(format_smolstr!("{key}.drag")),
                theme,
                axis,
                options,
                key,
            }),
        }
    }

    pub fn build(&self, tree: &mut NodeTree, parent: NodeId) -> Result<NodeId, EngineError> {
        let inner = &self.inner;
        let thickness = inner.options.thickness;
        let inset = inner.options.inset;
        let mut track_style = StyleBuilder::new().absolute();
        track_style = match inner.axis {
            ScrollbarAxis::Vertical => track_style
                .top(inset)
                .right(inset)
                .bottom(inset)
                .width(thickness),
            ScrollbarAxis::Horizontal => track_style
                .left(inset)
                .right(inset)
                .bottom(inset)
                .height(thickness),
        };
        let track_handler = self.clone();
        let track = NodeBuilder::boxed()
            .id(format_smolstr!("{}:track", inner.key))
            .style(track_style.build())
            .on_click(inner.track_action.clone())
            .on_action_handler(inner.track_action.clone(), move |ctx| {
                track_handler.on_track_click(ctx);
            })
            .build(tree, parent)?;
        let initial = match inner.axis {
            ScrollbarAxis::Vertical => LogicalRect::new(
                LogicalPx::ZERO,
                LogicalPx::ZERO,
                thickness,
                inner.options.min_thumb,
            ),
            ScrollbarAxis::Horizontal => LogicalRect::new(
                LogicalPx::ZERO,
                LogicalPx::ZERO,
                inner.options.min_thumb,
                thickness,
            ),
        };
        let theme = inner.theme.clone();
        let observed = Rc::clone(inner);
        let scrollable = inner.scrollable;
        let drag_handler = self.clone();
        let thumb = NodeBuilder::boxed()
            .id(format_smolstr!("{}:thumb", inner.key))
            .layout_override(initial)
            .paint(
                PaintBuilder::new()
                    .rounded(inner.options.corner_radius)
                    .build(),
            )
            .on_click(inner.thumb_action.clone())
            .on_action_handler(inner.thumb_action.clone(), move |_ctx| {})
            .on_drag(inner.drag_action.clone())
            .on_action_handler(inner.drag_action.clone(), move |ctx| {
                drag_handler.on_thumb_drag(ctx);
            })
            .bind_style(move |cx| {
                let active = cx.hover_contains(track);
                if observed.observed_hover.replace(active) != active {
                    cx.request_frame();
                }
                let visible = *cx.read(&scrollable);
                let color = {
                    let components = theme.components(cx);
                    if active {
                        components.scrollbar.active
                    } else {
                        components.scrollbar.normal
                    }
                };
                StylePatch {
                    background: Some(color),
                    visible: Some(visible),
                    ..StylePatch::default()
                }
            })
            .build(tree, track)?;
        let mut geometry = inner.geometry.borrow_mut();
        geometry.track = Some(track);
        geometry.thumb = Some(thumb);
        Ok(track)
    }

    pub fn attach(
        &self,
        app: &mut App,
        window: WindowId,
        scroll_node: NodeId,
    ) -> Result<(), EngineError> {
        let handle = app
            .scroll_handle(window, scroll_node)
            .ok_or(EngineError::NotScrollable { node: scroll_node })?;
        let (track, thumb) = {
            let geometry = self.inner.geometry.borrow();
            (
                geometry
                    .track
                    .ok_or(EngineError::StaleNode { node: scroll_node })?,
                geometry
                    .thumb
                    .ok_or(EngineError::StaleNode { node: scroll_node })?,
            )
        };
        if app
            .window(window)
            .is_some_and(|target| target.tree().get(thumb).is_ok())
        {
            app.animate_scoped(
                self.inner.scope,
                window,
                thumb,
                AnimationTarget::Opacity(self.opacity_target(app)),
                AnimationSpec::Tween {
                    duration: std::time::Duration::ZERO,
                    easing: ui_core::interaction::Easing::EaseOutCubic,
                },
            )?;
        }
        app.set_scroll_proxy(window, track, Some(scroll_node))?;
        {
            let mut geometry = self.inner.geometry.borrow_mut();
            geometry.window = Some(window);
            geometry.handle = Some(handle);
        }
        Ok(())
    }

    pub fn release(&self, app: &mut App) -> usize {
        let (window, track, thumb, handle) = {
            let geometry = self.inner.geometry.borrow();
            (
                geometry.window,
                geometry.track,
                geometry.thumb,
                geometry.handle,
            )
        };
        let window = window.or_else(|| track.and_then(NodeId::window));
        if let (Some(window), Some(track)) = (window, track) {
            detach_proxy(app, window, track);
            let _ = app.clear_action_handler(window, track, &self.inner.track_action);
        }
        if let (Some(window), Some(thumb)) = (window, thumb) {
            let _ = app.clear_action_handler(window, thumb, &self.inner.thumb_action);
            let _ = app.clear_action_handler(window, thumb, &self.inner.drag_action);
        }
        if let (Some(window), Some(handle)) = (window, handle) {
            let _ = app.set_scroll_thumb(window, handle.node(), None);
        }
        app.release_scope(self.inner.scope)
    }

    #[must_use]
    pub fn nodes(&self) -> (Option<NodeId>, Option<NodeId>) {
        let geometry = self.inner.geometry.borrow();
        (geometry.track, geometry.thumb)
    }

    #[must_use]
    pub fn thumb_rect(&self, app: &App) -> Option<LogicalRect> {
        let geometry = self.inner.geometry.borrow();
        let (window, thumb) = (geometry.window?, geometry.thumb?);
        drop(geometry);
        app.window(window)?
            .tree()
            .get(thumb)
            .ok()?
            .layout_override()
            .map(|layout| layout.rect)
    }

    #[must_use]
    pub fn opacity_target(&self, app: &App) -> f32 {
        app.read_with(&self.inner.opacity, |opacity| *opacity)
    }

    #[must_use]
    pub fn scrollable(&self, app: &App) -> bool {
        app.read_with(&self.inner.scrollable, |scrollable| *scrollable)
    }

    pub fn sync(&self, app: &mut App) -> Result<bool, EngineError> {
        let (Some(window), Some(track), Some(thumb), Some(handle)) = (
            self.inner.geometry.borrow().window,
            self.inner.geometry.borrow().track,
            self.inner.geometry.borrow().thumb,
            self.inner.geometry.borrow().handle,
        ) else {
            return Ok(false);
        };
        let Some(state) = app.scroll_state(&handle) else {
            return Ok(false);
        };
        let _ = app.set_scroll_thumb(window, handle.node(), Some(thumb));
        let Some(target) = app.window(window) else {
            return Ok(false);
        };
        let mut changed = false;
        let (track_len, current) = {
            let tree = target.tree();
            let track_bounds = tree.get(track)?.layout().bounds;
            (
                self.inner.axis.length(track_bounds.size),
                tree.get(thumb).ok().and_then(|node| node.layout_override()),
            )
        };
        let viewport = self.inner.axis.length(state.viewport);
        let content = self.inner.axis.length(state.content);
        let offset = match app.scroll_visual_offset(&handle) {
            Some(visual) => self.inner.axis.component(visual),
            None => self.inner.axis.component(state.offset),
        };
        let max = (content - viewport).max(LogicalPx::ZERO);
        let scrollable = max > px(0.5);
        let rect = thumb_rect(
            self.inner.axis,
            track_len,
            self.inner.options,
            viewport,
            content,
            offset,
        );
        if current.map(|layout| layout.rect) != Some(rect) {
            let Some(target) = app.window_mut(window) else {
                return Ok(false);
            };
            target
                .tree_mut()
                .set_layout_override(thumb, Some(LayoutOverride::new(rect)))?;
            changed = true;
        }
        if app.write(&self.inner.scrollable, scrollable) {
            changed = true;
        }
        let hovered = self.inner.observed_hover.get();
        let dragging = (*app.read_transient(&self.inner.drag)).is_some();
        let target_opacity = match self.inner.options.mode {
            ScrollbarMode::Always => f32::from(scrollable),
            ScrollbarMode::Hover => {
                if !scrollable {
                    0.0
                } else if hovered || dragging {
                    1.0
                } else {
                    0.0
                }
            }
        };
        let current_opacity = self.opacity_target(app);
        if app.write(&self.inner.opacity, target_opacity)
            && (current_opacity - target_opacity).abs() > 1.0e-4
        {
            app.animate_scoped(
                self.inner.scope,
                window,
                thumb,
                AnimationTarget::Opacity(target_opacity),
                AnimationSpec::short(),
            )?;
            changed = true;
        }
        Ok(changed)
    }

    fn on_track_click(&self, ctx: &mut ActionCtx<'_>) {
        let Some(hit) = ctx.hit() else {
            return;
        };
        let (Some(handle), Some(track)) = (
            self.inner.geometry.borrow().handle,
            self.inner.geometry.borrow().track,
        ) else {
            return;
        };
        let window = ctx.window();
        let (state, track_len) = {
            let Some(state) = ctx.app_mut().scroll_state(&handle) else {
                return;
            };
            let Some(target) = ctx.app_mut().window(window) else {
                return;
            };
            let track_len = target
                .tree()
                .get(track)
                .ok()
                .map(|node| self.inner.axis.length(node.layout().bounds.size))
                .unwrap_or(LogicalPx::ZERO);
            (state, track_len)
        };
        let viewport = self.inner.axis.length(state.viewport);
        let content = self.inner.axis.length(state.content);
        let max = (content - viewport).max(LogicalPx::ZERO);
        let thumb_len = thumb_length(track_len, viewport, content, self.inner.options);
        let click = self.inner.axis.component(hit.local_point);
        let target_offset = track_target_offset(track_len, thumb_len, max, click);
        let _ = ctx
            .app_mut()
            .scroll_to(&handle, self.inner.axis.point(state.offset, target_offset));
    }

    fn on_thumb_drag(&self, ctx: &mut ActionCtx<'_>) {
        let (Some(window), Some(thumb), Some(handle)) = (
            self.inner.geometry.borrow().window,
            self.inner.geometry.borrow().thumb,
            self.inner.geometry.borrow().handle,
        ) else {
            return;
        };
        let ActionSource::Drag { phase, delta } = ctx.source() else {
            return;
        };
        match phase {
            DragPhase::Start => {
                let (Some(track), Some(state)) = (
                    self.inner.geometry.borrow().track,
                    ctx.app_mut().scroll_state(&handle),
                ) else {
                    return;
                };
                let track_len = ctx
                    .app_mut()
                    .window(window)
                    .and_then(|target| target.tree().get(track).ok())
                    .map(|node| self.inner.axis.length(node.layout().bounds.size))
                    .unwrap_or(LogicalPx::ZERO);
                let viewport = self.inner.axis.length(state.viewport);
                let content = self.inner.axis.length(state.content);
                let max = (content - viewport).max(LogicalPx::ZERO);
                let thumb_len = thumb_length(track_len, viewport, content, self.inner.options);
                let usable = (track_len - thumb_len).max(LogicalPx::ZERO);
                let start = DragStart {
                    start_offset: self.inner.axis.component(state.offset),
                    max,
                    usable,
                };
                ctx.app_mut().write_transient(&self.inner.drag, Some(start));
                let _ = ctx.app_mut().capture_pointer(window, thumb);
            }
            DragPhase::Move => {
                let start = *ctx.app_mut().read_transient(&self.inner.drag);
                let Some(start) = start else {
                    return;
                };
                let moved = self.inner.axis.component(delta);
                let target = drag_offset(start.start_offset, moved, start.usable, start.max);
                let current = ctx
                    .app_mut()
                    .scroll_state(&handle)
                    .map_or(LogicalPoint::ZERO, |state| state.offset);
                let _ = ctx
                    .app_mut()
                    .scroll_to(&handle, self.inner.axis.point(current, target));
            }
            DragPhase::End | DragPhase::Cancel => {
                ctx.app_mut().write_transient(&self.inner.drag, None);
                let _ = ctx.app_mut().release_pointer(window);
            }
        }
    }
}

pub(crate) fn detach_proxy(app: &mut App, window: WindowId, node: NodeId) {
    if let Err(error) = app.set_scroll_proxy(window, node, None) {
        debug_assert!(
            matches!(
                error,
                EngineError::StaleNode { .. } | EngineError::UnknownWindow { .. }
            ),
            "detaching a scroll proxy must tolerate unloaded nodes: {error}"
        );
    }
}

fn thumb_length(
    track_len: LogicalPx,
    viewport: LogicalPx,
    content: LogicalPx,
    options: ScrollbarOptions,
) -> LogicalPx {
    if track_len <= LogicalPx::ZERO || content <= LogicalPx::ZERO {
        return LogicalPx::ZERO;
    }
    let ratio = (viewport / content).clamp(0.0, 1.0);
    let min_thumb = (track_len * MIN_THUMB_TRACK_SHARE)
        .max(MIN_THUMB_LENGTH)
        .min(options.min_thumb)
        .min(track_len);
    (track_len * ratio).max(min_thumb).min(track_len)
}

fn thumb_offset(
    track_len: LogicalPx,
    thumb_len: LogicalPx,
    offset: LogicalPx,
    max: LogicalPx,
) -> LogicalPx {
    let usable = (track_len - thumb_len).max(LogicalPx::ZERO);
    if max <= LogicalPx::ZERO || usable <= LogicalPx::ZERO {
        return LogicalPx::ZERO;
    }
    (usable * (offset.clamp(LogicalPx::ZERO, max) / max)).clamp(LogicalPx::ZERO, usable)
}

fn thumb_rect(
    axis: ScrollbarAxis,
    track_len: LogicalPx,
    options: ScrollbarOptions,
    viewport: LogicalPx,
    content: LogicalPx,
    offset: LogicalPx,
) -> LogicalRect {
    let max = (content - viewport).max(LogicalPx::ZERO);
    let len = thumb_length(track_len, viewport, content, options);
    let pos = thumb_offset(track_len, len, offset, max);
    match axis {
        ScrollbarAxis::Vertical => LogicalRect::new(LogicalPx::ZERO, pos, options.thickness, len),
        ScrollbarAxis::Horizontal => LogicalRect::new(pos, LogicalPx::ZERO, len, options.thickness),
    }
}

fn track_target_offset(
    track_len: LogicalPx,
    thumb_len: LogicalPx,
    max: LogicalPx,
    click: LogicalPx,
) -> LogicalPx {
    let usable = (track_len - thumb_len).max(LogicalPx::ZERO);
    if usable <= LogicalPx::ZERO || max <= LogicalPx::ZERO {
        return LogicalPx::ZERO;
    }
    max * ((click - thumb_len / 2.0) / usable).clamp(0.0, 1.0)
}

fn drag_offset(start: LogicalPx, delta: LogicalPx, usable: LogicalPx, max: LogicalPx) -> LogicalPx {
    if max <= LogicalPx::ZERO {
        return start.max(LogicalPx::ZERO);
    }
    if usable <= LogicalPx::ZERO {
        return start.clamp(LogicalPx::ZERO, max);
    }
    (start + max * (delta / usable)).clamp(LogicalPx::ZERO, max)
}

#[cfg(test)]
mod tests {
    use ui_core::math::{LogicalPoint, LogicalPx, LogicalRect, px};

    use super::{
        ScrollBar, ScrollbarAxis, ScrollbarMode, ScrollbarOptions, drag_offset, thumb_length,
        thumb_offset, thumb_rect, track_target_offset,
    };

    fn options() -> ScrollbarOptions {
        ScrollbarOptions::default()
    }

    #[test]
    fn thumb_length_follows_the_visible_fraction_and_clamps() {
        assert_eq!(
            thumb_length(px(200.0), px(100.0), px(400.0), options()),
            px(50.0)
        );
        assert_eq!(
            thumb_length(px(200.0), px(10.0), px(10_000.0), options()),
            px(20.0),
            "极长内容夹到最小长度"
        );
        assert_eq!(
            thumb_length(px(10.0), px(100.0), px(100.0), options()),
            px(10.0),
            "内容不足一屏 ⇒ 滑块占满轨道"
        );
        assert_eq!(
            thumb_length(LogicalPx::ZERO, px(100.0), px(400.0), options()),
            LogicalPx::ZERO
        );
    }

    #[test]
    fn a_short_track_scales_the_minimum_thumb_down() {
        let short = thumb_length(px(16.0), px(16.0), px(10_000.0), options());
        assert_eq!(short, px(8.0), "16px 轨道上的最小滑块按轨道比例收缩");
        assert_eq!(
            thumb_offset(px(16.0), short, px(9_984.0), px(9_984.0)),
            px(8.0),
            "极短轨道仍留下可拖拽行程"
        );
        assert_eq!(
            thumb_length(px(4.0), px(1.0), px(10_000.0), options()),
            px(2.0),
            "极端轨道仍保留 2px 最小滑块"
        );
        assert_eq!(
            thumb_length(px(200.0), px(10.0), px(10_000.0), options()),
            px(20.0),
            "正常轨道仍使用配置下限"
        );
    }

    #[test]
    fn thumb_offset_maps_the_scroll_range_onto_the_track() {
        assert_eq!(
            thumb_offset(px(200.0), px(50.0), LogicalPx::ZERO, px(300.0)),
            LogicalPx::ZERO
        );
        assert_eq!(
            thumb_offset(px(200.0), px(50.0), px(150.0), px(300.0)),
            px(75.0)
        );
        assert_eq!(
            thumb_offset(px(200.0), px(50.0), px(300.0), px(300.0)),
            px(150.0)
        );
        assert_eq!(
            thumb_offset(px(200.0), px(50.0), px(10_000.0), px(300.0)),
            px(150.0),
            "越界 clamp"
        );
        assert_eq!(
            thumb_offset(px(200.0), px(200.0), px(10.0), LogicalPx::ZERO),
            LogicalPx::ZERO,
            "不可滚动"
        );
    }

    #[test]
    fn thumb_rect_covers_both_axes() {
        assert_eq!(
            thumb_rect(
                ScrollbarAxis::Vertical,
                px(200.0),
                options(),
                px(100.0),
                px(400.0),
                px(200.0)
            ),
            LogicalRect::new(px(0.0), px(100.0), px(4.0), px(50.0))
        );
        assert_eq!(
            thumb_rect(
                ScrollbarAxis::Horizontal,
                px(200.0),
                options(),
                px(100.0),
                px(400.0),
                LogicalPx::ZERO
            ),
            LogicalRect::new(px(0.0), px(0.0), px(50.0), px(4.0))
        );
    }

    #[test]
    fn point_preserves_the_other_axis() {
        let current = LogicalPoint::new(px(30.0), px(40.0));
        assert_eq!(
            ScrollbarAxis::Vertical.point(current, px(90.0)),
            LogicalPoint::new(px(30.0), px(90.0)),
            "垂直条只改 y，保留双轴容器的 x"
        );
        assert_eq!(
            ScrollbarAxis::Horizontal.point(current, px(90.0)),
            LogicalPoint::new(px(90.0), px(40.0)),
            "水平条只改 x，保留双轴容器的 y"
        );
    }

    #[test]
    fn track_click_centers_the_thumb() {
        assert_eq!(
            track_target_offset(px(200.0), px(50.0), px(300.0), px(100.0)),
            px(150.0)
        );
        assert_eq!(
            track_target_offset(px(200.0), px(50.0), px(300.0), LogicalPx::ZERO),
            LogicalPx::ZERO
        );
        assert_eq!(
            track_target_offset(px(200.0), px(50.0), px(300.0), px(200.0)),
            px(300.0)
        );
        assert_eq!(
            track_target_offset(px(200.0), px(200.0), px(300.0), px(100.0)),
            LogicalPx::ZERO
        );
    }

    #[test]
    fn drag_moves_by_the_track_to_content_ratio() {
        assert_eq!(
            drag_offset(LogicalPx::ZERO, px(75.0), px(150.0), px(300.0)),
            px(150.0)
        );
        assert_eq!(
            drag_offset(px(100.0), px(-150.0), px(150.0), px(300.0)),
            LogicalPx::ZERO
        );
        assert_eq!(
            drag_offset(px(100.0), px(10_000.0), px(150.0), px(300.0)),
            px(300.0)
        );
        assert_eq!(
            drag_offset(px(42.0), px(5.0), LogicalPx::ZERO, LogicalPx::ZERO),
            px(42.0),
            "不可拖动时保持"
        );
    }

    #[test]
    fn sync_without_attach_is_a_no_op() {
        let mut app = ui_core::test_support::app::TestApp::new();
        let theme = crate::theme::handle::ThemeHandle::new(
            app.app_mut(),
            crate::theme::appearance::Appearance::Light,
        );
        let bar = ScrollBar::new(
            app.app_mut(),
            theme,
            "scrollbar",
            ScrollbarAxis::Vertical,
            ScrollbarOptions::default(),
        );
        assert!(!bar.sync(app.app_mut()).expect("sync"));
        assert_eq!(bar.nodes(), (None, None));
        let _ = app.drain().expect("frame");
    }

    #[test]
    fn opacity_target_starts_at_one_for_always_and_zero_for_hover() {
        let mut app = ui_core::test_support::app::TestApp::new();
        let theme = crate::theme::handle::ThemeHandle::new(
            app.app_mut(),
            crate::theme::appearance::Appearance::Light,
        );
        let always = ScrollBar::new(
            app.app_mut(),
            theme.clone(),
            "always",
            ScrollbarAxis::Vertical,
            ScrollbarOptions::default(),
        );
        let hover = ScrollBar::new(
            app.app_mut(),
            theme,
            "hover",
            ScrollbarAxis::Vertical,
            ScrollbarOptions::default().hover(),
        );
        assert_eq!(always.opacity_target(app.app()), 1.0);
        assert_eq!(hover.opacity_target(app.app()), 0.0);
        let _ = app.drain().expect("frame");
    }

    #[test]
    fn modes_are_distinct() {
        assert_ne!(ScrollbarMode::Always, ScrollbarMode::Hover);
    }
}

#[cfg(test)]
mod ui_tests {
    use std::time::Duration;

    use ui_core::{
        error::EngineError,
        event::{Action, ActionSource, InputEvent, Modifiers, PointerButton},
        focus::behavior::FocusBehavior,
        interaction::{ScrollAxes, ScrollConfig, ScrollHandle},
        math::{LogicalPoint, LogicalRect, LogicalSize, px},
        node::{builder::NodeBuilder, id::NodeId},
        paint::{style::StylePatch, style_builder::StyleBuilder},
        test_support::{app::TestApp, diagnostics::dependency_dump},
    };

    use super::{ScrollBar, ScrollbarAxis, ScrollbarMode, ScrollbarOptions};
    use crate::theme::{appearance::Appearance, handle::ThemeHandle};

    const BOX_WIDTH: f32 = 200.0;
    const BOX_HEIGHT: f32 = 100.0;
    const CONTENT_HEIGHT: f32 = 400.0;

    struct ScrollHarness {
        app: TestApp,
        bar: ScrollBar,
        handle: ScrollHandle,
        container: NodeId,
    }

    fn harness(mode: ScrollbarMode) -> ScrollHarness {
        harness_with(mode, BOX_HEIGHT, CONTENT_HEIGHT)
    }

    fn harness_with(mode: ScrollbarMode, box_height: f32, content_height: f32) -> ScrollHarness {
        let mut app = TestApp::new();
        let window = app.window_id();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let root = app.app().window(window).expect("window").tree().root();
        let container = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            NodeBuilder::boxed()
                .id("scroll-container")
                .style(
                    StyleBuilder::new()
                        .relative()
                        .width(px(BOX_WIDTH))
                        .height(px(box_height))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, root)
                .expect("container")
        };
        let handle = app
            .app_mut()
            .make_scroll(window, container, ScrollConfig::default())
            .expect("scrollable");
        app.app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(BOX_WIDTH), px(content_height)))
            .expect("content");
        let options = ScrollbarOptions {
            mode,
            ..ScrollbarOptions::default()
        };
        let bar = ScrollBar::new(
            app.app_mut(),
            theme,
            "bar",
            ScrollbarAxis::Vertical,
            options,
        );
        {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            bar.build(tree, container).expect("scrollbar");
        }
        bar.attach(app.app_mut(), window, container)
            .expect("scrollbar attach");
        let mut harness = ScrollHarness {
            app,
            bar,
            handle,
            container,
        };
        settle(&mut harness);
        harness
    }

    fn settle(harness: &mut ScrollHarness) {
        for _ in 0..4 {
            harness.app.advance(Duration::from_millis(100));
            let _ = harness.app.drain().expect("frame");
            let _ = harness.bar.sync(harness.app.app_mut()).expect("sync");
        }
        let _ = harness.app.drain().expect("frame");
    }

    fn thumb_bounds(harness: &ScrollHarness) -> ui_core::math::LogicalRect {
        let track = harness.bar.nodes().0.expect("track node");
        let track_bounds = harness.app.probe().bounds(track).expect("track bounds");
        let rect = harness
            .bar
            .thumb_rect(harness.app.app())
            .expect("thumb rect");
        ui_core::math::LogicalRect::new(
            track_bounds.origin.x + rect.origin.x,
            track_bounds.origin.y + rect.origin.y,
            rect.size.width,
            rect.size.height,
        )
    }

    fn track_inside(harness: &ScrollHarness) -> ui_core::math::LogicalPoint {
        let (track, _) = harness.bar.nodes();
        let track = track.expect("track node");
        let bounds = harness.app.probe().bounds(track).expect("track bounds");
        ui_core::math::LogicalPoint::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        )
    }

    fn thumb_pixel(harness: &ScrollHarness) -> [u8; 4] {
        let rect = thumb_bounds(harness);
        let x = rect.origin.x.value() as u32 + (rect.size.width.value() as u32).max(1) / 2;
        let y = rect.origin.y.value() as u32 + (rect.size.height.value() as u32).max(1) / 2;
        let pixels = harness.app.read_pixels().expect("像素读回");
        ui_core::test_support::pixels::pixel(&pixels, x, y)
    }

    fn settle_engine_animations(harness: &mut ScrollHarness) {
        let window = harness.app.window_id();
        let mut frames = 0;
        while harness.app.app().animations_running(window) {
            harness.app.advance(Duration::from_millis(16));
            let _ = harness.app.drain().expect("animation frame");
            frames += 1;
            assert!(frames < 32, "淡入淡出必须由引擎帧推进自行收敛");
        }
    }

    fn scroll_to(harness: &mut ScrollHarness, offset: f32) {
        harness
            .app
            .app_mut()
            .scroll_to(
                &harness.handle,
                ui_core::math::LogicalPoint::new(px(0.0), px(offset)),
            )
            .expect("scroll");
        let _ = harness.app.drain().expect("frame");
        let _ = harness.bar.sync(harness.app.app_mut()).expect("sync");
        let _ = harness.app.drain().expect("frame");
    }

    #[test]
    fn the_thumb_geometry_follows_the_scroll_state() {
        let mut harness = harness(ScrollbarMode::Always);
        let rect = harness
            .bar
            .thumb_rect(harness.app.app())
            .expect("thumb rect");
        assert!((rect.size.height - 25.0).abs() < px(0.5), "{rect:?}");
        assert_eq!(rect.origin.y, px(0.0));
        assert!(harness.bar.scrollable(harness.app.app()));

        scroll_to(&mut harness, 150.0);
        let rect = harness
            .bar
            .thumb_rect(harness.app.app())
            .expect("thumb rect");
        assert!((rect.origin.y - 37.5).abs() < px(0.5), "{rect:?}");
    }

    #[test]
    fn hovering_fades_the_thumb_in_and_out() {
        let mut harness = harness(ScrollbarMode::Hover);
        let window = harness.app.window_id();
        assert_eq!(harness.bar.opacity_target(harness.app.app()), 0.0);
        let before = thumb_pixel(&harness);
        let inside = track_inside(&harness);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(inside, Modifiers::empty()));
        let _ = harness.app.drain().expect("观测帧");
        assert!(
            harness.bar.sync(harness.app.app_mut()).expect("sync"),
            "悬停必须启动引擎淡入"
        );
        assert!(
            harness.app.app().animations_running(window),
            "悬停淡入必须由引擎动画持有"
        );
        harness.app.advance(Duration::from_millis(60));
        let _ = harness.app.drain().expect("mid-fade frame");
        assert!(
            harness.app.app().animations_running(window),
            "中途采样时淡入必须仍在进行"
        );
        let mid = thumb_pixel(&harness);
        settle_engine_animations(&mut harness);
        let after = thumb_pixel(&harness);
        assert_ne!(
            before, mid,
            "淡入中途的像素必须不同于初始：{before:?} -> {mid:?}"
        );
        assert_ne!(
            after, mid,
            "淡入终态像素必须不同于中途：{mid:?} -> {after:?}"
        );
        assert_ne!(
            before, after,
            "淡入必须改变最终像素：{before:?} -> {after:?}"
        );
        assert_eq!(harness.bar.opacity_target(harness.app.app()), 1.0);

        let outside = ui_core::math::LogicalPoint::new(inside.x - px(400.0), inside.y);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(outside, Modifiers::empty()));
        let _ = harness.app.drain().expect("离开观测帧");
        assert!(
            harness.bar.sync(harness.app.app_mut()).expect("sync"),
            "离开必须启动引擎淡出"
        );
        harness.app.advance(Duration::from_millis(60));
        let _ = harness.app.drain().expect("mid-fade frame");
        let mid_out = thumb_pixel(&harness);
        settle_engine_animations(&mut harness);
        let back = thumb_pixel(&harness);
        assert_ne!(
            after, mid_out,
            "淡出中途像素必须不同于淡入终态：{after:?} -> {mid_out:?}"
        );
        assert_ne!(
            back, mid_out,
            "淡出终态必须不同于中途：{mid_out:?} -> {back:?}"
        );
        assert_eq!(
            back, before,
            "完全淡出后像素必须回到初始：{back:?} vs {before:?}"
        );
        assert_eq!(harness.bar.opacity_target(harness.app.app()), 0.0);
    }

    #[test]
    fn a_hover_that_is_the_last_message_starts_the_fade_without_new_input() {
        let mut harness = harness(ScrollbarMode::Hover);
        let window = harness.app.window_id();
        assert_eq!(harness.bar.opacity_target(harness.app.app()), 0.0);
        let before = thumb_pixel(&harness);
        let inside = track_inside(&harness);
        let requests = harness.app.app().frame_requests();
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(inside, Modifiers::empty()));
        let _ = harness.app.drain().expect("观测帧");
        assert!(
            !harness.app.app().animations_running(window),
            "观测帧的 sync 早于样式求值，淡入不得在这一帧开始"
        );
        assert_eq!(
            harness.bar.opacity_target(harness.app.app()),
            0.0,
            "观测帧不得提前写目标透明度"
        );
        assert!(
            harness.app.app().frame_requests() > requests,
            "观测帧必须安排后续帧，否则悬停作为最后一条消息时淡入永不启动"
        );
        assert!(
            harness.bar.sync(harness.app.app_mut()).expect("sync"),
            "后续帧钩子必须启动淡入动画"
        );
        assert!(
            harness.app.app().animations_running(window),
            "无新输入时淡入必须由引擎动画持有"
        );
        settle_engine_animations(&mut harness);
        assert_eq!(
            harness.bar.opacity_target(harness.app.app()),
            1.0,
            "引擎收敛后目标透明度为 1"
        );
        assert_ne!(
            thumb_pixel(&harness),
            before,
            "无新输入也必须真的淡入到可见"
        );
    }

    #[test]
    fn the_fade_is_animated_by_the_engine_without_per_frame_sync() {
        use ui_core::test_support::pixels::pixel as read_pixel;

        let mut harness = harness(ScrollbarMode::Hover);
        let window = harness.app.window_id();
        assert!(
            !harness.app.app().frame_hook_installed(),
            "ScrollBar 不得安装应用级 frame hook"
        );
        let hooks = harness.app.app().frame_hook_invocations();
        let rect = thumb_bounds(&harness);
        let sample = (
            rect.origin.x.value() as u32 + (rect.size.width.value() as u32).max(1) / 2,
            rect.origin.y.value() as u32 + (rect.size.height.value() as u32).max(1) / 2,
        );
        let before = harness.app.read_pixels().expect("初始像素");
        let before_pixel = read_pixel(&before, sample.0, sample.1);

        let (track, _) = harness.bar.nodes();
        let track = track.expect("track");
        let bounds = harness.app.probe().bounds(track).expect("track bounds");
        let inside = ui_core::math::LogicalPoint::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        );
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(inside, Modifiers::empty()));
        let _ = harness.app.drain().expect("观测帧");
        assert!(
            harness.bar.sync(harness.app.app_mut()).expect("sync"),
            "一次 sync 必须启动引擎淡入"
        );
        assert!(
            harness.app.app().animations_running(window),
            "淡入必须由引擎动画持有"
        );
        let mut mid = None;
        for frame in 0..10 {
            harness.app.advance(Duration::from_millis(16));
            let running = harness.app.app().animations_running(window);
            let _ = harness.app.drain().expect("animation frame");
            if frame == 2 {
                let pixels = harness.app.read_pixels().expect("中间像素");
                mid = Some((read_pixel(&pixels, sample.0, sample.1), running));
            }
            if running && !harness.app.app().animations_running(window) {
                break;
            }
        }
        let (mid_pixel, mid_running) = mid.expect("必须采样到中间帧");
        assert!(mid_running, "中间采样时刻动画必须仍在进行");
        assert!(
            !harness.app.app().animations_running(window),
            "引擎帧推进必须自行收敛"
        );
        let after = harness.app.read_pixels().expect("终态像素");
        let after_pixel = read_pixel(&after, sample.0, sample.1);
        assert_ne!(
            before_pixel, mid_pixel,
            "淡入必须出现过中间透明度（{before_pixel:?} -> {mid_pixel:?}）"
        );
        assert_ne!(
            after_pixel, mid_pixel,
            "中间透明度不得等于终态（{mid_pixel:?} -> {after_pixel:?}）"
        );
        assert_ne!(
            before_pixel, after_pixel,
            "淡入必须改变最终像素（{before_pixel:?} -> {after_pixel:?}）"
        );
        let requests = harness.app.app().frame_requests();
        for _ in 0..3 {
            harness.app.advance(Duration::from_millis(60));
            let record = harness.app.drain().expect("idle frame");
            assert!(!record.rendered, "淡入收敛后不得再脏绘制");
        }
        assert_eq!(
            harness.app.app().frame_requests(),
            requests,
            "淡入收敛后不得再请求帧"
        );
        assert_eq!(
            harness.app.app().frame_hook_invocations(),
            hooks,
            "淡入不得依赖应用级 frame hook"
        );
    }

    #[test]
    fn a_steady_sync_does_not_restart_the_fade() {
        let mut harness = harness(ScrollbarMode::Hover);
        let window = harness.app.window_id();
        let inside = track_inside(&harness);
        let before = thumb_pixel(&harness);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(inside, Modifiers::empty()));
        let _ = harness.app.drain().expect("观测帧");
        assert!(
            harness.bar.sync(harness.app.app_mut()).expect("sync"),
            "悬停必须启动淡入动画"
        );
        assert!(
            harness.app.app().animations_running(window),
            "淡入必须由引擎动画持有"
        );
        assert!(
            !harness
                .bar
                .sync(harness.app.app_mut())
                .expect("steady sync"),
            "目标未变的 sync 不得重启或新增动画"
        );
        assert!(
            !harness
                .bar
                .sync(harness.app.app_mut())
                .expect("steady sync"),
            "重复稳态 sync 仍必须是 no-op"
        );
        assert!(
            harness.app.app().animations_running(window),
            "稳态 sync 不得取消在飞动画"
        );

        settle_engine_animations(&mut harness);
        assert_eq!(
            harness.bar.opacity_target(harness.app.app()),
            1.0,
            "推进到终值后目标透明度为 1"
        );
        assert_ne!(
            thumb_pixel(&harness),
            before,
            "推进到终值后必须真的淡入到可见"
        );
        assert!(
            !harness
                .bar
                .sync(harness.app.app_mut())
                .expect("settled sync"),
            "收敛后的 sync 仍必须是 no-op"
        );
        let requests = harness.app.app().frame_requests();
        for _ in 0..3 {
            harness.app.advance(Duration::from_millis(60));
            let record = harness.app.drain().expect("idle frame");
            assert!(!record.rendered, "淡入收敛后不得再脏绘制");
        }
        assert_eq!(
            harness.app.app().frame_requests(),
            requests,
            "淡入收敛且 steady sync 后不得再请求帧"
        );
    }

    #[test]
    fn the_fade_reaches_its_target_within_the_spec_without_restarting() {
        let mut harness = harness(ScrollbarMode::Hover);
        let window = harness.app.window_id();
        let inside = track_inside(&harness);
        let before = thumb_pixel(&harness);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(inside, Modifiers::empty()));
        let mut started = false;
        for _ in 0..9 {
            harness.app.advance(Duration::from_millis(16));
            let _ = harness.app.drain().expect("frame");
            let changed = harness.bar.sync(harness.app.app_mut()).expect("sync");
            if started {
                assert!(
                    !changed,
                    "动画在飞、目标未变时不得重复启动（sync 必须是 no-op）"
                );
            } else {
                assert!(changed, "悬停必须启动淡入动画");
                started = true;
            }
        }
        assert!(started, "悬停必须启动淡入");
        assert!(
            !harness.app.app().animations_running(window),
            "120 ms 规格内引擎必须收敛（128 ms 观测点）"
        );
        assert_eq!(harness.bar.opacity_target(harness.app.app()), 1.0);
        let faded_in = thumb_pixel(&harness);
        assert_ne!(faded_in, before, "120 ms 内必须真的淡入到可见像素");

        let mut outside = inside;
        outside.x -= px(400.0);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(outside, Modifiers::empty()));
        let mut started = false;
        for _ in 0..9 {
            harness.app.advance(Duration::from_millis(16));
            let _ = harness.app.drain().expect("frame");
            let changed = harness.bar.sync(harness.app.app_mut()).expect("sync");
            if started {
                assert!(!changed, "淡出同样只在目标变化时启动");
            } else {
                assert!(changed, "离开必须启动淡出动画");
                started = true;
            }
        }
        assert!(started, "离开必须启动淡出");
        assert!(
            !harness.app.app().animations_running(window),
            "120 ms 规格内淡出必须收敛"
        );
        assert_eq!(harness.bar.opacity_target(harness.app.app()), 0.0);
        assert_eq!(
            thumb_pixel(&harness),
            before,
            "淡出后像素必须回到未悬停的初始值"
        );
    }

    #[test]
    fn reduce_motion_lands_the_fade_without_animation_slots() {
        let mut harness = harness(ScrollbarMode::Hover);
        let window = harness.app.window_id();
        let inside = track_inside(&harness);
        let before = thumb_pixel(&harness);
        harness.app.app_mut().set_reduce_motion(true);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(inside, Modifiers::empty()));
        let _ = harness.app.drain().expect("观测帧");
        assert!(harness.bar.sync(harness.app.app_mut()).expect("sync"));
        assert!(
            !harness.app.app().animations_running(window),
            "reduce_motion 不得注册淡入动画槽"
        );
        assert_eq!(harness.bar.opacity_target(harness.app.app()), 1.0);
        let _ = harness.app.drain().expect("settled frame");
        assert_ne!(
            thumb_pixel(&harness),
            before,
            "reduce_motion 必须立即落可见终值"
        );

        let mut outside = inside;
        outside.x -= px(400.0);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(outside, Modifiers::empty()));
        let _ = harness.app.drain().expect("观测帧");
        assert!(harness.bar.sync(harness.app.app_mut()).expect("sync"));
        assert!(
            !harness.app.app().animations_running(window),
            "reduce_motion 不得注册淡出动画槽"
        );
        assert_eq!(harness.bar.opacity_target(harness.app.app()), 0.0);
        let _ = harness.app.drain().expect("settled frame");
        assert_eq!(
            thumb_pixel(&harness),
            before,
            "reduce_motion 淡出必须立即落回初始像素"
        );
        let requests = harness.app.app().frame_requests();
        for _ in 0..3 {
            harness.app.advance(Duration::from_millis(60));
            let _ = harness.app.drain().expect("idle frame");
        }
        assert_eq!(
            harness.app.app().frame_requests(),
            requests,
            "reduce_motion 稳态不得为动画请求帧"
        );
    }

    #[test]
    fn releasing_the_scope_reclaims_state_and_cancels_the_fade() {
        let mut harness = harness(ScrollbarMode::Hover);
        let inside = track_inside(&harness);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(inside, Modifiers::empty()));
        let _ = harness.app.drain().expect("frame");
        let _ = harness.bar.sync(harness.app.app_mut()).expect("sync");
        let window = harness.app.window_id();
        assert!(
            harness.app.app().animations_running(window),
            "前置：淡入动画在飞"
        );
        let edges_before = dependency_dump(harness.app.app()).edges;
        let removed = harness
            .app
            .app_mut()
            .remove_node(window, harness.container)
            .expect("remove container");
        assert!(removed.removed_nodes > 0);
        assert!(
            !harness.app.app().animations_running(window),
            "移除子树必须取消在飞淡入动画"
        );
        let edges_after = dependency_dump(harness.app.app()).edges;
        assert!(
            edges_after < edges_before,
            "子树依赖边必须由 remove 内部消化（{edges_before} -> {edges_after}）"
        );
        let released = harness.bar.release(harness.app.app_mut());
        assert!(
            released >= 3,
            "可滚动 / 淡出目标 / 拖拽快照信号必须被回收（实际 {released}）"
        );
        assert_eq!(
            harness.bar.release(harness.app.app_mut()),
            0,
            "重复释放幂等"
        );
        harness.app.advance(Duration::from_millis(200));
        let _ = harness.app.drain().expect("frame");
    }

    #[test]
    fn dragging_the_thumb_scrolls_proportionally() {
        let mut harness = harness(ScrollbarMode::Always);
        let thumb = thumb_bounds(&harness);
        let origin = ui_core::math::LogicalPoint::new(
            thumb.origin.x + thumb.size.width / 2.0,
            thumb.origin.y + thumb.size.height / 2.0,
        );
        let _ = harness.app.inject(InputEvent::pointer_down(
            origin,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let promoted = ui_core::math::LogicalPoint::new(origin.x, origin.y + 10.0);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(promoted, Modifiers::empty()));
        let moved = ui_core::math::LogicalPoint::new(origin.x, origin.y + 30.0);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(moved, Modifiers::empty()));
        let _ = harness.app.inject(InputEvent::pointer_up(
            moved,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let offset = harness
            .app
            .app()
            .scroll_state(&harness.handle)
            .expect("state")
            .offset
            .y;
        assert!(
            (offset - 120.0).abs() < px(0.5),
            "拖拽换算后的偏移：{offset}"
        );
    }

    #[test]
    fn a_very_short_track_keeps_a_draggable_thumb() {
        let mut harness = harness_with(ScrollbarMode::Always, 16.0, 40_000.0);
        let track = harness.bar.nodes().0.expect("track node");
        let track_bounds = harness.app.probe().bounds(track).expect("track bounds");
        assert!(
            (track_bounds.size.height.value() - 16.0).abs() < 0.5,
            "前置：16px 极短轨道，实际 {}",
            track_bounds.size.height.value()
        );
        let thumb = thumb_bounds(&harness);
        assert!(
            thumb.size.height >= px(2.0),
            "极短轨道的最小滑块不得塌成零高度：{}",
            thumb.size.height.value()
        );
        assert!(
            track_bounds.size.height - thumb.size.height >= px(2.0),
            "极短轨道必须留下拖拽行程：track {} thumb {}",
            track_bounds.size.height.value(),
            thumb.size.height.value()
        );

        let origin = ui_core::math::LogicalPoint::new(
            thumb.origin.x + thumb.size.width / 2.0,
            thumb.origin.y + thumb.size.height / 2.0,
        );
        let _ = harness.app.inject(InputEvent::pointer_down(
            origin,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let promoted = ui_core::math::LogicalPoint::new(origin.x, origin.y + 10.0);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(promoted, Modifiers::empty()));
        let moved = ui_core::math::LogicalPoint::new(origin.x, origin.y + 20.0);
        let _ = harness
            .app
            .inject(InputEvent::pointer_move(moved, Modifiers::empty()));
        let _ = harness.app.inject(InputEvent::pointer_up(
            moved,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let offset = harness
            .app
            .app()
            .scroll_state(&harness.handle)
            .expect("state")
            .offset
            .y;
        assert!(
            offset > px(0.0),
            "拖拽极短轨道的滑块必须改变滚动偏移：{offset}"
        );
    }

    #[test]
    fn clicking_the_track_jumps_towards_the_click() {
        let mut harness = harness(ScrollbarMode::Always);
        let (track, _) = harness.bar.nodes();
        let track = track.expect("track");
        let bounds = harness.app.probe().bounds(track).expect("track bounds");
        let point = ui_core::math::LogicalPoint::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height * 0.75,
        );
        let _ = harness.app.inject(InputEvent::pointer_down(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let _ = harness.app.inject(InputEvent::pointer_up(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let offset = harness
            .app
            .app()
            .scroll_state(&harness.handle)
            .expect("state")
            .offset
            .y;
        assert!(offset > px(150.0), "点击轨道下部后偏移过半：{offset}");
    }

    #[test]
    fn releasing_the_scrollbar_removes_its_three_action_handlers() {
        let mut harness = harness(ScrollbarMode::Always);
        let actions = [
            harness.bar.inner.track_action.clone(),
            harness.bar.inner.thumb_action.clone(),
            harness.bar.inner.drag_action.clone(),
        ];
        for action in &actions {
            assert!(
                harness.app.app().node_handler_registered(action),
                "attach 必须注册轨道 / 滑块 / 拖拽 handler"
            );
        }

        let (track, _) = harness.bar.nodes();
        let track = track.expect("track");
        let bounds = harness.app.probe().bounds(track).expect("track bounds");
        let point = ui_core::math::LogicalPoint::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height * 0.75,
        );
        let _ = harness.app.inject(InputEvent::pointer_down(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let click0 = harness.app.inject(InputEvent::pointer_up(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        assert_eq!(
            click0.action,
            Some(actions[0].clone()),
            "释放前点击轨道必须由 track handler 消费"
        );

        assert!(harness.bar.release(harness.app.app_mut()) > 0);
        let window = harness.app.window_id();
        let (track_node, thumb_node) = harness.bar.nodes();
        let track_node = track_node.expect("track node");
        let thumb_node = thumb_node.expect("thumb node");
        assert!(
            harness.app.probe().bounds(track_node).is_some()
                && harness.app.probe().bounds(thumb_node).is_some(),
            "release 不得删除滚动条节点"
        );
        for action in &actions {
            assert!(
                !harness.app.app().node_handler_registered(action),
                "release 后节点仍存活时滚动条 handler 必须已摘除"
            );
            assert!(
                !harness.app.app_mut().dispatch_action(
                    window,
                    track_node,
                    action.clone(),
                    ActionSource::Programmatic,
                ),
                "release 后派发 {action:?} 不得再命中滚动条 handler"
            );
        }

        let _ = harness.app.inject(InputEvent::pointer_down(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let click1 = harness.app.inject(InputEvent::pointer_up(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        assert_eq!(
            click1.action, None,
            "释放后重放点击不得再命中滚动条 handler"
        );
    }

    #[test]
    fn a_settled_scrollbar_requests_no_frames() {
        let mut harness = harness(ScrollbarMode::Always);
        let mut idle = false;
        for _ in 0..5 {
            if !harness.app.drain().expect("frame").rendered {
                idle = true;
                break;
            }
        }
        assert!(idle, "静止滚动条不得持续出帧（I3）");
        let _ = harness.container;
    }

    struct BothAxesHarness {
        app: TestApp,
        vertical: ScrollBar,
        horizontal: ScrollBar,
        handle: ScrollHandle,
    }

    fn both_axes_harness() -> BothAxesHarness {
        let mut app = TestApp::new();
        let window = app.window_id();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let root = app.app().window(window).expect("window").tree().root();
        let outer = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            NodeBuilder::boxed()
                .id("both-axes-outer")
                .style(
                    StyleBuilder::new()
                        .relative()
                        .size(px(BOX_WIDTH), px(BOX_HEIGHT))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, root)
                .expect("outer")
        };
        let container = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            NodeBuilder::boxed()
                .id("both-axes-viewport")
                .style(
                    StyleBuilder::new()
                        .relative()
                        .size_full()
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, outer)
                .expect("container")
        };
        let handle = app
            .app_mut()
            .make_scroll(
                window,
                container,
                ScrollConfig {
                    axes: ScrollAxes::Both,
                    line_height: px(48.0),
                },
            )
            .expect("双轴滚动容器");
        app.app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(400.0), px(400.0)))
            .expect("内容尺寸");
        let options = ScrollbarOptions::default();
        let vertical = ScrollBar::new(
            app.app_mut(),
            theme.clone(),
            "vertical-scrollbar",
            ScrollbarAxis::Vertical,
            options,
        );
        let horizontal = ScrollBar::new(
            app.app_mut(),
            theme,
            "horizontal-scrollbar",
            ScrollbarAxis::Horizontal,
            options,
        );
        {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            vertical.build(tree, outer).expect("垂直滚动条");
            horizontal.build(tree, outer).expect("水平滚动条");
        }
        vertical
            .attach(app.app_mut(), window, container)
            .expect("vertical attach");
        horizontal
            .attach(app.app_mut(), window, container)
            .expect("horizontal attach");
        let mut harness = BothAxesHarness {
            app,
            vertical,
            horizontal,
            handle,
        };
        for _ in 0..4 {
            harness.app.advance(Duration::from_millis(100));
            let _ = harness.app.drain().expect("frame");
            let _ = harness.vertical.sync(harness.app.app_mut()).expect("sync");
            let _ = harness
                .horizontal
                .sync(harness.app.app_mut())
                .expect("sync");
        }
        let _ = harness.app.drain().expect("frame");
        harness
    }

    impl BothAxesHarness {
        fn offset(&self) -> LogicalPoint {
            self.app
                .app()
                .scroll_state(&self.handle)
                .expect("滚动状态")
                .offset
        }

        fn track_bounds(&self, bar: &ScrollBar) -> LogicalRect {
            let (Some(track), _) = bar.nodes() else {
                panic!("滚动条必须已构建");
            };
            self.app.probe().bounds(track).expect("轨道 bounds")
        }

        fn click(&mut self, point: LogicalPoint) -> Option<Action> {
            let _ = self.app.inject(InputEvent::pointer_down(
                point,
                PointerButton::Primary,
                Modifiers::empty(),
            ));
            self.app
                .inject(InputEvent::pointer_up(
                    point,
                    PointerButton::Primary,
                    Modifiers::empty(),
                ))
                .action
        }

        fn sync_bars(&mut self) {
            for _ in 0..2 {
                let _ = self.vertical.sync(self.app.app_mut()).expect("sync");
                let _ = self.horizontal.sync(self.app.app_mut()).expect("sync");
                let _ = self.app.drain().expect("frame");
            }
        }

        fn thumb_center(&self, bar: &ScrollBar) -> LogicalPoint {
            let track = self.track_bounds(bar);
            let thumb = bar.thumb_rect(self.app.app()).expect("滑块 rect");
            LogicalPoint::new(
                track.origin.x + thumb.origin.x + thumb.size.width / 2.0,
                track.origin.y + thumb.origin.y + thumb.size.height / 2.0,
            )
        }

        fn drag_thumb(&mut self, origin: LogicalPoint, delta: LogicalPoint) -> Option<Action> {
            let _ = self.app.inject(InputEvent::pointer_down(
                origin,
                PointerButton::Primary,
                Modifiers::empty(),
            ));
            let promoted = LogicalPoint::new(origin.x + delta.x / 2.0, origin.y + delta.y / 2.0);
            let started = self
                .app
                .inject(InputEvent::pointer_move(promoted, Modifiers::empty()))
                .action;
            let moved = LogicalPoint::new(origin.x + delta.x, origin.y + delta.y);
            let _ = self
                .app
                .inject(InputEvent::pointer_move(moved, Modifiers::empty()));
            let _ = self.app.inject(InputEvent::pointer_up(
                moved,
                PointerButton::Primary,
                Modifiers::empty(),
            ));
            started
        }
    }

    #[test]
    fn dual_axis_scrollbar_preserves_other_axis() {
        let mut harness = both_axes_harness();
        let baseline = LogicalPoint::new(px(50.0), px(60.0));
        harness
            .app
            .app_mut()
            .scroll_to(&harness.handle, baseline)
            .expect("基线滚动");
        let _ = harness.app.drain().expect("frame");
        assert_eq!(harness.offset(), baseline, "前置：双轴基线偏移");

        let vertical_track = harness.track_bounds(&harness.vertical);
        let vertical_point = LogicalPoint::new(
            vertical_track.origin.x + vertical_track.size.width / 2.0,
            vertical_track.origin.y + vertical_track.size.height * 0.75,
        );
        let vertical_action = harness.vertical.inner.track_action.clone();
        assert_eq!(
            harness.click(vertical_point),
            Some(vertical_action),
            "点击点必须命中垂直条轨道"
        );
        let after_vertical = harness.offset();
        assert!(
            after_vertical.y > baseline.y,
            "垂直条轨道点击必须改变 y：{after_vertical:?}"
        );
        assert_eq!(
            after_vertical.x, baseline.x,
            "垂直条不得清掉横向偏移：{after_vertical:?}"
        );

        let horizontal_track = harness.track_bounds(&harness.horizontal);
        let horizontal_point = LogicalPoint::new(
            horizontal_track.origin.x + horizontal_track.size.width * 0.75,
            horizontal_track.origin.y + horizontal_track.size.height / 2.0,
        );
        let horizontal_action = harness.horizontal.inner.track_action.clone();
        assert_eq!(
            harness.click(horizontal_point),
            Some(horizontal_action),
            "点击点必须命中水平条轨道"
        );
        let after_horizontal = harness.offset();
        assert!(
            after_horizontal.x > after_vertical.x,
            "水平条轨道点击必须改变 x：{after_horizontal:?}"
        );
        assert_eq!(
            after_horizontal.y, after_vertical.y,
            "水平条不得清掉纵向偏移：{after_horizontal:?}"
        );
    }

    #[test]
    fn dual_axis_scrollbar_thumb_drag_preserves_other_axis() {
        let mut harness = both_axes_harness();
        let baseline = LogicalPoint::new(px(50.0), px(60.0));
        harness
            .app
            .app_mut()
            .scroll_to(&harness.handle, baseline)
            .expect("基线滚动");
        harness.sync_bars();
        assert_eq!(harness.offset(), baseline, "前置：双轴基线偏移");

        let vertical_thumb = harness.thumb_center(&harness.vertical);
        let vertical_drag = harness.vertical.inner.drag_action.clone();
        assert_eq!(
            harness.drag_thumb(vertical_thumb, LogicalPoint::new(px(0.0), px(20.0))),
            Some(vertical_drag),
            "垂直滑块向下拖动必须由垂直条 drag handler 消费"
        );
        let after_vertical = harness.offset();
        assert!(
            after_vertical.y > baseline.y,
            "垂直滑块向下拖动必须增加 y：{after_vertical:?}"
        );
        assert_eq!(
            after_vertical.x, baseline.x,
            "垂直滑块拖动不得清掉横向偏移：{after_vertical:?}"
        );

        harness.sync_bars();
        let horizontal_thumb = harness.thumb_center(&harness.horizontal);
        let horizontal_drag = harness.horizontal.inner.drag_action.clone();
        assert_eq!(
            harness.drag_thumb(horizontal_thumb, LogicalPoint::new(px(20.0), px(0.0))),
            Some(horizontal_drag),
            "水平滑块向右拖动必须由水平条 drag handler 消费"
        );
        let after_horizontal = harness.offset();
        assert!(
            after_horizontal.x > after_vertical.x,
            "水平滑块向右拖动必须增加 x：{after_horizontal:?}"
        );
        assert_eq!(
            after_horizontal.y, after_vertical.y,
            "水平滑块拖动不得清掉纵向偏移：{after_horizontal:?}"
        );
    }

    struct PageBarHarness {
        app: TestApp,
        bar: ScrollBar,
        page: ScrollHandle,
        inner: ScrollHandle,
    }

    enum TargetState {
        Active,
        Hidden,
        Disabled,
    }

    fn page_bar_harness(state: TargetState) -> PageBarHarness {
        let mut app = TestApp::new();
        let window = app.window_id();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let root = app.app().window(window).expect("window").tree().root();
        let page = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            NodeBuilder::boxed()
                .id("page")
                .style(
                    StyleBuilder::new()
                        .relative()
                        .width(px(360.0))
                        .height(px(240.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, root)
                .expect("page")
        };
        let page_handle = app
            .app_mut()
            .make_scroll(window, page, ScrollConfig::default())
            .expect("page scroll");
        app.app_mut()
            .set_scroll_content(&page_handle, LogicalSize::new(px(360.0), px(2_000.0)))
            .expect("page content");
        let inner = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            let builder = NodeBuilder::boxed().id("inner").style(
                StyleBuilder::new()
                    .relative()
                    .width(px(200.0))
                    .height(px(120.0))
                    .overflow_hidden()
                    .build(),
            );
            let builder = match state {
                TargetState::Active => builder,
                TargetState::Hidden => builder.bind_style(|_| StylePatch {
                    visible: Some(false),
                    ..StylePatch::default()
                }),
                TargetState::Disabled => builder.bind_style(|_| StylePatch {
                    enabled: Some(false),
                    pointer_events: Some(false),
                    ..StylePatch::default()
                }),
            };
            builder.build(tree, page).expect("inner")
        };
        let inner_handle = app
            .app_mut()
            .make_scroll(window, inner, ScrollConfig::default())
            .expect("inner scroll");
        app.app_mut()
            .set_scroll_content(&inner_handle, LogicalSize::new(px(200.0), px(400.0)))
            .expect("inner content");
        let bar = ScrollBar::new(
            app.app_mut(),
            theme,
            "page-bar",
            ScrollbarAxis::Vertical,
            ScrollbarOptions::default(),
        );
        {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            bar.build(tree, page).expect("bar");
        }
        bar.attach(app.app_mut(), window, inner)
            .expect("bar attach");
        let mut harness = PageBarHarness {
            app,
            bar,
            page: page_handle,
            inner: inner_handle,
        };
        settle_page_bar(&mut harness);
        harness
    }

    fn settle_page_bar(harness: &mut PageBarHarness) {
        for _ in 0..4 {
            let _ = harness.app.drain().expect("frame");
            let _ = harness.bar.sync(harness.app.app_mut()).expect("sync");
        }
        let _ = harness.app.drain().expect("frame");
    }

    fn wheel_point(harness: &PageBarHarness) -> LogicalPoint {
        let (track, _) = harness.bar.nodes();
        let track = track.expect("track");
        let bounds = harness.app.probe().bounds(track).expect("track bounds");
        LogicalPoint::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        )
    }

    fn wheel(harness: &mut PageBarHarness, point: LogicalPoint) {
        let _ = harness.app.inject(InputEvent::scroll_lines(
            point,
            LogicalPoint::new(px(0.0), px(-1.0)),
            Modifiers::empty(),
        ));
    }

    fn offsets(harness: &PageBarHarness) -> (LogicalPoint, LogicalPoint) {
        let inner = harness
            .app
            .app()
            .scroll_state(&harness.inner)
            .expect("inner state")
            .offset;
        let page = harness
            .app
            .app()
            .scroll_state(&harness.page)
            .expect("page state")
            .offset;
        (inner, page)
    }

    #[test]
    fn scrollbar_release_clears_the_proxy_and_is_safe() {
        let mut harness = page_bar_harness(TargetState::Active);
        let point = wheel_point(&harness);
        assert_eq!(
            harness.app.probe().hit(point).map(|hit| hit.node),
            harness.bar.nodes().0,
            "滚轮落点必须命中轨道"
        );
        wheel(&mut harness, point);
        let (inner, page) = offsets(&harness);
        assert!(inner.y > px(0.0), "代理生效：滚轮滚内层");
        assert_eq!(page, LogicalPoint::ZERO, "不得滚外层页面");

        let released = harness.bar.release(harness.app.app_mut());
        assert!(released > 0, "释放回收滚动条状态");
        assert_eq!(
            harness.bar.release(harness.app.app_mut()),
            0,
            "重复释放幂等"
        );
        harness.app.advance(Duration::from_millis(300));
        wheel(&mut harness, point);
        let (inner_after, page_after) = offsets(&harness);
        assert_eq!(inner_after, inner, "释放后内层不再被滚动条代理");
        assert!(
            page_after.y > page.y,
            "释放后滚轮继续落到外层页面：{page:?} -> {page_after:?}"
        );
        let window = harness.app.window_id();
        harness
            .app
            .app_mut()
            .remove_node(window, harness.bar.nodes().0.expect("track"))
            .expect("remove track");
        assert_eq!(
            harness.bar.release(harness.app.app_mut()),
            0,
            "节点卸载后释放不 panic"
        );
        let _ = harness.app.drain().expect("frame");
    }

    #[test]
    fn proxy_target_that_is_hidden_or_disabled_is_skipped() {
        for state in [TargetState::Hidden, TargetState::Disabled] {
            let mut harness = page_bar_harness(state);
            let point = wheel_point(&harness);
            wheel(&mut harness, point);
            let (inner, page) = offsets(&harness);
            assert_eq!(inner, LogicalPoint::ZERO, "不可见/禁用的目标不得滚动");
            assert!(page.y > px(0.0), "候选被跳过后继续向外层页面滚动：{page:?}");
        }
    }

    #[test]
    fn attach_validates_the_target_before_writing_its_geometry() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let root = app.app().window(window).expect("window").tree().root();
        let container = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            NodeBuilder::boxed()
                .id("proxy-target")
                .style(
                    StyleBuilder::new()
                        .relative()
                        .width(px(200.0))
                        .height(px(100.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, root)
                .expect("container")
        };
        let handle = app
            .app_mut()
            .make_scroll(window, container, ScrollConfig::default())
            .expect("scrollable");
        app.app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(200.0), px(400.0)))
            .expect("content");
        let bare = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            NodeBuilder::boxed()
                .id("bare")
                .style(StyleBuilder::new().width(px(40.0)).height(px(40.0)).build())
                .build(tree, root)
                .expect("bare")
        };
        let bar = ScrollBar::new(
            app.app_mut(),
            theme,
            "validated",
            ScrollbarAxis::Vertical,
            ScrollbarOptions::default(),
        );
        let error = bar
            .attach(app.app_mut(), window, container)
            .expect_err("未构建的滚动条不得 attach");
        assert!(
            matches!(error, EngineError::StaleNode { node } if node == container),
            "未构建必须报 StaleNode(target)：{error:?}"
        );
        assert_eq!(bar.nodes(), (None, None), "失败不得写 geometry");
        {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            bar.build(tree, container).expect("scrollbar");
        }
        let track = bar.nodes().0.expect("track");
        let error = bar
            .attach(app.app_mut(), window, bare)
            .expect_err("非滚动目标不得 attach");
        assert!(
            matches!(error, EngineError::NotScrollable { node } if node == bare),
            "非滚动目标必须报 NotScrollable：{error:?}"
        );
        assert!(
            bar.thumb_rect(app.app()).is_none(),
            "代理失败不得半写 geometry"
        );
        {
            let tree = app.app().window(window).expect("window").tree();
            assert!(
                tree.scroll_proxy(track).is_none(),
                "代理失败不得注册 track 代理"
            );
        }
        bar.attach(app.app_mut(), window, container)
            .expect("合法目标 attach");
        {
            let tree = app.app().window(window).expect("window").tree();
            assert_eq!(
                tree.scroll_proxy(track),
                Some(container),
                "attach 成功后 track 代理到滚动目标"
            );
        }
        assert!(bar.thumb_rect(app.app()).is_some());
        assert!(bar.release(app.app_mut()) > 0);
        assert_eq!(bar.release(app.app_mut()), 0, "重复释放幂等");
    }

    #[test]
    fn the_scrollbar_never_joins_the_tab_order_and_never_takes_focus() {
        let mut harness = harness(ScrollbarMode::Always);
        let window = harness.app.window_id();
        let root = harness
            .app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .root();
        let button = {
            let tree = harness
                .app
                .app_mut()
                .window_mut(window)
                .expect("window")
                .tree_mut();
            NodeBuilder::boxed()
                .id("focusable")
                .focus(FocusBehavior::Tab)
                .on_click(Action::custom("focusable.click"))
                .build(tree, root)
                .expect("按钮")
        };
        let (track, thumb) = harness.bar.nodes();
        assert_eq!(
            harness.app.app_mut().focus_next(window),
            Some(button),
            "track/thumb 都不占 Tab 停靠点"
        );
        assert!(
            !harness.app.app_mut().set_focus(window, track),
            "track 永不聚焦"
        );
        assert!(
            !harness.app.app_mut().set_focus(window, thumb),
            "thumb 永不聚焦"
        );
    }
}
