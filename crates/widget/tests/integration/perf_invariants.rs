use std::{
    any::Any,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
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
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    theme::{ThemeConfig, ThemeSignal},
    tree::NodeId,
};
use widget::{
    contract::{DetachMode, DetachProbe, DetachedItem, Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    follow::{FollowMissingTabPolicy, FollowOutcome},
    identity::WidgetId,
    instrument_tabs::{
        DefaultTabConfig, InstrumentTabBehavior, InstrumentTabEntry, InstrumentTabSlot,
        InstrumentTabs, InstrumentTabsConfig, InstrumentTabsOptions, InstrumentTabsWarm,
    },
    pane::{
        sash_resize::{OverlayPhase, PCT_LABELS, SashSnapStop},
        tree::DockZone,
        workspace::{StageEnv, WorkspaceManager},
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, TabId,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WidgetConfigSchemaVersion,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::WidgetHost,
    status::{WidgetStatusState, WidgetSurface},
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

    fn rename_item(&mut self, idx: usize, label: SmolStr, ctx: &mut WidgetContext<'_>) {
        if let Some(item) = self.items.get_mut(idx) {
            item.label = label;
            self.sync_items(ctx);
        }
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

    fn add_tab(
        &mut self,
        selection: Option<InstrumentSelection>,
        ctx: &mut WidgetContext<'_>,
    ) -> TabId {
        self.tabs
            .add_tab(selection, true, true, &mut self.body, ctx)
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

#[test]
fn widget_engine_structural_perf_invariants() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Widget Engine Invariants",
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

    let nodes_before_noop = headless.window(win).expect("win").live_node_count();
    let rebuilds_before_noop = headless.batch_rebuilds(win);
    let mut tab_strip_noop_sync_zero_layout_zero_paint = 0u64;
    for _ in 0..5 {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager
            .stage_mut()
            .with_pane_widget(&p_strip, window, reactive, &host, |any, ctx| {
                any.downcast_mut::<HeavyStripWidget>()
                    .expect("w")
                    .sync_items(ctx);
            });
    }
    let out_after_noop = tick_and_step(&mut headless, &mut manager, 16.6);
    if out_after_noop.did_layout || out_after_noop.did_paint {
        tab_strip_noop_sync_zero_layout_zero_paint += 1;
    }
    tab_strip_noop_sync_zero_layout_zero_paint += headless
        .window(win)
        .expect("win")
        .live_node_count()
        .abs_diff(nodes_before_noop) as u64;
    tab_strip_noop_sync_zero_layout_zero_paint += headless
        .batch_rebuilds(win)
        .saturating_sub(rebuilds_before_noop);
    assert_eq!(
        tab_strip_noop_sync_zero_layout_zero_paint, 0,
        "tab_strip_noop_sync_zero_layout_zero_paint"
    );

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

    let nodes_before_switch = headless.window(win).expect("win").live_node_count();
    let mut tab_strip_active_switch_zero_node_churn = 0u64;
    let mut tab_strip_active_switch_paint_only_zero_layout = 0u64;
    for step in 0..40usize {
        let target = (step + 1) % 8;
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager
                .stage_mut()
                .with_pane_widget(&p_strip, window, reactive, &host, |any, ctx| {
                    any.downcast_mut::<HeavyStripWidget>()
                        .expect("w")
                        .set_active(target, ctx);
                });
        }
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        if out.did_layout {
            tab_strip_active_switch_paint_only_zero_layout += 1;
        }
        tab_strip_active_switch_zero_node_churn = tab_strip_active_switch_zero_node_churn.max(
            headless
                .window(win)
                .expect("win")
                .live_node_count()
                .abs_diff(nodes_before_switch) as u64,
        );
    }
    assert_eq!(
        tab_strip_active_switch_zero_node_churn, 0,
        "tab_strip_active_switch_zero_node_churn"
    );
    assert_eq!(
        tab_strip_active_switch_paint_only_zero_layout, 0,
        "tab_strip_active_switch_paint_only_zero_layout"
    );

    pump_idle(&mut headless, &mut manager);
    let nodes_before_rename = headless.window(win).expect("win").live_node_count();
    let pill0_before = manager
        .stage()
        .pane_widget_ref::<HeavyStripWidget>(&p_strip)
        .expect("w")
        .strip()
        .tab_node_at(0)
        .expect("p0");
    let mut tab_strip_rename_in_place_zero_node_churn = 0u64;
    for i in 0..10 {
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager
                .stage_mut()
                .with_pane_widget(&p_strip, window, reactive, &host, |any, ctx| {
                    any.downcast_mut::<HeavyStripWidget>()
                        .expect("w")
                        .rename_item(0, format_smolstr!("Renamed {i}"), ctx);
                });
        }
        let _ = tick_and_step(&mut headless, &mut manager, 16.6);
        tab_strip_rename_in_place_zero_node_churn = tab_strip_rename_in_place_zero_node_churn.max(
            headless
                .window(win)
                .expect("win")
                .live_node_count()
                .abs_diff(nodes_before_rename) as u64,
        );
    }
    let pill0_after = manager
        .stage()
        .pane_widget_ref::<HeavyStripWidget>(&p_strip)
        .expect("w")
        .strip()
        .tab_node_at(0)
        .expect("p0");
    if pill0_after != pill0_before {
        tab_strip_rename_in_place_zero_node_churn += 1;
    }
    assert_eq!(
        tab_strip_rename_in_place_zero_node_churn, 0,
        "tab_strip_rename_in_place_zero_node_churn"
    );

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
    let rebuilds_before_reorder_hover = headless.batch_rebuilds(win);
    let mut tab_strip_reorder_hover_motion_only = 0u64;
    for rh_step in 1..=24 {
        let pos = reorder_targets[rh_step % reorder_targets.len()];
        headless.inject_input(
            win,
            InputKind::PointerMove {
                position: pos,
                modifiers: Modifiers::empty(),
            },
        );
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        if !out.motion_only_update || out.did_layout || out.did_paint {
            tab_strip_reorder_hover_motion_only += 1;
        }
    }
    tab_strip_reorder_hover_motion_only += headless
        .batch_rebuilds(win)
        .saturating_sub(rebuilds_before_reorder_hover);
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
    assert_eq!(
        tab_strip_reorder_hover_motion_only, 0,
        "tab_strip_reorder_hover_motion_only"
    );

    let nodes_before_reorder = headless.window(win).expect("win").live_node_count();
    let initial_pill_set: Vec<NodeId> = {
        let strip = manager
            .stage()
            .pane_widget_ref::<HeavyStripWidget>(&p_strip)
            .expect("w")
            .strip();
        let mut v = headless
            .window(win)
            .expect("win")
            .children(strip.tabs_row());
        v.sort_by_key(|n| n.index());
        v
    };
    let mut tab_strip_reorder_commit_zero_node_churn = 0u64;
    for step in 0..20usize {
        let from = step % 8;
        let to = (step + 3) % 8;
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager
                .stage_mut()
                .with_pane_widget(&p_strip, window, reactive, &host, |any, ctx| {
                    any.downcast_mut::<HeavyStripWidget>()
                        .expect("w")
                        .reorder_item(from, to, ctx);
                });
        }
        let _ = tick_and_step(&mut headless, &mut manager, 16.6);
        tab_strip_reorder_commit_zero_node_churn = tab_strip_reorder_commit_zero_node_churn.max(
            headless
                .window(win)
                .expect("win")
                .live_node_count()
                .abs_diff(nodes_before_reorder) as u64,
        );
    }
    let after_pill_set: Vec<NodeId> = {
        let strip = manager
            .stage()
            .pane_widget_ref::<HeavyStripWidget>(&p_strip)
            .expect("w")
            .strip();
        let mut v = headless
            .window(win)
            .expect("win")
            .children(strip.tabs_row());
        v.sort_by_key(|n| n.index());
        v
    };
    if after_pill_set != initial_pill_set {
        tab_strip_reorder_commit_zero_node_churn += 1;
    }
    assert_eq!(
        tab_strip_reorder_commit_zero_node_churn, 0,
        "tab_strip_reorder_commit_zero_node_churn"
    );

    pump_idle(&mut headless, &mut manager);
    let nodes_before_add_rem = headless.window(win).expect("win").live_node_count();
    for round in 0..3 {
        for i in 0..8 {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager
                .stage_mut()
                .with_pane_widget(&p_strip, window, reactive, &host, |any, ctx| {
                    any.downcast_mut::<HeavyStripWidget>()
                        .expect("w")
                        .push_item(
                            TabId::new(format_smolstr!("tmp-{round}-{i}")),
                            format_smolstr!("Tmp {i}"),
                            ctx,
                        );
                });
        }
        let _ = tick_and_step(&mut headless, &mut manager, 16.6);
        for _ in 0..8 {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager
                .stage_mut()
                .with_pane_widget(&p_strip, window, reactive, &host, |any, ctx| {
                    any.downcast_mut::<HeavyStripWidget>()
                        .expect("w")
                        .pop_item(ctx);
                });
        }
        let _ = tick_and_step(&mut headless, &mut manager, 16.6);
    }
    let tab_strip_add_remove_zero_node_leak = headless
        .window(win)
        .expect("win")
        .live_node_count()
        .abs_diff(nodes_before_add_rem) as u64;
    assert_eq!(
        tab_strip_add_remove_zero_node_leak, 0,
        "tab_strip_add_remove_zero_node_leak"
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
    merge_checks.0.store(0, Ordering::SeqCst);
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
    let checks_after_activation = merge_checks.0.load(Ordering::SeqCst);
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
    let mut detach_drag_sweep_motion_only_zero_layout_zero_paint = 0u64;
    for sweep_idx in 1..=24 {
        let pt = sweep_points[sweep_idx % sweep_points.len()];
        headless.inject_input(
            win,
            InputKind::PointerMove {
                position: pt,
                modifiers: Modifiers::empty(),
            },
        );
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        if out.did_layout || out.did_paint || (!out.idle && !out.motion_only_update) {
            detach_drag_sweep_motion_only_zero_layout_zero_paint += 1;
        }
    }
    let checks_after_sweep = merge_checks.0.load(Ordering::SeqCst);
    detach_drag_sweep_motion_only_zero_layout_zero_paint +=
        checks_after_sweep.saturating_sub(checks_after_activation) as u64;
    if checks_after_activation == 0 {
        detach_drag_sweep_motion_only_zero_layout_zero_paint += 1;
    }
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
    assert_eq!(
        detach_drag_sweep_motion_only_zero_layout_zero_paint, 0,
        "detach_drag_sweep_motion_only_zero_layout_zero_paint"
    );

    {
        let a_ids = manager
            .stage()
            .pane_widget_ref::<PerfInstrumentWidget>(&p_inst_a)
            .expect("a")
            .tabs()
            .tab_ids();
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager
            .stage_mut()
            .with_pane_widget(&p_inst_a, window, reactive, &host, |any, ctx| {
                let w = any.downcast_mut::<PerfInstrumentWidget>().expect("a");
                for id in &a_ids {
                    let _ = w.activate_tab(id, ctx);
                }
            });
    }
    pump_idle(&mut headless, &mut manager);
    let nodes_before_split_cycle = headless.window(win).expect("win").live_node_count();
    let split_tab_id = {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager
            .stage_mut()
            .with_pane_widget(&p_inst_a, window, reactive, &host, |any, ctx| {
                any.downcast_mut::<PerfInstrumentWidget>()
                    .expect("a")
                    .add_tab(Some(make_selection(77)), ctx)
            })
            .expect("added tab")
    };
    pump_idle(&mut headless, &mut manager);
    let split_pane = {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager
            .detach_and_split(
                &p_inst_a,
                split_tab_id.as_str(),
                &p_inst_a,
                DockZone::Right,
                &mut StageEnv::new(window, reactive, &registry, &host),
            )
            .expect("split pane")
    };
    pump_idle(&mut headless, &mut manager);
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        assert!(manager.close_pane(&split_pane, window, reactive, &host));
    }
    pump_idle(&mut headless, &mut manager);
    let detach_split_and_close_zero_node_leak = headless
        .window(win)
        .expect("win")
        .live_node_count()
        .abs_diff(nodes_before_split_cycle) as u64;
    assert_eq!(
        detach_split_and_close_zero_node_leak, 0,
        "detach_split_and_close_zero_node_leak"
    );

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

    let nodes_single_state_baseline = headless.window(win).expect("win").live_node_count();
    let pane_b_center = headless
        .window(win)
        .expect("win")
        .node_geometry(manager.stage().pane_container(&p_inst_b).expect("b"))
        .expect("rb")
        .world_rect
        .center();
    let mut single_tab_merge_to_empty_zero_node_leak = 0u64;
    let mut after_empty_nodes_r1 = 0usize;
    for round in 0..4 {
        let sole_id = manager
            .stage()
            .pane_widget_ref::<PerfInstrumentWidget>(&p_inst_a)
            .expect("a")
            .tabs()
            .tab_ids()[0]
            .clone();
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
        let _ = tick_and_step(&mut headless, &mut manager, 16.6);
        if !ok
            || manager
                .stage()
                .pane_widget_ref::<PerfInstrumentWidget>(&p_inst_a)
                .is_some()
            || manager.stage().active_popover_root().is_some()
        {
            single_tab_merge_to_empty_zero_node_leak += 1;
        }
        pump_idle(&mut headless, &mut manager);
        let cur_empty_nodes = headless.window(win).expect("win").live_node_count();
        if round == 0 {
            after_empty_nodes_r1 = cur_empty_nodes;
        } else if cur_empty_nodes != after_empty_nodes_r1 {
            single_tab_merge_to_empty_zero_node_leak +=
                cur_empty_nodes.abs_diff(after_empty_nodes_r1) as u64;
        }

        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager
                .stage_mut()
                .with_pane_widget(&p_inst_b, window, reactive, &host, |any, ctx| {
                    let w = any.downcast_mut::<PerfInstrumentWidget>().expect("b");
                    let _ = w.close_tab(&sole_id, ctx);
                });
            let mut temp_warm = WorkspaceWarmCache::default();
            let single_cfg = InstrumentTabsConfig::<DefaultTabConfig>::single(make_selection(50));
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
    single_tab_merge_to_empty_zero_node_leak += headless
        .window(win)
        .expect("win")
        .live_node_count()
        .abs_diff(nodes_single_state_baseline)
        as u64;
    assert_eq!(
        single_tab_merge_to_empty_zero_node_leak, 0,
        "single_tab_merge_to_empty_zero_node_leak"
    );

    pump_idle(&mut headless, &mut manager);
    let nodes_before_ctx = headless.window(win).expect("win").live_node_count();
    let tab_b0_pt = {
        let strip = manager
            .stage()
            .pane_widget_ref::<PerfInstrumentWidget>(&p_inst_b)
            .expect("b")
            .strip();
        let r = headless
            .window(win)
            .expect("win")
            .node_geometry(strip.tab_node_at(0).expect("t0"))
            .expect("r")
            .world_rect;
        LogicalPoint::new(px(r.origin.x.value() + 18.0), r.center().y)
    };
    let mut instrument_tab_context_menu_zero_node_leak = 0u64;
    for _ in 0..10 {
        headless.inject_input(
            win,
            InputKind::PointerDown {
                position: tab_b0_pt,
                button: PointerButton::Secondary,
                modifiers: Modifiers::empty(),
            },
        );
        headless.inject_input(
            win,
            InputKind::PointerUp {
                position: tab_b0_pt,
                button: PointerButton::Secondary,
                modifiers: Modifiers::empty(),
            },
        );
        let _ = tick_and_step(&mut headless, &mut manager, 16.6);
        let _ = tick_and_step(&mut headless, &mut manager, 16.6);
        if manager
            .stage()
            .pane_widget_ref::<PerfInstrumentWidget>(&p_inst_b)
            .expect("b")
            .tabs()
            .context_menu_root()
            .is_none()
        {
            instrument_tab_context_menu_zero_node_leak += 1;
        }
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
        pump_idle(&mut headless, &mut manager);
        if manager
            .stage()
            .pane_widget_ref::<PerfInstrumentWidget>(&p_inst_b)
            .expect("b")
            .tabs()
            .context_menu_root()
            .is_some()
        {
            instrument_tab_context_menu_zero_node_leak += 1;
        }
    }
    instrument_tab_context_menu_zero_node_leak += headless
        .window(win)
        .expect("win")
        .live_node_count()
        .abs_diff(nodes_before_ctx) as u64;
    assert_eq!(
        instrument_tab_context_menu_zero_node_leak, 0,
        "instrument_tab_context_menu_zero_node_leak"
    );

    pump_idle(&mut headless, &mut manager);
    let mut header_mutation_isolated_from_body_layout = 0u64;
    let b_ids = manager
        .stage()
        .pane_widget_ref::<PerfInstrumentWidget>(&p_inst_b)
        .expect("b")
        .tabs()
        .tab_ids();
    for step in 0..4 {
        let target_id = &b_ids[step % b_ids.len()];
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager
                .stage_mut()
                .with_pane_widget(&p_inst_b, window, reactive, &host, |any, ctx| {
                    let _ = any
                        .downcast_mut::<PerfInstrumentWidget>()
                        .expect("b")
                        .activate_tab(target_id, ctx);
                });
        }
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        if out.did_layout
            && (out.layout_report.roots_computed != 1 || out.layout_report.nodes_snapped >= 80)
        {
            header_mutation_isolated_from_body_layout += 1;
        }
    }
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        let added = manager
            .stage_mut()
            .with_pane_widget(&p_inst_b, window, reactive, &host, |any, ctx| {
                any.downcast_mut::<PerfInstrumentWidget>()
                    .expect("b")
                    .add_tab(Some(make_selection(99)), ctx)
            })
            .expect("added");
        let _ = added;
    }
    let out_add = tick_and_step(&mut headless, &mut manager, 16.6);
    if !out_add.did_layout
        || out_add.layout_report.roots_computed != 1
        || out_add.layout_report.nodes_snapped >= 80
    {
        header_mutation_isolated_from_body_layout += 1;
    }
    assert_eq!(
        header_mutation_isolated_from_body_layout, 0,
        "header_mutation_isolated_from_body_layout"
    );

    pump_idle(&mut headless, &mut manager);
    let mut idle_frames_zero_redraw = 0u64;
    for _ in 0..12 {
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        if !out.idle || out.did_layout || out.did_paint {
            idle_frames_zero_redraw += 1;
        }
    }
    assert_eq!(idle_frames_zero_redraw, 0, "idle_frames_zero_redraw");

    {
        let ws_win = headless
            .create_window(
                "widget-surface-loading",
                LogicalSize::new(px(480.0), px(320.0)),
                ScaleFactor::ONE,
            )
            .expect("ws win");
        let mut surface = {
            let th = host.current_theme(headless.reactive());
            let mut ui = UiContext::new(headless.window_mut(ws_win).expect("ws win"), th);
            let root = CanvasRoot::mount(&mut ui, LayoutStyle::default().column().fill());
            let mut s = WidgetSurface::mount(&mut ui, root);
            s.update(&mut ui, &host.language, WidgetStatusState::Loading, false);
            s
        };
        let _ = headless.step_window(ws_win, 16.0).expect("ws init");
        let dom = headless.dump_dom(ws_win);
        let bl_node = dom
            .iter()
            .find(|n| n.kind == "BrandLoader" && n.visible)
            .expect("WidgetStatusState::Loading must mount visible BrandLoader");
        assert!((bl_node.width - 36.0).abs() <= 0.5);
        assert!((bl_node.height - 36.0).abs() <= 0.5);

        let _ = headless.step_window(ws_win, 16.0).expect("ws prime");
        let rebuilds_before = headless.batch_rebuilds(ws_win);
        let mut widget_surface_loading_motion_layout_runs = 0u64;
        let mut widget_surface_loading_motion_paint_runs = 0u64;
        for _ in 0..10 {
            let o = headless.step_window(ws_win, 16.0).expect("ws motion");
            if o.did_layout {
                widget_surface_loading_motion_layout_runs += 1;
            }
            if o.did_paint {
                widget_surface_loading_motion_paint_runs += 1;
            }
        }
        let widget_surface_loading_batch_rebuilds =
            headless.batch_rebuilds(ws_win) - rebuilds_before;
        assert_eq!(
            widget_surface_loading_motion_layout_runs, 0,
            "widget_surface_loading_motion_layout_runs"
        );
        assert_eq!(
            widget_surface_loading_motion_paint_runs, 0,
            "widget_surface_loading_motion_paint_runs"
        );
        assert_eq!(
            widget_surface_loading_batch_rebuilds, 0,
            "widget_surface_loading_batch_rebuilds"
        );

        {
            let th = host.current_theme(headless.reactive());
            let mut ui = UiContext::new(headless.window_mut(ws_win).expect("ws win"), th);
            surface.update(&mut ui, &host.language, WidgetStatusState::Ready, true);
        }
        let _ = headless.step_window(ws_win, 16.0).expect("ws ready frame");
        let settled_out = headless.step_window(ws_win, 16.0).expect("ws ready idle");
        assert!(
            settled_out.idle,
            "transitioning WidgetSurface to Ready(has_content=true) must settle immediately"
        );
    }

    pump_idle(&mut headless, &mut manager);
    let splits = manager.stage().tree().split_ids();
    assert_eq!(splits.len(), 2);
    let h_split = splits[1];
    let h_sash = manager.stage().sash_node(h_split).expect("h sash");
    let h_sash_center = headless
        .window(win)
        .expect("win")
        .node_geometry(h_sash)
        .expect("h sash geom")
        .world_rect
        .center();
    let overlay_nodes_baseline = manager.stage().sash_resize_overlay_nodes();
    let nodes_before_sash_cycles = headless.window(win).expect("win").live_node_count();
    let mut sash_drag_lifecycle_zero_node_churn = 0u64;
    for cycle in 0..10usize {
        let mods = if cycle % 2 == 0 {
            Modifiers::SHIFT
        } else {
            Modifiers::empty()
        };
        let cur_center = headless
            .window(win)
            .expect("win")
            .node_geometry(manager.stage().sash_node(h_split).expect("sash"))
            .expect("geom")
            .world_rect
            .center();
        headless.inject_input(
            win,
            InputKind::PointerDown {
                position: cur_center,
                button: PointerButton::Primary,
                modifiers: mods,
            },
        );
        let _ = tick_and_step(&mut headless, &mut manager, 16.6);
        for offset in [-45.0, 20.0, 0.0] {
            headless.inject_input(
                win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(h_sash_center.x.value() + offset), cur_center.y),
                    modifiers: mods,
                },
            );
            let _ = tick_and_step(&mut headless, &mut manager, 16.6);
        }
        headless.inject_input(
            win,
            InputKind::PointerUp {
                position: LogicalPoint::new(h_sash_center.x, cur_center.y),
                button: PointerButton::Primary,
                modifiers: mods,
            },
        );
        pump_idle(&mut headless, &mut manager);
        sash_drag_lifecycle_zero_node_churn += headless
            .window(win)
            .expect("win")
            .live_node_count()
            .abs_diff(nodes_before_sash_cycles)
            as u64;
        if manager.stage().sash_resize_overlay_nodes() != overlay_nodes_baseline {
            sash_drag_lifecycle_zero_node_churn += 1;
        }
    }
    assert_eq!(
        sash_drag_lifecycle_zero_node_churn, 0,
        "sash_drag_lifecycle_zero_node_churn"
    );

    pump_idle(&mut headless, &mut manager);
    let fade_center = headless
        .window(win)
        .expect("win")
        .node_geometry(manager.stage().sash_node(h_split).expect("sash"))
        .expect("geom")
        .world_rect
        .center();
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: fade_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = tick_and_step(&mut headless, &mut manager, 16.6);
    let rebuilds_before_fade_in = headless.batch_rebuilds(win);
    let mut sash_drag_fade_motion_only_zero_layout_zero_paint = 0u64;
    for _ in 0..3 {
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        if !out.motion_only_update || out.did_layout || out.did_paint {
            sash_drag_fade_motion_only_zero_layout_zero_paint += 1;
        }
    }
    sash_drag_fade_motion_only_zero_layout_zero_paint += headless
        .batch_rebuilds(win)
        .saturating_sub(rebuilds_before_fade_in);
    pump_idle(&mut headless, &mut manager);
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: fade_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = tick_and_step(&mut headless, &mut manager, 16.6);
    let rebuilds_before_fade_out = headless.batch_rebuilds(win);
    for _ in 0..3 {
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        if !out.motion_only_update || out.did_layout || out.did_paint {
            sash_drag_fade_motion_only_zero_layout_zero_paint += 1;
        }
    }
    sash_drag_fade_motion_only_zero_layout_zero_paint += headless
        .batch_rebuilds(win)
        .saturating_sub(rebuilds_before_fade_out);
    pump_idle(&mut headless, &mut manager);
    assert_eq!(
        sash_drag_fade_motion_only_zero_layout_zero_paint, 0,
        "sash_drag_fade_motion_only_zero_layout_zero_paint"
    );

    pump_idle(&mut headless, &mut manager);
    let detent_center = headless
        .window(win)
        .expect("win")
        .node_geometry(manager.stage().sash_node(h_split).expect("sash"))
        .expect("geom")
        .world_rect
        .center();
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: detent_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    pump_idle(&mut headless, &mut manager);
    let rebuilds_before_detent = headless.batch_rebuilds(win);
    let mut sash_drag_detent_hold_zero_layout_zero_paint = 0u64;
    for step in 0..12 {
        let dx = ((step % 5) as f32 - 2.0) * 1.5;
        headless.inject_input(
            win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(detent_center.x.value() + dx), detent_center.y),
                modifiers: Modifiers::SHIFT,
            },
        );
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        if !out.idle || out.did_layout || out.did_paint {
            sash_drag_detent_hold_zero_layout_zero_paint += 1;
        }
        if manager
            .stage()
            .sash_resize_state(headless.window(win).expect("win"))
            .snapped_stop
            != Some(SashSnapStop::Half)
        {
            sash_drag_detent_hold_zero_layout_zero_paint += 1;
        }
    }
    sash_drag_detent_hold_zero_layout_zero_paint += headless
        .batch_rebuilds(win)
        .saturating_sub(rebuilds_before_detent);
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: detent_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    pump_idle(&mut headless, &mut manager);
    assert_eq!(
        sash_drag_detent_hold_zero_layout_zero_paint, 0,
        "sash_drag_detent_hold_zero_layout_zero_paint"
    );

    pump_idle(&mut headless, &mut manager);
    let sub_center = headless
        .window(win)
        .expect("win")
        .node_geometry(manager.stage().sash_node(h_split).expect("sash"))
        .expect("geom")
        .world_rect
        .center();
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: sub_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    pump_idle(&mut headless, &mut manager);
    let nodes_during_free = headless.window(win).expect("win").live_node_count();
    let mut sash_drag_subpercent_and_percent_update_zero_overlay_node_churn = 0u64;
    let pct_ver_before_sub = headless
        .window(win)
        .expect("win")
        .text_content(overlay_nodes_baseline.head_pct_text)
        .map_or(0, |c| c.version);
    for dx in [0.5f32, 1.0, 1.5, 2.0] {
        headless.inject_input(
            win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(sub_center.x.value() + dx), sub_center.y),
                modifiers: Modifiers::empty(),
            },
        );
        let _ = tick_and_step(&mut headless, &mut manager, 16.6);
        let w = headless.window(win).expect("win");
        if w.live_node_count() != nodes_during_free
            || manager.stage().sash_resize_overlay_nodes() != overlay_nodes_baseline
        {
            sash_drag_subpercent_and_percent_update_zero_overlay_node_churn += 1;
        }
        if w.text_content(overlay_nodes_baseline.head_pct_text)
            .map_or(0, |c| c.version)
            != pct_ver_before_sub
        {
            sash_drag_subpercent_and_percent_update_zero_overlay_node_churn += 1;
        }
    }
    for dx in [-15.0f32, -30.0, -45.0] {
        headless.inject_input(
            win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(sub_center.x.value() + dx), sub_center.y),
                modifiers: Modifiers::empty(),
            },
        );
        let _ = tick_and_step(&mut headless, &mut manager, 16.6);
        let w = headless.window(win).expect("win");
        let snap = manager.stage().sash_resize_state(w);
        let head_pct = snap.head_pct.expect("head_pct") as usize;
        if w.live_node_count() != nodes_during_free
            || manager.stage().sash_resize_overlay_nodes() != overlay_nodes_baseline
            || w.text(overlay_nodes_baseline.head_pct_text) != Some(PCT_LABELS[head_pct])
        {
            sash_drag_subpercent_and_percent_update_zero_overlay_node_churn += 1;
        }
    }
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: sub_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    pump_idle(&mut headless, &mut manager);
    assert_eq!(
        sash_drag_subpercent_and_percent_update_zero_overlay_node_churn, 0,
        "sash_drag_subpercent_and_percent_update_zero_overlay_node_churn"
    );

    pump_idle(&mut headless, &mut manager);
    let shift_center = headless
        .window(win)
        .expect("win")
        .node_geometry(manager.stage().sash_node(h_split).expect("sash"))
        .expect("geom")
        .world_rect
        .center();
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: shift_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let unsnapped_pt = LogicalPoint::new(px(shift_center.x.value() - 95.0), shift_center.y);
    headless.inject_input(
        win,
        InputKind::PointerMove {
            position: unsnapped_pt,
            modifiers: Modifiers::empty(),
        },
    );
    pump_idle(&mut headless, &mut manager);
    assert_eq!(
        manager
            .stage()
            .sash_resize_state(headless.window(win).expect("win"))
            .phase,
        OverlayPhase::Active
    );
    let mut sash_drag_shift_toggle_isolated_from_pane_body_layout = 0u64;
    for (code, state, mods) in [
        (KeyCode::ShiftLeft, KeyState::Down, Modifiers::SHIFT),
        (KeyCode::ShiftLeft, KeyState::Up, Modifiers::empty()),
    ] {
        headless.inject_input(
            win,
            InputKind::Key {
                code,
                state,
                modifiers: mods,
                repeat: false,
                text: None,
            },
        );
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        if out.did_layout && out.layout_report.nodes_snapped >= 80 {
            sash_drag_shift_toggle_isolated_from_pane_body_layout += 1;
        }
    }
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: unsnapped_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    pump_idle(&mut headless, &mut manager);
    assert_eq!(
        sash_drag_shift_toggle_isolated_from_pane_body_layout, 0,
        "sash_drag_shift_toggle_isolated_from_pane_body_layout"
    );
}
