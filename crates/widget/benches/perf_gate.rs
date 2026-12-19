use std::{
    any::Any,
    hint::black_box,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use i18n::{locale::Locale, translate::Translate};
use market_model::{
    instrument::{InstrumentSelection, ListingKey},
    venue::{CapabilityId, VenueId, VenueRoute},
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, icon::IconName, surface::CanvasRoot},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    perf::PerfSuite,
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    theme::{ThemeConfig, ThemeSignal},
};
use widget::{
    contract::{DetachMode, DetachProbe, DetachedItem, Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    follow::{FollowMissingTabPolicy, FollowOutcome},
    identity::{SplitId, WidgetId},
    instrument_tabs::{
        DefaultTabConfig, InstrumentTabBehavior, InstrumentTabEntry, InstrumentTabSlot,
        InstrumentTabs, InstrumentTabsConfig, InstrumentTabsOptions, InstrumentTabsWarm,
    },
    pane::{
        sash_resize::{SashDragSession, SashSnapStop},
        workspace::{SASH_THICKNESS_PX, StageEnv, WorkspaceManager},
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, TabId,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WidgetConfigSchemaVersion,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::WidgetHost,
    tab_strip::{PaneTabItem, PaneTabStrip, PaneTabStripConfig},
    warm_cache::WorkspaceWarmCache,
};

fn make_selection(idx: usize) -> InstrumentSelection {
    let sym = format_smolstr!("SYM{idx}USDT");
    InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, "usd-m-perp"),
        sym,
    ))
}

struct MergeProbeCounter(AtomicUsize);

struct HeavyStripWidget {
    strip: PaneTabStrip,
    items: Vec<PaneTabItem>,
    config: PaneTabStripConfig,
}

impl HeavyStripWidget {
    fn sync_items(&mut self, ctx: &mut WidgetContext<'_>) {
        self.strip
            .sync(&mut ctx.ui, &self.items, &self.config, false);
    }

    fn strip(&self) -> &PaneTabStrip {
        &self.strip
    }

    fn set_active(&mut self, idx: usize, ctx: &mut WidgetContext<'_>) {
        for (i, item) in self.items.iter_mut().enumerate() {
            item.active = i == idx;
        }
        self.sync_items(ctx);
    }

    fn reorder_item(&mut self, from: usize, to: usize, ctx: &mut WidgetContext<'_>) {
        if from < self.items.len() && to < self.items.len() && from != to {
            let item = self.items.remove(from);
            self.items.insert(to, item);
            self.sync_items(ctx);
        }
    }

    fn push_item(&mut self, id: TabId, label: SmolStr, ctx: &mut WidgetContext<'_>) {
        self.items.push(PaneTabItem {
            id,
            label,
            leading_icon: None,
            accented: false,
            show_dot: false,
            active: false,
            closable: true,
            inline_action: None,
        });
        self.sync_items(ctx);
    }

    fn pop_item(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.items.len() > 1 {
            self.items.pop();
            self.sync_items(ctx);
        }
    }
}

impl Widget for HeavyStripWidget {
    type Config = ();
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("perf.strip_widget"),
        "widget.names.watchlist",
        WidgetCategory::Market,
        IconName::Eye,
        WidgetConfigSchemaVersion::V1,
    );

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut items = Vec::with_capacity(16);
        for i in 0..8 {
            items.push(PaneTabItem {
                id: TabId::new(format_smolstr!("wl-tab-{i}")),
                label: format_smolstr!("List {i}"),
                leading_icon: None,
                accented: false,
                show_dot: false,
                active: i == 0,
                closable: true,
                inline_action: None,
            });
        }
        let config = PaneTabStripConfig {
            show_add_button: true,
            add_button_disabled: false,
            add_button_tooltip: SmolStr::new_static("Add"),
            allow_reorder: true,
            allow_detach: true,
            allow_single_detach: true,
        };
        let mut strip = PaneTabStrip::mount(
            &mut ctx.ui,
            init.header_slot,
            ctx.pane_id.clone(),
            std::rc::Rc::clone(&ctx.detach_sink),
            config.clone(),
        );
        strip.sync(&mut ctx.ui, &items, &config, false);
        for _ in 0..80 {
            ctx.ui.mount_box(
                init.body_slot,
                LayoutStyle::default().size(px(8.0), px(4.0)),
                VisualStyle::default(),
            );
        }
        Self {
            strip,
            items,
            config,
        }
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let events = self.strip.drain_events();
        for ev in events {
            match ev {
                widget::tab_strip::TabStripEvent::Click(id) => {
                    if let Some(pos) = self.items.iter().position(|t| t.id == id) {
                        self.set_active(pos, ctx);
                    }
                }
                widget::tab_strip::TabStripEvent::Reorder {
                    from_index,
                    to_index,
                    ..
                } => {
                    self.reorder_item(from_index, to_index, ctx);
                }
                _ => {}
            }
        }
    }

    fn config(&self) -> Self::Config {}

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.strip.unmount(ctx.ui.window);
    }
}

struct PerfInstrumentBody;

impl InstrumentTabBehavior for PerfInstrumentBody {
    type TabConfig = DefaultTabConfig;
    type TabWarm = ();

    fn activate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }
}

struct PerfInstrumentWidget {
    tabs: InstrumentTabs<DefaultTabConfig, ()>,
    body: PerfInstrumentBody,
    merge_checks: Option<Arc<MergeProbeCounter>>,
}

impl PerfInstrumentWidget {
    const CAPABILITY: InstrumentCapabilitySpec =
        InstrumentCapabilitySpec::new(CapabilityId::Candlesticks);

    fn tabs(&self) -> &InstrumentTabs<DefaultTabConfig, ()> {
        &self.tabs
    }

    fn strip(&self) -> &PaneTabStrip {
        self.tabs.strip()
    }

    fn close_tab(&mut self, id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        self.tabs.close_tab(id, &mut self.body, ctx)
    }

    fn activate_tab(&mut self, id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        self.tabs.activate_tab_by_id(id, &mut self.body, ctx)
    }
}

impl Widget for PerfInstrumentWidget {
    type Config = InstrumentTabsConfig<DefaultTabConfig>;
    type Warm = InstrumentTabsWarm<()>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("perf.instrument"),
        "widget.names.candlestick",
        WidgetCategory::Market,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(Self::CAPABILITY));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        for _ in 0..80 {
            ctx.ui.mount_box(
                init.body_slot,
                LayoutStyle::default().size(px(8.0), px(4.0)),
                VisualStyle::default(),
            );
        }
        let mut body = PerfInstrumentBody;
        let tabs = InstrumentTabs::mount(
            init.header_slot,
            init.config,
            init.warm,
            InstrumentTabsOptions {
                widget_id: Self::DESCRIPTOR.id,
                capability: Self::CAPABILITY,
                allow_duplicate_instruments: true,
            },
            &mut body,
            ctx,
        );
        Self {
            tabs,
            body,
            merge_checks: ctx.host.service::<MergeProbeCounter>(),
        }
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.poll_async(&mut self.body, ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.on_theme_or_locale(&mut self.body, ctx);
    }

    fn active_selection(&self) -> Option<InstrumentSelection> {
        self.tabs.active_selection()
    }

    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        self.tabs
            .on_follow_instrument(selection, &mut self.body, ctx)
    }

    fn peek_detach(&self, token: &str) -> Option<DetachProbe> {
        self.tabs.peek_detach(token)
    }

    fn can_accept_merge(&self, probe: &DetachProbe, ctx: &WidgetContext<'_>) -> bool {
        if let Some(c) = &self.merge_checks {
            c.0.fetch_add(1, Ordering::SeqCst);
        }
        self.tabs.can_accept_merge(probe, &self.body, ctx)
    }

    fn detach_item(
        &mut self,
        token: &str,
        mode: DetachMode,
        ctx: &mut WidgetContext<'_>,
    ) -> Option<DetachedItem> {
        self.tabs.detach_item(token, mode, &mut self.body, ctx)
    }

    fn accept_merge(
        &mut self,
        payload: Box<dyn Any>,
        drop_pos: LogicalPoint,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        self.tabs
            .accept_merge(payload, drop_pos, &mut self.body, ctx)
    }

    fn config(&self) -> Self::Config {
        self.tabs.config()
    }

    fn dehydrate(&mut self, ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        self.tabs.dehydrate(&mut self.body, ctx)
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.unmount(&mut self.body, ctx);
    }
}

fn instrument_pane_spec(id: &'static str, selections: &[usize], active_tab: usize) -> PaneSpec {
    let tabs = selections
        .iter()
        .map(|&i| InstrumentTabEntry {
            id: TabId::new(format_smolstr!("inst-{id}-{i}")),
            selection: Some(make_selection(i)),
            pinned: true,
            config: DefaultTabConfig,
        })
        .collect();
    let cfg = InstrumentTabsConfig { tabs, active_tab };
    PaneSpec {
        id: PaneId::new_static(id),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("perf.instrument"),
            config: Some(VersionedWidgetConfig::encode(&cfg).expect("encode")),
        },
        follow_group: None,
    }
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Widget Engine Perf Gate",
            LogicalSize::new(px(1440.0), px(820.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = ThemeSignal::new(headless.reactive_mut(), ThemeConfig::default());
    let store = i18n_locales::catalog::embedded();
    let host = WidgetHost::new(
        headless.reactive_mut(),
        rt.handle().clone(),
        Dispatcher::new(),
        theme,
        Translate::new(store, Locale::En),
    );
    let merge_checks = Arc::new(MergeProbeCounter(AtomicUsize::new(0)));
    host.services.insert(Arc::clone(&merge_checks));

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<HeavyStripWidget>()
        .expect("reg strip");
    registry
        .register_widget::<PerfInstrumentWidget>()
        .expect("reg inst");

    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };

    let p_strip = PaneId::new_static("p-strip");
    let p_inst_a = PaneId::new_static("p-inst-a");
    let p_inst_b = PaneId::new_static("p-inst-b");
    let ws_id = WorkspaceId::new_static("ws-perf");
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Perf"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Vertical,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: p_strip.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("perf.strip_widget"),
                            config: None,
                        },
                        follow_group: None,
                    },
                }),
                tail: Box::new(WorkspaceLayout::Split {
                    orientation: SplitOrientation::Horizontal,
                    ratio: SplitRatio::HALF,
                    head: Box::new(WorkspaceLayout::Pane {
                        pane: instrument_pane_spec("p-inst-a", &[0, 1, 2], 0),
                    }),
                    tail: Box::new(WorkspaceLayout::Pane {
                        pane: instrument_pane_spec("p-inst-b", &[10, 11], 0),
                    }),
                }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let mut manager = {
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

    let tick_and_step = |headless: &mut HeadlessApp, manager: &mut WorkspaceManager, dt: f64| {
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager.tick_pending(window, reactive, &registry, &host);
        }
        headless.step_window(win, dt).expect("step")
    };

    let pump_idle = |headless: &mut HeadlessApp, manager: &mut WorkspaceManager| {
        for _ in 0..45 {
            let out = tick_and_step(headless, manager, 16.6);
            if out.idle && !manager.is_animating(headless.window(win).expect("win")) {
                break;
            }
        }
    };

    pump_idle(&mut headless, &mut manager);

    let backend_name = headless
        .window(win)
        .expect("win")
        .last_render_stats()
        .backend_name;
    let mut suite = PerfSuite::new(backend_name);

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager
            .stage_mut()
            .with_pane_widget(&p_strip, window, reactive, &host, |any, ctx| {
                let w = any.downcast_mut::<HeavyStripWidget>().expect("w");
                for i in 8..16 {
                    w.push_item(
                        TabId::new(format_smolstr!("wl-tab-{i}")),
                        format_smolstr!("List {i}"),
                        ctx,
                    );
                }
            });
    }
    pump_idle(&mut headless, &mut manager);

    suite.measure_batched_us("tab_strip_noop_sync_16_tabs_us", 10, 101, 10.0, || {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager
            .stage_mut()
            .with_pane_widget(&p_strip, window, reactive, &host, |any, ctx| {
                any.downcast_mut::<HeavyStripWidget>()
                    .expect("w")
                    .sync_items(ctx);
            });
        black_box(window.live_node_count());
    });

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager
            .stage_mut()
            .with_pane_widget(&p_strip, window, reactive, &host, |any, ctx| {
                let w = any.downcast_mut::<HeavyStripWidget>().expect("w");
                for _ in 0..8 {
                    w.pop_item(ctx);
                }
            });
    }
    pump_idle(&mut headless, &mut manager);

    let mut sw_i = 0usize;
    suite.measure_us("tab_strip_active_switch_frame_us", 5, 31, 1500.0, || {
        sw_i = (sw_i + 1) % 8;
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager
                .stage_mut()
                .with_pane_widget(&p_strip, window, reactive, &host, |any, ctx| {
                    any.downcast_mut::<HeavyStripWidget>()
                        .expect("w")
                        .set_active(sw_i, ctx);
                });
        }
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        black_box(out.did_paint);
    });
    pump_idle(&mut headless, &mut manager);

    let (pill0_pt, reorder_targets) = {
        let strip = manager
            .stage()
            .pane_widget_ref::<HeavyStripWidget>(&p_strip)
            .expect("w")
            .strip();
        let w = headless.window(win).expect("win");
        let r0 = w
            .node_geometry(strip.tab_node_at(0).expect("p0"))
            .expect("r0")
            .world_rect;
        let targets: Vec<LogicalPoint> = (1..7)
            .map(|i| {
                let r = w
                    .node_geometry(strip.tab_node_at(i).expect("pi"))
                    .expect("ri")
                    .world_rect;
                LogicalPoint::new(
                    px(r.origin.x.value() + r.size.width.value() - 2.0),
                    r0.center().y,
                )
            })
            .collect();
        (
            LogicalPoint::new(px(r0.origin.x.value() + 14.0), r0.center().y),
            targets,
        )
    };
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: pill0_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let start_reorder_pt = reorder_targets[0];
    headless.inject_input(
        win,
        InputKind::PointerMove {
            position: start_reorder_pt,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = tick_and_step(&mut headless, &mut manager, 16.6);
    let _ = tick_and_step(&mut headless, &mut manager, 16.6);
    let mut rh_step = 0usize;
    suite.measure_us("tab_strip_reorder_hover_frame_us", 5, 31, 1000.0, || {
        rh_step += 1;
        let pos = reorder_targets[rh_step % reorder_targets.len()];
        headless.inject_input(
            win,
            InputKind::PointerMove {
                position: pos,
                modifiers: Modifiers::empty(),
            },
        );
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        black_box(out.motion_only_update);
    });
    headless.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::Escape,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
    );
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: pill0_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    pump_idle(&mut headless, &mut manager);

    let (tab_a0_pt, rect_a, rect_b) = {
        let w = headless.window(win).expect("win");
        let strip = manager
            .stage()
            .pane_widget_ref::<PerfInstrumentWidget>(&p_inst_a)
            .expect("a")
            .strip();
        let t0 = w
            .node_geometry(strip.tab_node_at(0).expect("t0"))
            .expect("t0")
            .world_rect;
        let ra = w
            .node_geometry(manager.stage().pane_container(&p_inst_a).expect("a"))
            .expect("ra")
            .world_rect;
        let rb = w
            .node_geometry(manager.stage().pane_container(&p_inst_b).expect("b"))
            .expect("rb")
            .world_rect;
        (
            LogicalPoint::new(px(t0.origin.x.value() + 18.0), t0.center().y),
            ra,
            rb,
        )
    };
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: tab_a0_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    headless.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(tab_a0_pt.x.value()), px(tab_a0_pt.y.value() + 55.0)),
            modifiers: Modifiers::empty(),
        },
    );
    pump_idle(&mut headless, &mut manager);
    let sweep_points = [
        LogicalPoint::new(px(rect_a.origin.x.value() + 24.0), rect_a.center().y),
        LogicalPoint::new(
            px(rect_a.origin.x.value() + rect_a.size.width.value() - 24.0),
            rect_a.center().y,
        ),
        LogicalPoint::new(rect_a.center().x, px(rect_a.origin.y.value() + 44.0)),
        LogicalPoint::new(
            rect_a.center().x,
            px(rect_a.origin.y.value() + rect_a.size.height.value() - 24.0),
        ),
        rect_b.center(),
        LogicalPoint::new(
            px(rect_b.origin.x.value() + 60.0),
            px(rect_b.origin.y.value() + 14.0),
        ),
    ];
    let mut sweep_idx = 0usize;
    suite.measure_us("detach_drag_sweep_frame_us", 5, 31, 1500.0, || {
        sweep_idx = (sweep_idx + 1) % sweep_points.len();
        let pt = sweep_points[sweep_idx];
        headless.inject_input(
            win,
            InputKind::PointerMove {
                position: pt,
                modifiers: Modifiers::empty(),
            },
        );
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        black_box(out.motion_only_update);
    });
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        let _ = manager
            .stage_mut()
            .cancel_pane_drag(window, reactive, &host);
    }
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: tab_a0_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    pump_idle(&mut headless, &mut manager);

    {
        let b_ids = manager
            .stage()
            .pane_widget_ref::<PerfInstrumentWidget>(&p_inst_b)
            .expect("b")
            .tabs()
            .tab_ids();
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager
            .stage_mut()
            .with_pane_widget(&p_inst_b, window, reactive, &host, |any, ctx| {
                let w = any.downcast_mut::<PerfInstrumentWidget>().expect("b");
                for id in &b_ids {
                    let _ = w.activate_tab(id, ctx);
                }
            });
        let mut temp_warm = WorkspaceWarmCache::default();
        let single_cfg = InstrumentTabsConfig::<DefaultTabConfig>::single(make_selection(50));
        assert!(manager.stage_mut().set_pane_content(
            &p_inst_a,
            PaneContentSpec::Widget {
                widget_id: SmolStr::new_static("perf.instrument"),
                config: Some(VersionedWidgetConfig::encode(&single_cfg).expect("enc")),
            },
            &mut StageEnv::new(window, reactive, &registry, &host),
            &mut temp_warm,
        ));
    }
    pump_idle(&mut headless, &mut manager);

    let pane_b_center = headless
        .window(win)
        .expect("win")
        .node_geometry(manager.stage().pane_container(&p_inst_b).expect("b"))
        .expect("rb")
        .world_rect
        .center();
    let merge_rounds = if cfg!(debug_assertions) { 3 } else { 11 };
    suite.measure_probe_us("cross_pane_merge_commit_frame_us", 5000.0, || {
        let mut samples: Vec<Duration> = Vec::with_capacity(merge_rounds);
        for round in 0..merge_rounds {
            let sole_id = manager
                .stage()
                .pane_widget_ref::<PerfInstrumentWidget>(&p_inst_a)
                .expect("a")
                .tabs()
                .tab_ids()[0]
                .clone();
            let t0 = Instant::now();
            let ok = {
                let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
                manager.detach_and_merge(
                    &p_inst_a,
                    sole_id.as_str(),
                    &p_inst_b,
                    pane_b_center,
                    &mut StageEnv::new(window, reactive, &registry, &host),
                )
            };
            assert!(ok);
            let _ = tick_and_step(&mut headless, &mut manager, 16.6);
            let elapsed = t0.elapsed();
            if round >= 1 {
                samples.push(elapsed);
            }
            pump_idle(&mut headless, &mut manager);
            {
                let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
                manager.stage_mut().with_pane_widget(
                    &p_inst_b,
                    window,
                    reactive,
                    &host,
                    |any, ctx| {
                        let w = any.downcast_mut::<PerfInstrumentWidget>().expect("b");
                        let _ = w.close_tab(&sole_id, ctx);
                    },
                );
                let mut temp_warm = WorkspaceWarmCache::default();
                let single_cfg =
                    InstrumentTabsConfig::<DefaultTabConfig>::single(make_selection(50));
                let _ = manager.stage_mut().set_pane_content(
                    &p_inst_a,
                    PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("perf.instrument"),
                        config: Some(VersionedWidgetConfig::encode(&single_cfg).expect("enc")),
                    },
                    &mut StageEnv::new(window, reactive, &registry, &host),
                    &mut temp_warm,
                );
            }
            pump_idle(&mut headless, &mut manager);
        }
        samples.sort();
        samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
    });

    let mut snap_session = SashDragSession::new(
        SplitId::next(),
        SplitOrientation::Horizontal,
        SplitRatio::HALF,
        LogicalPoint::new(px(720.0), px(400.0)),
        LogicalSize::new(px(1440.0), px(820.0)),
        (200.0, 200.0),
        true,
    );
    let snap_sweep_x: [f32; 8] = [288.0, 360.0, 480.0, 720.0, 960.0, 1080.0, 1152.0, 728.0];
    suite.measure_batched_us("sash_snap_solve_1000_iters_us", 10, 101, 15.0, || {
        let mut acc = 0u32;
        for iter in 0..1000usize {
            let x = snap_sweep_x[iter & 7];
            let outcome = snap_session.solve(LogicalPoint::new(px(x), px(400.0)), true);
            acc = acc.wrapping_add(u32::from(outcome.ratio.bps()));
        }
        black_box(acc);
    });

    pump_idle(&mut headless, &mut manager);
    let h_split = manager.stage().tree().split_ids()[1];
    let h_sash = manager.stage().sash_node(h_split).expect("h sash");
    let (h_sash_center, h_extent) = {
        let w = headless.window(win).expect("win");
        let sr = w.node_geometry(h_sash).expect("sash geom").world_rect;
        let container = w.parent(h_sash).expect("container");
        let cr = w
            .node_geometry(container)
            .expect("container geom")
            .world_rect;
        (sr.center(), cr.size.width.value() - SASH_THICKNESS_PX)
    };
    let h_orig = manager.stage().tree().ratio(h_split).expect("ratio");
    let sweep_positions: Vec<LogicalPoint> = SashSnapStop::ALL
        .iter()
        .map(|stop| {
            let dx = (stop.ratio().get() - h_orig.get()) * h_extent;
            LogicalPoint::new(px(h_sash_center.x.value() + dx), h_sash_center.y)
        })
        .collect();
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: h_sash_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    pump_idle(&mut headless, &mut manager);
    let mut stop_idx = 0usize;
    suite.measure_us("sash_drag_resize_sweep_frame_us", 5, 31, 1500.0, || {
        stop_idx = (stop_idx + 1) % sweep_positions.len();
        headless.inject_input(
            win,
            InputKind::PointerMove {
                position: sweep_positions[stop_idx],
                modifiers: Modifiers::SHIFT,
            },
        );
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        black_box(out.did_paint);
    });
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: h_sash_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    pump_idle(&mut headless, &mut manager);

    suite.finish();
}
