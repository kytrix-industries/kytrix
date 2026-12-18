use std::time::Duration;

use config::schema::AppConfig;
use i18n::locale::Locale;
use jiff::Timestamp;
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{InstrumentKind, InstrumentSelection, ListingKey},
    memory::InMemoryMarketHub,
    venue::{
        BINANCE_SPOT, LONGBRIDGE_US, OKX_SWAP, ScopeDescriptor, VenueId, VenueMask, VenueRoute,
    },
};
use smol_str::SmolStr;
use ui::event::{KeyCode, Modifiers};
use widget::{
    headless::assertions::{assert_no_visible_text_overlap, dom_nodes},
    instrument_tabs::{DefaultTabConfig, InstrumentTabEntry, InstrumentTabsConfig},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, TabId,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
};

use crate::harness::{
    TestHarness, find_visible_button_by_text, is_descendant, make_listing, perp_caps, spot_caps,
};

fn setup_market_fixtures(market: &InMemoryMarketHub) {
    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    market.set_venue_load_fixture(
        VenueId::Binance,
        vec![ScopeDescriptor {
            route: binance_spot.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        }],
        vec![make_listing(
            binance_spot,
            "BTCUSDT",
            "BTC",
            InstrumentKind::Spot,
        )],
    );
    market.set_venue_load_fixture(
        VenueId::Okx,
        vec![ScopeDescriptor {
            route: okx_swap.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        }],
        vec![make_listing(
            okx_swap,
            "BTC-USDT-SWAP",
            "BTC",
            InstrumentKind::Perpetual,
        )],
    );
}

fn single_tab_doc(
    ws1_id: WorkspaceId,
    ws2_id: WorkspaceId,
    binance_pane: PaneId,
    okx_pane: PaneId,
) -> WorkspacesDocument {
    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);

    let binance_tabs = InstrumentTabsConfig::<DefaultTabConfig>::single(InstrumentSelection::new(
        ListingKey::new(binance_spot, "BTC/USDT"),
    ));
    let okx_tabs = InstrumentTabsConfig::<DefaultTabConfig>::single(InstrumentSelection::new(
        ListingKey::new(okx_swap, "BTC/USDT:USDT"),
    ));

    let ws1_layout = WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::new(0.6).expect("ratio"),
        head: Box::new(WorkspaceLayout::Pane {
            pane: PaneSpec {
                id: binance_pane,
                content: PaneContentSpec::Widget {
                    widget_id: SmolStr::new_static("kytrix.candlestick"),
                    config: Some(VersionedWidgetConfig::encode(&binance_tabs).expect("tabs")),
                },
                follow_group: None,
            },
        }),
        tail: Box::new(WorkspaceLayout::Pane {
            pane: PaneSpec::widget("kytrix.liquidations", None),
        }),
    };

    let ws2_layout = WorkspaceLayout::Pane {
        pane: PaneSpec {
            id: okx_pane,
            content: PaneContentSpec::Widget {
                widget_id: SmolStr::new_static("kytrix.order_book"),
                config: Some(VersionedWidgetConfig::encode(&okx_tabs).expect("tabs")),
            },
            follow_group: None,
        },
    };

    WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1_id.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws1_id,
                name: SmolStr::new_static("Binance Desk"),
                layout: ws1_layout,
            },
            WorkspaceEntry {
                id: ws2_id,
                name: SmolStr::new_static("OKX Desk"),
                layout: ws2_layout,
            },
        ],
        widget_defaults: Default::default(),
    }
}

#[test]
fn cold_start_empty_workspace_makes_zero_venue_load_calls() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    for _ in 0..10 {
        h.step_ms(16.0);
    }

    assert!(
        h.market.take_load_calls().is_empty(),
        "empty workspace must trigger 0 third-party venue load calls"
    );
    for venue in VenueId::ALL {
        assert_eq!(
            h.shell.services().venue_directory.venue_state(venue),
            VenueLoadState::Unloaded
        );
    }
}

#[test]
fn workspace_autoconnect_switch_manual_disconnect_suppression_reconnect_and_restart() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let ws1_id = WorkspaceId::new_static("ws-binance");
    let ws2_id = WorkspaceId::new_static("ws-okx");
    let binance_pane = PaneId::new_static("pane-binance-candle");
    let okx_pane = PaneId::new_static("pane-okx-book");
    let doc = single_tab_doc(
        ws1_id.clone(),
        ws2_id.clone(),
        binance_pane.clone(),
        okx_pane,
    );

    let mut h = TestHarness::build_with_setup(false, None, fixed, Some(doc), setup_market_fixtures);
    h.wait_until(Duration::from_secs(3), |h| {
        h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    });
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    assert_eq!(h.market.take_load_calls(), vec![VenueId::Binance]);
    assert!(
        !h.shell.services().venue_directory.is_loaded(VenueId::Okx),
        "cold start on WS1 must not auto-connect OKX from WS2"
    );

    let primary = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    assert!(h.key_down(KeyCode::Digit2, primary));
    h.wait_until(Duration::from_secs(3), |h| {
        h.shell.services().venue_directory.is_loaded(VenueId::Okx)
    });
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    assert_eq!(h.shell.manager().active_id(), &ws2_id);
    assert_eq!(h.market.take_load_calls(), vec![VenueId::Okx]);
    assert!(
        h.market.take_disconnect_calls().is_empty(),
        "switching workspaces must never auto-disconnect already loaded Binance"
    );
    assert!(
        h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    );
    assert!(h.shell.services().venue_directory.is_loaded(VenueId::Okx));

    let conn_trigger = h.shell.statusbar().right_slot_node();
    h.click_node(conn_trigger);
    for _ in 0..10 {
        h.step_ms(16.0);
    }
    let card = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("connection center card");
    let disconnect_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, card, "Disconnect").expect("disconnect binance btn")
    };
    h.click_node(disconnect_btn);

    h.wait_until(Duration::from_secs(3), |h| {
        !h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    });
    assert_eq!(h.market.take_disconnect_calls(), vec![VenueId::Binance]);
    assert!(h.shell.manually_disconnected().contains(VenueId::Binance));

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    for _ in 0..12 {
        h.step_ms(16.0);
    }

    assert!(h.key_down(KeyCode::Digit1, primary));
    for _ in 0..10 {
        h.step_ms(16.0);
    }
    assert_eq!(h.shell.manager().active_id(), &ws1_id);
    assert!(
        h.market.take_load_calls().is_empty(),
        "session suppression must block auto-reconnect when switching back to WS1"
    );
    assert!(
        !h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    );
    assert_eq!(
        h.shell.manager().active_referenced_venues(),
        VenueMask::single(VenueId::Binance),
        "disconnecting Binance must preserve candlestick BTC/USDT tab configuration"
    );

    let pane_node = h
        .shell
        .manager()
        .stage()
        .pane_container(&binance_pane)
        .expect("binance candlestick pane");
    {
        let win = h.headless.window(h.win_id).expect("win");
        let chrome = h
            .shell
            .manager()
            .stage()
            .pane_chrome_nodes(&binance_pane)
            .expect("chrome");
        let tab_label = dom_nodes(win)
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Tab)
                    && is_descendant(win, n.id, chrome.header_slot)
            })
            .and_then(|n| n.a11y_label)
            .expect("preserved tab label");
        assert!(tab_label.contains("BTC/USDT"));
        let pane_texts: Vec<_> = h
            .collect_subtree_texts(pane_node)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert!(pane_texts.iter().any(|t| t == "Binance Disconnected"));
        assert_no_visible_text_overlap(win);
    }

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("set zh-CN");
    h.sync_config();
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::En;
            Ok(())
        })
        .expect("set en");
    h.sync_config();
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let reconnect_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, pane_node, "Connect Binance")
            .expect("widget connect binance btn")
    };
    h.click_node(reconnect_btn);

    h.wait_until(Duration::from_secs(3), |h| {
        h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    });
    assert_eq!(h.market.take_load_calls(), vec![VenueId::Binance]);
    assert!(!h.shell.manually_disconnected().contains(VenueId::Binance));

    h.click_node(h.shell.statusbar().right_slot_node());
    for _ in 0..10 {
        h.step_ms(16.0);
    }
    let card2 = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("connection center card");
    let disconnect_btn_2 = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, card2, "Disconnect").expect("disconnect binance btn 2")
    };
    h.click_node(disconnect_btn_2);
    h.wait_until(Duration::from_secs(3), |h| {
        !h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    });
    assert!(h.shell.manually_disconnected().contains(VenueId::Binance));

    let mut h_restarted = h.restart_with(setup_market_fixtures);
    h_restarted.wait_until(Duration::from_secs(3), |h2| {
        h2.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    });
    assert_eq!(
        h_restarted.market.take_load_calls(),
        vec![VenueId::Binance],
        "simulated restart must clear session suppression and auto-connect saved workspace venue"
    );
    assert!(
        !h_restarted
            .shell
            .manually_disconnected()
            .contains(VenueId::Binance)
    );
}

#[test]
fn failed_and_credentials_required_venues_never_trigger_auto_connect_retry_loops() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);

    let tabs = InstrumentTabsConfig::<DefaultTabConfig>::from_tabs(
        vec![
            InstrumentTabEntry {
                id: TabId::new_static("tab-bin"),
                selection: Some(InstrumentSelection::new(ListingKey::new(
                    binance_spot,
                    "BTC/USDT",
                ))),
                pinned: true,
                config: DefaultTabConfig,
            },
            InstrumentTabEntry {
                id: TabId::new_static("tab-lb"),
                selection: Some(InstrumentSelection::new(ListingKey::new(lb_us, "AAPL/USD"))),
                pinned: true,
                config: DefaultTabConfig,
            },
        ],
        0,
    );

    let ws1_id = WorkspaceId::new_static("ws-fail-test");
    let ws2_id = WorkspaceId::new_static("ws-empty-test");
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1_id.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws1_id,
                name: SmolStr::new_static("Fail Desk"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: PaneId::new_static("pane-fail"),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.candlestick"),
                            config: Some(VersionedWidgetConfig::encode(&tabs).expect("tabs")),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws2_id,
                name: SmolStr::new_static("Empty Desk"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec::empty(),
                },
            },
        ],
        widget_defaults: Default::default(),
    };

    let mut h = TestHarness::build_with_setup(false, None, fixed, Some(doc), |market| {
        market.set_venue_load_result(VenueId::Binance, Err(MarketError::Timeout));
        market
            .state
            .write()
            .credentials_needed
            .insert(VenueId::Longbridge, true);
    });

    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell
                .services()
                .venue_directory
                .venue_state(VenueId::Binance),
            VenueLoadState::Failed(_)
        )
    });
    for _ in 0..20 {
        h.step_ms(16.0);
    }
    assert_eq!(
        h.market.take_load_calls(),
        vec![VenueId::Binance],
        "failed venue must be attempted once and credentials-required venue must be skipped"
    );

    let primary = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    assert!(h.key_down(KeyCode::Digit2, primary));
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.key_down(KeyCode::Digit1, primary));
    for _ in 0..20 {
        h.step_ms(16.0);
    }
    assert!(
        h.market.take_load_calls().is_empty(),
        "switching workspaces must not auto-retry Failed Binance or credential-missing Longbridge"
    );
}

#[test]
fn workspace_switch_session_suppression_across_shared_venue_reconnect_and_restart() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let ws_a = WorkspaceId::new_static("ws-shared-a");
    let ws_b = WorkspaceId::new_static("ws-shared-b");
    let pane_a_bin = PaneId::new_static("pane-a-bin");
    let pane_b_bin = PaneId::new_static("pane-b-bin");
    let pane_b_okx = PaneId::new_static("pane-b-okx");

    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let binance_tabs = InstrumentTabsConfig::<DefaultTabConfig>::single(InstrumentSelection::new(
        ListingKey::new(binance_spot, "BTC/USDT"),
    ));
    let okx_tabs = InstrumentTabsConfig::<DefaultTabConfig>::single(InstrumentSelection::new(
        ListingKey::new(okx_swap, "BTC/USDT:USDT"),
    ));

    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("WS A"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a_bin,
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.candlestick"),
                            config: Some(
                                VersionedWidgetConfig::encode(&binance_tabs).expect("tabs"),
                            ),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws_b.clone(),
                name: SmolStr::new_static("WS B"),
                layout: WorkspaceLayout::Split {
                    orientation: SplitOrientation::Horizontal,
                    ratio: SplitRatio::HALF,
                    head: Box::new(WorkspaceLayout::Pane {
                        pane: PaneSpec {
                            id: pane_b_bin.clone(),
                            content: PaneContentSpec::Widget {
                                widget_id: SmolStr::new_static("kytrix.candlestick"),
                                config: Some(
                                    VersionedWidgetConfig::encode(&binance_tabs).expect("tabs"),
                                ),
                            },
                            follow_group: None,
                        },
                    }),
                    tail: Box::new(WorkspaceLayout::Pane {
                        pane: PaneSpec {
                            id: pane_b_okx,
                            content: PaneContentSpec::Widget {
                                widget_id: SmolStr::new_static("kytrix.order_book"),
                                config: Some(
                                    VersionedWidgetConfig::encode(&okx_tabs).expect("tabs"),
                                ),
                            },
                            follow_group: None,
                        },
                    }),
                },
            },
        ],
        widget_defaults: Default::default(),
    };

    let mut h = TestHarness::build_with_setup(false, None, fixed, Some(doc), setup_market_fixtures);
    h.wait_until(Duration::from_secs(3), |h| {
        h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    });
    let _ = h.market.take_load_calls();

    h.click_node(h.shell.statusbar().right_slot_node());
    for _ in 0..10 {
        h.step_ms(16.0);
    }
    let card = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("connection center card");
    let disconnect_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, card, "Disconnect").expect("disconnect binance btn")
    };
    h.click_node(disconnect_btn);
    h.wait_until(Duration::from_secs(3), |h| {
        !h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    });
    let _ = h.market.take_disconnect_calls();
    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    for _ in 0..10 {
        h.step_ms(16.0);
    }

    let primary = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    assert!(h.key_down(KeyCode::Digit2, primary));
    h.wait_until(Duration::from_secs(3), |h| {
        h.shell.services().venue_directory.is_loaded(VenueId::Okx)
    });
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert_eq!(h.shell.manager().active_id(), &ws_b);
    assert_eq!(h.market.take_load_calls(), vec![VenueId::Okx]);
    assert!(
        !h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance),
        "session suppression must prevent Binance auto-connect when switching to Workspace B"
    );

    let pane_b_node = h
        .shell
        .manager()
        .stage()
        .pane_container(&pane_b_bin)
        .expect("ws_b binance pane");
    let reconnect_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, pane_b_node, "Connect Binance")
            .expect("reconnect binance btn")
    };
    h.click_node(reconnect_btn);
    h.wait_until(Duration::from_secs(3), |h| {
        h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    });
    assert_eq!(h.market.take_load_calls(), vec![VenueId::Binance]);
    assert!(!h.shell.manually_disconnected().contains(VenueId::Binance));

    assert!(h.key_down(KeyCode::Digit1, primary));
    for _ in 0..8 {
        h.step_ms(16.0);
    }
    assert_eq!(h.shell.manager().active_id(), &ws_a);
    assert!(
        h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    );
    assert!(h.market.take_disconnect_calls().is_empty());

    h.click_node(h.shell.statusbar().right_slot_node());
    for _ in 0..10 {
        h.step_ms(16.0);
    }
    let card2 = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("connection center card 2");
    let disconnect_btn_2 = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, card2, "Disconnect").expect("disconnect binance btn 2")
    };
    h.click_node(disconnect_btn_2);
    h.wait_until(Duration::from_secs(3), |h| {
        !h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    });
    assert!(h.shell.manually_disconnected().contains(VenueId::Binance));

    let mut h_restarted = h.restart_with(setup_market_fixtures);
    h_restarted.wait_until(Duration::from_secs(3), |h2| {
        h2.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    });
    assert_eq!(h_restarted.shell.manager().active_id(), &ws_a);
    assert_eq!(h_restarted.market.take_load_calls(), vec![VenueId::Binance]);
    assert!(
        !h_restarted
            .shell
            .manually_disconnected()
            .contains(VenueId::Binance)
    );
}

#[test]
fn cancelled_unloaded_venue_resets_auto_connect_attempted_on_workspace_switch() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let ws1_id = WorkspaceId::new_static("ws-cancel-a");
    let ws2_id = WorkspaceId::new_static("ws-cancel-b");
    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let binance_tabs = InstrumentTabsConfig::<DefaultTabConfig>::single(InstrumentSelection::new(
        ListingKey::new(binance_spot, "BTC/USDT"),
    ));

    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1_id.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws1_id.clone(),
                name: SmolStr::new_static("Binance Desk"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: PaneId::new_static("pane-cancel-bin"),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.candlestick"),
                            config: Some(
                                VersionedWidgetConfig::encode(&binance_tabs).expect("tabs"),
                            ),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws2_id.clone(),
                name: SmolStr::new_static("Empty Desk"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec::empty(),
                },
            },
        ],
        widget_defaults: Default::default(),
    };

    let mut h = TestHarness::build_with_setup(false, None, fixed, Some(doc), setup_market_fixtures);
    h.wait_until(Duration::from_secs(3), |h| {
        h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    });
    assert_eq!(h.market.take_load_calls(), vec![VenueId::Binance]);
    assert!(h.shell.auto_connect_attempted().contains(VenueId::Binance));

    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loading);
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    h.click_node(h.shell.statusbar().right_slot_node());
    for _ in 0..10 {
        h.step_ms(16.0);
    }
    let card = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("connection center card");
    let cancel_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_visible_button_by_text(win, card, "Cancel").expect("cancel binance btn")
    };
    h.click_node(cancel_btn);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    for _ in 0..10 {
        h.step_ms(16.0);
    }

    assert_eq!(
        h.shell
            .services()
            .venue_directory
            .venue_state(VenueId::Binance),
        VenueLoadState::Unloaded
    );
    assert!(!h.shell.manually_disconnected().contains(VenueId::Binance));
    assert!(h.shell.auto_connect_attempted().contains(VenueId::Binance));

    for _ in 0..10 {
        h.step_ms(16.0);
    }
    assert!(
        h.market.take_load_calls().is_empty(),
        "auto_connect_attempted must prevent retry on frames while staying on WS1"
    );

    let primary = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    assert!(h.key_down(KeyCode::Digit2, primary));
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert_eq!(h.shell.manager().active_id(), &ws2_id);
    assert!(
        !h.shell.auto_connect_attempted().contains(VenueId::Binance),
        "switching workspace must reset auto_connect_attempted for Unloaded non-suppressed venue"
    );

    assert!(h.key_down(KeyCode::Digit1, primary));
    h.wait_until(Duration::from_secs(3), |h| {
        h.shell
            .services()
            .venue_directory
            .is_loaded(VenueId::Binance)
    });
    assert_eq!(h.shell.manager().active_id(), &ws1_id);
    assert_eq!(h.market.take_load_calls(), vec![VenueId::Binance]);
}
