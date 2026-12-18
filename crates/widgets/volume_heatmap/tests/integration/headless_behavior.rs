use std::{sync::Arc, time::Duration};

use i18n::locale::Locale;
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::ListingKey,
    market::Ticker,
    ports::VenueDirectory,
    venue::{ScopeDescriptor, VenueId, VenueMask, VenueRoute},
};
use parking_lot::Mutex;
use smol_str::SmolStr;
use ui::{
    app::Window,
    event::InputKind,
    finance::treemap::{TILE_PAD_X, TILE_PAD_Y},
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalRect, LogicalSize, px},
    resources::ResourceId,
    style::Cursor,
    text::shaper::TextShaper,
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    contract::Widget as _,
    headless::{
        assertions::{
            assert_contained_within, assert_contains_text, assert_has_a11y_role,
            assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
            assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
            find_node_by_a11y,
        },
        harness::WidgetHarness,
    },
    pane::{tree::SplitPlacement, workspace::StageEnv},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, VersionedWidgetConfig,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument, decode_or_default,
    },
    registry::WidgetRegistry,
    services::VenueHostRequest,
    status::ACTION_OPEN_CONNECTION_CENTER,
};
use widget_volume_heatmap::{
    config::VolumeHeatmapConfig,
    model::{HeatmapTiming, MAX_TICKERS_PER_ROUTE, MAX_TILE_LIMIT},
    widget::VolumeHeatmapWidget,
};

use crate::common::{
    ALL_TICKERS_CAPS, FakeHeatmapRig, build_multi_venue_rig, make_ticker, register_rig, spot_entry,
};

fn decode_saved_heatmap_config(harness: &WidgetHarness) -> VolumeHeatmapConfig {
    let doc = harness
        .spy
        .last_saved_document()
        .expect("saved workspace document");
    let entry = doc.entries.first().expect("workspace entry");
    fn find_widget(layout: &WorkspaceLayout) -> Option<VolumeHeatmapConfig> {
        match layout {
            WorkspaceLayout::Pane { pane } => match &pane.content {
                PaneContentSpec::Widget { widget_id, config }
                    if widget_id.as_str() == "kytrix.volume_heatmap" =>
                {
                    Some(decode_or_default::<VolumeHeatmapConfig>(config.clone()))
                }
                _ => None,
            },
            WorkspaceLayout::Split { head, tail, .. } => {
                find_widget(head).or_else(|| find_widget(tail))
            }
        }
    }
    find_widget(&entry.layout).expect("volume_heatmap pane in saved document")
}

fn treemap_tile_nodes(harness: &WidgetHarness) -> Vec<ui::headless::DomDumpNode> {
    let treemap_group = find_node_by_a11y(harness.window(), accesskit::Role::Group, "treemap")
        .expect("treemap group node");
    harness
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.parent == Some(treemap_group.id)
                && n.a11y_role == Some(accesskit::Role::Button)
        })
        .collect()
}

fn find_hover_card_root(window: &Window) -> Option<NodeId> {
    let portal = window.portal_root();
    let dom = ui::headless::dump_dom_nodes(window);
    dom.into_iter()
        .find(|n| n.parent == Some(portal) && (1000..2000).contains(&n.z_index))
        .map(|n| n.id)
}

fn hover_card_opacity(window: &Window, hc_root: NodeId) -> f32 {
    window.node_motion(hc_root).opacity.unwrap_or(0.0)
}

#[derive(Debug)]
struct HoverCardQuoteSnapshot {
    text: String,
    text_opacity: f32,
    empty_icon_opacity: f32,
    empty_icon_right: f32,
    cell_right: f32,
}

#[derive(Debug)]
struct HoverCardVenueSnapshot {
    venue_name: String,
    icon_id: ResourceId,
    usdt: HoverCardQuoteSnapshot,
    usdc: HoverCardQuoteSnapshot,
}

#[derive(Debug)]
struct HoverCardSnapshot {
    base: String,
    total: String,
    sections: Vec<HoverCardVenueSnapshot>,
}

fn snapshot_hover_card(window: &Window, hc_root: NodeId) -> HoverCardSnapshot {
    let children = window.children(hc_root);
    let header_row = children[0];
    let header_children = window.children(header_row);
    let base = window
        .text_content(header_children[0])
        .map_or_else(String::new, |t| t.text.to_string());
    let total = window
        .text_content(header_children[1])
        .map_or_else(String::new, |t| t.text.to_string());

    let read_quote = |row_node: NodeId| -> HoverCardQuoteSnapshot {
        let row_children = window.children(row_node);
        let cell = row_children[1];
        let cell_rect = window.node_geometry(cell).expect("cell geom").world_rect;
        let cell_children = window.children(cell);
        let value_node = cell_children[0];
        let empty_node = cell_children[1];
        let text = window
            .text_content(value_node)
            .map_or_else(String::new, |t| t.text.to_string());
        let text_opacity = window.visual_style(value_node).map_or(1.0, |v| v.opacity);
        let empty_icon_opacity = window.visual_style(empty_node).map_or(0.0, |v| v.opacity);
        let empty_rect = window
            .node_geometry(empty_node)
            .expect("empty icon geom")
            .world_rect;
        HoverCardQuoteSnapshot {
            text,
            text_opacity,
            empty_icon_opacity,
            empty_icon_right: empty_rect.right().0,
            cell_right: cell_rect.right().0,
        }
    };

    let mut sections = Vec::new();
    for &sec_root in &children[1..] {
        if window
            .layout_style(sec_root)
            .is_some_and(|ls| ls.is_display_none())
        {
            continue;
        }
        let sec_children = window.children(sec_root);
        let hdr_children = window.children(sec_children[1]);
        let icon_id = window
            .image_content(hdr_children[0])
            .expect("venue icon")
            .resource_id;
        let venue_name = window
            .text_content(hdr_children[1])
            .map_or_else(String::new, |t| t.text.to_string());
        sections.push(HoverCardVenueSnapshot {
            venue_name,
            icon_id,
            usdt: read_quote(sec_children[2]),
            usdc: read_quote(sec_children[3]),
        });
    }

    HoverCardSnapshot {
        base,
        total,
        sections,
    }
}

fn assert_all_visible_tiles_untruncated(harness: &WidgetHarness) {
    let window = harness.window();
    let tiles = treemap_tile_nodes(harness);
    let mut shaper = TextShaper::new();
    for tile in tiles {
        let children = window.children(tile.id);
        let title_node = children[0];
        let content = window.text_content(title_node).expect("title text content");
        assert!(
            !content.text.contains('…') && !content.text.contains("..."),
            "tile title must never truncate with ellipsis: {:?}",
            content.text
        );
        assert!(
            !content.text.contains('/'),
            "tile title must display base only without pair slash: {:?}",
            content.text
        );
        let style = content.style_override.as_ref().expect("tile title style");
        let shaped = shaper.shape(&content.text, &[], style, None);
        let avail_w = tile.width - 2.0 * TILE_PAD_X;
        let avail_h = tile.height - 2.0 * TILE_PAD_Y;
        assert!(
            shaped.width <= avail_w + 0.2 && shaped.height <= avail_h + 0.2,
            "tile title {:?} ({}x{}) overflowed inner ({}x{})",
            content.text,
            shaped.width,
            shaped.height,
            avail_w,
            avail_h
        );
        if let Some(&sub_node) = children.get(1)
            && window
                .layout_style(sub_node)
                .is_some_and(|ls| !ls.is_display_none())
            && let Some(sub) = window.text_content(sub_node)
        {
            assert!(
                !sub.text.contains('…') && !sub.text.contains("..."),
                "tile subtitle must never truncate: {:?}",
                sub.text
            );
        }
    }
}

#[test]
fn fresh_mount_defaults_empty_multiselect_cache_reuse_and_uncheck_zero_http() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetHarness::for_widget::<VolumeHeatmapWidget>(
        i18n_locales::catalog::embedded(),
        VolumeHeatmapConfig::default(),
        move |_rt, services, _host| {
            let rig = build_multi_venue_rig(&[
                ("BTC", "60000", "63000", "50000000", "30000000", "20000000"),
                ("ETH", "3000", "2900", "20000000", "15000000", "-"),
                ("SOL", "140", "154", "-", "10000000", "12000000"),
            ]);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    let rig = rig_slot.lock().clone().expect("rig");
    assert!(harness.pump_until_idle(60).idle);
    assert_eq!(rig.total_spot_fetches(), 0);
    assert_eq!(rig.total_perp_fetches(), 0);
    assert_contains_text(harness.window(), "Select at least one market");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "Select markets",
    );

    let _refresh_btn = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Button,
        "Refresh the volume heatmap now",
    )
    .expect("refresh button");
    harness.click_a11y(accesskit::Role::Button, "Refresh the volume heatmap now");
    harness.pump_frames(3, 16.6);
    assert_eq!(rig.total_spot_fetches(), 0);

    harness.click_a11y(accesskit::Role::ComboBox, "Select markets");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");

    harness.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    assert_eq!(rig.fetch_count(&rig.binance_spot), 1);
    assert_eq!(rig.fetch_count(&rig.okx_spot), 0);
    assert_eq!(rig.fetch_count(&rig.hl_spot), 0);
    assert_eq!(rig.total_perp_fetches(), 0);
    assert_not_contains_text(harness.window(), "SOL");

    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "SOL")
    });
    assert_eq!(rig.fetch_count(&rig.binance_spot), 1);
    assert_eq!(rig.fetch_count(&rig.okx_spot), 1);
    assert_eq!(rig.fetch_count(&rig.hl_spot), 0);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Binance +1");

    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.click_a11y(accesskit::Role::ListBoxOption, "Hyperliquid");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.pump_until(Duration::from_secs(3), |_| {
        rig.fetch_count(&rig.hl_spot) == 1
    });
    assert_eq!(rig.fetch_count(&rig.binance_spot), 1);
    assert_eq!(rig.fetch_count(&rig.okx_spot), 1);
    assert_eq!(rig.fetch_count(&rig.hl_spot), 1);
    assert_eq!(rig.total_perp_fetches(), 0);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Binance +2");

    let fetches_before_uncheck = rig.total_spot_fetches();
    harness.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    harness.pump_frames(3, 16.6);
    assert_eq!(rig.total_spot_fetches(), fetches_before_uncheck);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Binance +1");

    harness.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    harness.click_a11y(accesskit::Role::ListBoxOption, "Hyperliquid");
    harness.pump_frames(3, 16.6);
    assert_eq!(rig.total_spot_fetches(), fetches_before_uncheck);
    assert_contains_text(harness.window(), "Select at least one market");
    assert!(decode_saved_heatmap_config(&harness).venues.is_empty());
    assert!(harness.pump_until_idle(120).idle);

    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.click_a11y(accesskit::Role::ListBoxOption, "Hyperliquid");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC") && h.visible_texts().iter().any(|t| t == "SOL")
    });
    assert_eq!(rig.total_spot_fetches(), fetches_before_uncheck);
    assert_eq!(rig.fetch_count(&rig.hl_spot), 1);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Hyperliquid");
    assert_eq!(
        decode_saved_heatmap_config(&harness).venues,
        vec![VenueId::Hyperliquid]
    );
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn single_venue_connected_keeps_multiselect_enabled() {
    let mut harness = WidgetHarness::for_widget::<VolumeHeatmapWidget>(
        i18n_locales::catalog::embedded(),
        VolumeHeatmapConfig::default(),
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            rig.set_route_tickers(
                rig.binance_spot.clone(),
                vec![make_ticker(btc.key.clone(), "60000", "62000", "50000000")],
            );
            rig.load_binance(vec![btc], Vec::new());
            register_rig(services, &rig);
        },
    );

    assert!(harness.pump_until_idle(60).idle);
    harness.click_a11y(accesskit::Role::ComboBox, "Select markets");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
}

#[test]
fn manual_and_timer_refresh_strict_consistency_failure_and_timeout_recovery() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetHarness::for_widget::<VolumeHeatmapWidget>(
        i18n_locales::catalog::embedded(),
        VolumeHeatmapConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
        },
        move |_rt, services, _host| {
            let rig = build_multi_venue_rig(&[
                ("BTC", "60000", "64000", "100000000", "50000000", "-"),
                ("ETH", "3000", "3100", "60000000", "30000000", "-"),
            ]);
            register_rig(services, &rig);
            services.insert(Arc::new(HeatmapTiming {
                refresh_interval: Duration::from_millis(140),
                attempt_timeout: Duration::from_millis(80),
            }));
            *rig_init.lock() = Some(rig);
        },
    );

    let rig = rig_slot.lock().clone().expect("rig");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });

    let b_before = rig.fetch_count(&rig.binance_spot);
    let o_before = rig.fetch_count(&rig.okx_spot);
    harness.pump_until(Duration::from_secs(3), |_| {
        rig.fetch_count(&rig.binance_spot) > b_before && rig.fetch_count(&rig.okx_spot) > o_before
    });

    let b_manual = rig.fetch_count(&rig.binance_spot);
    let o_manual = rig.fetch_count(&rig.okx_spot);
    rig.set_route_error(rig.okx_spot.clone(), MarketError::ServiceClosed);
    harness.click_a11y(accesskit::Role::Button, "Refresh the volume heatmap now");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert!(rig.fetch_count(&rig.binance_spot) > b_manual);
    assert!(rig.fetch_count(&rig.okx_spot) > o_manual);
    assert_contains_text(harness.window(), "BTC");
    assert_contains_text(harness.window(), "ETH");
    assert_has_a11y_role(harness.window(), accesskit::Role::Alert, "");

    let okx_btc = ListingKey::new(rig.okx_spot.clone(), "BTC/USDT");
    let okx_eth = ListingKey::new(rig.okx_spot.clone(), "ETH/USDT");
    rig.set_route_tickers(
        rig.okx_spot.clone(),
        vec![
            make_ticker(okx_btc.clone(), "60000", "65000", "80000000"),
            make_ticker(okx_eth, "3000", "3200", "40000000"),
        ],
    );
    rig.set_delay_ms(200);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("did not answer"))
    });
    assert_contains_text(harness.window(), "BTC");

    rig.set_delay_ms(0);
    let okx_sol = spot_entry(&rig.okx_spot, "SOL", "USDT", "SOL-USDT");
    let o_entries = vec![
        spot_entry(&rig.okx_spot, "BTC", "USDT", "BTC-USDT"),
        spot_entry(&rig.okx_spot, "ETH", "USDT", "ETH-USDT"),
        okx_sol.clone(),
    ];
    rig.load_okx(o_entries, Vec::new());
    rig.set_route_tickers(
        rig.okx_spot.clone(),
        vec![
            make_ticker(okx_btc, "60000", "65000", "80000000"),
            make_ticker(okx_sol.key, "140", "160", "90000000"),
        ],
    );
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "SOL")
    });
    assert_not_contains_text(harness.window(), "Retry");
    assert_eq!(rig.total_perp_fetches(), 0);
}

#[test]
fn route_ticker_cap_and_empty_qualifying_data_states() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetHarness::for_widget::<VolumeHeatmapWidget>(
        i18n_locales::catalog::embedded(),
        VolumeHeatmapConfig {
            venues: vec![VenueId::Binance],
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            let btc = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            let usdc = spot_entry(&rig.binance_spot, "USDC", "USDT", "USDCUSDT");
            let over_cap: Vec<Ticker> = (0..=MAX_TICKERS_PER_ROUTE)
                .map(|i| {
                    let mut t = make_ticker(btc.key.clone(), "100", "110", "50000");
                    t.monotonic_id = Some(i as i64);
                    t
                })
                .collect();
            rig.set_route_tickers(rig.binance_spot.clone(), over_cap);
            rig.load_binance(vec![btc, usdc], Vec::new());
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("10001"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let rig = rig_slot.lock().clone().expect("rig");
    let usdc_key = ListingKey::new(rig.binance_spot.clone(), "USDC/USDT");
    rig.set_route_tickers(
        rig.binance_spot.clone(),
        vec![make_ticker(usdc_key, "1", "1", "50000000")],
    );
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("No data"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn dynamic_catalog_reconcile_never_autoselects_and_preserves_config_when_offline() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetHarness::for_widget::<VolumeHeatmapWidget>(
        i18n_locales::catalog::embedded(),
        VolumeHeatmapConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            let btc_b = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            let eth_o = spot_entry(&rig.okx_spot, "ETH", "USDT", "ETH-USDT");
            rig.set_route_tickers(
                rig.binance_spot.clone(),
                vec![make_ticker(btc_b.key.clone(), "60000", "63000", "80000000")],
            );
            rig.set_route_tickers(
                rig.okx_spot.clone(),
                vec![make_ticker(eth_o.key.clone(), "3000", "3200", "40000000")],
            );
            rig.load_binance(vec![btc_b], Vec::new());
            rig.load_okx(vec![eth_o], Vec::new());
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    let rig = rig_slot.lock().clone().expect("rig");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC") && h.visible_texts().iter().any(|t| t == "ETH")
    });

    let sol_hl = spot_entry(&rig.hl_spot, "SOL", "USDC", "SOLUSDC");
    rig.set_route_tickers(
        rig.hl_spot.clone(),
        vec![make_ticker(sol_hl.key.clone(), "140", "150", "90000000")],
    );
    rig.load_hyperliquid(vec![sol_hl], Vec::new());
    harness.bump_catalog();
    harness.pump_frames(4, 16.6);
    assert_not_contains_text(harness.window(), "SOL");
    assert_eq!(rig.fetch_count(&rig.hl_spot), 0);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Binance +1");

    rig.remove_venue(VenueId::Okx);
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        !h.visible_texts().iter().any(|t| t == "ETH")
    });
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<VolumeHeatmapWidget>(&harness.primary_pane)
            .expect("widget")
            .config()
            .venues,
        vec![VenueId::Binance, VenueId::Okx]
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Binance +1");

    let fetches_before_disconnect = rig.fetch_count(&rig.binance_spot);
    rig.clear_all();
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("No Market Connected"))
    });
    assert_contains_text(harness.window(), "Connect Binance");
    assert_contains_text(harness.window(), "Connect OKX");
    let w_cfg = harness
        .manager
        .stage()
        .pane_widget_ref::<VolumeHeatmapWidget>(&harness.primary_pane)
        .expect("widget")
        .config();
    assert_eq!(w_cfg.venues, vec![VenueId::Binance, VenueId::Okx]);

    let btc_b = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    rig.set_route_tickers(
        rig.binance_spot.clone(),
        vec![make_ticker(btc_b.key.clone(), "60000", "64000", "95000000")],
    );
    rig.load_binance(vec![btc_b.clone()], Vec::new());
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC") && h.visible_texts().iter().any(|t| t == "95M")
    });
    assert!(rig.fetch_count(&rig.binance_spot) > fetches_before_disconnect);

    let fetches_before_route_change = rig.fetch_count(&rig.binance_spot);
    let alt_spot = VenueRoute::new_static(VenueId::Binance, "spot-alt");
    let doge_alt = spot_entry(&alt_spot, "DOGE", "USDT", "DOGEUSDT");
    rig.set_route_tickers(
        alt_spot.clone(),
        vec![make_ticker(
            doge_alt.key.clone(),
            "0.20",
            "0.24",
            "45000000",
        )],
    );
    rig.upsert_venue(
        VenueId::Binance,
        vec![
            ScopeDescriptor {
                route: rig.binance_spot.clone(),
                capabilities: ALL_TICKERS_CAPS,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: alt_spot.clone(),
                capabilities: ALL_TICKERS_CAPS,
                has_catalog: true,
            },
        ],
        vec![btc_b, doge_alt],
    );
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "DOGE")
    });
    assert!(rig.fetch_count(&rig.binance_spot) > fetches_before_route_change);
    assert!(rig.fetch_count(&alt_spot) >= 1);
}

#[test]
fn tile_display_hover_card_flip_empty_icon_small_pane_and_visual_gates() {
    let mut harness = WidgetHarness::for_widget::<VolumeHeatmapWidget>(
        i18n_locales::catalog::embedded(),
        VolumeHeatmapConfig {
            venues: vec![VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid],
        },
        move |_rt, services, _host| {
            let rig = Arc::new(FakeHeatmapRig::new());
            let b_btc_usdt = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
            let b_btc_usdc = spot_entry(&rig.binance_spot, "BTC", "USDC", "BTCUSDC");
            let b_eth_usdt = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
            let b_sol_usdt = spot_entry(&rig.binance_spot, "SOL", "USDT", "SOLUSDT");

            let o_btc_usdt = spot_entry(&rig.okx_spot, "BTC", "USDT", "BTC-USDT");
            let h_btc_usdc = spot_entry(&rig.hl_spot, "BTC", "USDC", "BTCUSDC");

            rig.set_route_tickers(
                rig.binance_spot.clone(),
                vec![
                    make_ticker(b_btc_usdt.key.clone(), "60000", "65000", "120000000"),
                    make_ticker(b_btc_usdc.key.clone(), "60000", "65000", "80000000"),
                    make_ticker(b_eth_usdt.key.clone(), "3000", "2850", "90000000"),
                    make_ticker(b_sol_usdt.key.clone(), "150", "150", "30000000"),
                ],
            );
            rig.set_route_tickers(
                rig.okx_spot.clone(),
                vec![make_ticker(
                    o_btc_usdt.key.clone(),
                    "60000",
                    "64000",
                    "60000000",
                )],
            );
            rig.set_route_tickers(
                rig.hl_spot.clone(),
                vec![make_ticker(
                    h_btc_usdc.key.clone(),
                    "60000",
                    "64500",
                    "40000000",
                )],
            );

            rig.load_binance(
                vec![b_btc_usdt, b_btc_usdc, b_eth_usdt, b_sol_usdt],
                Vec::new(),
            );
            rig.load_okx(vec![o_btc_usdt], Vec::new());
            rig.load_hyperliquid(vec![h_btc_usdc], Vec::new());
            register_rig(services, &rig);
        },
    );

    harness.set_reduce_motion(true);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
            && h.visible_texts().iter().any(|t| t == "ETH")
            && h.visible_texts().iter().any(|t| t == "SOL")
    });
    assert!(harness.pump_until_idle(120).idle);

    assert_not_contains_text(harness.window(), "BTC/USDT");
    assert_not_contains_text(harness.window(), "…");
    assert_all_visible_tiles_untruncated(&harness);

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    let treemap_group = find_node_by_a11y(harness.window(), accesskit::Role::Group, "treemap")
        .expect("treemap group");
    let body_rect = LogicalRect::new(
        px(treemap_group.x),
        px(treemap_group.y),
        px(treemap_group.width),
        px(treemap_group.height),
    );
    let tiles = treemap_tile_nodes(&harness);
    assert_eq!(tiles.len(), 3);
    for tile in &tiles {
        assert_non_zero_area(harness.window(), tile.id);
        assert_contained_within(harness.window(), tile.id, pane_container, 2.0);
    }

    let btc_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC "))
        })
        .expect("btc tile")
        .clone();
    let eth_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("ETH "))
        })
        .expect("eth tile")
        .clone();

    let move_outcome = harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: ui::math::LogicalPoint::new(
                px(btc_tile.x + btc_tile.width * 0.5),
                px(btc_tile.y + btc_tile.height * 0.5),
            ),
            modifiers: ui::event::Modifiers::empty(),
        },
    );
    assert_eq!(move_outcome.cursor, Cursor::Default);
    harness.pump_frames(2, 16.6);

    harness.click(
        btc_tile.x + btc_tile.width * 0.5,
        btc_tile.y + btc_tile.height * 0.5,
    );
    assert!(harness.spy.picker_requests().is_empty());

    let hc_root = find_hover_card_root(harness.window()).expect("hover card root");
    assert!(hover_card_opacity(harness.window(), hc_root) > 0.9);
    let snap_btc = snapshot_hover_card(harness.window(), hc_root);
    assert_eq!(snap_btc.base, "BTC");
    assert_eq!(snap_btc.total, "300M");
    assert_eq!(snap_btc.sections.len(), 3);
    assert_eq!(snap_btc.sections[0].venue_name, "Binance");
    assert_eq!(
        snap_btc.sections[0].icon_id,
        IconName::BrandBinance.resource_id()
    );
    assert_eq!(snap_btc.sections[0].usdt.text, "120,000,000");
    assert!(snap_btc.sections[0].usdt.text_opacity > 0.9);
    assert!(snap_btc.sections[0].usdt.empty_icon_opacity < 0.05);
    assert_eq!(snap_btc.sections[0].usdc.text, "80,000,000");

    assert_eq!(snap_btc.sections[1].venue_name, "OKX");
    assert_eq!(
        snap_btc.sections[1].icon_id,
        IconName::BrandOkx.resource_id()
    );
    assert_eq!(snap_btc.sections[1].usdt.text, "60,000,000");
    assert!(snap_btc.sections[1].usdc.text_opacity < 0.05);
    assert!(snap_btc.sections[1].usdc.empty_icon_opacity > 0.9);
    assert!(
        (snap_btc.sections[1].usdc.empty_icon_right - snap_btc.sections[1].usdc.cell_right).abs()
            <= 1.0
    );

    assert_eq!(snap_btc.sections[2].venue_name, "Hyperliquid");
    assert_eq!(
        snap_btc.sections[2].icon_id,
        IconName::BrandHyperliquid.resource_id()
    );
    assert!(snap_btc.sections[2].usdt.empty_icon_opacity > 0.9);
    assert_eq!(snap_btc.sections[2].usdc.text, "40,000,000");

    harness.hover(
        eth_tile.x + eth_tile.width * 0.5,
        eth_tile.y + eth_tile.height * 0.5,
    );
    harness.pump_frames(2, 16.6);
    let snap_eth = snapshot_hover_card(harness.window(), hc_root);
    assert_eq!(snap_eth.base, "ETH");
    assert_eq!(snap_eth.total, "90M");
    assert_eq!(snap_eth.sections.len(), 3);
    assert_eq!(snap_eth.sections[0].venue_name, "Binance");
    assert_eq!(snap_eth.sections[0].usdt.text, "90,000,000");
    assert!(snap_eth.sections[0].usdc.empty_icon_opacity > 0.9);
    assert!(snap_eth.sections[1].usdt.empty_icon_opacity > 0.9);
    assert!(snap_eth.sections[2].usdc.empty_icon_opacity > 0.9);

    let right_tile = tiles
        .iter()
        .max_by(|a, b| (a.x + a.width).total_cmp(&(b.x + b.width)))
        .expect("rightmost tile");
    let edge_x = (right_tile.x + right_tile.width - 6.0).max(right_tile.x + 2.0);
    let edge_y = (right_tile.y + right_tile.height - 6.0).max(right_tile.y + 2.0);
    harness.hover(edge_x, edge_y);
    harness.pump_frames(2, 16.6);
    let hc_rect = harness
        .window()
        .node_geometry(hc_root)
        .expect("hc geom")
        .world_rect;
    assert!(
        hc_rect.right().0 <= edge_x + 1.0,
        "hover card must flip left near right edge: {hc_rect:?} vs cursor_x={edge_x}"
    );
    assert!(hc_rect.bottom().0 <= 800.0 - 7.5);
    assert!(hc_rect.origin.x.0 >= 7.5);

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frames(2, 16.6);
    assert!(hover_card_opacity(harness.window(), hc_root) < 0.05);

    let intl_img = harness.readback();
    assert_not_blank(&intl_img);
    assert_region_non_uniform(&intl_img, body_rect);
    assert_no_visible_text_overlap(harness.window());

    harness.set_market_scheme(MarketColorScheme::Asia);
    harness.pump_frames(2, 16.6);
    let asia_img = harness.readback();
    assert_region_changed(&intl_img, &asia_img, body_rect, 0.20);
    harness.set_market_scheme(MarketColorScheme::International);

    harness.set_language(Locale::ZhCn);
    harness.pump_frames(2, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "币安 +2");
    assert_no_visible_text_overlap(harness.window());
    harness.set_language(Locale::En);

    harness.run_standard_ui_gates();

    harness.click_a11y(accesskit::Role::ComboBox, "Binance +2");
    harness.click_a11y(accesskit::Role::ListBoxOption, "Hyperliquid");
    harness.key_tap(ui::event::KeyCode::Escape, ui::event::Modifiers::empty());
    assert!(harness.pump_until_idle(60).idle);

    harness.resize(320.0, 200.0);
    harness.pump_frames(3, 16.6);
    harness.hover(2.0, 2.0);
    let small_tiles = treemap_tile_nodes(&harness);
    assert!(!small_tiles.is_empty());
    let st0 = &small_tiles[0];
    harness.hover(st0.x + st0.width * 0.5, st0.y + st0.height * 0.5);
    harness.pump_frames(2, 16.6);
    let small_hc_rect = harness
        .window()
        .node_geometry(hc_root)
        .expect("small hc geom")
        .world_rect;
    assert!(
        small_hc_rect.origin.x.0 >= 0.0 && small_hc_rect.right().0 <= 320.0,
        "small_hc_rect x out of 320 bounds: {small_hc_rect:?}, opacity={}, st0={st0:?}",
        hover_card_opacity(harness.window(), hc_root)
    );
    assert!(
        small_hc_rect.origin.y.0 >= 0.0 && small_hc_rect.bottom().0 <= 200.0,
        "small_hc_rect y out of 200 bounds: {small_hc_rect:?}, opacity={}",
        hover_card_opacity(harness.window(), hc_root)
    );
    assert_all_visible_tiles_untruncated(&harness);
    assert_not_blank(&harness.readback());
}

#[test]
fn dynamic_top_k_capacity_sweep_and_zero_truncation() {
    let coins: Vec<(&str, &str, &str, &str, &str, &str)> = (0..40)
        .map(|i| {
            let base: &'static str = match i {
                0 => "BTC",
                1 => "ETH",
                2 => "1000PEPE",
                3 => "FARTCOIN",
                4 => "SHIBAINU",
                5 => "SOL",
                _ => Box::leak(format!("ASSET{i:02}").into_boxed_str()),
            };
            let vol: &'static str = Box::leak(format!("{}", (50 - i) * 1_000_000).into_boxed_str());
            (base, "100", "105", vol, "-", "-")
        })
        .collect();

    let mut harness = WidgetHarness::for_widget::<VolumeHeatmapWidget>(
        i18n_locales::catalog::embedded(),
        VolumeHeatmapConfig {
            venues: vec![VenueId::Binance],
        },
        move |_rt, services, _host| {
            let rig = build_multi_venue_rig(&coins);
            register_rig(services, &rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    assert!(harness.pump_until_idle(60).idle);

    let k_large = treemap_tile_nodes(&harness).len();
    assert!((20..=MAX_TILE_LIMIT).contains(&k_large));
    assert_all_visible_tiles_untruncated(&harness);
    assert_no_visible_text_overlap(harness.window());

    harness.resize(640.0, 400.0);
    harness.pump_frames(3, 16.6);
    let k_med = treemap_tile_nodes(&harness).len();
    assert_all_visible_tiles_untruncated(&harness);
    assert_no_visible_text_overlap(harness.window());

    harness.resize(320.0, 200.0);
    harness.pump_frames(3, 16.6);
    let k_small = treemap_tile_nodes(&harness).len();
    assert_all_visible_tiles_untruncated(&harness);
    assert_no_visible_text_overlap(harness.window());

    assert!(k_small < k_med && k_med <= k_large && k_large <= MAX_TILE_LIMIT);

    harness.resize(1280.0, 800.0);
    harness.pump_frames(3, 16.6);
    let k_restored = treemap_tile_nodes(&harness).len();
    assert_eq!(k_restored, k_large);
    assert_all_visible_tiles_untruncated(&harness);
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn workspace_sash_drag_pane_move_and_warm_restore_zero_network_fetch() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<VolumeHeatmapWidget>()
        .expect("register volume_heatmap");

    let heatmap_pane_id = PaneId::generate();
    let neighbor_pane_id = PaneId::generate();
    let cfg = VolumeHeatmapConfig {
        venues: vec![VenueId::Binance],
    };
    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
    let ws1_id = WorkspaceId::generate();
    let ws2_id = WorkspaceId::generate();

    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1_id.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws1_id.clone(),
                name: SmolStr::new_static("Split"),
                layout: WorkspaceLayout::Split {
                    orientation: SplitOrientation::Horizontal,
                    ratio: widget::persistence::SplitRatio::new(0.70).unwrap(),
                    head: Box::new(WorkspaceLayout::Pane {
                        pane: PaneSpec {
                            id: heatmap_pane_id.clone(),
                            content: PaneContentSpec::Widget {
                                widget_id: SmolStr::new_static("kytrix.volume_heatmap"),
                                config: Some(encoded),
                            },
                            follow_group: None,
                        },
                    }),
                    tail: Box::new(WorkspaceLayout::Pane {
                        pane: PaneSpec {
                            id: neighbor_pane_id.clone(),
                            content: PaneContentSpec::Empty,
                            follow_group: None,
                        },
                    }),
                },
            },
            WorkspaceEntry {
                id: ws2_id.clone(),
                name: SmolStr::new_static("Empty"),
                layout: WorkspaceLayout::single_empty_pane(),
            },
        ],
        widget_defaults: Default::default(),
    };

    let coins: Vec<(&str, &str, &str, &str, &str, &str)> = (0..30)
        .map(|i| {
            let base: &'static str = if i == 0 {
                "BTC"
            } else {
                Box::leak(format!("T{i:02}LONGSYM").into_boxed_str())
            };
            let vol: &'static str = Box::leak(format!("{}", (40 - i) * 1_000_000).into_boxed_str());
            (base, "100", "105", vol, "-", "-")
        })
        .collect();

    let rig_slot: Arc<Mutex<Option<Arc<FakeHeatmapRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, _host| {
            let rig = build_multi_venue_rig(&coins);
            register_rig(services, &rig);
            *rig_init.lock() = Some(rig);
        },
    );

    harness.primary_pane = heatmap_pane_id.clone();
    harness.set_reduce_motion(true);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    assert!(harness.pump_until_idle(60).idle);

    let initial_tiles = treemap_tile_nodes(&harness);
    let initial_k = initial_tiles.len();
    let hc_root = find_hover_card_root(harness.window()).expect("hover card root");
    let btc_tile = initial_tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC "))
        })
        .expect("btc tile");
    harness.hover(
        btc_tile.x + btc_tile.width * 0.5,
        btc_tile.y + btc_tile.height * 0.5,
    );
    harness.pump_frames(2, 16.6);
    assert!(hover_card_opacity(harness.window(), hc_root) > 0.9);

    let split_id = harness.manager.stage().tree().split_ids()[0];
    let sash = harness.manager.stage().sash_node(split_id).expect("sash");
    let sash_rect = harness.rect_of(sash);
    let sx = sash_rect.origin.x.0 + sash_rect.size.width.0 * 0.5;
    let sy = sash_rect.origin.y.0 + sash_rect.size.height.0 * 0.5;
    harness.drag((sx, sy), (360.0, sy), 4);
    harness.pump_frames(4, 16.6);

    assert!(
        hover_card_opacity(harness.window(), hc_root) < 0.05,
        "sash drag resize must immediately dismiss HoverCard"
    );
    let shrunk_tiles = treemap_tile_nodes(&harness);
    assert!(shrunk_tiles.len() <= initial_k);
    assert_all_visible_tiles_untruncated(&harness);

    let shrunk_btc = shrunk_tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC "))
        })
        .expect("shrunk btc");
    harness.hover(
        shrunk_btc.x + shrunk_btc.width * 0.5,
        shrunk_btc.y + shrunk_btc.height * 0.5,
    );
    harness.pump_frames(2, 16.6);
    assert!(hover_card_opacity(harness.window(), hc_root) > 0.9);

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.stage_mut().swap_panes(
            &heatmap_pane_id,
            &neighbor_pane_id,
            window,
            reactive,
            &harness.host,
        ));
    }
    harness.pump_frames(4, 16.6);
    assert!(
        hover_card_opacity(harness.window(), hc_root) < 0.05,
        "pane move changing origin must immediately dismiss HoverCard"
    );

    let rig = rig_slot.lock().clone().expect("rig");
    let fetches_before_switch = rig.total_spot_fetches();
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws2_id,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_not_contains_text(harness.window(), "BTC");

    let unblock = rig.block_binance_guard();
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws1_id,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "BTC");
    assert_eq!(rig.total_spot_fetches(), fetches_before_switch);

    drop(unblock);
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let mut env = StageEnv::new(window, reactive, &harness.registry, &harness.host);
        let _ = harness.manager.split_pane(
            &heatmap_pane_id,
            SplitOrientation::Vertical,
            SplitPlacement::After,
            &mut env,
        );
    }
    harness.pump_frames(4, 16.6);
    assert_all_visible_tiles_untruncated(&harness);
    assert_not_blank(&harness.readback());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn co_occurring_body_dirty_and_hover_move_opens_hover_card_immediately() {
    let mut harness = WidgetHarness::for_widget::<VolumeHeatmapWidget>(
        i18n_locales::catalog::embedded(),
        VolumeHeatmapConfig {
            venues: vec![VenueId::Binance],
        },
        move |_rt, services, _host| {
            let rig = build_multi_venue_rig(&[
                ("BTC", "60000", "64000", "200000000", "-", "-"),
                ("ETH", "3000", "3100", "60000000", "-", "-"),
            ]);
            register_rig(services, &rig);
        },
    );

    harness.set_reduce_motion(true);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    assert!(harness.pump_until_idle(60).idle);

    let hc_root = find_hover_card_root(harness.window()).expect("hover card root");
    assert!(hover_card_opacity(harness.window(), hc_root) < 0.05);

    harness.headless.resize_window(
        harness.win,
        LogicalSize::new(px(900.0), px(600.0)),
        ui::math::ScaleFactor::ONE,
    );
    harness.pump_frame(16.6);

    let tiles = treemap_tile_nodes(&harness);
    let btc_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC "))
        })
        .expect("btc tile");
    let pos = ui::math::LogicalPoint::new(
        px(btc_tile.x + btc_tile.width * 0.4),
        px(btc_tile.y + btc_tile.height * 0.4),
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: pos,
            modifiers: ui::event::Modifiers::empty(),
        },
    );
    harness.pump_frame(16.6);

    assert!(
        hover_card_opacity(harness.window(), hc_root) > 0.9,
        "HoverCard must open immediately when body_dirty and HoverTile/PointerMove coincide in the same poll_async drain"
    );
}

#[test]
fn venue_lifecycle_referenced_venues_static_multiselect_and_notice_actions() {
    let rig = Arc::new(FakeHeatmapRig::new());
    let rig_srv = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_widget::<VolumeHeatmapWidget>(
        i18n_locales::catalog::embedded(),
        VolumeHeatmapConfig::default(),
        move |_rt, services, _host| {
            register_rig(services, &rig_srv);
        },
    );

    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<VolumeHeatmapWidget>(&harness.primary_pane)
            .expect("vh")
            .referenced_venues(),
        VenueMask::EMPTY
    );
    assert_contains_text(harness.window(), "No Market Connected");
    assert_contains_text(harness.window(), "Connect Binance");
    assert_contains_text(harness.window(), "Connect OKX");
    assert_contains_text(harness.window(), "Connect Hyperliquid");

    harness.click_a11y(accesskit::Role::Button, "Connect Hyperliquid");
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness.spy.venue_requests(),
        vec![VenueHostRequest::Connect(VenueId::Hyperliquid)]
    );

    harness.trigger_surface_action(&harness.primary_pane.clone(), ACTION_OPEN_CONNECTION_CENTER);
    assert_eq!(
        harness.spy.venue_requests().last(),
        Some(&VenueHostRequest::OpenConnectionCenter)
    );

    harness.click_a11y(accesskit::Role::ComboBox, "Select markets");
    harness.pump_until_idle(30);
    harness.click_a11y(accesskit::Role::ListBoxOption, "Hyperliquid");
    harness.pump_until_idle(30);

    let w = harness
        .manager
        .stage()
        .pane_widget_ref::<VolumeHeatmapWidget>(&harness.primary_pane)
        .expect("vh");
    assert_eq!(w.config().venues, vec![VenueId::Hyperliquid]);
    assert_eq!(
        w.referenced_venues(),
        VenueMask::single(VenueId::Hyperliquid)
    );
    assert_eq!(
        harness.spy.venue_requests(),
        vec![
            VenueHostRequest::Connect(VenueId::Hyperliquid),
            VenueHostRequest::OpenConnectionCenter,
            VenueHostRequest::Connect(VenueId::Hyperliquid),
        ]
    );
    assert_contains_text(harness.window(), "Hyperliquid Disconnected");

    harness.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loading);
    assert_contains_text(harness.window(), "Connecting Hyperliquid");

    let sol_hl = spot_entry(&rig.hl_spot, "SOL", "USDC", "SOLUSDC");
    rig.set_route_tickers(
        rig.hl_spot.clone(),
        vec![make_ticker(sol_hl.key.clone(), "140", "150", "90000000")],
    );
    rig.load_hyperliquid(vec![sol_hl], Vec::new());
    harness.bump_catalog();
    harness.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "SOL")
    });

    rig.clear_all();
    harness.bump_catalog();
    harness.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Unloaded);
    assert_contains_text(harness.window(), "Hyperliquid Disconnected");
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<VolumeHeatmapWidget>(&harness.primary_pane)
            .expect("vh")
            .config()
            .venues,
        vec![VenueId::Hyperliquid]
    );
}

#[test]
fn multi_venue_notice_actions_and_inmemory_rapid_cycle_preserve_venues_and_resume() {
    let rig = Arc::new(FakeHeatmapRig::new());
    let btc_bin = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let eth_okx = spot_entry(&rig.okx_spot, "ETH", "USDT", "ETH-USDT");
    rig.set_route_tickers(
        rig.binance_spot.clone(),
        vec![make_ticker(
            btc_bin.key.clone(),
            "60000",
            "65000",
            "120000000",
        )],
    );
    rig.set_route_tickers(
        rig.okx_spot.clone(),
        vec![make_ticker(eth_okx.key.clone(), "3000", "3200", "90000000")],
    );
    rig.hub.set_venue_load_fixture(
        VenueId::Binance,
        vec![ScopeDescriptor {
            route: rig.binance_spot.clone(),
            capabilities: ALL_TICKERS_CAPS,
            has_catalog: true,
        }],
        vec![btc_bin],
    );
    rig.hub.set_venue_load_fixture(
        VenueId::Okx,
        vec![ScopeDescriptor {
            route: rig.okx_spot.clone(),
            capabilities: ALL_TICKERS_CAPS,
            has_catalog: true,
        }],
        vec![eth_okx],
    );

    let rig_empty = Arc::clone(&rig);
    let empty_h = WidgetHarness::for_widget::<VolumeHeatmapWidget>(
        i18n_locales::catalog::embedded(),
        VolumeHeatmapConfig::default(),
        move |_rt, services, _host| {
            register_rig(services, &rig_empty);
        },
    );
    assert!(empty_h.spy.venue_requests().is_empty());

    let rig_srv = Arc::clone(&rig);
    let mut h = WidgetHarness::for_widget::<VolumeHeatmapWidget>(
        i18n_locales::catalog::embedded(),
        VolumeHeatmapConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
        },
        move |_rt, services, _host| {
            register_rig(services, &rig_srv);
        },
    );
    assert!(h.spy.venue_requests().is_empty());
    assert_contains_text(h.window(), "No Market Connected");
    assert_contains_text(h.window(), "Connect Binance");
    assert_contains_text(h.window(), "Connect OKX");

    h.click_a11y(accesskit::Role::Button, "Connect Binance");
    h.click_a11y(accesskit::Role::Button, "Connect OKX");
    h.pump_frames(2, 16.6);
    assert_eq!(
        h.spy.venue_requests(),
        vec![
            VenueHostRequest::Connect(VenueId::Binance),
            VenueHostRequest::Connect(VenueId::Okx),
        ]
    );

    for cycle in 0..2 {
        h.runtime
            .block_on(rig.hub.load(VenueId::Binance))
            .expect("load binance");
        h.runtime
            .block_on(rig.hub.load(VenueId::Okx))
            .expect("load okx");
        h.sync_venue_directory(&rig.hub);
        h.bump_catalog();
        h.pump_until(Duration::from_secs(3), |harness| {
            let texts = harness.visible_texts();
            texts.iter().any(|t| t == "BTC") && texts.iter().any(|t| t == "ETH")
        });

        h.runtime.block_on(rig.hub.disconnect(VenueId::Binance));
        h.runtime.block_on(rig.hub.disconnect(VenueId::Okx));
        h.sync_venue_directory(&rig.hub);
        h.bump_catalog();
        h.pump_frames(3, 16.6);
        assert_contains_text(h.window(), "No Market Connected");

        h.set_venue_needs_credentials(VenueId::Binance, true);
        h.pump_frames(2, 16.6);
        h.set_venue_needs_credentials(VenueId::Binance, false);
        h.pump_frames(2, 16.6);
        if cycle == 0 {
            assert_contains_text(h.window(), "Connect Binance");
            assert_contains_text(h.window(), "Connect OKX");
        }

        let cfg = h
            .manager
            .stage()
            .pane_widget_ref::<VolumeHeatmapWidget>(&h.primary_pane)
            .expect("vh")
            .config();
        assert_eq!(cfg.venues, vec![VenueId::Binance, VenueId::Okx]);
    }

    h.runtime
        .block_on(rig.hub.load(VenueId::Binance))
        .expect("reload binance");
    h.runtime
        .block_on(rig.hub.load(VenueId::Okx))
        .expect("reload okx");
    h.sync_venue_directory(&rig.hub);
    h.bump_catalog();
    h.pump_until(Duration::from_secs(3), |harness| {
        let texts = harness.visible_texts();
        texts.iter().any(|t| t == "BTC") && texts.iter().any(|t| t == "ETH")
    });
    assert_not_contains_text(h.window(), "No Market Connected");
}
