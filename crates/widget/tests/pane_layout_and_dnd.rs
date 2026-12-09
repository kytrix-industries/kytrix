use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use app_config::{
    widget::{WidgetConfig, WidgetConfigSchemaVersion},
    workspace::{
        PaneContentSpec, PaneSpec, SplitOrientation, SplitRatio, WorkspaceLayout,
        WorkspacesDocument,
    },
};
use i18n::{language::codes::LanguageCode, translate::Translate, translator::types::I18n};
use market_participants_model::{
    identifier::{VenueId, VenueScopeId},
    listing::{
        route::{VenueListingKey, VenueRoute},
        venue::VenueListingId,
    },
    market::selection::InstrumentSelection,
    routing::CapabilityId,
};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use ui_core::{
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    platform::Dispatcher,
    style::LayoutStyle,
    tree::NodeId,
};
use ui_kit::{
    kit::{CanvasRoot, IconName, UiContext},
    theme::{Appearance, ThemeConfig, ThemeSignal},
};
use widget::prelude::*;

fn test_translate() -> Translate {
    let yaml = "widget:\n  empty:\n    title: Empty Pane\n    hint: Choose a widget\n  tab:\n    new: New Tab\n  mock:\n    candle: Candlestick\n    note: Notes\nwindow:\n  pane:\n    select_widget: Select Widget\n";
    let i18n = I18n::builder()
        .locale_yaml(LanguageCode::En, yaml)
        .expect("yaml")
        .fallback(LanguageCode::En)
        .build()
        .expect("i18n");
    Translate::new(Rc::new(i18n), LanguageCode::En)
}

fn sel(scope: &str, digit: char) -> InstrumentSelection {
    let raw = format!("listing-id/v1/{}", digit.to_string().repeat(64));
    InstrumentSelection {
        listing: VenueListingKey::new(
            VenueRoute::new(
                VenueId::Binance,
                VenueScopeId::new(scope).expect("valid scope"),
            ),
            VenueListingId::from_identity_value(&raw).expect("valid listing"),
        ),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct NoteConfig {
    label: SmolStr,
}

impl WidgetConfig for NoteConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

struct MountCounter(AtomicUsize);

struct NoteWidget {
    config: NoteConfig,
}

impl Widget for NoteWidget {
    type Config = NoteConfig;
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.note"),
        "widget.mock.note",
        WidgetCategory::Intelligence,
        IconName::Info,
        WidgetConfigSchemaVersion::V1,
    )
    .with_min_size(200.0, 120.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        if let Some(counter) = ctx.host.service::<MountCounter>() {
            counter.0.fetch_add(1, Ordering::SeqCst);
        }
        ctx.ui.mount_text(
            init.body_slot,
            SmolStr::new_static("note body"),
            ui_kit::theme::TextRole::Body,
            ctx.ui.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        Self {
            config: init.config,
        }
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct MockCandleTabConfig {
    interval_secs: u32,
}

impl WidgetConfig for MockCandleTabConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

#[derive(Clone, Debug, PartialEq)]
struct MockCandleWarm {
    candle_count: usize,
    zoom: f32,
}

struct MockCandleView {
    last_warm_loaded: Option<MockCandleWarm>,
}

impl InstrumentTabWidget for MockCandleView {
    type TabConfig = MockCandleTabConfig;
    type TabWarm = MockCandleWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.candlestick"),
        "widget.mock.candle",
        WidgetCategory::Market,
        IconName::Terminal,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::TabbedFollow(InstrumentCapabilitySpec::new(
        CapabilityId::Candlesticks,
    )));

    fn mount_view(body_slot: NodeId, _toolbar_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        ctx.ui.mount_text(
            body_slot,
            SmolStr::new_static("candle"),
            ui_kit::theme::TextRole::Body,
            ctx.ui.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        Self {
            last_warm_loaded: None,
        }
    }

    fn activate_tab(
        &mut self,
        tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
        self.last_warm_loaded = tab.warm.clone();
        if tab.warm.is_none() && tab.selection.is_some() {
            tab.warm = Some(MockCandleWarm {
                candle_count: 180,
                zoom: 12.5,
            });
        }
    }

    fn deactivate_tab(
        &mut self,
        tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
        if tab.selection.is_some() && tab.warm.is_none() {
            tab.warm = Some(MockCandleWarm {
                candle_count: 180,
                zoom: 12.5,
            });
        }
    }
}

#[test]
fn split_dock_swap_maximize_preserve_live_widgets_without_remount() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "Pane Layout Test",
            LogicalSize::new(px(1200.0), px(800.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = ThemeSignal::new(
        &mut headless.app.reactive,
        ThemeConfig {
            appearance: Appearance::Dark,
            ..Default::default()
        },
    );
    let host = WidgetHost::new(
        &mut headless.app.reactive,
        rt.handle().clone(),
        Dispatcher::new(),
        theme,
        test_translate(),
    );
    let counter = Arc::new(MountCounter(AtomicUsize::new(0)));
    host.services.insert(Arc::clone(&counter));

    let mut registry = WidgetRegistry::new();
    registry.register_widget::<NoteWidget>().expect("register");

    let canvas = {
        let th = host.current_theme(&headless.app.reactive);
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };

    let doc = WorkspacesDocument::single_default("Desk 1");
    let mut manager = {
        let (window, reactive) = headless.app.window_and_reactive_mut(win).expect("win");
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

    let pane_a = manager.stage().pane_ids()[0].clone();
    assert_eq!(manager.stage().pane_follow_group(&pane_a), None);

    let note_id = WidgetId::new_static("test.note");
    let (pane_b, pane_c) = {
        let (window, reactive) = headless.app.window_and_reactive_mut(win).expect("win");
        assert!(manager.set_pane_widget(&pane_a, &note_id, window, reactive, &registry, &host));
        let b = manager
            .split_pane(
                &pane_a,
                SplitOrientation::Horizontal,
                SplitPlacement::After,
                &mut StageEnv::new(window, reactive, &registry, &host),
            )
            .expect("split b");
        assert_eq!(manager.stage().pane_follow_group(&b), None);
        assert!(manager.set_pane_widget(&b, &note_id, window, reactive, &registry, &host));
        let c = manager
            .split_pane(
                &b,
                SplitOrientation::Vertical,
                SplitPlacement::After,
                &mut StageEnv::new(window, reactive, &registry, &host),
            )
            .expect("split c");
        assert!(manager.set_pane_widget(&c, &note_id, window, reactive, &registry, &host));
        (b, c)
    };
    assert_eq!(counter.0.load(Ordering::SeqCst), 3);

    headless.step_window(win, 16.6).expect("step");
    {
        let (window, reactive) = headless.app.window_and_reactive_mut(win).expect("win");
        assert!(manager.stage_mut().dock_pane(
            &pane_c,
            &pane_a,
            DockZone::Left,
            window,
            reactive,
            &host
        ));
        assert!(
            manager
                .stage_mut()
                .swap_panes(&pane_a, &pane_b, window, reactive, &host)
        );
        assert!(
            manager
                .stage_mut()
                .toggle_maximize(&pane_a, window, reactive, &host)
        );
    }
    assert_eq!(manager.stage().maximized_pane(), Some(&pane_a));
    headless.step_window(win, 16.6).expect("step");
    {
        let (window, reactive) = headless.app.window_and_reactive_mut(win).expect("win");
        assert!(
            manager
                .stage_mut()
                .toggle_maximize(&pane_a, window, reactive, &host)
        );
    }
    assert_eq!(manager.stage().maximized_pane(), None);
    headless.step_window(win, 16.6).expect("step");

    assert_eq!(counter.0.load(Ordering::SeqCst), 3);
    for pid in [&pane_a, &pane_b, &pane_c] {
        let node = manager.stage().pane_container(pid).expect("pane container");
        let geom = headless
            .window(win)
            .expect("win")
            .tree
            .geometry(node)
            .expect("geometry");
        assert!(geom.world_rect.size.width.value() >= 200.0);
        assert!(geom.world_rect.size.height.value() >= 120.0);
    }
}

#[test]
fn ratio_is_immutable_under_shrink_and_sash_drag_cancel_restores_exact_ratio() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "Ratio Test",
            LogicalSize::new(px(1200.0), px(800.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = ThemeSignal::new(
        &mut headless.app.reactive,
        ThemeConfig {
            appearance: Appearance::Dark,
            ..Default::default()
        },
    );
    let host = WidgetHost::new(
        &mut headless.app.reactive,
        rt.handle().clone(),
        Dispatcher::new(),
        theme,
        test_translate(),
    );
    let registry = WidgetRegistry::new();
    let canvas = {
        let th = host.current_theme(&headless.app.reactive);
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };

    let p1 = PaneSpec::empty();
    let p2 = PaneSpec::empty();
    let p3 = PaneSpec::empty();
    let p1_id = p1.id.clone();
    let p2_id = p2.id.clone();
    let p3_id = p3.id.clone();
    let ws_id = WorkspaceId::new_static("ws-ratio");
    let doc = WorkspacesDocument {
        schema_version: 1,
        entries: vec![app_config::workspace::WorkspaceEntry {
            id: ws_id.clone(),
            name: SmolStr::new_static("Ratio"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.68).expect("valid"),
                head: Box::new(WorkspaceLayout::Pane { pane: p1 }),
                tail: Box::new(WorkspaceLayout::Split {
                    orientation: SplitOrientation::Vertical,
                    ratio: SplitRatio::new(0.35).expect("valid"),
                    head: Box::new(WorkspaceLayout::Pane { pane: p2 }),
                    tail: Box::new(WorkspaceLayout::Pane { pane: p3 }),
                }),
            },
        }],
        active: Some(ws_id),
    };

    let mut manager = {
        let (window, reactive) = headless.app.window_and_reactive_mut(win).expect("win");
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
    headless.step_window(win, 16.6).expect("step");

    let splits = manager.stage().tree().split_ids();
    assert_eq!(splits.len(), 2);
    let h_split = splits[0];
    let v_split = splits[1];

    headless.resize_window(
        win,
        LogicalSize::new(px(300.0), px(200.0)),
        ScaleFactor::ONE,
    );
    headless.step_window(win, 16.6).expect("step");

    for pid in [&p1_id, &p2_id, &p3_id] {
        let node = manager.stage().pane_container(pid).expect("container");
        let geom = headless
            .window(win)
            .expect("win")
            .tree
            .geometry(node)
            .expect("geom");
        assert!(geom.world_rect.size.height.value() >= 100.0);
        assert!(geom.world_rect.size.width.value() >= 100.0);
    }

    headless.resize_window(
        win,
        LogicalSize::new(px(1200.0), px(800.0)),
        ScaleFactor::ONE,
    );
    headless.step_window(win, 16.6).expect("step");

    assert_eq!(
        manager.stage().tree().ratio(h_split),
        Some(SplitRatio::new(0.68).expect("valid"))
    );
    assert_eq!(
        manager.stage().tree().ratio(v_split),
        Some(SplitRatio::new(0.35).expect("valid"))
    );

    assert!(manager.stage_mut().begin_sash_drag(
        h_split,
        LogicalPoint::new(px(800.0), px(400.0)),
        headless.window_mut(win).expect("win"),
    ));
    assert!(manager.stage_mut().update_sash_drag(
        LogicalPoint::new(px(500.0), px(400.0)),
        headless.window_mut(win).expect("win"),
    ));
    assert_ne!(
        manager.stage().tree().ratio(h_split),
        Some(SplitRatio::new(0.68).expect("valid"))
    );
    assert!(
        manager
            .stage_mut()
            .cancel_sash_drag(headless.window_mut(win).expect("win"))
    );
    assert_eq!(
        manager.stage().tree().ratio(h_split),
        Some(SplitRatio::new(0.68).expect("valid"))
    );
}

#[test]
fn tab_drag_out_to_split_moves_tab_config_and_warm_snapshot() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "Tabs Drag Test",
            LogicalSize::new(px(1200.0), px(800.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = ThemeSignal::new(
        &mut headless.app.reactive,
        ThemeConfig {
            appearance: Appearance::Dark,
            ..Default::default()
        },
    );
    let host = WidgetHost::new(
        &mut headless.app.reactive,
        rt.handle().clone(),
        Dispatcher::new(),
        theme,
        test_translate(),
    );
    let mut registry = WidgetRegistry::new();
    registry
        .register_tabbed::<MockCandleView>()
        .expect("register");

    let canvas = {
        let th = host.current_theme(&headless.app.reactive);
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        CanvasRoot::mount(&mut ui, LayoutStyle::default().column())
    };
    let doc = WorkspacesDocument::single_default("Tabs");
    let mut manager = {
        let (window, reactive) = headless.app.window_and_reactive_mut(win).expect("win");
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

    let pane_a = manager.stage().pane_ids()[0].clone();
    let candle_id = WidgetId::new_static("test.candlestick");
    let new_pane = {
        let (window, reactive) = headless.app.window_and_reactive_mut(win).expect("win");
        assert!(manager.set_pane_widget(&pane_a, &candle_id, window, reactive, &registry, &host));
        let first_tab = manager
            .stage()
            .pane_tab_headers(&pane_a, &host)
            .expect("tabs")[0]
            .id
            .clone();
        assert!(manager.stage_mut().replace_tab_selection(
            &pane_a,
            &first_tab,
            sel("perp", 'a'),
            window,
            reactive,
            &host,
        ));
        let eth_tab = manager
            .stage_mut()
            .add_tab(
                &pane_a,
                Some(sel("perp", 'b')),
                true,
                window,
                reactive,
                &host,
            )
            .expect("eth tab");
        let _sol_tab = manager
            .stage_mut()
            .add_tab(
                &pane_a,
                Some(sel("perp", 'c')),
                true,
                window,
                reactive,
                &host,
            )
            .expect("sol tab");
        assert_eq!(
            manager
                .stage()
                .pane_tab_headers(&pane_a, &host)
                .expect("tabs")
                .len(),
            3
        );
        manager
            .drag_tab_out_to_split(
                &pane_a,
                &eth_tab,
                &pane_a,
                DockZone::Right,
                &mut StageEnv::new(window, reactive, &registry, &host),
            )
            .expect("dragged out")
    };

    assert_eq!(manager.stage().pane_count(), 2);
    assert_eq!(manager.stage().pane_follow_group(&new_pane), None);
    let remaining = manager
        .stage()
        .pane_tab_headers(&pane_a, &host)
        .expect("remaining");
    assert_eq!(remaining.len(), 2);
    let moved = manager
        .stage()
        .pane_tab_headers(&new_pane, &host)
        .expect("moved");
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].selection, Some(sel("perp", 'b')));
    assert!(moved[0].pinned);

    let snapshot = manager.snapshot_document();
    let WorkspaceLayout::Split { tail, .. } = &snapshot.entries[0].layout else {
        panic!("expected split layout after tab drag-out");
    };
    let WorkspaceLayout::Pane { pane } = tail.as_ref() else {
        panic!("expected pane leaf");
    };
    assert_eq!(pane.follow_group, None);
    assert!(matches!(
        pane.content,
        PaneContentSpec::TabbedWidget { ref tabs, .. } if tabs.len() == 1
    ));
}
