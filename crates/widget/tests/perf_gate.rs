use std::{
    any::Any,
    hint::black_box,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use i18n::{Locale, Translate};
use market_model::{CapabilityId, InstrumentSelection, ListingKey, VenueId, VenueRoute};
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
    pane::tree::DockZone,
    prelude::*,
    tab_strip::{PaneTabItem, PaneTabStrip, PaneTabStripConfig},
};

struct Invariant {
    name: &'static str,
    actual: u64,
    limit: u64,
    passed: bool,
}

struct Metric {
    name: &'static str,
    median_us: f64,
    max_us_redline: f64,
}

fn measure_median_us(warmup: usize, iters: usize, mut f: impl FnMut()) -> f64 {
    let (w, n) = if cfg!(debug_assertions) {
        (1, 3)
    } else {
        (warmup, iters)
    };
    for _ in 0..w {
        f();
    }
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        f();
        samples.push(t0.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

fn measure_median_batched_us(warmup: usize, iters: usize, mut f: impl FnMut()) -> f64 {
    if cfg!(debug_assertions) {
        f();
        let mut samples: Vec<Duration> = Vec::with_capacity(3);
        for _ in 0..3 {
            let t0 = Instant::now();
            f();
            samples.push(t0.elapsed());
        }
        samples.sort();
        return samples[samples.len() / 2].as_secs_f64() * 1_000_000.0;
    }
    for _ in 0..warmup {
        f();
    }
    let mut batch = 1usize;
    loop {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        if elapsed_us >= 250.0 || batch >= 16_384 {
            break;
        }
        batch = (batch * 2).min(16_384);
    }
    let mut samples: Vec<f64> = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        samples.push((t0.elapsed().as_secs_f64() * 1_000_000.0) / (batch as f64));
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn format_json(backend: &str, invariants: &[Invariant], metrics: &[Metric]) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str("{\"os\":\"");
    out.push_str(std::env::consts::OS);
    out.push_str("\",\"arch\":\"");
    out.push_str(std::env::consts::ARCH);
    out.push_str("\",\"backend\":\"");
    out.push_str(backend);
    out.push_str("\",\"invariants\":[");
    for (i, inv) in invariants.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"name\":\"{}\",\"actual\":{},\"limit\":{},\"passed\":{}}}",
            inv.name, inv.actual, inv.limit, inv.passed
        ));
    }
    out.push_str("],\"metrics\":[");
    for (i, m) in metrics.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"name\":\"{}\",\"median_us\":{:.3},\"max_us_redline\":{:.3}}}",
            m.name, m.median_us, m.max_us_redline
        ));
    }
    out.push_str("]}");
    out
}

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
        "widget.names.watch_list",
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
                widget_id: Self::DESCRIPTOR.id.clone(),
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
            config: DefaultTabConfig {},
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
fn perf_gate_suite() {
    let mut invariants = Vec::new();
    let mut metrics = Vec::new();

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
    let store = Arc::new(i18n_locales::load_embedded().expect("locales"));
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
    let mut noop_violations = 0u64;
    let noop_sync_16_us = measure_median_batched_us(10, 101, || {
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
    let out_after_noop = tick_and_step(&mut headless, &mut manager, 16.6);
    if out_after_noop.did_layout || out_after_noop.did_paint {
        noop_violations += 1;
    }
    noop_violations += headless
        .window(win)
        .expect("win")
        .live_node_count()
        .abs_diff(nodes_before_noop) as u64;
    noop_violations += headless
        .batch_rebuilds(win)
        .saturating_sub(rebuilds_before_noop);
    invariants.push(Invariant {
        name: "tab_strip_noop_sync_zero_layout_zero_paint",
        actual: noop_violations,
        limit: 0,
        passed: noop_violations == 0,
    });
    metrics.push(Metric {
        name: "tab_strip_noop_sync_16_tabs_us",
        median_us: noop_sync_16_us,
        max_us_redline: 10.0,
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

    let nodes_before_switch = headless.window(win).expect("win").live_node_count();
    let mut switch_churn = 0u64;
    let mut switch_layouts = 0u64;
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
            switch_layouts += 1;
        }
        switch_churn = switch_churn.max(
            headless
                .window(win)
                .expect("win")
                .live_node_count()
                .abs_diff(nodes_before_switch) as u64,
        );
    }
    let mut sw_i = 0usize;
    let active_switch_frame_us = measure_median_us(5, 31, || {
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
    invariants.push(Invariant {
        name: "tab_strip_active_switch_zero_node_churn",
        actual: switch_churn,
        limit: 0,
        passed: switch_churn == 0,
    });
    invariants.push(Invariant {
        name: "tab_strip_active_switch_paint_only_zero_layout",
        actual: switch_layouts,
        limit: 0,
        passed: switch_layouts == 0,
    });
    metrics.push(Metric {
        name: "tab_strip_active_switch_frame_us",
        median_us: active_switch_frame_us,
        max_us_redline: 1500.0,
    });

    pump_idle(&mut headless, &mut manager);
    let nodes_before_rename = headless.window(win).expect("win").live_node_count();
    let pill0_before = manager
        .stage()
        .pane_widget_ref::<HeavyStripWidget>(&p_strip)
        .expect("w")
        .strip()
        .tab_node_at(0)
        .expect("p0");
    let mut rename_churn = 0u64;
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
        rename_churn = rename_churn.max(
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
        rename_churn += 1;
    }
    invariants.push(Invariant {
        name: "tab_strip_rename_in_place_zero_node_churn",
        actual: rename_churn,
        limit: 0,
        passed: rename_churn == 0,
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
    let rebuilds_before_reorder_hover = headless.batch_rebuilds(win);
    let mut reorder_hover_violations = 0u64;
    let mut rh_step = 0usize;
    let reorder_hover_us = measure_median_us(5, 31, || {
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
        if !out.motion_only_update || out.did_layout || out.did_paint {
            reorder_hover_violations += 1;
        }
        black_box(out.motion_only_update);
    });
    reorder_hover_violations += headless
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
    invariants.push(Invariant {
        name: "tab_strip_reorder_hover_motion_only",
        actual: reorder_hover_violations,
        limit: 0,
        passed: reorder_hover_violations == 0,
    });
    metrics.push(Metric {
        name: "tab_strip_reorder_hover_frame_us",
        median_us: reorder_hover_us,
        max_us_redline: 1000.0,
    });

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
    let mut reorder_commit_churn = 0u64;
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
        reorder_commit_churn = reorder_commit_churn.max(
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
        reorder_commit_churn += 1;
    }
    invariants.push(Invariant {
        name: "tab_strip_reorder_commit_zero_node_churn",
        actual: reorder_commit_churn,
        limit: 0,
        passed: reorder_commit_churn == 0,
    });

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
    let add_rem_leak = headless
        .window(win)
        .expect("win")
        .live_node_count()
        .abs_diff(nodes_before_add_rem) as u64;
    invariants.push(Invariant {
        name: "tab_strip_add_remove_zero_node_leak",
        actual: add_rem_leak,
        limit: 0,
        passed: add_rem_leak == 0,
    });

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
    let mut sweep_violations = 0u64;
    let mut sweep_idx = 0usize;
    let detach_sweep_us = measure_median_us(5, 31, || {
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
        if out.did_layout || out.did_paint || (!out.idle && !out.motion_only_update) {
            sweep_violations += 1;
        }
        black_box(out.motion_only_update);
    });
    let checks_after_sweep = merge_checks.0.load(Ordering::SeqCst);
    sweep_violations += checks_after_sweep.saturating_sub(checks_after_activation) as u64;
    if checks_after_activation == 0 {
        sweep_violations += 1;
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
    invariants.push(Invariant {
        name: "detach_drag_sweep_motion_only_zero_layout_zero_paint",
        actual: sweep_violations,
        limit: 0,
        passed: sweep_violations == 0,
    });
    metrics.push(Metric {
        name: "detach_drag_sweep_frame_us",
        median_us: detach_sweep_us,
        max_us_redline: 1500.0,
    });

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
    let split_close_leak = headless
        .window(win)
        .expect("win")
        .live_node_count()
        .abs_diff(nodes_before_split_cycle) as u64;
    invariants.push(Invariant {
        name: "detach_split_and_close_zero_node_leak",
        actual: split_close_leak,
        limit: 0,
        passed: split_close_leak == 0,
    });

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
    let mut single_merge_violations = 0u64;
    let mut after_empty_nodes_r1 = 0usize;
    let mut merge_commit_samples: Vec<Duration> = Vec::new();
    let merge_rounds = if cfg!(debug_assertions) { 3 } else { 11 };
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
        let _ = tick_and_step(&mut headless, &mut manager, 16.6);
        let elapsed = t0.elapsed();
        if round >= 1 {
            merge_commit_samples.push(elapsed);
        }
        if !ok
            || manager
                .stage()
                .pane_widget_ref::<PerfInstrumentWidget>(&p_inst_a)
                .is_some()
            || manager.stage().active_popover_root().is_some()
        {
            single_merge_violations += 1;
        }
        pump_idle(&mut headless, &mut manager);
        let cur_empty_nodes = headless.window(win).expect("win").live_node_count();
        if round == 0 {
            after_empty_nodes_r1 = cur_empty_nodes;
        } else if cur_empty_nodes != after_empty_nodes_r1 {
            single_merge_violations += cur_empty_nodes.abs_diff(after_empty_nodes_r1) as u64;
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
    single_merge_violations += headless
        .window(win)
        .expect("win")
        .live_node_count()
        .abs_diff(nodes_single_state_baseline) as u64;
    merge_commit_samples.sort();
    let merge_commit_us =
        merge_commit_samples[merge_commit_samples.len() / 2].as_secs_f64() * 1_000_000.0;
    invariants.push(Invariant {
        name: "single_tab_merge_to_empty_zero_node_leak",
        actual: single_merge_violations,
        limit: 0,
        passed: single_merge_violations == 0,
    });
    metrics.push(Metric {
        name: "cross_pane_merge_commit_frame_us",
        median_us: merge_commit_us,
        max_us_redline: 5000.0,
    });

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
    let mut ctx_menu_violations = 0u64;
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
            ctx_menu_violations += 1;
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
            ctx_menu_violations += 1;
        }
    }
    ctx_menu_violations += headless
        .window(win)
        .expect("win")
        .live_node_count()
        .abs_diff(nodes_before_ctx) as u64;
    invariants.push(Invariant {
        name: "instrument_tab_context_menu_zero_node_leak",
        actual: ctx_menu_violations,
        limit: 0,
        passed: ctx_menu_violations == 0,
    });

    pump_idle(&mut headless, &mut manager);
    let mut isolation_violations = 0u64;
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
            isolation_violations += 1;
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
        isolation_violations += 1;
    }
    invariants.push(Invariant {
        name: "header_mutation_isolated_from_body_layout",
        actual: isolation_violations,
        limit: 0,
        passed: isolation_violations == 0,
    });

    pump_idle(&mut headless, &mut manager);
    let mut non_idle = 0u64;
    for _ in 0..12 {
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        if !out.idle || out.did_layout || out.did_paint {
            non_idle += 1;
        }
    }
    invariants.push(Invariant {
        name: "idle_frames_zero_redraw",
        actual: non_idle,
        limit: 0,
        passed: non_idle == 0,
    });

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
        let mut ws_layout_runs = 0u64;
        let mut ws_paint_runs = 0u64;
        for _ in 0..10 {
            let o = headless.step_window(ws_win, 16.0).expect("ws motion");
            if o.did_layout {
                ws_layout_runs += 1;
            }
            if o.did_paint {
                ws_paint_runs += 1;
            }
        }
        let ws_rebuilds = headless.batch_rebuilds(ws_win) - rebuilds_before;
        invariants.push(Invariant {
            name: "widget_surface_loading_motion_layout_runs",
            actual: ws_layout_runs,
            limit: 0,
            passed: ws_layout_runs == 0,
        });
        invariants.push(Invariant {
            name: "widget_surface_loading_motion_paint_runs",
            actual: ws_paint_runs,
            limit: 0,
            passed: ws_paint_runs == 0,
        });
        invariants.push(Invariant {
            name: "widget_surface_loading_batch_rebuilds",
            actual: ws_rebuilds,
            limit: 0,
            passed: ws_rebuilds == 0,
        });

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

    println!(
        "PERF_GATE_JSON:{}",
        format_json(backend_name, &invariants, &metrics)
    );

    if std::env::var_os("KYTRIX_PERF_GATE_XTASK").is_none() {
        for inv in &invariants {
            assert!(
                inv.passed,
                "perf_gate invariant {} failed: actual={} limit={}",
                inv.name, inv.actual, inv.limit
            );
        }
        if !cfg!(debug_assertions) {
            for m in &metrics {
                assert!(
                    m.median_us <= m.max_us_redline,
                    "perf_gate redline {} failed: median={:.2}us > {:.2}us",
                    m.name,
                    m.median_us,
                    m.max_us_redline
                );
            }
        }
    }
}
