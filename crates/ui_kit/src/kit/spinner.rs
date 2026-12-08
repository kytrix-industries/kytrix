use std::{
    cell::{Cell, RefCell},
    f32::consts::TAU,
    rc::Rc,
    time::{Duration, Instant},
};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    a11y::{A11yOverride, A11yRole},
    app::{AnimationCompletion, AnimationEndKind, App},
    error::EngineError,
    interaction::{AnimationHandle, AnimationId, AnimationSpec, AnimationTarget, Easing},
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId, signal::SignalScope},
    paint::{
        canvas::Canvas,
        color::Color,
        primitive::{Border, Quad, QuadPaint},
        style_builder::StyleBuilder,
    },
    window::WindowId,
};

use crate::theme::{
    appearance::Appearance, components::ComponentTokens, handle::ThemeHandle, role::Role,
};

const ROTATION_TICKS: u32 = 6;

const DOTS: usize = 8;

const MIN_DOT: f32 = 1.5;

const MIN_TURN: Duration = Duration::from_millis(1);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpinnerColor {
    Fixed(Color),
    Role(Role),
}

#[derive(Clone)]
pub struct Spinner {
    inner: Rc<SpinnerInner>,
    size: LogicalPx,
    label: Option<SmolStr>,
    spinning: bool,
}

struct SpinnerInner {
    key: SmolStr,
    duration: Duration,
    scope: SignalScope,
    theme: ThemeHandle,
    color: Cell<SpinnerColor>,
    spinning: Cell<bool>,
    released: Cell<bool>,
    animation: Cell<Option<AnimationId>>,
    handle: RefCell<Option<AnimationHandle>>,
    target: Cell<f32>,
    turn_started: Cell<Option<Instant>>,
    canvas_size: Cell<LogicalSize>,
    canvas_color: Cell<Color>,
    geometry: RefCell<Geometry>,
}

#[derive(Default)]
struct Geometry {
    window: Option<WindowId>,
    node: Option<NodeId>,
}

impl SpinnerInner {
    fn color_from_read(&self, appearance: Appearance, state: SpinnerColor) -> Color {
        match state {
            SpinnerColor::Fixed(color) => color,
            SpinnerColor::Role(role) => self.theme.theme_for(appearance).role(role),
        }
    }

    fn resolved_color(&self, app: &App, state: SpinnerColor) -> Color {
        self.color_from_read(self.theme.current(app), state)
    }
}

impl Spinner {
    pub fn new(app: &mut App, theme: ThemeHandle, key: impl Into<SmolStr>) -> Self {
        let scope = app.signal_scope();
        let size = ComponentTokens::standard().medium.icon_size;
        let duration = theme.tokens().animation_tick * ROTATION_TICKS;
        let spinner = Self {
            inner: Rc::new(SpinnerInner {
                key: key.into(),
                duration,
                scope,
                theme,
                color: Cell::new(SpinnerColor::Fixed(Color::WHITE)),
                spinning: Cell::new(false),
                released: Cell::new(false),
                animation: Cell::new(None),
                handle: RefCell::new(None),
                target: Cell::new(0.0),
                turn_started: Cell::new(None),
                canvas_size: Cell::new(LogicalSize::new(size, size)),
                canvas_color: Cell::new(Color::WHITE),
                geometry: RefCell::new(Geometry::default()),
            }),
            size,
            label: None,
            spinning: true,
        };
        spinner.install_completion(app);
        spinner
    }

    #[must_use]
    pub fn with_size(mut self, size: LogicalPx) -> Self {
        self.size = size;
        self
    }

    #[must_use]
    pub fn with_color(self, color: Color) -> Self {
        self.inner.color.set(SpinnerColor::Fixed(color));
        self
    }

    #[must_use]
    pub fn with_role(self, role: Role) -> Self {
        self.inner.color.set(SpinnerColor::Role(role));
        self
    }

    #[must_use]
    pub fn with_label(mut self, label: impl Into<SmolStr>) -> Self {
        self.label = Some(label.into());
        self
    }

    #[must_use]
    pub fn spinning(mut self, spinning: bool) -> Self {
        self.spinning = spinning;
        self
    }

    pub fn build(
        &self,
        app: &mut App,
        window: WindowId,
        parent: NodeId,
    ) -> Result<NodeId, EngineError> {
        let size = LogicalSize::new(self.size, self.size);
        let color = self.inner.resolved_color(app, self.inner.color.get());
        let style = StyleBuilder::new().size(self.size, self.size).build();
        let builder = NodeBuilder::canvas(spinner_canvas(size, color))
            .id(format_smolstr!("{}:spinner", self.inner.key))
            .style(style)
            .a11y(match &self.label {
                Some(label) => A11yOverride {
                    role: Some(A11yRole::ProgressIndicator),
                    label: Some(label.clone()),
                    ..A11yOverride::default()
                },
                None => A11yOverride {
                    hidden: true,
                    ..A11yOverride::default()
                },
            });
        let node = {
            let tree = app
                .window_mut(window)
                .ok_or(EngineError::UnknownWindow { window })?
                .tree_mut();
            builder.build(tree, parent)?
        };
        {
            let mut geometry = self.inner.geometry.borrow_mut();
            geometry.window = Some(window);
            geometry.node = Some(node);
        }
        self.inner.spinning.set(self.spinning);
        self.inner.canvas_size.set(size);
        self.inner.canvas_color.set(color);
        if self.inner.spinning.get() && !app.reduce_motion() {
            self.start_turn(app, window, node)?;
        }
        Ok(node)
    }

    #[must_use]
    pub fn node(&self) -> Option<NodeId> {
        self.inner.geometry.borrow().node
    }

    #[must_use]
    pub fn angle(&self, _app: &App) -> f32 {
        self.inner
            .handle
            .borrow()
            .as_ref()
            .map_or(0.0, AnimationHandle::value)
    }

    #[must_use]
    pub fn color(&self, app: &App) -> Color {
        self.inner.resolved_color(app, self.inner.color.get())
    }

    pub fn set_color(&self, app: &mut App, color: Color) -> bool {
        let next = SpinnerColor::Fixed(color);
        if self.inner.released.get() || self.inner.color.get() == next {
            return false;
        }
        self.inner.color.set(next);
        let (window, node) = {
            let geometry = self.inner.geometry.borrow();
            (geometry.window, geometry.node)
        };
        if let (Some(window), Some(node)) = (window, node) {
            let resolved = self.inner.resolved_color(app, next);
            if resolved != self.inner.canvas_color.get() {
                let size = self.inner.canvas_size.get();
                let _ = self.rebuild_canvas(app, window, node, size, resolved);
            }
            self.request_repaint(app);
        }
        true
    }

    #[must_use]
    pub fn is_spinning(&self) -> bool {
        if self.inner.released.get() {
            return false;
        }
        if self.inner.geometry.borrow().node.is_some() {
            self.inner.spinning.get()
        } else {
            self.spinning
        }
    }

    pub fn set_spinning(&mut self, app: &mut App, spinning: bool) -> bool {
        if self.inner.released.get() || self.is_spinning() == spinning {
            return false;
        }
        self.spinning = spinning;
        self.inner.spinning.set(spinning);
        self.request_repaint(app);
        true
    }

    pub fn sync(&self, app: &mut App) -> Result<bool, EngineError> {
        let inner = &self.inner;
        if inner.released.get() {
            return Ok(false);
        }
        let (window, node) = {
            let geometry = inner.geometry.borrow();
            (geometry.window, geometry.node)
        };
        let (Some(window), Some(node)) = (window, node) else {
            return Ok(false);
        };
        let Some(target) = app
            .window(window)
            .ok_or(EngineError::UnknownWindow { window })?
            .tree()
            .get(node)
            .ok()
        else {
            return Ok(false);
        };
        let layout = target.layout().bounds.size;
        let mut canvas_size = inner.canvas_size.get();
        if !layout.is_empty() && layout != canvas_size {
            canvas_size = layout;
        }
        let color = inner.resolved_color(app, inner.color.get());
        let mut changed = false;
        if canvas_size != inner.canvas_size.get() || color != inner.canvas_color.get() {
            self.rebuild_canvas(app, window, node, canvas_size, color)?;
            changed = true;
        }
        let desired = inner.spinning.get() && !app.reduce_motion();
        if desired != inner.animation.get().is_some() {
            if desired {
                self.start_turn(app, window, node)?;
            } else {
                self.stop_turn(app, window, node)?;
            }
            changed = true;
        }
        Ok(changed)
    }

    pub fn release(&self, app: &mut App) -> usize {
        let inner = &self.inner;
        if inner.released.get() {
            return 0;
        }
        inner.released.set(true);
        if let Some(animation) = inner.animation.take() {
            let _ = app.cancel_animation(&animation);
        }
        inner.turn_started.set(None);
        app.release_scope(inner.scope)
    }

    fn request_repaint(&self, app: &mut App) {
        let (window, node) = {
            let geometry = self.inner.geometry.borrow();
            (geometry.window, geometry.node)
        };
        if let (Some(window), Some(node)) = (window, node) {
            let _ = app.request_node_repaint(window, node);
        }
    }

    fn install_completion(&self, app: &mut App) {
        let spinner = self.clone();
        app.on_animation_complete_scoped(self.inner.scope, move |app, completion| {
            spinner.on_animation_complete(app, completion)
        });
    }

    fn on_animation_complete(&self, app: &mut App, completion: AnimationCompletion) {
        let inner = &self.inner;
        if completion.kind != AnimationEndKind::Finished
            || inner.released.get()
            || !inner.spinning.get()
            || inner.animation.get() != Some(completion.id)
            || app.reduce_motion()
        {
            return;
        }
        let (window, node) = {
            let geometry = inner.geometry.borrow();
            (geometry.window, geometry.node)
        };
        let (Some(window), Some(node)) = (window, node) else {
            return;
        };
        let duration = inner.duration;
        let elapsed = inner.turn_started.get().map_or(duration, |started| {
            completion.finished_at.saturating_duration_since(started)
        });
        let remaining = if elapsed < duration.saturating_mul(2) {
            duration
                .saturating_mul(2)
                .saturating_sub(elapsed)
                .max(MIN_TURN)
        } else {
            duration
        };
        let to = inner.target.get() + TAU;
        match self.animate_turn(app, window, node, to, remaining) {
            Ok((animation, handle)) => {
                inner.animation.set(Some(animation));
                inner.handle.replace(Some(handle));
            }
            Err(_) => {
                inner.animation.set(None);
                inner.handle.replace(None);
            }
        }
    }

    fn animate_turn(
        &self,
        app: &mut App,
        window: WindowId,
        node: NodeId,
        to: f32,
        duration: Duration,
    ) -> Result<(AnimationId, AnimationHandle), EngineError> {
        let turn = app.animate_scoped_with_handle(
            self.inner.scope,
            window,
            node,
            AnimationTarget::Rotate(to),
            AnimationSpec::Tween {
                duration,
                easing: Easing::Linear,
            },
        )?;
        self.inner.target.set(to);
        self.inner.turn_started.set(Some(app.frame_time()));
        Ok(turn)
    }

    fn start_turn(&self, app: &mut App, window: WindowId, node: NodeId) -> Result<(), EngineError> {
        let to = self.inner.target.get() + TAU;
        let (animation, handle) = self.animate_turn(app, window, node, to, self.inner.duration)?;
        self.inner.animation.set(Some(animation));
        self.inner.handle.replace(Some(handle));
        Ok(())
    }

    fn stop_turn(&self, app: &mut App, window: WindowId, node: NodeId) -> Result<(), EngineError> {
        let inner = &self.inner;
        if let Some(animation) = inner.animation.take() {
            let _ = app.cancel_animation(&animation);
        }
        inner.target.set(0.0);
        inner.turn_started.set(None);
        let (_, handle) = app.animate_scoped_with_handle(
            inner.scope,
            window,
            node,
            AnimationTarget::Rotate(0.0),
            AnimationSpec::Tween {
                duration: Duration::ZERO,
                easing: Easing::Linear,
            },
        )?;
        inner.handle.replace(Some(handle));
        Ok(())
    }

    fn rebuild_canvas(
        &self,
        app: &mut App,
        window: WindowId,
        node: NodeId,
        size: LogicalSize,
        color: Color,
    ) -> Result<(), EngineError> {
        app.window_mut(window)
            .ok_or(EngineError::UnknownWindow { window })?
            .set_canvas(node, spinner_canvas(size, color))?;
        self.inner.canvas_size.set(size);
        self.inner.canvas_color.set(color);
        Ok(())
    }
}

fn spinner_canvas(size: LogicalSize, color: Color) -> Canvas {
    let bounds = LogicalRect::from_origin_size(LogicalPoint::ZERO, size);
    let mut canvas = Canvas::new(bounds);
    let center = LogicalPoint::new(size.width / 2.0, size.height / 2.0);
    let dot = (size.width.min(size.height) / 6.0).max(px(MIN_DOT));
    let radius = (size.width.min(size.height) / 2.0 - dot / 2.0).max(px(0.0));
    for index in 0..DOTS {
        let phase = index as f32 * TAU / DOTS as f32;
        let alpha = 0.15 + 0.85 * (index as f32 / (DOTS - 1) as f32);
        let position = LogicalPoint::new(
            center.x + radius * phase.cos(),
            center.y + radius * phase.sin(),
        );
        canvas.push_quad(Quad {
            bounds: LogicalRect::new(position.x - dot / 2.0, position.y - dot / 2.0, dot, dot),
            corner_radius: [dot / 2.0; 4],
            paint: QuadPaint::Solid {
                fill: color.with_opacity(alpha),
                border: None::<Border>,
            },
        });
    }
    canvas
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, f32::consts::TAU, rc::Rc, sync::Arc, time::Duration};

    use ui_core::{
        a11y::A11yRole,
        interaction::ScrollConfig,
        layout::LayoutOverride,
        math::{LogicalPoint, LogicalRect, LogicalSize, px},
        node::{builder::NodeBuilder, dirty::DirtyFlags, id::NodeId, tree::NodeKind},
        paint::{canvas::Canvas, color::Color, style_builder::StyleBuilder},
        test_support::app::TestApp,
    };

    use super::Spinner;
    use crate::{
        kit::dialog::DialogBuilder,
        theme::{appearance::Appearance, handle::ThemeHandle, resolved::Theme, role::Role},
    };

    struct Harness {
        app: TestApp,
        spinner: Spinner,
        node: NodeId,
    }

    fn harness_at(spinning: bool, size: f32) -> Harness {
        let mut app = TestApp::new();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let spinner = Spinner::new(app.app_mut(), theme, "spin")
            .with_size(px(size))
            .with_color(Color::WHITE)
            .spinning(spinning);
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = spinner.build(app.app_mut(), window, root).expect("build");
        let _ = app.drain().expect("frame");
        Harness { app, spinner, node }
    }

    fn harness(spinning: bool) -> Harness {
        harness_at(spinning, 24.0)
    }

    fn advance(app: &mut TestApp, millis: u64) {
        app.advance(Duration::from_millis(millis));
        let _ = app.drain().expect("frame");
    }

    fn angle(harness: &Harness) -> f32 {
        harness.spinner.angle(harness.app.app())
    }

    fn rotation(harness: &Harness, node: NodeId) -> f32 {
        let window = harness.app.window_id();
        harness
            .app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .animated_rotation(node)
    }

    fn canvas_quads(harness: &Harness, node: NodeId) -> Vec<LogicalRect> {
        let window = harness.app.window_id();
        let tree = harness.app.app().window(window).expect("window").tree();
        match tree.get(node).expect("node").kind() {
            NodeKind::Canvas(canvas) => canvas
                .primitives()
                .iter()
                .filter_map(|primitive| match primitive {
                    ui_core::paint::primitive::Primitive::Quad(quad) => Some(quad.bounds),
                    _ => None,
                })
                .collect(),
            other => panic!("spinner 必须是 Canvas 节点，实际 {other:?}"),
        }
    }

    fn canvas_dot_fills(harness: &Harness, node: NodeId) -> Vec<Color> {
        let window = harness.app.window_id();
        let tree = harness.app.app().window(window).expect("window").tree();
        match tree.get(node).expect("node").kind() {
            NodeKind::Canvas(canvas) => canvas
                .primitives()
                .iter()
                .filter_map(|primitive| match primitive {
                    ui_core::paint::primitive::Primitive::Quad(quad) => match &quad.paint {
                        ui_core::paint::primitive::QuadPaint::Solid { fill, .. } => Some(*fill),
                        _ => None,
                    },
                    _ => None,
                })
                .collect(),
            other => panic!("spinner 必须是 Canvas 节点，实际 {other:?}"),
        }
    }

    fn canvas_arc(harness: &Harness, node: NodeId) -> Arc<Canvas> {
        let window = harness.app.window_id();
        let tree = harness.app.app().window(window).expect("window").tree();
        let NodeKind::Canvas(canvas) = tree.get(node).expect("node").kind() else {
            panic!("spinner 必须是 Canvas 节点");
        };
        Arc::clone(canvas)
    }

    fn dot_radius(harness: &Harness) -> f32 {
        let bounds = harness
            .app
            .probe()
            .bounds(harness.node)
            .expect("bounds")
            .size;
        let (width, height) = (bounds.width.value(), bounds.height.value());
        (width.min(height) / 6.0).max(1.5)
    }

    fn dot_size(harness: &Harness) -> f32 {
        canvas_quads(harness, harness.node)[0].size.width.value()
    }

    #[test]
    fn a_spinner_draws_a_ring_of_dots_inside_its_layout_box() {
        let harness = harness(false);
        let size = harness
            .app
            .probe()
            .bounds(harness.node)
            .expect("bounds")
            .size;
        assert!((size.width.value() - 24.0).abs() < 0.5);
        assert!((size.height.value() - 24.0).abs() < 0.5);
        let quads = canvas_quads(&harness, harness.node);
        assert_eq!(quads.len(), 8, "8 个点");
        let radius = dot_radius(&harness);
        let center = LogicalPoint::new(size.width / 2.0, size.height / 2.0);
        for quad in quads {
            let dot_center = LogicalPoint::new(
                quad.origin.x + quad.size.width / 2.0,
                quad.origin.y + quad.size.height / 2.0,
            );
            let distance = ((dot_center.x - center.x).value().powi(2)
                + (dot_center.y - center.y).value().powi(2))
            .sqrt();
            assert!(
                (distance - (12.0 - radius / 2.0)).abs() < 0.5,
                "点必须落在固定半径的圆环上（distance={distance}）"
            );
            assert_eq!(
                quad.size,
                LogicalSize::new(px(radius), px(radius)),
                "点的尺寸由节点尺寸决定"
            );
        }
    }

    #[test]
    fn the_canvas_ring_is_built_once_and_only_the_node_rotation_changes() {
        let mut harness = harness(true);
        let canvas_before = canvas_arc(&harness, harness.node);
        let quads_before = canvas_quads(&harness, harness.node);
        let fills_before = canvas_dot_fills(&harness, harness.node);
        let angle_before = angle(&harness);
        advance(&mut harness.app, 300);
        let angle_after = angle(&harness);
        assert!(
            angle_after > angle_before + 1.0,
            "节点动画旋转必须由引擎推进（{angle_before} -> {angle_after}）"
        );
        assert_eq!(
            quads_before,
            canvas_quads(&harness, harness.node),
            "旋转期间画布几何必须保持静态"
        );
        assert_eq!(
            fills_before,
            canvas_dot_fills(&harness, harness.node),
            "旋转期间画布颜色必须保持静态"
        );
        assert!(
            Arc::ptr_eq(&canvas_before, &canvas_arc(&harness, harness.node)),
            "旋转不得重建画布：固定内容只建一次，视觉由节点旋转提供"
        );
    }

    #[test]
    fn the_engine_rotates_the_node_without_a_per_frame_sync() {
        let mut harness = harness(true);
        let window = harness.app.window_id();
        assert!(
            harness.app.app().animations_running(window),
            "旋转必须注册引擎动画"
        );
        assert!(
            !harness.app.app().frame_hook_installed(),
            "spinner 不得安装逐帧应用 hook"
        );
        let before = angle(&harness);
        advance(&mut harness.app, 300);
        let after = angle(&harness);
        assert!(
            after > before + 1.0,
            "只靠引擎推帧，旋转必须前进（{before} -> {after}）"
        );
        assert!(
            !harness.spinner.sync(harness.app.app_mut()).expect("sync"),
            "旋转推进不是状态对账，sync 必须返回 false"
        );
    }

    #[test]
    fn building_a_spinning_spinner_starts_its_rotation_without_a_sync() {
        let mut app = TestApp::new();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let spinner = Spinner::new(app.app_mut(), theme, "spin")
            .with_size(px(24.0))
            .with_color(Color::WHITE);
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = spinner.build(app.app_mut(), window, root).expect("build");
        assert!(
            app.app().animations_running(window),
            "build 时就必须启动引擎旋转，不依赖后续 sync"
        );
        advance(&mut app, 225);
        let harness = Harness { app, spinner, node };
        assert!(
            angle(&harness) > 0.1,
            "build 后只靠 advance/drain 必须看到旋转（实际 {}）",
            angle(&harness)
        );
    }

    #[test]
    fn the_rotation_is_continuous_across_turns() {
        let mut harness = harness(true);
        let window = harness.app.window_id();
        advance(&mut harness.app, 450);
        let phase = angle(&harness) / TAU;
        assert!(
            (phase - 0.5).abs() < 0.02,
            "半圈后应停在半圈相位（实际 {phase:.3}）"
        );
        advance(&mut harness.app, 450);
        let phase = angle(&harness) / TAU;
        assert!(
            (phase.fract()).abs() < 0.002,
            "整圈边界必须无缝回绕到 0 相位（实际 {phase:.4}）"
        );
        assert!(
            harness.app.app().animations_running(window),
            "整圈完成必须就地重新挂上下一圈"
        );
        advance(&mut harness.app, 450);
        let phase = angle(&harness) / TAU;
        assert!(
            (phase.fract() - 0.5).abs() < 0.002,
            "第二圈必须从边界继续（实际 {phase:.4}）"
        );
        assert!(
            !harness.spinner.sync(harness.app.app_mut()).expect("sync"),
            "旋转动画的稳态 sync 不得要求额外帧"
        );
    }

    #[test]
    fn the_rotation_keeps_a_constant_phase_velocity_across_many_turns() {
        let mut harness = harness(true);
        let window = harness.app.window_id();
        let mut elapsed = 0u64;
        let mut previous = 0.0f32;
        for _ in 0..45 {
            advance(&mut harness.app, 100);
            elapsed += 100;
            let raw = angle(&harness) / TAU;
            let expected = (elapsed as f32 / 900.0).fract();
            assert!(
                (raw.fract() - expected).abs() < 0.002,
                "t={elapsed}ms 相位必须精确等于 {expected}（实际 {}）",
                raw.fract()
            );
            let delta = raw - previous;
            assert!(
                (delta - 100.0 / 900.0).abs() < 0.004,
                "t={elapsed}ms 单帧相位增量必须恒定（{delta}）"
            );
            previous = raw;
            assert!(
                harness.app.app().animations_running(window),
                "t={elapsed}ms 时旋转链必须持续存活"
            );
            assert!(
                !harness.spinner.sync(harness.app.app_mut()).expect("sync"),
                "t={elapsed}ms 稳态 sync 不得要求额外帧"
            );
        }
    }

    #[test]
    fn a_completion_on_an_exact_turn_boundary_rearms_without_a_phase_jump() {
        let mut harness = harness(true);
        let window = harness.app.window_id();
        advance(&mut harness.app, 900);
        let raw = angle(&harness);
        assert!(
            (raw - TAU).abs() < 0.01,
            "边界帧完成必须精确落到一整圈（实际 {raw}）"
        );
        assert!(
            harness.app.app().animations_running(window),
            "边界帧完成必须就地重新挂上新一圈"
        );
        advance(&mut harness.app, 450);
        let raw = angle(&harness);
        assert!(
            (raw - TAU * 1.5).abs() < 0.01,
            "重新挂上的这一圈必须从边界继续（实际 {raw}）"
        );
    }

    #[test]
    fn the_spinner_turns_once_in_nine_hundred_milliseconds() {
        let mut harness = harness(true);
        advance(&mut harness.app, 450);
        let half = angle(&harness) / TAU;
        assert!(
            (half - 0.5).abs() < 0.02,
            "450 ms 应转半圈（实际 {half:.3} 圈）"
        );
        advance(&mut harness.app, 449);
        let near_full = angle(&harness) / TAU;
        assert!(
            (near_full - 1.0).abs() < 0.02,
            "899 ms 应接近一整圈（实际 {near_full:.3} 圈）"
        );
        advance(&mut harness.app, 2);
        let wrapped = angle(&harness) / TAU;
        assert!(
            wrapped.fract() < 0.02,
            "越过 900 ms 后必须无缝回绕（实际 {wrapped:.3} 圈）"
        );
    }

    #[test]
    fn reduce_motion_shows_a_static_ring_without_an_animation_slot() {
        let mut app = TestApp::new();
        app.app_mut().set_reduce_motion(true);
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let spinner = Spinner::new(app.app_mut(), theme, "still")
            .with_size(px(24.0))
            .with_color(Color::WHITE);
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = spinner.build(app.app_mut(), window, root).expect("build");
        let _ = app.drain().expect("frame");
        let mut harness = Harness { app, spinner, node };
        assert!(
            !harness.app.app().animations_running(window),
            "reduce_motion 下不得注册旋转动画"
        );
        assert_eq!(angle(&harness), 0.0, "静态圆环没有旋转");
        assert_eq!(canvas_quads(&harness, harness.node).len(), 8);
        assert!(
            !harness.spinner.sync(harness.app.app_mut()).expect("sync"),
            "静态圆环的稳态 sync 必须返回 false"
        );
        let frame = harness.app.drain().expect("idle frame").clone();
        assert!(!frame.rendered, "reduce_motion 稳态不得出帧");
    }

    #[test]
    fn reduce_motion_switched_on_cancels_a_running_rotation() {
        let mut harness = harness(true);
        let window = harness.app.window_id();
        advance(&mut harness.app, 225);
        assert!(angle(&harness) > 0.0);
        harness.app.app_mut().set_reduce_motion(true);
        assert!(harness.spinner.sync(harness.app.app_mut()).expect("sync"));
        let _ = harness.app.drain().expect("frame");
        assert!(
            !harness.app.app().animations_running(window),
            "reduce_motion 打开后必须取消循环"
        );
        assert_eq!(angle(&harness), 0.0, "reduce_motion 必须回到静态角度");
        assert!(
            !harness.spinner.sync(harness.app.app_mut()).expect("sync"),
            "取消后无进一步状态变化"
        );
    }

    #[test]
    fn setting_spinning_off_cancels_and_snaps_back_and_on_rearms() {
        let mut harness = harness(true);
        let window = harness.app.window_id();
        advance(&mut harness.app, 450);
        assert!(angle(&harness) > 0.0);
        assert!(harness.spinner.set_spinning(harness.app.app_mut(), false));
        assert!(harness.spinner.sync(harness.app.app_mut()).expect("sync"));
        let _ = harness.app.drain().expect("frame");
        assert!(
            !harness.app.app().animations_running(window),
            "停止后不得有旋转动画槽"
        );
        assert_eq!(angle(&harness), 0.0, "停止后必须回到静态角度");
        assert!(
            !harness.spinner.set_spinning(harness.app.app_mut(), false),
            "重复停止是 no-op"
        );
        assert!(
            !harness.spinner.sync(harness.app.app_mut()).expect("sync"),
            "停止稳态 sync 不得要求额外帧"
        );

        assert!(harness.spinner.set_spinning(harness.app.app_mut(), true));
        assert!(harness.spinner.sync(harness.app.app_mut()).expect("sync"));
        assert!(
            harness.app.app().animations_running(window),
            "重新开启后必须重新挂上循环旋转"
        );
        advance(&mut harness.app, 225);
        assert!(
            angle(&harness) > 0.1,
            "重新开启后旋转必须继续推进（{}）",
            angle(&harness)
        );
    }

    fn container(app: &mut TestApp, size: f32) -> NodeId {
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .size(px(size), px(size))
                    .overflow_hidden()
                    .build(),
            )
            .build(tree, root)
            .expect("container")
    }

    fn spinner_in(app: &mut TestApp, parent: NodeId) -> (Spinner, NodeId) {
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let spinner = Spinner::new(app.app_mut(), theme, "clipped")
            .with_size(px(24.0))
            .with_color(Color::WHITE);
        let window = app.window_id();
        let node = spinner
            .build(app.app_mut(), window, parent)
            .expect("spinner");
        (spinner, node)
    }

    #[test]
    fn a_spinner_under_a_clipped_ancestor_keeps_rotating() {
        let mut app = TestApp::new();
        let parent = container(&mut app, 40.0);
        let (spinner, node) = spinner_in(&mut app, parent);
        let _ = app.drain().expect("frame");
        let window = app.window_id();
        assert!(
            app.app().animations_running(window),
            "裁剪子树里的 spinner 必须能启动引擎循环"
        );
        let before = spinner.angle(app.app());
        let mut harness = Harness { app, spinner, node };
        advance(&mut harness.app, 300);
        assert!(
            angle(&harness) > before + 1.0,
            "裁剪子树里的 spinner 必须继续旋转（{before} -> {}）",
            angle(&harness)
        );
        let canvas_before = canvas_arc(&harness, harness.node);
        advance(&mut harness.app, 300);
        assert!(
            Arc::ptr_eq(&canvas_before, &canvas_arc(&harness, harness.node)),
            "裁剪子树里的旋转也不得重建画布"
        );
    }

    #[test]
    fn a_spinner_under_a_scrolled_ancestor_keeps_rotating() {
        let mut app = TestApp::new();
        let parent = container(&mut app, 40.0);
        let window = app.window_id();
        let scroll = app
            .app_mut()
            .make_scroll(window, parent, ScrollConfig::default())
            .expect("scroll");
        app.app_mut()
            .set_scroll_content(&scroll, LogicalSize::new(px(40.0), px(120.0)))
            .expect("scroll content");
        let (spinner, node) = spinner_in(&mut app, parent);
        let _ = app.drain().expect("frame");
        assert!(
            app.app().animations_running(window),
            "滚动子树里的 spinner 必须能启动引擎循环"
        );
        let before = spinner.angle(app.app());
        let mut harness = Harness { app, spinner, node };
        advance(&mut harness.app, 300);
        assert!(
            angle(&harness) > before + 1.0,
            "滚动子树里的 spinner 必须继续旋转（{before} -> {}）",
            angle(&harness)
        );
    }

    #[test]
    fn a_role_coloured_spinner_follows_the_appearance_on_sync() {
        let mut app = TestApp::new();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let spinner = Spinner::new(app.app_mut(), theme.clone(), "themed")
            .with_size(px(24.0))
            .with_role(Role::BrandBase)
            .spinning(false);
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = spinner.build(app.app_mut(), window, root).expect("build");
        let _ = app.drain().expect("frame");
        let mut harness = Harness { app, spinner, node };

        const FIRST_DOT_ALPHA: f32 = 0.15;
        let light = Theme::of(Appearance::Light).role(Role::BrandBase);
        assert_eq!(
            canvas_dot_fills(&harness, harness.node)[0],
            light.with_opacity(FIRST_DOT_ALPHA),
            "浅色外观下取 brand.base"
        );

        assert!(theme.set_appearance(harness.app.app_mut(), Appearance::Dark));
        assert!(
            harness.spinner.sync(harness.app.app_mut()).expect("sync"),
            "外观变化是状态对账，sync 必须发现并重建静态画布"
        );
        let _ = harness.app.drain().expect("frame");
        let dark = Theme::of(Appearance::Dark).role(Role::BrandBase);
        assert_ne!(light, dark, "深浅两套调色板的 brand.base 不同");
        assert_eq!(
            canvas_dot_fills(&harness, harness.node)[0],
            dark.with_opacity(FIRST_DOT_ALPHA),
            "对账后画布必须换成深色外观的角色色"
        );
        assert!(
            !harness.spinner.sync(harness.app.app_mut()).expect("sync"),
            "外观对账完成后无进一步变化"
        );
    }

    #[test]
    fn set_color_reconciles_the_ring_when_the_value_changes() {
        let mut harness = harness(false);
        let before = canvas_arc(&harness, harness.node);
        let red = Color::srgb(1.0, 0.0, 0.0, 1.0);
        assert!(harness.spinner.set_color(harness.app.app_mut(), red));
        let _ = harness.app.drain().expect("frame");
        assert!(
            !Arc::ptr_eq(&before, &canvas_arc(&harness, harness.node)),
            "颜色变化必须重建静态画布"
        );
        assert_eq!(
            canvas_dot_fills(&harness, harness.node)[0],
            red.with_opacity(0.15),
            "set_color 必须立即反映到画布"
        );
        assert!(
            !harness.spinner.sync(harness.app.app_mut()).expect("sync"),
            "颜色对账后 sync 无状态变化"
        );
        assert!(
            !harness.spinner.set_color(harness.app.app_mut(), red),
            "等值 set_color 是 no-op"
        );
    }

    #[test]
    fn a_custom_size_scales_the_ring_geometry() {
        let harness = harness_at(false, 48.0);
        let size = harness
            .app
            .probe()
            .bounds(harness.node)
            .expect("bounds")
            .size;
        assert!((size.width.value() - 48.0).abs() < 0.5);
        let radius = dot_radius(&harness);
        assert!((radius - 8.0).abs() < 0.5, "48px 节点的点半径是 8px");
        assert_eq!(canvas_quads(&harness, harness.node).len(), 8);
    }

    #[test]
    fn a_layout_size_change_rebuilds_the_static_canvas() {
        let mut harness = harness(false);
        let before = canvas_arc(&harness, harness.node);
        assert!((dot_size(&harness) - 4.0).abs() < 0.1, "24px 节点的点尺寸");
        let window = harness.app.window_id();
        harness
            .app
            .app_mut()
            .window_mut(window)
            .expect("window")
            .tree_mut()
            .set_layout_override(
                harness.node,
                Some(LayoutOverride::new(LogicalRect::new(
                    px(0.0),
                    px(0.0),
                    px(32.0),
                    px(32.0),
                ))),
            )
            .expect("layout override");
        let _ = harness.app.drain().expect("layout frame");
        assert!(
            harness.spinner.sync(harness.app.app_mut()).expect("sync"),
            "布局尺寸变化必须由 sync 对账"
        );
        let _ = harness.app.drain().expect("frame");
        assert!(
            !Arc::ptr_eq(&before, &canvas_arc(&harness, harness.node)),
            "布局尺寸变化必须重建静态画布"
        );
        assert!(
            (dot_size(&harness) - 32.0 / 6.0).abs() < 0.1,
            "重建后的点尺寸必须跟随新布局尺寸（实际 {}）",
            dot_size(&harness)
        );
    }

    #[test]
    fn a_still_spinner_does_not_request_frames() {
        let mut harness = harness(false);
        let window = harness.app.window_id();
        assert!(!harness.app.app().animations_running(window));
        assert!(
            !harness
                .spinner
                .sync(harness.app.app_mut())
                .expect("still sync"),
            "静止 spinner 的稳态 sync 必须返回 false"
        );
        let dirty = harness
            .app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .get(harness.node)
            .expect("node")
            .dirty();
        assert!(
            !dirty.contains(DirtyFlags::PAINT),
            "稳态 spinner 不得标 PAINT（实际 {dirty:?}）"
        );
        let record = harness.app.drain().expect("idle frame").clone();
        assert!(!record.rendered, "静止指示器不得出帧");
    }

    #[test]
    fn the_spinner_declares_an_indeterminate_progress_indicator() {
        let mut app = TestApp::new();
        app.enable_a11y_capture();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let labelled = Spinner::new(app.app_mut(), theme.clone(), "labelled")
            .with_label("Loading")
            .spinning(false);
        let decorative = Spinner::new(app.app_mut(), theme, "decorative").spinning(false);
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let labelled_node = labelled
            .build(app.app_mut(), window, root)
            .expect("labelled");
        let decorative_node = decorative
            .build(app.app_mut(), window, root)
            .expect("decorative");
        let _ = app.drain().expect("frame");
        let snapshot = app.a11y().expect("a11y");
        let record = snapshot.node_for(labelled_node).expect("a11y node");
        assert_eq!(record.role, A11yRole::ProgressIndicator);
        assert_eq!(record.label_text(), Some("Loading"));
        assert!(!record.hidden);
        let decorative_record = snapshot.node_for(decorative_node).expect("a11y node");
        assert!(decorative_record.hidden, "无 label 的旋转器是装饰图形");
    }

    #[test]
    fn releasing_the_spinner_stops_its_animation_and_is_idempotent() {
        let mut harness = harness(true);
        let window = harness.app.window_id();
        assert!(harness.app.app().animations_running(window));
        assert_eq!(
            harness.spinner.release(harness.app.app_mut()),
            0,
            "作用域里没有信号，release 只需要摘除完成回调"
        );
        assert!(
            !harness.app.app().animations_running(window),
            "release 必须取消循环旋转"
        );
        assert!(!harness.spinner.is_spinning());
        assert_eq!(harness.spinner.release(harness.app.app_mut()), 0);
        assert!(
            !harness.spinner.sync(harness.app.app_mut()).expect("sync"),
            "release 后 sync 必须无操作"
        );
        let frozen = angle(&harness);
        advance(&mut harness.app, 300);
        assert_eq!(angle(&harness), frozen, "release 后不得再推进旋转");
    }

    #[test]
    fn releasing_while_the_node_lives_keeps_the_frozen_static_ring() {
        let mut app = TestApp::new();
        let parent = container(&mut app, 80.0);
        let (spinner, node) = spinner_in(&mut app, parent);
        let _ = app.drain().expect("frame");
        advance(&mut app, 300);
        let mut harness = Harness { app, spinner, node };
        let window = harness.app.window_id();
        assert!(harness.app.app().animations_running(window));
        let painted = canvas_arc(&harness, harness.node);
        let frozen = angle(&harness);
        assert!(frozen > 0.0);
        assert_eq!(harness.spinner.release(harness.app.app_mut()), 0);
        assert!(
            !harness.app.app().animations_running(window),
            "release 必须取消循环动画"
        );
        assert!(
            Arc::ptr_eq(&painted, &canvas_arc(&harness, harness.node)),
            "release 必须保留最后一次绘制的静态圆环"
        );
        assert_eq!(angle(&harness), frozen, "release 不得再推进旋转");

        harness
            .app
            .app_mut()
            .window_mut(window)
            .expect("window")
            .tree_mut()
            .set_layout_override(
                harness.node,
                Some(LayoutOverride::new(LogicalRect::new(
                    px(0.0),
                    px(0.0),
                    px(48.0),
                    px(48.0),
                ))),
            )
            .expect("layout override after release");
        let _ = harness
            .app
            .drain()
            .expect("layout frame after release must not touch the spinner");
        harness.app.advance(Duration::from_millis(300));
        let record = harness.app.drain().expect("steady frame").clone();
        assert!(!record.rendered, "release 后不得再推进 spinner 动画");
        assert!(Arc::ptr_eq(&painted, &canvas_arc(&harness, harness.node)));
        assert!(
            !harness
                .spinner
                .sync(harness.app.app_mut())
                .expect("post-release sync")
        );
    }

    #[test]
    fn multiple_spinners_rotate_independently_through_their_own_scopes() {
        let mut app = TestApp::new();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let first = Spinner::new(app.app_mut(), theme.clone(), "first").with_size(px(20.0));
        let second = Spinner::new(app.app_mut(), theme, "second").with_size(px(28.0));
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let first_node = first.build(app.app_mut(), window, root).expect("first");
        let second_node = second.build(app.app_mut(), window, root).expect("second");
        let _ = app.drain().expect("frame");
        let mut first = first;
        let mut harness = Harness {
            app,
            spinner: first.clone(),
            node: first_node,
        };
        assert!(harness.app.app().animations_running(window));
        advance(&mut harness.app, 225);
        let first_before = rotation(&harness, first_node);
        let second_before = rotation(&harness, second_node);
        assert!(first_before > 0.1 && second_before > 0.1);

        assert!(first.set_spinning(harness.app.app_mut(), false));
        assert!(first.sync(harness.app.app_mut()).expect("sync"));
        assert_eq!(
            rotation(&harness, first_node),
            0.0,
            "停止的 spinner 必须回到静态圆环"
        );
        advance(&mut harness.app, 900);
        assert!(
            rotation(&harness, second_node) > second_before + 1.0,
            "另一个 spinner 必须靠自己的完成回调继续旋转"
        );
        assert!(
            harness.app.app().animations_running(window),
            "第二个 spinner 的旋转链必须独立存活"
        );
        assert_eq!(rotation(&harness, first_node), 0.0);

        assert!(first.set_spinning(harness.app.app_mut(), true));
        assert!(first.sync(harness.app.app_mut()).expect("sync"));
        advance(&mut harness.app, 225);
        assert!(
            rotation(&harness, first_node) > 0.1,
            "重新开启的 spinner 必须独立于另一个重新旋转"
        );
        assert!(harness.app.app().animations_running(window));
    }

    #[test]
    fn a_spinner_inside_a_dialog_keeps_rotating() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let slot: Rc<RefCell<Option<Spinner>>> = Rc::new(RefCell::new(None));
        let sink = Rc::clone(&slot);
        let dialog_theme = theme.clone();
        let dialog = DialogBuilder::new("Loading")
            .content(move |app, window, parent| {
                let spinner =
                    Spinner::new(app, dialog_theme.clone(), "dialog.spinner").with_size(px(24.0));
                spinner.build(app, window, parent)?;
                *sink.borrow_mut() = Some(spinner);
                Ok(())
            })
            .build(app.app_mut(), theme, "spinner-dialog");
        assert!(dialog.open(app.app_mut(), window).expect("open"));
        for _ in 0..6 {
            let _ = dialog.sync(app.app_mut());
            let _ = app.drain().expect("frame");
        }
        let spinner = slot.borrow().clone().expect("dialog spinner built");
        let _ = spinner.sync(app.app_mut()).expect("sync");
        assert!(
            app.app().animations_running(window),
            "弹层里的 spinner 必须注册旋转动画"
        );
        let before = spinner.angle(app.app());
        advance(&mut app, 300);
        assert!(
            spinner.angle(app.app()) > before + 1.0,
            "弹层里的 spinner 必须继续旋转（{before} -> {}）",
            spinner.angle(app.app())
        );
        spinner.release(app.app_mut());
        let _ = dialog.close(app.app_mut());
    }

    #[test]
    fn the_spinning_builder_flag_is_per_handle() {
        let mut app = TestApp::new();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let spinner = Spinner::new(app.app_mut(), theme, "clone");
        let stopped = spinner.clone().spinning(false);
        assert!(spinner.is_spinning(), "构建器不得改写共享状态");
        assert!(!stopped.is_spinning(), "克隆上的构建器只改自己的状态");
    }

    #[test]
    fn the_spinner_raw_angle_stays_monotonic_across_turns() {
        let mut harness = harness(true);
        let mut previous = angle(&harness);
        for _ in 0..10 {
            advance(&mut harness.app, 200);
            let current = angle(&harness);
            assert!(
                current > previous,
                "spinner 的 raw 角度保持单调递增（证据 runner 依赖）：{previous} -> {current}"
            );
            previous = current;
        }
        assert!(
            previous > TAU * 2.0,
            "两秒后 raw 角度必须跨越两圈（实际 {previous}）"
        );
    }

    #[test]
    fn the_handle_angle_matches_the_applied_node_rotation() {
        let mut harness = harness(true);
        for _ in 0..6 {
            advance(&mut harness.app, 137);
            let from_handle = angle(&harness);
            let applied = rotation(&harness, harness.node);
            assert_eq!(
                from_handle, applied,
                "Spinner::angle 必须读取 handle，且与引擎应用的节点旋转一致"
            );
            assert!(from_handle > 0.0);
        }
        assert!(
            angle(&harness) > 1.0,
            "只靠引擎推帧，handle 角度必须持续前进"
        );
    }

    #[test]
    fn spinner_turn_completions_stay_out_of_the_global_handler() {
        use ui_core::app::AnimationEndKind;

        let mut harness = harness(true);
        let window = harness.app.window_id();
        let finished = Rc::new(std::cell::Cell::new(0u32));
        {
            let finished = Rc::clone(&finished);
            harness
                .app
                .app_mut()
                .on_animation_complete(move |_app, event| {
                    if event.kind == AnimationEndKind::Finished {
                        finished.set(finished.get() + 1);
                    }
                });
        }
        let before = angle(&harness);
        for _ in 0..125 {
            advance(&mut harness.app, 16);
        }
        let after = angle(&harness);
        assert!(
            after - before > TAU * 2.0,
            "两秒内必须持续 re-arm 旋转（{before} -> {after}）"
        );
        assert!(
            harness.app.app().animations_running(window),
            "转弯后必须重新挂上下一圈"
        );
        assert_eq!(
            finished.get(),
            0,
            "spinner 的每圈完成不得泄漏到全局 on_animation_complete"
        );
    }
}
