use std::{sync::Arc, time::Duration};

use data_core::decimal::Decimal;
use market_model::venue::VenueId;
use smol_str::SmolStr;
use ui::{
    event::{InputKind, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    text::shaper::TextShaper,
};
use widget::{
    headless::{assertions::find_node_by_a11y, harness::WidgetHarness},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_volume_heatmap::{
    config::VolumeHeatmapConfig,
    model::{HeatmapTiming, format_countdown},
    widget::VolumeHeatmapWidget,
};

use crate::common::{
    FakeHeatmapRig, count_truncation_violations, make_ticker_dec, perp_entry, register_rig,
    spot_entry, treemap_tile_nodes,
};

fn build_perf_rig(base_count: usize) -> Arc<FakeHeatmapRig> {
    let rig = Arc::new(FakeHeatmapRig::new());
    let mut listings_b = Vec::new();
    let mut listings_o = Vec::new();
    let mut listings_h = Vec::new();
    let mut b_tickers = Vec::new();
    let mut o_tickers = Vec::new();
    let mut h_tickers = Vec::new();

    for i in 0..base_count {
        let base = match i {
            0 => SmolStr::new_static("BTC"),
            1 => SmolStr::new_static("ETH"),
            _ => SmolStr::from(format!("C{i:02}")),
        };
        let open = Decimal::from(100u64);
        let last = if i % 2 == 0 {
            Decimal::from(108u64)
        } else {
            Decimal::from(94u64)
        };
        let vol = Decimal::from((500_000_000.0 / ((i as f64) + 1.0).powf(0.6)) as u64);

        let be_u = spot_entry(&rig.binance_spot, &base, "USDT", &format!("{base}USDT"));
        b_tickers.push(make_ticker_dec(
            be_u.key.clone(),
            Some(1),
            open,
            last,
            Some(vol),
        ));
        listings_b.push(be_u);

        if i != 1 {
            let be_c = spot_entry(&rig.binance_spot, &base, "USDC", &format!("{base}USDC"));
            b_tickers.push(make_ticker_dec(
                be_c.key.clone(),
                Some(1),
                open,
                last,
                Some(vol / Decimal::from(2)),
            ));
            listings_b.push(be_c);

            let oe_u = spot_entry(&rig.okx_spot, &base, "USDT", &format!("{base}-USDT"));
            o_tickers.push(make_ticker_dec(
                oe_u.key.clone(),
                Some(1),
                open,
                last,
                Some(vol / Decimal::from(3)),
            ));
            listings_o.push(oe_u);
        }

        if i % 3 == 0 {
            let he_c = spot_entry(&rig.hl_spot, &base, "USDC", &format!("{base}USDC"));
            h_tickers.push(make_ticker_dec(
                he_c.key.clone(),
                Some(1),
                open,
                last,
                Some(vol / Decimal::from(4)),
            ));
            listings_h.push(he_c);
        }
    }

    let bp = perp_entry(&rig.binance_perp, "BTC", "BTCUSDT");
    let os = perp_entry(&rig.okx_swap, "ETH", "ETH-USDT-SWAP");
    let hp = perp_entry(&rig.hl_perp, "SOL", "SOL-PERP");

    rig.set_route_tickers(rig.binance_spot.clone(), b_tickers);
    rig.set_route_tickers(rig.okx_spot.clone(), o_tickers);
    rig.set_route_tickers(rig.hl_spot.clone(), h_tickers);
    rig.load_binance(listings_b, vec![bp]);
    rig.load_okx(listings_o, vec![os]);
    rig.load_hyperliquid(listings_h, vec![hp]);
    rig
}

#[test]
fn volume_heatmap_structural_invariants() {
    let rig = build_perf_rig(60);
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<VolumeHeatmapWidget>()
        .expect("register volume_heatmap");
    let pane_id = PaneId::generate();
    let cfg = VolumeHeatmapConfig {
        venues: vec![VenueId::Binance, VenueId::Okx],
    };
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.volume_heatmap"),
            config: Some(VersionedWidgetConfig::encode(&cfg).expect("encode")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PerfVhm"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };

    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_, services, _| {
            register_rig(services, &rig_setup);
            services.insert(Arc::new(HeatmapTiming {
                refresh_interval: Duration::from_secs(10),
                attempt_timeout: Duration::from_secs(5),
            }));
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC") && h.visible_texts().iter().any(|t| t == "ETH")
    });
    let _ = harness.readback();
    harness.pump_until_idle(60);

    let mut max_rendered_tiles = treemap_tile_nodes(&harness).len() as u64;
    let mut shaper = TextShaper::new();
    let mut trunc_violations = count_truncation_violations(&harness, &mut shaper);

    let baseline_nodes_resize = harness.window().live_node_count();
    let mut resize_dom_delta = 0u64;
    for (w, h) in [
        (1920.0f32, 1080.0f32),
        (900.0, 600.0),
        (640.0, 400.0),
        (320.0, 200.0),
        (1280.0, 800.0),
    ] {
        harness.resize(w, h);
        harness.pump_frames(3, 16.6);
        max_rendered_tiles = max_rendered_tiles.max(treemap_tile_nodes(&harness).len() as u64);
        trunc_violations += count_truncation_violations(&harness, &mut shaper);
        let cur = harness.window().live_node_count();
        resize_dom_delta = resize_dom_delta.max(cur.abs_diff(baseline_nodes_resize) as u64);
    }
    harness.pump_until_idle(60);

    let tiles = treemap_tile_nodes(&harness);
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

    let btc_cx = btc_tile.x + btc_tile.width * 0.5;
    let btc_cy = btc_tile.y + btc_tile.height * 0.5;
    let eth_cx = eth_tile.x + eth_tile.width * 0.5;
    let eth_cy = eth_tile.y + eth_tile.height * 0.5;

    harness.hover(btc_cx, btc_cy);
    harness.pump_until_idle(40);

    let baseline_nodes_hover = harness.window().live_node_count();
    let mut hover_move_layout_passes = 0u64;
    let mut hover_move_dom_delta = 0u64;
    for move_step in 1..=25usize {
        let dx = if move_step.is_multiple_of(2) {
            12.0
        } else {
            -12.0
        };
        let dy = if move_step.is_multiple_of(3) {
            8.0
        } else {
            -8.0
        };
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(btc_cx + dx), px(btc_cy + dy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        hover_move_layout_passes += u64::from(out.did_layout);
        let cur = harness.window().live_node_count();
        hover_move_dom_delta = hover_move_dom_delta.max(cur.abs_diff(baseline_nodes_hover) as u64);
    }

    let mut hover_switch_layout_passes = 0u64;
    for switch_step in 1..=25usize {
        let (tx, ty) = if switch_step.is_multiple_of(2) {
            (btc_cx, btc_cy)
        } else {
            (eth_cx, eth_cy)
        };
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(tx), px(ty)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        hover_switch_layout_passes += u64::from(out.did_layout);
    }

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(40);

    let cd_box =
        find_node_by_a11y(harness.window(), accesskit::Role::Status, "").expect("countdown box");
    let cd_text = harness.window().children(cd_box.id)[0];
    let mut cd_layout_passes = 0u64;
    for cd_seq in 1..=21u64 {
        let ms = ((59 - (cd_seq % 50)) * 1_000) as i64;
        let label = format_countdown(ms);
        {
            let win = harness.headless.window_mut(harness.win).expect("window");
            win.set_text_paint_only(cd_text, label.clone());
            win.set_a11y_label(cd_box.id, label.clone());
            win.set_a11y_value(cd_box.id, Some(label));
        }
        let out = harness.pump_frame(16.6);
        cd_layout_passes += u64::from(out.did_layout);
    }

    let fetches_before_uncheck = rig.total_spot_fetches();
    harness.click_a11y(accesskit::Role::ComboBox, "Binance +1");
    harness.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    harness.pump_frames(3, 16.6);
    let uncheck_http_fetches = (rig.total_spot_fetches() - fetches_before_uncheck) as u64;
    let perp_http_fetches = rig.total_perp_fetches() as u64;

    assert_eq!(hover_move_layout_passes, 0, "vhm_hover_move_layout_passes");
    assert_eq!(
        hover_switch_layout_passes, 0,
        "vhm_hover_switch_tile_layout_passes"
    );
    assert_eq!(hover_move_dom_delta, 0, "vhm_hover_move_dom_node_delta");
    assert_eq!(resize_dom_delta, 0, "vhm_resize_sweep_dom_node_delta");
    assert_eq!(cd_layout_passes, 0, "vhm_countdown_tick_layout_passes");
    assert_eq!(uncheck_http_fetches, 0, "vhm_uncheck_venue_http_fetches");
    assert_eq!(perp_http_fetches, 0, "vhm_perp_route_http_fetches");
    assert!(max_rendered_tiles <= 30, "vhm_max_rendered_tiles");
    assert_eq!(trunc_violations, 0, "vhm_zero_base_truncation_violations");
}
