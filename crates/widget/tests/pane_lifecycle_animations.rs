use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use i18n::{Locale, Translate};
use market_model::{CapabilityId, InstrumentSelection, ListingKey, VenueId, VenueRoute};
use proptest::prelude::*;
use smol_str::SmolStr;
use ui::{
    app::FrameOutcome,
    color::Color,
    event::{InputKind, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, icon::IconName, surface::CanvasRoot},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    theme::{PANEL_BACKDROP_BLUR_PX, ThemeConfig, ThemeSignal},
    tree::{NodeId, WindowId},
};
use widget::{
    contract::{InstrumentTabWidget, TabSlot, Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    follow::FollowMissingTabPolicy,
    identity::{PaneId, TabId, WidgetId, WorkspaceId},
    pane::{
        DragOrigin, PANE_ENTER_SCALE_FROM, PANE_EXIT_SCALE_TO, PaneClosePhase, PaneDragPhase,
        PaneEnterPhase, SASH_THICKNESS_PX, SplitAnimKind, StageEnv, WorkspaceManager,
        tree::{SplitPlacement, SplitTree},
    },
    persistence::{
        PaneContentSpec, PaneSpec, SplitOrientation, SplitRatio, WidgetConfigSchemaVersion,
        WorkspaceEntry, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::WidgetHost,
};

struct UnmountCounter(AtomicUsize);

struct ColorBlockWidget<const RGB: u32>;

macro_rules! impl_color_widget {
    ($rgb:literal, $id:literal) => {
        impl Widget for ColorBlockWidget<$rgb> {
            type Config = ();
            type Warm = ();

            const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
                WidgetId::new_static($id),
                "widget.names.news",
                WidgetCategory::Intelligence,
                IconName::Info,
                WidgetConfigSchemaVersion::V1,
            );

            fn mount(
                init: WidgetInit<Self::Config, Self::Warm>,
                ctx: &mut WidgetContext<'_>,
            ) -> Self {
                ctx.ui.mount_box(
                    init.body_slot,
                    LayoutStyle::default().fill(),
                    VisualStyle::default().with_background(Color::hex($rgb)),
                );
                Self
            }

            fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
                if let Some(counter) = ctx.host.service::<UnmountCounter>() {
                    counter.0.fetch_add(1, Ordering::SeqCst);
                }
            }

            fn config(&self) -> Self::Config {}
        }
    };
}

impl_color_widget!(0xD93848, "test.red_block");
impl_color_widget!(0x246BCE, "test.blue_block");
impl_color_widget!(0x2CA36E, "test.green_block");
impl_color_widget!(0xD69E2E, "test.amber_block");

struct MockTabbedWidget;

impl InstrumentTabWidget for MockTabbedWidget {
    type TabConfig = ();
    type TabWarm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.tabbed_lifecycle"),
        "widget.names.candlestick",
        WidgetCategory::Market,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::TabbedFollow(InstrumentCapabilitySpec::new(
        CapabilityId::Candlesticks,
    )));

    fn mount_view(body_slot: NodeId, _toolbar_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        ctx.ui.mount_box(
            body_slot,
            LayoutStyle::default().fill(),
            VisualStyle::default().with_background(Color::hex(0x2CA36E)),
        );
        Self
    }

    fn activate_tab(
        &mut self,
        _slot: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn deactivate_tab(
        &mut self,
        _slot: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }
}

fn test_translate() -> Translate {
    let store = Arc::new(i18n_locales::load_embedded().expect("locales"));
    Translate::new(store, Locale::En)
}

fn make_selection(ch: char) -> InstrumentSelection {
    let raw = format!("listing-id/v1/{}", ch.to_string().repeat(64));
    InstrumentSelection::new(ListingKey::new(
        VenueRoute::new(VenueId::Binance, "perp"),
        raw,
    ))
}

fn pane_spec_with(id: &'static str, widget_id: &'static str) -> PaneSpec {
    PaneSpec {
        id: PaneId::new_static(id),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static(widget_id),
            config: None,
        },
        follow_group: None,
    }
}

fn two_pane_layout(ratio: f32) -> WorkspaceLayout {
    WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::clamped(ratio),
        head: Box::new(WorkspaceLayout::Pane {
            pane: pane_spec_with("p-left", "test.red_block"),
        }),
        tail: Box::new(WorkspaceLayout::Pane {
            pane: pane_spec_with("p-right", "test.blue_block"),
        }),
    }
}

fn three_pane_nested_right_layout() -> WorkspaceLayout {
    WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::HALF,
        head: Box::new(WorkspaceLayout::Pane {
            pane: pane_spec_with("p-a", "test.red_block"),
        }),
        tail: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-b", "test.blue_block"),
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-c", "test.green_block"),
            }),
        }),
    }
}

fn four_pane_grid_layout() -> WorkspaceLayout {
    WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::HALF,
        head: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-a", "test.red_block"),
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-b", "test.blue_block"),
            }),
        }),
        tail: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-c", "test.green_block"),
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-d", "test.amber_block"),
            }),
        }),
    }
}

fn six_pane_layout() -> WorkspaceLayout {
    WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::clamped(0.5),
        head: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-l1", "test.red_block"),
            }),
            tail: Box::new(WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: pane_spec_with("p-l2", "test.blue_block"),
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: pane_spec_with("p-l3", "test.green_block"),
                }),
            }),
        }),
        tail: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: pane_spec_with("p-r1", "test.amber_block"),
            }),
            tail: Box::new(WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: pane_spec_with("p-r2", "test.red_block"),
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: pane_spec_with("p-r3", "test.blue_block"),
                }),
            }),
        }),
    }
}

struct LifecycleHarness {
    _rt: tokio::runtime::Runtime,
    headless: HeadlessApp,
    win: WindowId,
    host: WidgetHost,
    registry: WidgetRegistry,
    manager: WorkspaceManager,
    unmounts: Arc<UnmountCounter>,
}

impl LifecycleHarness {
    fn build(layout: WorkspaceLayout) -> Self {
        Self::build_with_size(layout, LogicalSize::new(px(1200.0), px(800.0)))
    }

    fn build_with_size(layout: WorkspaceLayout, size: LogicalSize) -> Self {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
        let win = headless
            .create_window("Pane Lifecycle Test", size, ScaleFactor::ONE)
            .expect("win");
        let theme = ThemeSignal::new(headless.reactive_mut(), ThemeConfig::default());
        let host = WidgetHost::new(
            headless.reactive_mut(),
            rt.handle().clone(),
            Dispatcher::new(),
            theme,
            test_translate(),
        );
        let unmounts = Arc::new(UnmountCounter(AtomicUsize::new(0)));
        host.services.insert(Arc::clone(&unmounts));

        let mut registry = WidgetRegistry::new();
        registry
            .register_widget::<ColorBlockWidget<0xD93848>>()
            .expect("reg red");
        registry
            .register_widget::<ColorBlockWidget<0x246BCE>>()
            .expect("reg blue");
        registry
            .register_widget::<ColorBlockWidget<0x2CA36E>>()
            .expect("reg green");
        registry
            .register_widget::<ColorBlockWidget<0xD69E2E>>()
            .expect("reg amber");
        registry
            .register_tabbed::<MockTabbedWidget>()
            .expect("reg tabbed");

        let canvas = {
            let th = host.current_theme(headless.reactive());
            let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
            CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
        };
        let doc = WorkspacesDocument {
            schema_version: 1,
            entries: vec![WorkspaceEntry {
                id: WorkspaceId::new_static("ws-life"),
                name: SmolStr::new_static("Lifecycle"),
                layout,
            }],
            active: Some(WorkspaceId::new_static("ws-life")),
        };
        let manager = {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            WorkspaceManager::mount(
                window,
                reactive,
                canvas,
                doc,
                &registry,
                &host,
                FollowMissingTabPolicy::PreviewSlot,
            )
        };
        let mut h = Self {
            _rt: rt,
            headless,
            win,
            host,
            registry,
            manager,
            unmounts,
        };
        h.step_frame(16.0);
        h
    }

    fn step_frame(&mut self, dt_ms: f64) -> FrameOutcome {
        let out = self.headless.step_window(self.win, dt_ms).expect("step");
        let (window, reactive) = self
            .headless
            .window_and_reactive_mut(self.win)
            .expect("win");
        self.manager
            .tick_pending(window, reactive, &self.registry, &self.host);
        out
    }

    fn tick_and_render(&mut self, dt_ms: f64) -> FrameOutcome {
        {
            let (window, reactive) = self
                .headless
                .window_and_reactive_mut(self.win)
                .expect("win");
            self.manager
                .tick_pending(window, reactive, &self.registry, &self.host);
        }
        self.headless.step_window(self.win, dt_ms).expect("step")
    }

    fn pump_until_settled(&mut self, max_frames: usize) -> usize {
        let mut frames = 0;
        for _ in 0..max_frames {
            self.step_frame(16.6);
            frames += 1;
            let win = self.headless.window(self.win).expect("win");
            if !self.manager.is_animating(win) {
                break;
            }
        }
        self.step_frame(16.6);
        frames
    }

    fn split(
        &mut self,
        target: &PaneId,
        orientation: SplitOrientation,
        placement: SplitPlacement,
    ) -> Option<PaneId> {
        let (window, reactive) = self
            .headless
            .window_and_reactive_mut(self.win)
            .expect("win");
        let mut env = StageEnv::new(window, reactive, &self.registry, &self.host);
        self.manager.split_pane(target, orientation, placement, &mut env)
    }

    fn close(&mut self, pane_id: &PaneId) -> bool {
        let (window, reactive) = self
            .headless
            .window_and_reactive_mut(self.win)
            .expect("win");
        self.manager
            .close_pane(pane_id, window, reactive, &self.host)
    }

    fn pane_rect(&self, pane_id: &PaneId) -> LogicalRect {
        let node = self
            .manager
            .stage()
            .pane_container(pane_id)
            .expect("pane container");
        self.headless
            .window(self.win)
            .expect("win")
            .node_geometry(node)
            .expect("geom")
            .world_rect
    }

    fn unmount_count(&self) -> usize {
        self.unmounts.0.load(Ordering::SeqCst)
    }

    fn pointer_move(&mut self, pos: LogicalPoint) -> FrameOutcome {
        let w = self.headless.window_mut(self.win).expect("win");
        let _ = w.handle_input(&InputKind::PointerMove {
            position: pos,
            modifiers: Modifiers::default(),
        });
        self.tick_and_render(16.0)
    }

    fn pointer_up(&mut self, pos: LogicalPoint) -> FrameOutcome {
        let w = self.headless.window_mut(self.win).expect("win");
        let _ = w.handle_input(&InputKind::PointerUp {
            position: pos,
            button: PointerButton::Primary,
            modifiers: Modifiers::default(),
        });
        self.tick_and_render(16.0)
    }
}

#[test]
fn split_pane_two_phase_squeeze_then_fade_scale_and_bare_canvas_gpu_readback() {
    let mut h = LifecycleHarness::build(WorkspaceLayout::Pane {
        pane: pane_spec_with("p-root", "test.red_block"),
    });
    let root = PaneId::new_static("p-root");
    let before_rect = h.pane_rect(&root);
    assert!((before_rect.size.width.value() - 1200.0).abs() <= 1.0);

    let new_pane = h
        .split(&root, SplitOrientation::Horizontal, SplitPlacement::After)
        .expect("split right");
    let new_node = h.manager.stage().pane_container(&new_pane).expect("new node");
    let hidden_park = h.manager.stage().hidden_park_node();

    assert_eq!(h.manager.stage().pane_count(), 2);
    assert_eq!(
        h.headless.window(h.win).expect("win").parent(new_node),
        Some(hidden_park)
    );
    let snap0 = h.manager.lifecycle_state();
    assert!(snap0.is_animating);
    assert!(matches!(
        snap0.entering_panes.as_slice(),
        [(id, PaneEnterPhase::WaitingForSpace { .. })] if id == &new_pane
    ));
    assert_eq!(snap0.active_splits.len(), 1);
    assert_eq!(snap0.active_splits[0].1, SplitAnimKind::Expanding);

    let mut prev_root_w = before_rect.size.width.value();
    let mut saw_phase1_empty_canvas = false;
    let mut saw_phase2_fade_scale = false;
    let mut prev_op = 0.0f32;
    let mut prev_scale = PANE_ENTER_SCALE_FROM;

    for _ in 0..45 {
        h.step_frame(16.6);
        let snap = h.manager.lifecycle_state();
        let cur_root_w = h.pane_rect(&root).size.width.value();
        assert!(
            cur_root_w <= prev_root_w + 0.5,
            "root width must monotonically shrink during split expand: prev={prev_root_w}, cur={cur_root_w}"
        );
        assert!(
            cur_root_w >= 596.0,
            "root width must not overshoot target ~598px: got {cur_root_w}"
        );
        prev_root_w = cur_root_w;

        if let Some((_, PaneEnterPhase::WaitingForSpace { .. })) = snap.entering_panes.first() {
            assert_eq!(
                h.headless.window(h.win).expect("win").parent(new_node),
                Some(hidden_park)
            );
            if cur_root_w < 960.0 && !saw_phase1_empty_canvas {
                let img = h.headless.readback(h.win).expect("phase1 readback");
                let empty_px = img.pixel_at(1120, 400);
                assert!(
                    empty_px[0] < 60 && empty_px[1] < 60 && empty_px[2] < 70,
                    "phase 1 empty slot must expose bare dark canvas, got {:?}",
                    empty_px
                );
                saw_phase1_empty_canvas = true;
            }
        } else if let Some((_, PaneEnterPhase::FadingIn)) = snap.entering_panes.first() {
            let win = h.headless.window(h.win).expect("win");
            assert_ne!(win.parent(new_node), Some(hidden_park));
            assert_eq!(
                win.visual_style(new_node).expect("vis").backdrop_blur.0,
                0.0
            );
            let m = win.node_motion(new_node);
            let op = m.opacity.unwrap_or(0.0);
            assert!(op >= prev_op - 1e-4 && op <= 1.001);
            assert!((m.scale.x - m.scale.y).abs() <= 1e-4);
            assert!(m.scale.x >= prev_scale - 1e-4 && m.scale.x <= 1.001);
            if op > 0.15 && op < 0.90 && m.scale.x < 0.99 {
                saw_phase2_fade_scale = true;
            }
            prev_op = op;
            prev_scale = m.scale.x;
        }
        if !h.manager.is_animating(h.headless.window(h.win).expect("win")) {
            break;
        }
    }

    assert!(saw_phase1_empty_canvas, "expected Phase 1 bare canvas squeeze");
    assert!(saw_phase2_fade_scale, "expected Phase 2 fade+scale");

    h.step_frame(16.6);
    let win = h.headless.window(h.win).expect("win");
    assert!(!h.manager.is_animating(win));
    assert!(h.manager.lifecycle_state().entering_panes.is_empty());
    assert!(h.manager.lifecycle_state().active_splits.is_empty());
    assert_eq!(
        win.visual_style(new_node).expect("vis").backdrop_blur.0,
        PANEL_BACKDROP_BLUR_PX
    );
    let settled_motion = win.node_motion(new_node);
    assert!(settled_motion.is_effective_identity());
    assert!((h.pane_rect(&root).size.width.value() - 598.0).abs() <= 1.5);
    assert!((h.pane_rect(&new_pane).size.width.value() - 598.0).abs() <= 1.5);

    let top_pane = h
        .split(&new_pane, SplitOrientation::Vertical, SplitPlacement::Before)
        .expect("split top");
    h.pump_until_settled(45);
    let r_top = h.pane_rect(&top_pane);
    let r_bottom = h.pane_rect(&new_pane);
    assert!(r_top.origin.y.value() + r_top.size.height.value() < r_bottom.origin.y.value());
    assert!((r_top.size.height.value() - 398.0).abs() <= 1.5);
    assert!((r_bottom.size.height.value() - 398.0).abs() <= 1.5);
}

#[test]
fn close_pane_two_phase_fade_scale_then_unmount_then_squeeze_gpu_readback() {
    let mut h = LifecycleHarness::build(two_pane_layout(0.5));
    let left = PaneId::new_static("p-left");
    let right = PaneId::new_static("p-right");
    let left_w_before = h.pane_rect(&left).size.width.value();
    let right_node = h.manager.stage().pane_container(&right).expect("right node");

    assert!(h.close(&right));

    assert_eq!(h.manager.stage().pane_count(), 1);
    assert_eq!(h.manager.stage().pane_ids(), vec![left.clone()]);
    assert!(matches!(
        h.manager.stage().snapshot_layout(),
        WorkspaceLayout::Pane { ref pane } if pane.id == left
    ));
    assert!(!h.close(&left), "last surviving pane must not be closable");
    let (_, _, left_close_btn) = h
        .manager
        .stage()
        .pane_action_buttons(&left)
        .expect("left buttons");
    assert!(
        h.headless
            .window(h.win)
            .expect("win")
            .layout_style(left_close_btn)
            .expect("ls")
            .is_display_none()
    );
    assert_eq!(h.unmount_count(), 0);
    assert_eq!(
        h.manager.stage().closing_pane_container(&right),
        Some(right_node)
    );

    let mut saw_phase1_fade_scale = false;
    let mut saw_unmount_before_squeeze_done = false;
    let mut saw_phase2_squeeze = false;
    let mut prev_left_w = left_w_before;
    let mut prev_op = 1.0f32;
    let mut prev_scale = 1.0f32;

    for _ in 0..50 {
        h.step_frame(16.6);
        let snap = h.manager.lifecycle_state();
        let cur_left_w = h.pane_rect(&left).size.width.value();

        if let Some((_, PaneClosePhase::FadingOut)) = snap.closing_panes.first() {
            assert_eq!(h.unmount_count(), 0);
            assert!(
                (cur_left_w - left_w_before).abs() <= 1.0,
                "adjacent pane must wait for close fade-out before squeezing"
            );
            let win = h.headless.window(h.win).expect("win");
            assert_eq!(
                win.visual_style(right_node).expect("vis").backdrop_blur.0,
                0.0
            );
            let m = win.node_motion(right_node);
            let op = m.opacity.unwrap_or(1.0);
            assert!(op <= prev_op + 1e-4 && op >= -1e-4);
            assert!((m.scale.x - m.scale.y).abs() <= 1e-4);
            assert!(m.scale.x <= prev_scale + 1e-4 && m.scale.x >= PANE_EXIT_SCALE_TO - 1e-4);
            if op > 0.15 && op < 0.85 && !saw_phase1_fade_scale {
                let img = h.headless.readback(h.win).expect("close phase1 readback");
                let center_px = img.pixel_at(900, 400);
                let margin_px = img.pixel_at(605, 400);
                assert!(
                    center_px[2] > margin_px[2] + 15,
                    "shrinking blue pane center {:?} must be brighter than scaled margin {:?}",
                    center_px,
                    margin_px
                );
                saw_phase1_fade_scale = true;
            }
            prev_op = op;
            prev_scale = m.scale.x;
        } else if !snap.active_splits.is_empty() {
            assert_eq!(h.unmount_count(), 1);
            assert_eq!(h.manager.stage().closing_pane_container(&right), None);
            if cur_left_w < 1160.0 {
                saw_unmount_before_squeeze_done = true;
            }
            assert!(
                cur_left_w >= prev_left_w - 0.5,
                "left pane must expand monotonically during phase 2"
            );
            if cur_left_w > left_w_before + 30.0 && cur_left_w < 1180.0 {
                saw_phase2_squeeze = true;
            }
        }
        prev_left_w = cur_left_w;
        if !h.manager.is_animating(h.headless.window(h.win).expect("win")) {
            break;
        }
    }

    assert!(saw_phase1_fade_scale);
    assert!(saw_unmount_before_squeeze_done);
    assert!(saw_phase2_squeeze);
    assert_eq!(h.unmount_count(), 1);
    assert!((h.pane_rect(&left).size.width.value() - 1200.0).abs() <= 1.0);
    assert!(h.manager.stage().tree().split_ids().is_empty());
    assert!(!h.manager.lifecycle_state().is_animating);
}

#[test]
fn tab_drag_out_uses_unified_squeeze_then_fade_scale_lifecycle() {
    let mut h = LifecycleHarness::build(WorkspaceLayout::Pane {
        pane: PaneSpec::empty(),
    });
    let pane_a = h.manager.stage().pane_ids()[0].clone();
    let tabbed_id = WidgetId::new_static("test.tabbed_lifecycle");
    let second_tab: TabId = {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(h.manager.set_pane_widget(
            &pane_a,
            &tabbed_id,
            window,
            reactive,
            &h.registry,
            &h.host
        ));
        let first = h.manager.stage().pane_tab_headers(&pane_a, &h.host).expect("tabs")[0]
            .id
            .clone();
        assert!(h.manager.stage_mut().replace_tab_selection(
            &pane_a,
            &first,
            make_selection('a'),
            window,
            reactive,
            &h.host
        ));
        h.manager
            .stage_mut()
            .add_tab(
                &pane_a,
                Some(make_selection('b')),
                true,
                window,
                reactive,
                &h.host,
            )
            .expect("tab b")
    };
    h.step_frame(16.0);

    let start = LogicalPoint::new(px(120.0), px(14.0));
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager.stage_mut().begin_pane_drag(
            DragOrigin::Tab {
                pane_id: pane_a.clone(),
                tab_id: second_tab,
            },
            start,
            window,
            reactive,
            &h.host,
        );
    }
    let drop_pt = LogicalPoint::new(px(1120.0), px(400.0));
    h.pointer_move(drop_pt);
    h.pump_until_settled(20);
    h.pointer_up(drop_pt);

    assert_eq!(
        h.manager.drag_state(h.headless.window(h.win).expect("win")).phase,
        PaneDragPhase::SettlingTabSplit
    );
    let snap = h.manager.lifecycle_state();
    assert_eq!(snap.entering_panes.len(), 1);
    let new_pane = snap.entering_panes[0].0.clone();
    assert!(matches!(
        snap.entering_panes[0].1,
        PaneEnterPhase::WaitingForSpace { .. }
    ));

    let mut saw_fading_in = false;
    for _ in 0..45 {
        h.step_frame(16.6);
        if h.manager
            .lifecycle_state()
            .entering_panes
            .iter()
            .any(|(id, p)| id == &new_pane && *p == PaneEnterPhase::FadingIn)
        {
            saw_fading_in = true;
        }
        if !h.manager.is_animating(h.headless.window(h.win).expect("win")) {
            break;
        }
    }
    assert!(saw_fading_in);
    assert_eq!(h.manager.stage().pane_count(), 2);
    assert!((h.pane_rect(&new_pane).size.width.value() - 598.0).abs() <= 1.5);
}

#[test]
fn close_phase1_runs_strictly_on_motion_only_fast_path() {
    let mut h = LifecycleHarness::build(three_pane_nested_right_layout());
    let pane_c = PaneId::new_static("p-c");
    assert!(h.close(&pane_c));

    let _setup_frame = h.tick_and_render(0.0);

    let mut motion_only_frames = 0usize;
    for _ in 0..6 {
        let out = h.tick_and_render(16.6);
        let snap = h.manager.lifecycle_state();
        if snap
            .closing_panes
            .iter()
            .any(|(id, p)| id == &pane_c && *p == PaneClosePhase::FadingOut)
        {
            assert!(out.did_render);
            assert!(
                out.motion_only_update,
                "close phase 1 must run strictly on GPU motion-only fast path"
            );
            assert!(!out.did_layout);
            assert!(!out.did_paint);
            assert!(!out.did_cascade);
            motion_only_frames += 1;
        }
    }
    assert!(motion_only_frames >= 5);
    h.pump_until_settled(40);
}

#[test]
fn add_phase2_tail_runs_strictly_on_motion_only_fast_path() {
    let mut h = LifecycleHarness::build_with_size(
        WorkspaceLayout::Pane {
            pane: pane_spec_with("p-root", "test.red_block"),
        },
        LogicalSize::new(px(460.0), px(400.0)),
    );
    let root = PaneId::new_static("p-root");
    let new_pane = h
        .split(&root, SplitOrientation::Horizontal, SplitPlacement::After)
        .expect("split");

    let mut phase2_motion_only = 0usize;
    let mut saw_split_settled_while_fading = false;
    for _ in 0..160 {
        let out = h.tick_and_render(4.16);
        let snap = h.manager.lifecycle_state();
        let fading = snap
            .entering_panes
            .iter()
            .any(|(id, p)| id == &new_pane && *p == PaneEnterPhase::FadingIn);
        if fading && snap.active_splits.is_empty() {
            if saw_split_settled_while_fading {
                assert!(out.motion_only_update);
                assert!(!out.did_layout);
                assert!(!out.did_paint);
                phase2_motion_only += 1;
            }
            saw_split_settled_while_fading = true;
        } else if fading && out.motion_only_update {
            assert!(!out.did_layout);
            assert!(!out.did_paint);
            phase2_motion_only += 1;
        }
        if !h.manager.is_animating(h.headless.window(h.win).expect("win")) {
            break;
        }
    }
    assert!(
        phase2_motion_only >= 6,
        "expected >=6 motion-only frames during add phase 2 (got {phase2_motion_only})"
    );
}

#[test]
fn incremental_split_dom_and_local_boundary_preserve_unaffected_siblings() {
    let mut h = LifecycleHarness::build(six_pane_layout());
    let l2 = PaneId::new_static("p-l2");
    let r2 = PaneId::new_static("p-r2");
    let r3 = PaneId::new_static("p-r3");

    let left_inner_split = h.manager.stage().tree().parent_split_of(&l2).expect("l2 split").split_id;
    let right_inner_split = h.manager.stage().tree().parent_split_of(&r2).expect("r2 split").split_id;
    let left_sash_before = h
        .manager
        .stage()
        .sash_node(left_inner_split)
        .expect("left sash");
    let right_sash_before = h
        .manager
        .stage()
        .sash_node(right_inner_split)
        .expect("right sash");

    let r4 = h
        .split(&r3, SplitOrientation::Vertical, SplitPlacement::After)
        .expect("split r3");
    assert_eq!(
        h.manager.stage().sash_node(left_inner_split),
        Some(left_sash_before),
        "incremental split must never recreate unaffected sibling splits"
    );
    assert_eq!(
        h.manager.stage().sash_node(right_inner_split),
        Some(right_sash_before)
    );

    let _init = h.tick_and_render(16.0);
    let mut local_boundary_frames = 0usize;
    for _ in 0..10 {
        let out = h.tick_and_render(16.6);
        if out.did_layout {
            assert_eq!(
                out.layout_report.roots_computed, 1,
                "SplitFlexAnim inside local boundary must compute only 1 sub-root"
            );
            assert!(
                out.layout_report.nodes_snapped < 45,
                "local boundary must not re-snap all 6 panes (got {})",
                out.layout_report.nodes_snapped
            );
            local_boundary_frames += 1;
        }
    }
    assert!(local_boundary_frames >= 3);
    h.pump_until_settled(40);

    assert!(h.close(&r4));
    h.pump_until_settled(45);
    assert_eq!(
        h.manager.stage().sash_node(left_inner_split),
        Some(left_sash_before),
        "incremental collapse must never recreate unaffected sibling splits"
    );
    assert_eq!(
        h.manager.stage().sash_node(right_inner_split),
        Some(right_sash_before)
    );
}

#[test]
fn split_flex_pixel_deadband_suppresses_subpixel_churn_at_240hz() {
    let mut h = LifecycleHarness::build(two_pane_layout(0.5));
    let right = PaneId::new_static("p-right");
    let left = PaneId::new_static("p-left");
    assert!(h.close(&right));

    for _ in 0..10 {
        h.step_frame(16.0);
        if !h.manager.lifecycle_state().active_splits.is_empty() {
            break;
        }
    }
    assert!(!h.manager.lifecycle_state().active_splits.is_empty());

    let mut total_240hz_frames = 0usize;
    let mut layout_frames = 0usize;
    let mut skipped_frames = 0usize;
    for _ in 0..120 {
        let out = h.tick_and_render(4.16);
        total_240hz_frames += 1;
        if out.did_layout {
            layout_frames += 1;
        } else if out.idle {
            skipped_frames += 1;
        }
        if !h.manager.is_animating(h.headless.window(h.win).expect("win")) {
            break;
        }
    }

    let elapsed_ms = total_240hz_frames as f64 * 4.16;
    assert!(
        elapsed_ms <= 420.0,
        "pixel-settled cutoff must complete within 420ms (took {elapsed_ms:.1}ms)"
    );
    assert!(
        skipped_frames >= 10,
        "240Hz sub-half-pixel frames must be skipped by deadband (layout={layout_frames}, skipped={skipped_frames})"
    );
    assert!((h.pane_rect(&left).size.width.value() - 1200.0).abs() <= 1.0);
}

#[test]
fn concurrent_independent_and_nested_closes() {
    let mut h4 = LifecycleHarness::build(four_pane_grid_layout());
    let a = PaneId::new_static("p-a");
    let b = PaneId::new_static("p-b");
    let c = PaneId::new_static("p-c");
    let d = PaneId::new_static("p-d");
    assert!(h4.close(&b));
    h4.step_frame(16.6);
    h4.step_frame(16.6);
    assert!(h4.close(&d));
    assert_eq!(h4.manager.stage().pane_count(), 2);
    assert_eq!(h4.manager.lifecycle_state().closing_panes.len(), 2);
    h4.pump_until_settled(50);
    assert_eq!(h4.unmount_count(), 2);
    assert_eq!(h4.manager.stage().pane_ids(), vec![a.clone(), c.clone()]);
    assert!((h4.pane_rect(&a).size.height.value() - 800.0).abs() <= 1.5);
    assert!((h4.pane_rect(&c).size.height.value() - 800.0).abs() <= 1.5);

    let mut h_nested = LifecycleHarness::build(three_pane_nested_right_layout());
    let c_height_before = h_nested.pane_rect(&c).size.height.value();
    assert!(h_nested.close(&b));
    h_nested.step_frame(16.6);
    h_nested.step_frame(16.6);
    h_nested.step_frame(16.6);
    assert!(h_nested.close(&c));
    assert_eq!(h_nested.manager.stage().pane_count(), 1);
    assert!(!h_nested.close(&a));

    for _ in 0..10 {
        h_nested.step_frame(16.6);
        if let Some(c_node) = h_nested.manager.stage().closing_pane_container(&c) {
            let ch = h_nested
                .headless
                .window(h_nested.win)
                .expect("win")
                .node_geometry(c_node)
                .expect("geom")
                .world_rect
                .size
                .height
                .value();
            assert!(
                (ch - c_height_before).abs() <= 2.0,
                "closing pane C must not expand into already-closing sibling B before fading out"
            );
        }
    }
    h_nested.pump_until_settled(50);
    assert_eq!(h_nested.unmount_count(), 2);
    assert!((h_nested.pane_rect(&a).size.width.value() - 1200.0).abs() <= 1.0);
    assert!(h_nested.manager.stage().tree().split_ids().is_empty());

    let mut h_mid = LifecycleHarness::build(three_pane_nested_right_layout());
    assert!(h_mid.close(&b));
    for _ in 0..12 {
        h_mid.step_frame(16.6);
        if !h_mid.manager.lifecycle_state().active_splits.is_empty() {
            break;
        }
    }
    h_mid.step_frame(16.6);
    h_mid.step_frame(16.6);
    assert!(h_mid.close(&c));
    let _setup = h_mid.tick_and_render(0.0);
    let fast = h_mid.tick_and_render(16.6);
    assert!(fast.motion_only_update);
    assert!(!fast.did_layout);
    h_mid.pump_until_settled(50);
    assert_eq!(h_mid.unmount_count(), 2);
    assert!((h_mid.pane_rect(&a).size.width.value() - 1200.0).abs() <= 1.0);
}

#[test]
fn close_pane_mid_enter_phase1_and_phase2() {
    let mut h = LifecycleHarness::build(WorkspaceLayout::Pane {
        pane: pane_spec_with("p-root", "test.red_block"),
    });
    let root = PaneId::new_static("p-root");
    let p1 = h
        .split(&root, SplitOrientation::Horizontal, SplitPlacement::After)
        .expect("split 1");
    h.step_frame(16.6);
    h.step_frame(16.6);
    assert!(matches!(
        h.manager.lifecycle_state().entering_panes.as_slice(),
        [(id, PaneEnterPhase::WaitingForSpace { .. })] if id == &p1
    ));
    let w_at_close = h.pane_rect(&root).size.width.value();
    assert!(w_at_close < 1160.0);
    assert!(h.close(&p1));
    assert_eq!(h.manager.stage().pane_count(), 1);
    assert_eq!(h.manager.stage().closing_pane_container(&p1), None);
    let snap_retarget = h.manager.lifecycle_state();
    assert_eq!(snap_retarget.active_splits.len(), 1);
    assert_eq!(snap_retarget.active_splits[0].1, SplitAnimKind::Collapsing);
    h.pump_until_settled(45);
    assert!((h.pane_rect(&root).size.width.value() - 1200.0).abs() <= 1.0);

    let p2 = h
        .split(&root, SplitOrientation::Horizontal, SplitPlacement::After)
        .expect("split 2");
    let p2_node = h.manager.stage().pane_container(&p2).expect("p2 node");
    let mut mid_op = 0.0f32;
    for _ in 0..20 {
        h.step_frame(16.6);
        let snap = h.manager.lifecycle_state();
        if snap
            .entering_panes
            .iter()
            .any(|(id, p)| id == &p2 && *p == PaneEnterPhase::FadingIn)
        {
            let op = h
                .headless
                .window(h.win)
                .expect("win")
                .node_motion(p2_node)
                .opacity
                .unwrap_or(0.0);
            if (0.30..=0.85).contains(&op) {
                mid_op = op;
                break;
            }
        }
    }
    assert!((0.30..=0.85).contains(&mid_op));
    assert!(h.close(&p2));
    h.step_frame(16.6);
    let reversed_op = h
        .headless
        .window(h.win)
        .expect("win")
        .node_motion(p2_node)
        .opacity
        .unwrap_or(1.0);
    assert!(
        reversed_op <= mid_op + 0.02,
        "closing mid fade-in must reverse from current opacity ({mid_op}) without jumping to 1.0, got {reversed_op}"
    );
    h.pump_until_settled(50);
    assert!((h.pane_rect(&root).size.width.value() - 1200.0).abs() <= 1.0);
    assert!(h.manager.stage().tree().split_ids().is_empty());
}

#[test]
fn rapid_consecutive_splits_animate_concurrently() {
    let mut h = LifecycleHarness::build(WorkspaceLayout::Pane {
        pane: pane_spec_with("p-root", "test.red_block"),
    });
    let root = PaneId::new_static("p-root");
    let b = h
        .split(&root, SplitOrientation::Horizontal, SplitPlacement::After)
        .expect("split b");
    h.step_frame(16.6);
    h.step_frame(16.6);
    let c = h
        .split(&root, SplitOrientation::Vertical, SplitPlacement::After)
        .expect("split c");
    h.step_frame(16.6);
    let snap = h.manager.lifecycle_state();
    assert_eq!(snap.active_splits.len(), 2);
    assert_eq!(snap.entering_panes.len(), 2);

    h.pump_until_settled(50);
    assert_eq!(h.manager.stage().pane_count(), 3);
    assert!((h.pane_rect(&b).size.width.value() - 598.0).abs() <= 1.5);
    assert!((h.pane_rect(&root).size.width.value() - 598.0).abs() <= 1.5);
    assert!((h.pane_rect(&root).size.height.value() - 398.0).abs() <= 1.5);
    assert!((h.pane_rect(&c).size.height.value() - 398.0).abs() <= 1.5);
}

#[test]
fn maximized_pane_hides_split_and_close_buttons_and_restores_properly() {
    let mut h = LifecycleHarness::build(two_pane_layout(0.5));
    let left = PaneId::new_static("p-left");

    let check_buttons = |h: &LifecycleHarness, pane: &PaneId| -> (bool, bool, bool) {
        let (sr, sd, cl) = h.manager.stage().pane_action_buttons(pane).expect("btns");
        let w = h.headless.window(h.win).expect("win");
        (
            !w.layout_style(sr).expect("sr").is_display_none(),
            !w.layout_style(sd).expect("sd").is_display_none(),
            !w.layout_style(cl).expect("cl").is_display_none(),
        )
    };

    assert_eq!(check_buttons(&h, &left), (true, true, true));

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(h.manager.stage_mut().toggle_maximize(&left, window, reactive, &h.host));
    }
    h.step_frame(16.0);
    assert_eq!(check_buttons(&h, &left), (false, false, false));

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager.refresh_theme_or_locale(window, reactive, &h.host);
    }
    h.step_frame(16.0);
    assert_eq!(check_buttons(&h, &left), (false, false, false));

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(h.manager.stage_mut().toggle_maximize(&left, window, reactive, &h.host));
    }
    h.step_frame(16.0);
    assert_eq!(check_buttons(&h, &left), (true, true, true));

    let mut single = LifecycleHarness::build(WorkspaceLayout::Pane {
        pane: pane_spec_with("p-only", "test.red_block"),
    });
    let only = PaneId::new_static("p-only");
    assert_eq!(check_buttons(&single, &only), (true, true, false));
    {
        let (window, reactive) = single.headless.window_and_reactive_mut(single.win).expect("win");
        assert!(single.manager.stage_mut().toggle_maximize(&only, window, reactive, &single.host));
    }
    single.step_frame(16.0);
    assert_eq!(check_buttons(&single, &only), (false, false, false));
    {
        let (window, reactive) = single.headless.window_and_reactive_mut(single.win).expect("win");
        assert!(single.manager.stage_mut().toggle_maximize(&only, window, reactive, &single.host));
    }
    single.step_frame(16.0);
    assert_eq!(check_buttons(&single, &only), (true, true, false));
}

#[test]
fn global_preemption_theme_refresh_and_reduce_motion() {
    let mut h = LifecycleHarness::build(three_pane_nested_right_layout());
    let a = PaneId::new_static("p-a");
    let b = PaneId::new_static("p-b");
    let c = PaneId::new_static("p-c");

    assert!(h.close(&c));
    h.step_frame(16.6);
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager.refresh_theme_or_locale(window, reactive, &h.host);
    }
    h.step_frame(16.6);
    assert!(h.manager.lifecycle_state().is_animating);
    h.pump_until_settled(45);
    assert_eq!(h.unmount_count(), 1);
    assert_eq!(h.manager.stage().pane_ids(), vec![a.clone(), b.clone()]);

    let d = h
        .split(&b, SplitOrientation::Vertical, SplitPlacement::After)
        .expect("split d");
    h.step_frame(16.6);
    assert!(h.manager.lifecycle_state().is_animating);
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(h.manager.open_gallery(&a, window, reactive, &h.registry, &h.host));
    }
    assert!(!h.manager.lifecycle_state().is_animating);
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(h.manager.close_gallery(None, window, reactive, &h.registry, &h.host));
    }
    h.pump_until_settled(40);
    assert_ne!(
        h.headless
            .window(h.win)
            .expect("win")
            .parent(h.manager.stage().pane_container(&d).expect("d")),
        Some(h.manager.stage().hidden_park_node())
    );

    assert!(h.close(&d));
    h.step_frame(16.6);
    let _ws2 = {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager
            .add_workspace("Workspace 2", window, reactive, &h.registry, &h.host)
            .expect("add ws2")
    };
    assert!(!h.manager.lifecycle_state().is_animating);
    assert_eq!(h.manager.stage().pane_count(), 1);

    let mut rm = LifecycleHarness::build(two_pane_layout(0.5));
    {
        let (window, reactive) = rm.headless.window_and_reactive_mut(rm.win).expect("win");
        rm.host.theme.set_config(
            reactive,
            ThemeConfig {
                reduce_motion: true,
                ..ThemeConfig::default()
            },
        );
        window.set_reduce_motion(true);
    }
    let rm_left = PaneId::new_static("p-left");
    let rm_right = PaneId::new_static("p-right");
    let rm_added = rm
        .split(&rm_right, SplitOrientation::Vertical, SplitPlacement::After)
        .expect("rm split");
    assert!(!rm.manager.is_animating(rm.headless.window(rm.win).expect("win")));
    rm.step_frame(16.0);
    let r_added = rm.pane_rect(&rm_added);
    let r_right = rm.pane_rect(&rm_right);
    assert!(
        (r_added.size.height.value() - 398.0).abs() <= 1.5,
        "rm_added={r_added:?} rm_right={r_right:?}"
    );
    assert!(rm.close(&rm_right));
    assert!(!rm.manager.is_animating(rm.headless.window(rm.win).expect("win")));
    assert_eq!(rm.unmount_count(), 1);
    rm.step_frame(16.0);
    assert!((rm.pane_rect(&rm_added).size.height.value() - 800.0).abs() <= 1.5);
    assert_eq!(rm.manager.stage().pane_ids(), vec![rm_left, rm_added]);
}

#[derive(Clone, Debug)]
enum FuzzOp {
    Split {
        idx: usize,
        horiz: bool,
        before: bool,
    },
    Close {
        idx: usize,
    },
    Step {
        frames: u8,
    },
    ToggleMaxAndRestore {
        idx: usize,
    },
}

fn arb_fuzz_ops() -> impl Strategy<Value = Vec<FuzzOp>> {
    prop::collection::vec(
        prop_oneof![
            4 => (0usize..8, any::<bool>(), any::<bool>()).prop_map(|(idx, horiz, before)| FuzzOp::Split { idx, horiz, before }),
            4 => (0usize..8).prop_map(|idx| FuzzOp::Close { idx }),
            3 => (1u8..6).prop_map(|frames| FuzzOp::Step { frames }),
            1 => (0usize..8).prop_map(|idx| FuzzOp::ToggleMaxAndRestore { idx }),
        ],
        1..20,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn prop_concurrent_split_close_tick_preserves_tree_dom_and_partition_invariants(
        ops in arb_fuzz_ops()
    ) {
        let mut h = LifecycleHarness::build(WorkspaceLayout::Pane {
            pane: pane_spec_with("p-seed", "test.red_block"),
        });

        for op in ops {
            match op {
                FuzzOp::Split { idx, horiz, before } => {
                    let ids = h.manager.stage().pane_ids();
                    if ids.len() < 7 {
                        let target = ids[idx % ids.len()].clone();
                        let orient = if horiz { SplitOrientation::Horizontal } else { SplitOrientation::Vertical };
                        let place = if before { SplitPlacement::Before } else { SplitPlacement::After };
                        let _ = h.split(&target, orient, place);
                    }
                }
                FuzzOp::Close { idx } => {
                    let ids = h.manager.stage().pane_ids();
                    let target = ids[idx % ids.len()].clone();
                    let ok = h.close(&target);
                    if ids.len() <= 1 {
                        prop_assert!(!ok);
                    } else {
                        prop_assert!(ok);
                    }
                }
                FuzzOp::Step { frames } => {
                    for _ in 0..frames {
                        h.step_frame(16.6);
                    }
                }
                FuzzOp::ToggleMaxAndRestore { idx } => {
                    let ids = h.manager.stage().pane_ids();
                    let target = ids[idx % ids.len()].clone();
                    let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
                    let _ = h.manager.stage_mut().toggle_maximize(&target, window, reactive, &h.host);
                    let _ = h.manager.stage_mut().toggle_maximize(&target, window, reactive, &h.host);
                }
            }

            let logical_ids = h.manager.stage().pane_ids();
            prop_assert!(!logical_ids.is_empty());
            prop_assert_eq!(logical_ids.len(), h.manager.stage().pane_count());
            let snap_layout = h.manager.stage().snapshot_layout();
            let (round_trip, _) = SplitTree::from_layout(&snap_layout);
            prop_assert_eq!(round_trip.pane_ids(), logical_ids);
        }

        h.pump_until_settled(80);
        let win = h.headless.window(h.win).expect("win");
        prop_assert!(!h.manager.is_animating(win));
        let life = h.manager.lifecycle_state();
        prop_assert!(life.entering_panes.is_empty());
        prop_assert!(life.closing_panes.is_empty());
        prop_assert!(life.active_splits.is_empty());

        let ids = h.manager.stage().pane_ids();
        prop_assert_eq!(h.manager.stage().tree().pane_ids(), ids.clone());
        let hidden_park = h.manager.stage().hidden_park_node();
        for pid in &ids {
            let node = h.manager.stage().pane_container(pid).expect("container");
            prop_assert_ne!(win.parent(node), Some(hidden_park));
            prop_assert!(win.node_motion(node).is_effective_identity());
            prop_assert_eq!(
                win.visual_style(node).expect("vis").backdrop_blur.0,
                PANEL_BACKDROP_BLUR_PX
            );
        }

        let expected = h.manager.stage().tree().compute_pane_rects(
            LogicalRect::new(px(0.0), px(0.0), px(1200.0), px(800.0)),
            SASH_THICKNESS_PX,
        );
        for sid in h.manager.stage().tree().split_ids() {
            prop_assert!(h.manager.stage().sash_node(sid).is_some());
        }
        let mut total_area = 0.0f32;
        for pid in &ids {
            let r = h.pane_rect(pid);
            let exp = expected.get(pid).copied().expect("exp");
            prop_assert!(r.size.width.value() > 10.0 && r.size.height.value() > 10.0);
            if exp.size.width.value() >= 200.0 && exp.size.height.value() >= 120.0 {
                total_area += r.size.width.value() * r.size.height.value();
            }
        }
        if ids.len() == 1 {
            prop_assert!((total_area - 1200.0 * 800.0).abs() <= 2.0);
        }
    }
}
