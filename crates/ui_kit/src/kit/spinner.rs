use std::{cell::Cell, f32::consts::TAU, rc::Rc, time::Duration};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    a11y::{A11yOverride, A11yRole},
    app::App,
    error::EngineError,
    interaction::{AnimatedValue, AnimationId, AnimationSpec},
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize, px},
    node::{
        builder::NodeBuilder,
        id::NodeId,
        signal::{Signal, SignalScope, Transient},
    },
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
    animating: Cell<bool>,
    released: Cell<bool>,
    animation: Cell<Option<AnimationId>>,
    angle: Transient<f32>,
    size: Signal<LogicalSize>,
    color_state: Signal<SpinnerColor>,
    angle_epoch: Signal<u64>,
    geometry: std::cell::RefCell<Geometry>,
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

    fn canvas(
        &self,
        appearance: Appearance,
        size: LogicalSize,
        angle: f32,
        state: SpinnerColor,
    ) -> Canvas {
        spinner_canvas(size, angle, self.color_from_read(appearance, state))
    }

    fn bump_angle_epoch(&self, app: &mut App) {
        let _ = app.write_with(&self.angle_epoch, |epoch| epoch.wrapping_add(1));
    }
}

impl Spinner {
    pub fn new(app: &mut App, theme: ThemeHandle, key: impl Into<SmolStr>) -> Self {
        let scope = app.signal_scope();
        let tick = theme.tokens().animation_tick;
        let size = ComponentTokens::standard().medium.icon_size;
        let angle = app.transient_scoped(scope, 0.0_f32);
        let size_signal = app.signal_scoped(scope, LogicalSize::new(size, size));
        let color_state = app.signal_scoped(scope, SpinnerColor::Fixed(Color::WHITE));
        let angle_epoch = app.signal_scoped(scope, 0_u64);
        Self {
            inner: Rc::new(SpinnerInner {
                key: key.into(),
                duration: tick * ROTATION_TICKS,
                scope,
                theme,
                color: Cell::new(SpinnerColor::Fixed(Color::WHITE)),
                spinning: Cell::new(false),
                animating: Cell::new(false),
                released: Cell::new(false),
                animation: Cell::new(None),
                angle,
                size: size_signal,
                color_state,
                angle_epoch,
                geometry: std::cell::RefCell::new(Geometry::default()),
            }),
            size,
            label: None,
            spinning: true,
        }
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
        let color = self.inner.color.get();
        let _ = app.write(&self.inner.size, size);
        let _ = app.write(&self.inner.color_state, color);
        self.inner.spinning.set(self.spinning);
        let initial = self.inner.resolved_color(app, color);
        let style = StyleBuilder::new().size(self.size, self.size).build();
        let inner = Rc::clone(&self.inner);
        let binder = Rc::clone(&self.inner);
        let builder = NodeBuilder::canvas(spinner_canvas(size, 0.0, initial))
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
            })
            .bind_canvas(move |read| {
                let _epoch = *read.read(&binder.angle_epoch);
                let angle = *read.read_transient(&binder.angle);
                let size = *read.read(&binder.size);
                let state = *read.read(&binder.color_state);
                let appearance = binder.theme.appearance(read);
                binder.canvas(appearance, size, angle, state)
            });
        let node = {
            let tree = app
                .window_mut(window)
                .ok_or(EngineError::UnknownWindow { window })?
                .tree_mut();
            builder.build(tree, parent)?
        };
        {
            let mut geometry = inner.geometry.borrow_mut();
            geometry.window = Some(window);
            geometry.node = Some(node);
        }
        if self.spinning && !app.reduce_motion() {
            self.start_loop(app, window, node)?;
        }
        Ok(node)
    }

    #[must_use]
    pub fn node(&self) -> Option<NodeId> {
        self.inner.geometry.borrow().node
    }

    #[must_use]
    pub fn angle(&self, app: &App) -> f32 {
        if self.inner.released.get() {
            return 0.0;
        }
        *app.read_transient(&self.inner.angle)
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
        let _ = app.write(&self.inner.color_state, next);
        self.request_repaint(app);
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
        if self.inner.released.get() {
            return Ok(false);
        }
        let (window, node) = {
            let geometry = self.inner.geometry.borrow();
            (geometry.window, geometry.node)
        };
        let (Some(window), Some(node)) = (window, node) else {
            return Ok(false);
        };
        let size = app
            .window(window)
            .ok_or(EngineError::UnknownWindow { window })?
            .tree()
            .get(node)
            .ok()
            .map(|target| target.layout().bounds.size);
        let mut changed = false;
        if let Some(size) = size
            && !size.is_empty()
            && *app.read(&self.inner.size) != size
        {
            changed |= app.write(&self.inner.size, size);
        }
        let desired = self.inner.spinning.get() && !app.reduce_motion();
        if desired != self.inner.animating.get() {
            if desired {
                self.start_loop(app, window, node)?;
            } else {
                self.stop_loop(app);
            }
            changed = true;
        }
        Ok(changed)
    }

    pub fn release(&self, app: &mut App) -> usize {
        if self.inner.released.get() {
            return 0;
        }
        self.inner.released.set(true);
        self.inner.animating.set(false);
        if let Some(animation) = self.inner.animation.take() {
            let _ = app.cancel_animation(&animation);
        }
        let (window, node) = {
            let geometry = self.inner.geometry.borrow();
            (geometry.window, geometry.node)
        };
        if let (Some(window), Some(node)) = (window, node) {
            let _ = app.clear_canvas_bind(window, node);
        }
        app.release_scope(self.inner.scope)
    }

    fn request_repaint(&self, app: &mut App) {
        let geometry = self.inner.geometry.borrow();
        if let (Some(window), Some(node)) = (geometry.window, geometry.node) {
            let _ = app.request_node_repaint(window, node);
        }
    }

    fn start_loop(&self, app: &mut App, window: WindowId, node: NodeId) -> Result<(), EngineError> {
        if self.inner.released.get() {
            return Ok(());
        }
        if *app.read_transient(&self.inner.angle) != 0.0 {
            app.write_transient(&self.inner.angle, 0.0);
            self.inner.bump_angle_epoch(app);
        }
        let animation = app.animate_values(
            window,
            AnimatedValue::Scalar {
                target: self.inner.angle,
                to: TAU,
            },
            &[node],
            AnimationSpec::loop_tween(self.inner.duration),
        )?;
        self.inner.animation.set(Some(animation));
        self.inner.animating.set(true);
        Ok(())
    }

    fn cancel_loop(&self, app: &mut App) {
        if let Some(animation) = self.inner.animation.take() {
            let _ = app.cancel_animation(&animation);
        }
        self.inner.animating.set(false);
    }

    fn stop_loop(&self, app: &mut App) {
        self.cancel_loop(app);
        if self.inner.released.get() {
            return;
        }
        if *app.read_transient(&self.inner.angle) != 0.0 {
            app.write_transient(&self.inner.angle, 0.0);
        }
        self.inner.bump_angle_epoch(app);
    }
}

fn spinner_canvas(size: LogicalSize, angle: f32, color: Color) -> Canvas {
    let bounds = LogicalRect::from_origin_size(LogicalPoint::ZERO, size);
    let mut canvas = Canvas::new(bounds);
    let center = LogicalPoint::new(size.width / 2.0, size.height / 2.0);
    let dot = (size.width.min(size.height) / 6.0).max(px(MIN_DOT));
    let radius = (size.width.min(size.height) / 2.0 - dot / 2.0).max(px(0.0));
    for index in 0..DOTS {
        let phase = angle + index as f32 * TAU / DOTS as f32;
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
    use std::{sync::Arc, time::Duration};

    use ui_core::{
        a11y::A11yRole,
        interaction::ScrollConfig,
        layout::LayoutOverride,
        math::{LogicalPoint, LogicalRect, LogicalSize, px},
        node::{builder::NodeBuilder, id::NodeId, tree::NodeKind},
        paint::{canvas::Canvas, color::Color, style_builder::StyleBuilder},
        test_support::app::TestApp,
    };

    use super::Spinner;
    use crate::theme::{appearance::Appearance, handle::ThemeHandle, resolved::Theme, role::Role};

    const TAU: f32 = std::f32::consts::TAU;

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
        let _ = spinner.sync(app.app_mut()).expect("sync");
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

    fn canvas_quads(harness: &Harness) -> Vec<LogicalRect> {
        let window = harness.app.window_id();
        let tree = harness.app.app().window(window).expect("window").tree();
        match tree.get(harness.node).expect("node").kind() {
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

    fn canvas_dot_fills(harness: &Harness) -> Vec<Color> {
        let window = harness.app.window_id();
        let tree = harness.app.app().window(window).expect("window").tree();
        match tree.get(harness.node).expect("node").kind() {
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

    fn canvas_arc(harness: &Harness) -> Arc<Canvas> {
        let window = harness.app.window_id();
        let tree = harness.app.app().window(window).expect("window").tree();
        let NodeKind::Canvas(canvas) = tree.get(harness.node).expect("node").kind() else {
            panic!("spinner 必须是 Canvas 节点");
        };
        Arc::clone(canvas)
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
        let quads = canvas_quads(&harness);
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
    fn the_engine_advances_the_ring_without_a_per_frame_sync() {
        let mut harness = harness(true);
        let window = harness.app.window_id();
        assert!(
            harness.app.app().animations_running(window),
            "旋转必须注册引擎循环动画"
        );
        assert!(
            !harness.app.app().frame_hook_installed(),
            "spinner 不得安装逐帧应用 hook"
        );
        let angle_before = angle(&harness);
        let quads_before = canvas_quads(&harness);
        advance(&mut harness.app, 300);
        let angle_after = angle(&harness);
        assert!(
            angle_after > angle_before + 1.0,
            "只靠引擎推帧，旋转必须前进（{angle_before} -> {angle_after}）"
        );
        assert_ne!(
            quads_before,
            canvas_quads(&harness),
            "角度必须由 bind_canvas 在引擎帧时间下反映到画布内容"
        );
        assert!(
            !harness.spinner.sync(harness.app.app_mut()).expect("sync"),
            "角度推进不是状态对账，sync 必须返回 false"
        );
    }

    #[test]
    fn a_single_sync_after_build_starts_the_loop_before_layout() {
        let mut app = TestApp::new();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let mut spinner = Spinner::new(app.app_mut(), theme, "spin")
            .with_size(px(24.0))
            .with_color(Color::WHITE)
            .spinning(false);
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = spinner.build(app.app_mut(), window, root).expect("build");
        assert!(!app.app().animations_running(window), "前置：构建态不旋转");
        assert!(spinner.set_spinning(app.app_mut(), true));
        let _ = spinner.sync(app.app_mut()).expect("single sync");
        assert!(
            app.app().animations_running(window),
            "build 后只 sync 一次（尚未布局/出帧）也必须启动循环"
        );
        advance(&mut app, 225);
        let harness = Harness { app, spinner, node };
        assert!(
            angle(&harness) > 0.1,
            "单次 sync 之后只靠引擎推帧必须看到旋转"
        );
    }

    #[test]
    fn the_loop_is_continuous_across_turns() {
        let mut harness = harness(true);
        let window = harness.app.window_id();
        advance(&mut harness.app, 675);
        let phase = angle(&harness) / TAU;
        assert!(
            (phase - 0.75).abs() < 0.02,
            "1.5 个周期后应停在四分之三圈相位（实际 {phase:.3}）"
        );
        advance(&mut harness.app, 900);
        let phase = angle(&harness) / TAU;
        assert!(
            (phase - 0.75).abs() < 0.02,
            "再过一个整周期必须回到同一相位（实际 {phase:.3}）"
        );
        assert!(
            harness.app.app().animations_running(window),
            "循环必须持续存活"
        );
        assert!(
            !harness.spinner.sync(harness.app.app_mut()).expect("sync"),
            "循环动画的稳态 sync 不得要求额外帧"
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
            wrapped < 0.02,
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
        let _ = spinner.sync(app.app_mut()).expect("sync");
        let _ = app.drain().expect("frame");
        let mut harness = Harness { app, spinner, node };
        assert!(
            !harness.app.app().animations_running(window),
            "reduce_motion 下不得注册旋转动画"
        );
        assert_eq!(angle(&harness), 0.0, "静态圆环没有旋转");
        assert_eq!(canvas_quads(&harness).len(), 8);
        let frame = harness.app.drain().expect("idle frame").clone();
        assert!(!frame.rendered, "reduce_motion 稳态不得出帧");
    }

    #[test]
    fn reduce_motion_switched_on_cancels_a_running_loop() {
        let mut harness = harness(true);
        let window = harness.app.window_id();
        advance(&mut harness.app, 225);
        assert!(angle(&harness) > 0.0);
        harness.app.app_mut().set_reduce_motion(true);
        let _ = harness.spinner.sync(harness.app.app_mut()).expect("sync");
        let _ = harness.app.drain().expect("frame");
        assert!(
            !harness.app.app().animations_running(window),
            "reduce_motion 打开后必须取消循环"
        );
        assert_eq!(angle(&harness), 0.0, "reduce_motion 必须回到静态角度");
    }

    #[test]
    fn setting_spinning_off_cancels_and_snaps_back_and_on_rearms() {
        let mut harness = harness(true);
        let window = harness.app.window_id();
        advance(&mut harness.app, 450);
        assert!(angle(&harness) > 0.0);
        assert!(harness.spinner.set_spinning(harness.app.app_mut(), false));
        let _ = harness.spinner.sync(harness.app.app_mut()).expect("sync");
        let _ = harness.app.drain().expect("frame");
        assert!(
            !harness.app.app().animations_running(window),
            "停止后不得有旋转动画槽"
        );
        assert_eq!(angle(&harness), 0.0, "停止后必须回到静态角度");
        assert!(!harness.spinner.set_spinning(harness.app.app_mut(), false));

        assert!(harness.spinner.set_spinning(harness.app.app_mut(), true));
        let _ = harness.spinner.sync(harness.app.app_mut()).expect("sync");
        advance(&mut harness.app, 225);
        assert!(
            harness.app.app().animations_running(window),
            "重新开启后必须重新挂上循环旋转"
        );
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
        let _ = spinner.sync(app.app_mut()).expect("sync");
        let _ = app.drain().expect("frame");
        let window = app.window_id();
        assert!(
            app.app().animations_running(window),
            "裁剪子树里的 spinner 必须能启动引擎循环（P0：不再依赖 palette 外提）"
        );
        let before = spinner.angle(app.app());
        let mut harness = Harness { app, spinner, node };
        advance(&mut harness.app, 300);
        assert!(
            angle(&harness) > before + 1.0,
            "裁剪子树里的 spinner 必须继续旋转（{before} -> {}）",
            angle(&harness)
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
        let _ = spinner.sync(app.app_mut()).expect("sync");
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
    fn a_role_coloured_spinner_follows_the_appearance_without_sync() {
        let mut app = TestApp::new();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let spinner = Spinner::new(app.app_mut(), theme.clone(), "themed")
            .with_size(px(24.0))
            .with_role(Role::BrandBase)
            .spinning(false);
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = spinner.build(app.app_mut(), window, root).expect("build");
        let _ = spinner.sync(app.app_mut()).expect("sync");
        let _ = app.drain().expect("frame");
        let mut harness = Harness { app, spinner, node };

        const FIRST_DOT_ALPHA: f32 = 0.15;
        let light = Theme::of(Appearance::Light).role(Role::BrandBase);
        assert_eq!(
            canvas_dot_fills(&harness)[0],
            light.with_opacity(FIRST_DOT_ALPHA),
            "浅色外观下取 brand.base"
        );

        assert!(theme.set_appearance(harness.app.app_mut(), Appearance::Dark));
        let _ = harness.app.drain().expect("frame");
        let dark = Theme::of(Appearance::Dark).role(Role::BrandBase);
        assert_ne!(light, dark, "深浅两套调色板的 brand.base 不同");
        assert_eq!(
            canvas_dot_fills(&harness)[0],
            dark.with_opacity(FIRST_DOT_ALPHA),
            "bind_canvas 必须依赖主题外观信号，无需 sync 就重画角色色"
        );
        assert!(
            !harness.spinner.sync(harness.app.app_mut()).expect("sync"),
            "外观变化由绑定通道处理，sync 必须返回 false"
        );
    }

    #[test]
    fn set_color_reconciles_the_ring_without_sync() {
        let mut harness = harness(false);
        let red = Color::srgb(1.0, 0.0, 0.0, 1.0);
        assert!(harness.spinner.set_color(harness.app.app_mut(), red));
        let _ = harness.app.drain().expect("frame");
        assert_eq!(
            canvas_dot_fills(&harness)[0],
            red.with_opacity(0.15),
            "set_color 必须通过颜色信号更新画布"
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
        assert_eq!(canvas_quads(&harness).len(), 8);
        let _ = harness;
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
            !dirty.contains(ui_core::node::dirty::DirtyFlags::PAINT),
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
    fn releasing_the_spinner_stops_its_animation() {
        let mut harness = harness(true);
        let window = harness.app.window_id();
        assert!(harness.app.app().animations_running(window));
        let released = harness.spinner.release(harness.app.app_mut());
        assert!(released > 0, "release 必须回收作用域内的信号");
        assert!(
            !harness.app.app().animations_running(window),
            "release 必须取消循环旋转"
        );
        assert_eq!(harness.spinner.release(harness.app.app_mut()), 0);
    }

    #[test]
    fn releasing_while_the_node_lives_detaches_the_canvas_bind_without_panicking() {
        let mut app = TestApp::new();
        let parent = container(&mut app, 80.0);
        let (spinner, node) = spinner_in(&mut app, parent);
        let _ = spinner.sync(app.app_mut()).expect("sync");
        let _ = app.drain().expect("frame");
        advance(&mut app, 300);
        let mut harness = Harness { app, spinner, node };
        let window = harness.app.window_id();
        assert!(harness.app.app().animations_running(window));
        let painted = canvas_arc(&harness);
        assert!(harness.spinner.release(harness.app.app_mut()) > 0);
        assert!(
            !harness.app.app().animations_running(window),
            "release 必须取消循环动画"
        );
        assert!(
            !harness
                .app
                .app_mut()
                .clear_canvas_bind(window, harness.node),
            "release 必须在释放 scope 前显式摘除 canvas 绑定（而不是留给 style pass 惰性清理）"
        );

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
            .expect("layout frame after release must not evaluate the stale bind");

        assert!(
            Arc::ptr_eq(&painted, &canvas_arc(&harness)),
            "release 只能摘掉绑定，必须保留最后一次绘制的静态圆环"
        );
        harness.app.advance(Duration::from_millis(300));
        let record = harness.app.drain().expect("steady frame").clone();
        assert!(!record.rendered, "release 后不得再推进 spinner 动画");
        assert!(Arc::ptr_eq(&painted, &canvas_arc(&harness)));
        assert_eq!(harness.spinner.angle(harness.app.app()), 0.0);
        assert!(
            !harness
                .spinner
                .sync(harness.app.app_mut())
                .expect("post-release sync")
        );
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
}
