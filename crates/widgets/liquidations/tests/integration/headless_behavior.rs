use std::{sync::Arc, time::Duration};

use data_core::stream::StreamCloseReason;
use i18n::locale::Locale;
use market_model::{
    error::{MarketError, VenueLoadState},
    market::PositionSide,
    ports::VenueDirectory,
    venue::{ScopeDescriptor, VenueId, VenueMask},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    chart::ChartLayer,
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    kit::icon::IconName,
    math::{CornerRadii, LogicalPoint, LogicalSize, px},
    text::shaper::{TextAlign, TextOverflow},
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    contract::Widget,
    headless::{
        assertions::{
            assert_contained_within, assert_contains_text, assert_has_a11y_role,
            assert_no_visible_text_overlap, assert_not_blank, assert_not_contains_text,
            find_node_by_a11y, find_node_by_text,
        },
        harness::WidgetHarness,
    },
    services::VenueHostRequest,
    status::ACTION_OPEN_CONNECTION_CENTER,
};
use widget_liquidations::{
    config::{LiquidationsConfig, LiquidationsDisplayMode, MinNotionalFilter, StatsTimeWindow},
    engine::StreamLane,
    format::format_time_sec,
    sound::AlertToneKind,
    view::{HOVER_CARD_WIDTH_PX, UnifiedWidthTier, filter_control_height},
    widget::LiquidationsWidget,
};

use crate::core_math::{
    FakeLiquidationsRig, SpySoundPlayer, binance_perp_listing, binance_spot_listing, make_harness,
    okx_inverse_swap_listing, okx_linear_swap_listing, sym, ts,
};

fn widget_ref(h: &WidgetHarness) -> &LiquidationsWidget {
    h.manager
        .stage()
        .pane_widget_ref::<LiquidationsWidget>(&h.primary_pane)
        .expect("force_order widget mounted")
}

fn right_click(h: &mut WidgetHarness, x: f32, y: f32) {
    let pos = LogicalPoint::new(px(x), px(y));
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: pos,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
}

fn open_filter_popover(h: &mut WidgetHarness) {
    let btn = widget_ref(h).filter_btn_node();
    h.click_node(btn);
    h.pump_until_idle(40);
    assert!(widget_ref(h).is_filter_popup_open());
}

fn open_symbol_picker_from_toolbar(h: &mut WidgetHarness) {
    open_filter_popover(h);
    let sel_btn = widget_ref(h)
        .filter_popover_select_symbols_btn()
        .expect("select symbols btn");
    h.click_node(sel_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(h).symbol_picker().is_some());
    assert!(!widget_ref(h).is_filter_popup_open());
}

fn is_descendant(window: &ui::app::Window, mut node: NodeId, ancestor: NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(parent) = window.parent(node) else {
            return false;
        };
        node = parent;
    }
}

fn drag_fo_scrollbar(
    harness: &mut WidgetHarness,
    sb: &ui::controls::scrollbar::OverlayScrollbarHandle,
    dy: f32,
) {
    let dpr = harness.window().scale().value().max(1.0);
    let hit_ov = harness
        .window()
        .node_motion(sb.hit_target())
        .rect_override()
        .expect("hit target rect");
    let cx = (hit_ov[0] + hit_ov[2] * 0.5) / dpr;
    let cy = (hit_ov[1] + hit_ov[3] * 0.5) / dpr;
    let start = LogicalPoint::new(px(cx), px(cy));
    let end = LogicalPoint::new(px(cx), px(cy + dy));
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: start,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(2, 16.6);
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerDown {
            position: start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(1, 16.6);
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: end,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(2, 16.6);
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerUp {
            position: end,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_until_idle(60);
}

#[test]
fn right_alignment_unified_symbol_venue_icon_and_color_semantics() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let okx_btc_inv = okx_inverse_swap_listing("BTC-USD-SWAP", "BTC", "USD", "0.1", "1", "100");
    rig.load_binance(vec![bin_btc.clone()]);
    rig.load_okx(vec![okx_btc_inv.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (760.0, 520.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "68000.0",
        "2.000",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_btc_inv.key,
        PositionSide::Long,
        "67500.0",
        "1350",
        1_700_000_002_000,
    );

    h.pump_until(Duration::from_secs(3), |harness| {
        let texts = harness.visible_texts();
        texts.iter().any(|t| t.contains("BTC/USDT:USDT"))
            && texts.iter().any(|t| t.contains("BTC/USD:BTC"))
    });
    h.pump_until_idle(60);

    let img = h.readback();
    assert_not_blank(&img);
    assert_no_visible_text_overlap(h.window());
    assert_not_contains_text(h.window(), "Binance · Perp");
    assert_not_contains_text(h.window(), "OKX · Swap");
    assert_contains_text(h.window(), "BTC/USDT:USDT");
    assert_contains_text(h.window(), "BTC/USD:BTC");
    assert_contains_text(h.window(), "$135.00K");
    assert_contains_text(h.window(), "$136.00K");

    let w = widget_ref(&h);
    assert_eq!(w.width_tier(), UnifiedWidthTier::Wide);
    let body_root = w.body_root_node();
    let (_, h_price, h_qty, h_notional, h_time) = w.single_header_nodes();
    let (_, c_price, c_qty, c_notional, c_time) = w.lane_row_cells(StreamLane::Primary, 0).unwrap();

    for (hdr, cell) in [
        (h_price, c_price),
        (h_qty, c_qty),
        (h_notional, c_notional),
        (h_time, c_time),
    ] {
        let hr = h.rect_of(hdr);
        let cr = h.rect_of(cell);
        assert_contained_within(h.window(), cell, body_root, 1.0);
        let h_right = hr.origin.x.value() + hr.size.width.value();
        let c_right = cr.origin.x.value() + cr.size.width.value();
        assert!(
            (h_right - c_right).abs() <= 1.0,
            "right edge mismatch: hdr={h_right} cell={c_right}"
        );
        let tc = h.window().text_content(cell).expect("cell text");
        assert_eq!(tc.style_override.as_ref().unwrap().align, TextAlign::End);
    }

    let icon0 = h
        .window()
        .image_content(w.lane_row_venue_icon(StreamLane::Primary, 0).unwrap())
        .unwrap();
    let icon1 = h
        .window()
        .image_content(w.lane_row_venue_icon(StreamLane::Primary, 1).unwrap())
        .unwrap();
    assert_eq!(icon0.resource_id, IconName::BrandOkx.resource_id());
    assert_eq!(icon1.resource_id, IconName::BrandBinance.resource_id());

    for scheme in [MarketColorScheme::International, MarketColorScheme::Asia] {
        h.set_market_scheme(scheme);
        h.pump_until_idle(40);
        let theme = {
            let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
            h.host.current_theme(reactive)
        };
        let w = widget_ref(&h);
        let (_, long_price_node, _, _, _) = w.lane_row_cells(StreamLane::Primary, 0).unwrap();
        let (_, short_price_node, _, _, _) = w.lane_row_cells(StreamLane::Primary, 1).unwrap();
        let long_col = h
            .window()
            .text_content(long_price_node)
            .unwrap()
            .style_override
            .as_ref()
            .unwrap()
            .color;
        let short_col = h
            .window()
            .text_content(short_price_node)
            .unwrap()
            .style_override
            .as_ref()
            .unwrap()
            .color;
        assert_eq!(short_col, theme.market_color(true));
        assert_eq!(long_col, theme.market_color(false));
    }

    h.resize(340.0, 480.0);
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).width_tier(), UnifiedWidthTier::Narrow);
    assert_no_visible_text_overlap(h.window());
}

#[test]
fn display_modes_split_lanes_and_responsive_collapse() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let bin_eth = binance_perp_listing("ETHUSDT", "ETH", "USDT", "0.01", "0.01");
    rig.load_binance(vec![bin_btc.clone(), bin_eth.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (680.0, 500.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route)
    });

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "68000.0",
        "1.000",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_eth.key,
        PositionSide::Long,
        "3200.00",
        "10.00",
        1_700_000_002_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("ETH/USDT:USDT"))
    });
    h.pump_until_idle(80);

    let split_btn = widget_ref(&h).mode_button_node(LiquidationsDisplayMode::Split);
    h.click_node(split_btn);
    h.pump_until_idle(80);
    assert!(widget_ref(&h).split_show_time());
    let left_rect = h.rect_of(widget_ref(&h).lane_slot_node(StreamLane::SplitShort));
    let right_rect = h.rect_of(widget_ref(&h).lane_slot_node(StreamLane::SplitLong));
    assert!(left_rect.origin.x.value() < right_rect.origin.x.value());
    let (s_sym, _, _, _, _) = widget_ref(&h)
        .lane_row_cells(StreamLane::SplitShort, 0)
        .unwrap();
    let (l_sym, _, _, _, _) = widget_ref(&h)
        .lane_row_cells(StreamLane::SplitLong, 0)
        .unwrap();
    assert_eq!(
        h.window().text_content(s_sym).unwrap().text.as_str(),
        "BTC/USDT:USDT"
    );
    assert_eq!(
        h.window().text_content(l_sym).unwrap().text.as_str(),
        "ETH/USDT:USDT"
    );
    assert_no_visible_text_overlap(h.window());

    h.resize(360.0, 480.0);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).split_show_time());
    assert_no_visible_text_overlap(h.window());

    let shorts_btn = widget_ref(&h).mode_button_node(LiquidationsDisplayMode::ShortsOnly);
    h.click_node(shorts_btn);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "BTC/USDT:USDT");
    assert_not_contains_text(h.window(), "ETH/USDT:USDT");

    let longs_btn = widget_ref(&h).mode_button_node(LiquidationsDisplayMode::LongsOnly);
    h.click_node(longs_btn);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "ETH/USDT:USDT");
    assert_not_contains_text(h.window(), "BTC/USDT:USDT");

    let all_btn = widget_ref(&h).mode_button_node(LiquidationsDisplayMode::Unified);
    h.click_node(all_btn);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "BTC/USDT:USDT");
    assert_contains_text(h.window(), "ETH/USDT:USDT");
    assert_not_contains_text(h.window(), "BTCUSDT");
}

#[test]
fn toolbar_funnel_button_and_narrow_320_always_visible() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let bin_eth = binance_perp_listing("ETHUSDT", "ETH", "USDT", "0.01", "0.01");
    rig.load_binance(vec![bin_btc.clone(), bin_eth.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (560.0, 480.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route)
    });
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "68000.0",
        "1.000",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_eth.key,
        PositionSide::Long,
        "3200.00",
        "10.00",
        1_700_000_002_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("ETH/USDT:USDT"))
    });
    h.pump_until_idle(60);

    for locale in [Locale::En, Locale::ZhCn] {
        h.set_language(locale);
        h.resize(560.0, 480.0);
        h.pump_until_idle(60);

        let theme = {
            let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
            h.host.current_theme(reactive)
        };
        let w = widget_ref(&h);
        let header_slot = w.header_slot_node();
        let filter_bar = w.filter_bar_node();
        let seg_node = w.mode_segmented_node();
        let filter_btn = w.filter_btn_node();
        let count_node = w.filter_count_node();

        assert_eq!(h.window().children(header_slot), vec![w.audio_btn_node()]);
        assert_eq!(h.window().children(filter_bar).len(), 2);
        assert!(is_descendant(h.window(), seg_node, filter_bar));
        assert!(is_descendant(h.window(), filter_btn, filter_bar));
        assert!(!is_descendant(h.window(), seg_node, header_slot));
        assert_eq!(
            h.window().a11y_role(seg_node),
            Some(accesskit::Role::RadioGroup)
        );
        assert_eq!(
            h.window().a11y_role(filter_btn),
            Some(accesskit::Role::Button)
        );

        let expected_tip = match locale {
            Locale::En => "Filters",
            Locale::ZhCn => "筛选",
        };
        assert_eq!(h.window().tooltip(filter_btn), Some(expected_tip));
        assert_eq!(h.window().a11y_label(filter_btn), Some(expected_tip));
        let vis0 = h.window().visual_style(filter_btn).expect("filter btn vis");
        assert_eq!(vis0.background, theme.palette.control);
        assert_eq!(vis0.border.width.value(), 0.0);
        assert!(
            h.window()
                .layout_style(count_node)
                .expect("count lay")
                .is_display_none()
        );

        let bar_r = h.rect_of(filter_bar);
        let seg_r = h.rect_of(seg_node);
        let btn_r = h.rect_of(filter_btn);
        let base_h = filter_control_height(&theme);
        assert!((seg_r.size.height.value() - base_h).abs() <= 1.0);
        assert!((btn_r.size.height.value() - base_h).abs() <= 1.0);
        assert!(seg_r.origin.x.value() + seg_r.size.width.value() < btn_r.origin.x.value());
        assert!(
            btn_r.origin.x.value() + btn_r.size.width.value()
                <= bar_r.origin.x.value() + bar_r.size.width.value() + 0.5
        );
        assert_no_visible_text_overlap(h.window());

        h.resize(320.0, 480.0);
        h.pump_until_idle(40);
        let w_narrow = widget_ref(&h);
        let bar_n = h.rect_of(w_narrow.filter_bar_node());
        let seg_n = h.rect_of(w_narrow.mode_segmented_node());
        let btn_n = h.rect_of(w_narrow.filter_btn_node());
        assert!(btn_n.size.width.value() >= 20.0);
        assert!(seg_n.origin.x.value() + seg_n.size.width.value() < btn_n.origin.x.value());
        assert!(
            btn_n.origin.x.value() + btn_n.size.width.value()
                <= bar_n.origin.x.value() + bar_n.size.width.value() + 0.5
        );
        assert_no_visible_text_overlap(h.window());

        h.click_node(w_narrow.filter_btn_node());
        h.pump_until_idle(40);
        assert!(widget_ref(&h).is_filter_popup_open());
        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(40);
        assert!(!widget_ref(&h).is_filter_popup_open());
    }

    h.set_language(Locale::En);
    h.resize(560.0, 480.0);
    h.pump_until_idle(40);

    open_filter_popover(&mut h);
    let venue_sel = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel.root());
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    h.pump_until_idle(40);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    let theme = {
        let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
        h.host.current_theme(reactive)
    };
    let f_btn = widget_ref(&h).filter_btn_node();
    let f_cnt = widget_ref(&h).filter_count_node();
    let vis1 = h.window().visual_style(f_btn).expect("active vis");
    assert_eq!(vis1.background, theme.palette.accent_soft);
    assert_eq!(vis1.border.width, px(0.0));
    assert!(
        !h.window()
            .layout_style(f_cnt)
            .expect("count lay")
            .is_display_none()
    );
    assert_eq!(h.window().text_content(f_cnt).unwrap().text.as_str(), "1");
    assert_eq!(h.window().tooltip(f_btn), Some("Filters (1)"));

    let notional_sel = widget_ref(&h)
        .filter_popover_notional_select()
        .expect("notional select");
    h.click_node(notional_sel.root());
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::ListBoxOption, "≥$10K");
    h.pump_until_idle(40);
    assert_eq!(h.window().text_content(f_cnt).unwrap().text.as_str(), "2");
    assert_eq!(h.window().tooltip(f_btn), Some("Filters (2)"));
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    let unified_btn = widget_ref(&h).mode_button_node(LiquidationsDisplayMode::Unified);
    let _ = h
        .headless
        .window_mut(h.win)
        .unwrap()
        .focus_node(unified_btn, true);
    h.key_tap(KeyCode::ArrowRight, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().display_mode,
        LiquidationsDisplayMode::Split
    );
    let split_btn = widget_ref(&h).mode_button_node(LiquidationsDisplayMode::Split);
    let seg_root = h.window().parent(split_btn).unwrap();
    let capsule = h.window().first_child(seg_root).unwrap();
    assert_eq!(
        h.window().visual_style(capsule).unwrap().background,
        theme.palette.control_hover
    );
    let split_r = h.window().node_screen_rect(split_btn);
    assert_eq!(
        h.window().node_motion(capsule).rect_override(),
        Some([
            split_r.origin.x.0,
            split_r.origin.y.0,
            split_r.size.width.0,
            split_r.size.height.0,
        ])
    );
    let split_glyph = widget_ref(&h).mode_glyph_node(LiquidationsDisplayMode::Split);
    let uni_glyph = widget_ref(&h).mode_glyph_node(LiquidationsDisplayMode::Unified);
    assert_eq!(
        h.rect_of(split_glyph).size,
        LogicalSize::new(px(16.0), px(16.0))
    );
    let ChartLayer::Bars(split_bars) = &h.window().chart_content(split_glyph).unwrap().layers[0]
    else {
        panic!("expected Bars layer for split glyph");
    };
    let ChartLayer::Bars(uni_bars) = &h.window().chart_content(uni_glyph).unwrap().layers[0] else {
        panic!("expected Bars layer for unified glyph");
    };
    assert_eq!(split_bars.len(), 8);
    assert_eq!(uni_bars.len(), 8);
    assert_eq!(
        split_bars[0].body_color,
        theme.market_color(true).with_opacity(1.0)
    );
    assert_eq!(
        split_bars[1].body_color,
        theme.market_color(false).with_opacity(1.0)
    );
    assert_eq!(
        uni_bars[0].body_color,
        theme.market_color(true).with_opacity(0.65)
    );
    assert_eq!(uni_bars[1].body_color, theme.palette.text_dim);

    h.key_tap(KeyCode::End, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().display_mode,
        LiquidationsDisplayMode::LongsOnly
    );
    h.key_tap(KeyCode::Home, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().display_mode,
        LiquidationsDisplayMode::Unified
    );
}

#[test]
fn filter_popover_nested_multiselect_select_chips_and_reset() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let bin_eth = binance_perp_listing("ETHUSDT", "ETH", "USDT", "0.01", "0.01");
    let okx_sol = okx_linear_swap_listing("SOL-USDT-SWAP", "SOL", "USDT", "0.01", "1", "1");
    rig.load_binance(vec![bin_btc.clone(), bin_eth.clone()]);
    rig.load_okx(vec![okx_sol.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (600.0, 520.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });
    let init_bin_subs = rig.subscribe_count(&rig.binance_perp_route);
    let init_okx_subs = rig.subscribe_count(&rig.okx_swap_route);

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "60000.0",
        "1.000",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_eth.key,
        PositionSide::Short,
        "3000.00",
        "0.20",
        1_700_000_002_000,
    );
    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_sol.key,
        PositionSide::Short,
        "150.00",
        "100",
        1_700_000_003_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("SOL/USDT:USDT"))
    });
    h.pump_until_idle(60);

    open_filter_popover(&mut h);
    let pop_root = widget_ref(&h)
        .filter_popover_root_node()
        .expect("popover root");
    assert!((h.rect_of(pop_root).size.width.value() - 320.0).abs() <= 1.0);
    assert_contains_text(h.window(), "All venues");
    assert_contains_text(h.window(), "All perpetual symbols");
    let reset_btn = widget_ref(&h)
        .filter_popover_reset_btn()
        .expect("reset btn");
    assert!(
        h.window()
            .visual_style(reset_btn)
            .expect("reset vis")
            .opacity
            < 0.9
    );

    let venue_sel = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel.root());
    h.pump_until_idle(40);
    assert!(venue_sel.is_open());

    h.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().selected_venues,
        vec![VenueId::Binance]
    );
    assert_not_contains_text(h.window(), "SOL/USDT:USDT");
    assert_contains_text(h.window(), "BTC/USDT:USDT");
    assert!(venue_sel.is_open());

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!venue_sel.is_open());
    assert!(widget_ref(&h).is_filter_popup_open());

    h.click_a11y(accesskit::Role::Button, "Clear selection");
    h.pump_until_idle(40);
    assert!(widget_ref(&h).config().selected_venues.is_empty());
    assert_contains_text(h.window(), "SOL/USDT:USDT");

    let notional_sel = widget_ref(&h)
        .filter_popover_notional_select()
        .expect("notional select");
    h.click_node(notional_sel.root());
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::ListBoxOption, "≥$10K");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().min_notional,
        MinNotionalFilter::N10K
    );
    assert_not_contains_text(h.window(), "ETH/USDT:USDT");

    let sel_symbols_btn = widget_ref(&h)
        .filter_popover_select_symbols_btn()
        .expect("select symbols btn");
    h.click_node(sel_symbols_btn);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).is_filter_popup_open());
    assert!(widget_ref(&h).symbol_picker().is_some());

    for sym_label in ["BTC/USDT:USDT", "ETH/USDT:USDT", "SOL/USDT:USDT"] {
        h.click_a11y(accesskit::Role::ListBoxOption, sym_label);
        h.pump_until_idle(20);
    }
    let confirm_btn = widget_ref(&h).symbol_picker().unwrap().confirm_btn_node();
    h.click_node(confirm_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).symbol_picker().is_none());
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![
            sym("SOL/USDT:USDT"),
            sym("ETH/USDT:USDT"),
            sym("BTC/USDT:USDT"),
        ]
    );
    assert_eq!(widget_ref(&h).config().active_filter_count(), 2);

    open_filter_popover(&mut h);
    assert_contains_text(h.window(), "Perpetual symbols (3)");
    assert_contains_text(h.window(), "+1");
    let chip_nodes = widget_ref(&h).filter_popover_chip_nodes().expect("chips");
    let remove_nodes = widget_ref(&h)
        .filter_popover_chip_remove_nodes()
        .expect("chip remove");
    assert!(
        !h.window()
            .layout_style(chip_nodes[0])
            .unwrap()
            .is_display_none()
    );
    assert!(
        !h.window()
            .layout_style(chip_nodes[1])
            .unwrap()
            .is_display_none()
    );

    h.click_node(remove_nodes[0]);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("ETH/USDT:USDT"), sym("BTC/USDT:USDT")]
    );
    assert_contains_text(h.window(), "Perpetual symbols (2)");
    assert!(
        h.window()
            .layout_style(widget_ref(&h).filter_popover_overflow_node().unwrap())
            .unwrap()
            .is_display_none()
    );

    let reset_btn = widget_ref(&h)
        .filter_popover_reset_btn()
        .expect("reset btn");
    assert!(
        (h.window()
            .visual_style(reset_btn)
            .expect("reset vis")
            .opacity
            - 1.0)
            .abs()
            < 1e-4
    );
    h.click_node(reset_btn);
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).config().active_filter_count(), 0);
    assert_contains_text(h.window(), "All perpetual symbols");
    assert_contains_text(h.window(), "ETH/USDT:USDT");
    assert_contains_text(h.window(), "SOL/USDT:USDT");

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).is_filter_popup_open());

    assert_eq!(rig.subscribe_count(&rig.binance_perp_route), init_bin_subs);
    assert_eq!(rig.subscribe_count(&rig.okx_swap_route), init_okx_subs);
}

#[test]
fn venue_linkage_prunes_symbols_while_async_load_preserves_offline() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let bin_sol_usdc = binance_perp_listing("SOLUSDC", "SOL", "USDC", "0.01", "0.1");
    let okx_eth = okx_linear_swap_listing("ETH-USDT-SWAP", "ETH", "USDT", "0.01", "1", "0.1");
    let okx_btc = okx_linear_swap_listing("BTC-USDT-SWAP", "BTC", "USDT", "0.1", "1", "0.01");

    rig.load_binance(vec![bin_btc, bin_sol_usdc]);

    let persisted = LiquidationsConfig {
        selected_symbols: vec![
            sym("ETH/USDT:USDT"),
            sym("BTC/USDT:USDT"),
            sym("SOL/USDC:USDC"),
        ],
        ..LiquidationsConfig::default()
    };
    let mut h = make_harness(Arc::clone(&rig), None, persisted, (640.0, 520.0));
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route)
    });
    h.pump_until_idle(40);

    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![
            sym("ETH/USDT:USDT"),
            sym("BTC/USDT:USDT"),
            sym("SOL/USDC:USDC"),
        ]
    );

    open_filter_popover(&mut h);
    let theme = {
        let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
        h.host.current_theme(reactive)
    };
    let chip_nodes = widget_ref(&h).filter_popover_chip_nodes().expect("chips");
    let chip0 = h.window().visual_style(chip_nodes[0]).unwrap();
    assert_eq!(chip0.background, theme.palette.warning_soft);
    assert_eq!(chip0.border.width, px(0.0));
    let chip1 = h.window().visual_style(chip_nodes[1]).unwrap();
    assert_eq!(chip1.background, theme.palette.control);
    assert_eq!(chip1.border.width, px(0.0));
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    open_symbol_picker_from_toolbar(&mut h);
    assert_contains_text(h.window(), "Offline");
    let cancel_btn = widget_ref(&h).symbol_picker().unwrap().cancel_btn_node();
    h.click_node(cancel_btn);
    h.pump_until_idle(40);

    rig.load_okx(vec![okx_eth, okx_btc]);
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.okx_swap_route)
    });
    h.pump_until_idle(40);

    open_filter_popover(&mut h);
    let chip_nodes_online = widget_ref(&h).filter_popover_chip_nodes().expect("chips");
    assert_eq!(
        h.window()
            .visual_style(chip_nodes_online[0])
            .unwrap()
            .background,
        theme.palette.control
    );

    let venue_sel = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel.root());
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    h.pump_until_idle(40);

    assert_eq!(widget_ref(&h).config().selected_venues, vec![VenueId::Okx]);
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("ETH/USDT:USDT"), sym("BTC/USDT:USDT")]
    );
    assert_contains_text(h.window(), "Perpetual symbols (2)");

    let remove_nodes = widget_ref(&h)
        .filter_popover_chip_remove_nodes()
        .expect("chip remove");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    h.click_node(remove_nodes[0]);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("BTC/USDT:USDT")]
    );
}

#[test]
fn split_picker_modal_2k_virtualization_draft_commit_cancel_and_live_catalog() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let mut bin_entries = Vec::with_capacity(1_200);
    let mut okx_entries = Vec::with_capacity(1_000);
    for i in 0..1_200usize {
        let base = format_smolstr!("SYM{i:04}");
        let quote = if i % 4 == 0 { "USDC" } else { "USDT" };
        bin_entries.push(binance_perp_listing(
            &format_smolstr!("{base}{quote}"),
            &base,
            quote,
            "0.01",
            "0.001",
        ));
    }
    for i in 0..1_000usize {
        let base = format_smolstr!("OKX{i:04}");
        okx_entries.push(okx_linear_swap_listing(
            &format_smolstr!("{base}-USDT-SWAP"),
            &base,
            "USDT",
            "0.01",
            "1",
            "0.01",
        ));
    }
    rig.load_binance(bin_entries);
    rig.load_okx(okx_entries.clone());

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (960.0, 640.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });
    h.pump_until_idle(40);

    open_symbol_picker_from_toolbar(&mut h);
    {
        let picker = widget_ref(&h).symbol_picker().expect("picker open");
        assert!((h.rect_of(picker.modal_root()).size.width.value() - 760.0).abs() <= 1.0);
        assert_eq!(picker.total_available_count(), 2_200);
        assert_eq!(picker.total_selected_count(), 0);
        assert_eq!(h.window().focused_node(), Some(picker.right_search_node()));
        assert_eq!(picker.left_highlighted(), None);
        assert_eq!(picker.right_highlighted(), None);
        assert!(h.window().children(picker.left_items_col()).len() <= 24);
        assert!(h.window().children(picker.right_items_col()).len() <= 24);
    }

    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h)
            .symbol_picker()
            .unwrap()
            .total_selected_count(),
        0
    );

    h.type_text("sym001 usdc");
    h.pump_until_idle(40);
    {
        let picker = widget_ref(&h).symbol_picker().expect("picker open");
        assert_eq!(picker.right_highlighted(), None);
        assert!(picker.right_count() > 0 && picker.right_count() < 200);
    }

    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h).symbol_picker().unwrap().right_highlighted(),
        Some(0)
    );
    h.key_tap(KeyCode::ArrowUp, Modifiers::empty());
    h.pump_until_idle(20);
    let expected_last = widget_ref(&h).symbol_picker().unwrap().right_count() - 1;
    assert_eq!(
        widget_ref(&h).symbol_picker().unwrap().right_highlighted(),
        Some(expected_last)
    );
    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h).symbol_picker().unwrap().right_highlighted(),
        Some(0)
    );
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h)
            .symbol_picker()
            .unwrap()
            .total_selected_count(),
        1
    );
    assert_eq!(
        widget_ref(&h).symbol_picker().unwrap().right_highlighted(),
        None
    );

    let add_matches_btn = widget_ref(&h)
        .symbol_picker()
        .unwrap()
        .add_matches_btn_node();
    h.click_node(add_matches_btn);
    h.pump_until_idle(40);
    let added_total = widget_ref(&h)
        .symbol_picker()
        .unwrap()
        .total_selected_count();
    assert!(added_total > 1);

    let mut next_okx = okx_entries;
    next_okx.push(okx_linear_swap_listing(
        "NEWLIVE-USDT-SWAP",
        "NEWLIVE",
        "USDT",
        "0.01",
        "1",
        "0.01",
    ));
    rig.load_okx(next_okx);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("NEWLIVE") || widget_ref(harness).symbol_picker().is_some())
    });
    h.pump_until_idle(40);
    {
        let picker = widget_ref(&h).symbol_picker().expect("picker open");
        assert_eq!(picker.total_selected_count(), added_total);
        assert_eq!(picker.total_available_count(), 2_201 - added_total);
    }

    let cancel_btn = widget_ref(&h).symbol_picker().unwrap().cancel_btn_node();
    h.click_node(cancel_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).symbol_picker().is_none());
    assert!(widget_ref(&h).config().selected_symbols.is_empty());

    open_symbol_picker_from_toolbar(&mut h);
    h.type_text("newlive");
    h.pump_until_idle(40);
    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h).symbol_picker().unwrap().draft_selected(),
        vec![sym("NEWLIVE/USDT:USDT")]
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    assert!(widget_ref(&h).symbol_picker().is_none());
    assert!(widget_ref(&h).config().selected_symbols.is_empty());

    open_symbol_picker_from_toolbar(&mut h);
    h.type_text("newlive");
    h.pump_until_idle(40);
    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(20);
    let subs_before_confirm_bin = rig.subscribe_count(&rig.binance_perp_route);
    let subs_before_confirm_okx = rig.subscribe_count(&rig.okx_swap_route);
    let confirm_btn = widget_ref(&h).symbol_picker().unwrap().confirm_btn_node();
    h.click_node(confirm_btn);
    h.pump_until_idle(80);
    assert!(widget_ref(&h).symbol_picker().is_none());
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("NEWLIVE/USDT:USDT")]
    );
    assert_eq!(
        rig.subscribe_count(&rig.binance_perp_route),
        subs_before_confirm_bin
    );
    assert_eq!(
        rig.subscribe_count(&rig.okx_swap_route),
        subs_before_confirm_okx
    );
}

#[test]
fn multi_venue_multi_coin_min_notional_filtering_and_no_reconnect() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let bin_eth = binance_perp_listing("ETHUSDT", "ETH", "USDT", "0.01", "0.01");
    let okx_sol = okx_linear_swap_listing("SOL-USDT-SWAP", "SOL", "USDT", "0.01", "1", "1");
    rig.load_binance(vec![bin_btc.clone(), bin_eth.clone()]);
    rig.load_okx(vec![okx_sol.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (520.0, 500.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });
    let initial_bin_subs = rig.subscribe_count(&rig.binance_perp_route);
    let initial_okx_subs = rig.subscribe_count(&rig.okx_swap_route);

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "60000.0",
        "1.000",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_eth.key,
        PositionSide::Short,
        "3000.00",
        "0.20",
        1_700_000_002_000,
    );
    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_sol.key,
        PositionSide::Short,
        "150.00",
        "100",
        1_700_000_003_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("SOL/USDT:USDT"))
    });
    h.pump_until_idle(80);

    open_filter_popover(&mut h);
    let venue_sel = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel.root());
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    h.pump_until_idle(40);
    assert_not_contains_text(h.window(), "SOL/USDT:USDT");
    assert_contains_text(h.window(), "BTC/USDT:USDT");
    assert_eq!(
        rig.subscribe_count(&rig.binance_perp_route),
        initial_bin_subs
    );
    assert_eq!(rig.subscribe_count(&rig.okx_swap_route), initial_okx_subs);

    rig.close_stream(&rig.okx_swap_route, StreamCloseReason::Disconnected);
    h.pump_frames(6, 16.6);
    assert_contains_text(h.window(), "BTC/USDT:USDT");

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::Button, "Clear selection");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "SOL/USDT:USDT");

    let notional_sel = widget_ref(&h)
        .filter_popover_notional_select()
        .expect("notional select");
    h.click_node(notional_sel.root());
    h.pump_frames(6, 16.6);
    h.click_a11y(accesskit::Role::ListBoxOption, "≥$10K");
    h.pump_frames(6, 16.6);
    assert_contains_text(h.window(), "BTC/USDT:USDT");
    assert_contains_text(h.window(), "SOL/USDT:USDT");
    assert_not_contains_text(h.window(), "ETH/USDT:USDT");
}

#[test]
fn row_context_menu_filter_symbol_and_venue_pruning() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let bin_sol_usdc = binance_perp_listing("SOLUSDC", "SOL", "USDC", "0.01", "0.1");
    let okx_eth = okx_linear_swap_listing("ETH-USDT-SWAP", "ETH", "USDT", "0.01", "1", "0.1");
    rig.load_binance(vec![bin_btc.clone(), bin_sol_usdc.clone()]);
    rig.load_okx(vec![okx_eth.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig {
            selected_symbols: vec![sym("SOL/USDC:USDC"), sym("ETH/USDT:USDT")],
            ..LiquidationsConfig::default()
        },
        (560.0, 400.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_sol_usdc.key,
        PositionSide::Long,
        "150.00",
        "100.0",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_eth.key,
        PositionSide::Short,
        "3200.00",
        "500",
        1_700_000_002_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("ETH/USDT:USDT"))
    });
    h.pump_until_idle(80);

    let slot_rect = h.rect_of(widget_ref(&h).lane_slot_node(StreamLane::Primary));
    let cx = slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5;
    let cy = slot_rect.origin.y.value() + 14.0;

    right_click(&mut h, cx, cy);
    h.pump_until_idle(60);
    h.click_text("Only venue: OKX");
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).config().selected_venues, vec![VenueId::Okx]);
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("ETH/USDT:USDT")]
    );
    assert_not_contains_text(h.window(), "SOL/USDC:USDC");

    right_click(&mut h, cx, cy);
    h.pump_until_idle(60);
    h.click_text("Clear all filters");
    h.pump_until_idle(80);
    assert!(widget_ref(&h).config().selected_venues.is_empty());
    assert!(widget_ref(&h).config().selected_symbols.is_empty());
    assert_contains_text(h.window(), "SOL/USDC:USDC");

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "68000.0",
        "1.000",
        1_700_000_003_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("BTC/USDT:USDT"))
    });
    h.pump_until_idle(80);

    right_click(&mut h, cx, cy);
    h.pump_until_idle(60);
    h.click_text("Copy symbol");
    h.pump_until_idle(60);
    assert_eq!(
        h.spy.clipboard(),
        vec![SmolStr::new_static("BTC/USDT:USDT")]
    );

    right_click(&mut h, cx, cy);
    h.pump_until_idle(60);
    h.click_text("Filter symbol: BTC/USDT:USDT");
    h.pump_until_idle(80);
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("BTC/USDT:USDT")]
    );
    assert_not_contains_text(h.window(), "ETH/USDT:USDT");
}

#[test]
fn scroll_anchor_jump_pill_hover_card_context_menu_and_clipboard() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let okx_eth = okx_linear_swap_listing("ETH-USDT-SWAP", "ETH", "USDT", "0.01", "1", "0.1");
    rig.load_binance(vec![bin_btc.clone()]);
    rig.load_okx(vec![okx_eth.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (520.0, 360.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });

    for i in 0..40_i64 {
        let is_okx = i % 2 == 0;
        if is_okx {
            rig.push_force_order(
                &rig.okx_swap_route,
                &okx_eth.key,
                PositionSide::Short,
                "3200.00",
                "400",
                1_700_000_000_000 + i * 100,
            );
        } else {
            rig.push_force_order(
                &rig.binance_perp_route,
                &bin_btc.key,
                PositionSide::Long,
                "65000.0",
                "1.000",
                1_700_000_000_000 + i * 100,
            );
        }
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("BTC/USDT:USDT"))
    });
    h.pump_until_idle(60);

    let slot_rect = h.rect_of(widget_ref(&h).lane_slot_node(StreamLane::Primary));
    let cx = slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5;
    let cy = slot_rect.origin.y.value() + 14.0;

    h.hover(cx, cy);
    h.pump_until_idle(30);
    assert!(widget_ref(&h).hover_card_visible());
    let card_rect = h.rect_of(widget_ref(&h).hover_card_node().expect("hover card node"));
    let vp = h.window().viewport();
    assert!(card_rect.origin.x.value() >= 0.0);
    assert!(card_rect.origin.y.value() >= 0.0);
    assert!(card_rect.origin.x.value() + card_rect.size.width.value() <= vp.width.value() + 1.0);

    h.wheel_px(
        cx,
        slot_rect.origin.y.value() + 80.0,
        0.0,
        140.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(60);
    let paused_before = widget_ref(&h).scroll_state(StreamLane::Primary);
    assert!(paused_before.is_paused());
    let anchor = paused_before.anchor_id.expect("anchor id");

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "66000.0",
        "2.000",
        1_700_000_010_000,
    );
    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_eth.key,
        PositionSide::Short,
        "3250.00",
        "1000",
        1_700_000_011_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .scroll_state(StreamLane::Primary)
            .missed_live_count
            == 2
    });
    let paused_after = widget_ref(&h).scroll_state(StreamLane::Primary);
    assert_eq!(paused_after.anchor_id, Some(anchor));
    assert_eq!(paused_after.missed_live_count, 2);

    let jump_pill = widget_ref(&h).lane_jump_pill_node(StreamLane::Primary);
    let jump_theme = {
        let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
        h.host.current_theme(reactive)
    };
    let jump_vis = h.window().visual_style(jump_pill).expect("jump pill vis");
    assert_eq!(jump_vis.border.width, px(0.0));
    assert_eq!(
        jump_vis.corner_radius,
        CornerRadii::all(jump_theme.radius.base)
    );
    h.click_node(jump_pill);
    h.pump_until_idle(80);
    assert!(!widget_ref(&h).scroll_state(StreamLane::Primary).is_paused());

    h.click(cx, cy);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).context_menu_target().is_none());
    h.hover(4.0, 4.0);
    h.pump_until_idle(30);
    assert!(
        widget_ref(&h)
            .lane_hover_slot(StreamLane::Primary)
            .is_none()
    );
    let (veil_node, edge_node) = widget_ref(&h).lane_hover_overlay_nodes(StreamLane::Primary);
    assert_eq!(
        h.window().node_motion(veil_node).opacity.unwrap_or(0.0),
        0.0
    );
    assert_eq!(
        h.window().node_motion(edge_node).opacity.unwrap_or(0.0),
        0.0
    );

    h.hover(cx, cy);
    h.pump_until_idle(30);
    assert!(widget_ref(&h).hover_card_visible());
    assert_eq!(widget_ref(&h).lane_hover_slot(StreamLane::Primary), Some(0));

    right_click(&mut h, cx, cy);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).active_popup_root().is_some());
    assert!(!widget_ref(&h).hover_card_visible());
    assert!(widget_ref(&h).context_menu_target().is_some());
    assert_eq!(widget_ref(&h).lane_hover_slot(StreamLane::Primary), Some(0));
    assert_eq!(
        h.window().node_motion(veil_node).opacity.unwrap_or(0.0),
        1.0
    );
    assert_eq!(
        h.window().node_motion(edge_node).opacity.unwrap_or(0.0),
        1.0
    );

    h.hover(cx, slot_rect.origin.y.value() + 90.0);
    h.pump_until_idle(20);
    assert!(!widget_ref(&h).hover_card_visible());
    assert_eq!(widget_ref(&h).lane_hover_slot(StreamLane::Primary), Some(0));

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "66100.0",
        "1.500",
        1_700_000_012_000,
    );
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "66200.0",
        "1.500",
        1_700_000_013_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).lane_hover_slot(StreamLane::Primary) == Some(2)
    });
    assert!(!widget_ref(&h).hover_card_visible());

    h.hover(4.0, 4.0);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(widget_ref(&h).active_popup_root().is_none());
    assert!(widget_ref(&h).context_menu_target().is_none());
    assert!(
        widget_ref(&h)
            .lane_hover_slot(StreamLane::Primary)
            .is_none()
    );
    assert_eq!(
        h.window().node_motion(veil_node).opacity.unwrap_or(0.0),
        0.0
    );

    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_eth.key,
        PositionSide::Short,
        "3260.00",
        "1000",
        1_700_000_014_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        let (sym, _, _, _, _) = widget_ref(harness)
            .lane_row_cells(StreamLane::Primary, 0)
            .expect("row 0");
        harness
            .window()
            .text_content(sym)
            .is_some_and(|c| c.text.contains("ETH/USDT:USDT"))
    });
    h.pump_until_idle(30);

    right_click(&mut h, cx, cy);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).active_popup_root().is_some());
    h.click_text("Copy symbol");
    h.pump_until_idle(40);
    assert!(widget_ref(&h).context_menu_target().is_none());
    assert_eq!(
        h.spy.clipboard(),
        vec![SmolStr::new_static("ETH/USDT:USDT")]
    );

    right_click(&mut h, cx, cy);
    h.pump_until_idle(40);
    h.click_text("Filter symbol: ETH/USDT:USDT");
    h.pump_frames(6, 16.6);
    assert!(widget_ref(&h).context_menu_target().is_none());
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("ETH/USDT:USDT")]
    );
    assert_not_contains_text(h.window(), "BTC/USDT:USDT");

    right_click(&mut h, cx, cy);
    h.pump_frames(6, 16.6);
    h.click_text("Clear all filters");
    h.pump_frames(6, 16.6);
    assert!(widget_ref(&h).context_menu_target().is_none());
    assert!(widget_ref(&h).config().selected_symbols.is_empty());
    assert_contains_text(h.window(), "BTC/USDT:USDT");

    right_click(&mut h, cx, cy);
    h.pump_frames(6, 16.6);
    h.click_text("Only venue: OKX");
    h.pump_frames(6, 16.6);
    assert!(widget_ref(&h).context_menu_target().is_none());
    assert_eq!(widget_ref(&h).config().selected_venues, vec![VenueId::Okx]);
    assert_not_contains_text(h.window(), "BTC/USDT:USDT");
    assert_contains_text(h.window(), "ETH/USDT:USDT");
}

#[test]
fn audio_alerts_respect_toggle_threshold_filters_and_side_tones() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let okx_sol = okx_linear_swap_listing("SOL-USDT-SWAP", "SOL", "USDT", "0.01", "1", "1");
    rig.load_binance(vec![bin_btc.clone()]);
    rig.load_okx(vec![okx_sol.clone()]);

    let sound = Arc::new(SpySoundPlayer::default());
    let mut h = make_harness(
        Arc::clone(&rig),
        Some(Arc::clone(&sound)),
        LiquidationsConfig::default(),
        (520.0, 480.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "100000.0",
        "10.000",
        1_700_000_001_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("$1.00M"))
    });
    h.pump_until_idle(80);
    assert!(sound.snapshot().is_empty());

    let header_children = h.window().children(widget_ref(&h).header_slot_node());
    let audio_btn = widget_ref(&h).audio_btn_node();
    let audio_icon = widget_ref(&h).audio_icon_node();
    assert_eq!(header_children, vec![audio_btn]);
    let dark_theme = {
        let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
        h.host.current_theme(reactive)
    };
    let disabled_btn_vis = h.window().visual_style(audio_btn).expect("audio btn vis");
    assert_eq!(disabled_btn_vis.background, dark_theme.palette.control);
    assert_eq!(disabled_btn_vis.border.width.value(), 0.0);
    let disabled_icon_img = h.window().image_content(audio_icon).expect("audio icon");
    assert_eq!(
        disabled_icon_img.resource_id,
        IconName::VolumeOff.resource_id()
    );
    assert_eq!(disabled_icon_img.tint, dark_theme.palette.text_primary);

    h.click_node(audio_btn);
    h.pump_until_idle(40);
    h.click_text("Sound off");
    h.pump_until_idle(40);
    assert!(widget_ref(&h).config().audio_enabled);
    let enabled_btn_vis = h.window().visual_style(audio_btn).expect("audio btn vis");
    assert_eq!(enabled_btn_vis, disabled_btn_vis);
    let enabled_icon_img = h.window().image_content(audio_icon).expect("audio icon");
    assert_eq!(
        enabled_icon_img.resource_id,
        IconName::VolumeOn.resource_id()
    );
    assert_eq!(enabled_icon_img.tint, dark_theme.palette.text_primary);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    h.set_market_scheme(MarketColorScheme::Asia);
    h.pump_until_idle(40);
    let refreshed_theme = {
        let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
        h.host.current_theme(reactive)
    };
    let refreshed_audio_btn = widget_ref(&h).audio_btn_node();
    let refreshed_audio_icon = widget_ref(&h).audio_icon_node();
    let refreshed_vis = h.window().visual_style(refreshed_audio_btn).unwrap();
    assert_eq!(refreshed_vis.background, refreshed_theme.palette.control);
    assert_eq!(refreshed_vis.border.width.value(), 0.0);
    let refreshed_img = h.window().image_content(refreshed_audio_icon).unwrap();
    assert_eq!(refreshed_img.resource_id, IconName::VolumeOn.resource_id());
    assert_eq!(refreshed_img.tint, refreshed_theme.palette.text_primary);

    h.set_market_scheme(MarketColorScheme::International);
    h.pump_until_idle(40);

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "50000.0",
        "1.000",
        1_700_000_002_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("$50.00K"))
    });
    assert!(sound.snapshot().is_empty());

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "50000.0",
        "3.000",
        1_700_000_003_000,
    );
    h.pump_until(Duration::from_secs(3), |_| !sound.snapshot().is_empty());
    assert_eq!(sound.snapshot(), vec![AlertToneKind::ShortLiquidated]);

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "100000.0",
        "6.000",
        1_700_000_004_000,
    );
    h.pump_until(Duration::from_secs(3), |_| sound.snapshot().len() == 2);
    assert_eq!(
        sound.snapshot(),
        vec![AlertToneKind::ShortLiquidated, AlertToneKind::LongWhale]
    );

    sound.clear();
    h.pump_until_idle(80);
    let audio_btn2 = widget_ref(&h).audio_btn_node();
    h.click_node(audio_btn2);
    h.pump_until_idle(40);
    h.click_text("≥$500K");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config().audio_min_notional,
        widget_liquidations::config::AudioMinNotional::N500K
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "50000.0",
        "4.000",
        1_700_000_004_500,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("$200.00K"))
    });
    assert!(sound.snapshot().is_empty());

    open_filter_popover(&mut h);
    let venue_sel = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel.root());
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    h.pump_until_idle(40);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_sol.key,
        PositionSide::Short,
        "1000.00",
        "600",
        1_700_000_005_000,
    );
    std::thread::sleep(Duration::from_millis(30));
    h.pump_frames(6, 16.6);
    assert!(sound.snapshot().is_empty());
}

#[test]
fn unloaded_retry_spot_isolation_locale_timezone_and_warm_cache() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (520.0, 480.0),
    );
    h.pump_until_idle(80);
    assert_contains_text(h.window(), "Binance");

    rig.set_subscribe_err(
        rig.binance_perp_route.clone(),
        MarketError::Network {
            reason: SmolStr::new_static("dns failed"),
            retryable: true,
        },
    );
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    rig.load_binance(vec![bin_btc.clone()]);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("dns failed"))
    });

    rig.clear_subscribe_err(&rig.binance_perp_route);
    let retry_node = find_node_by_a11y(h.window(), accesskit::Role::Button, "Retry")
        .or_else(|| find_node_by_text(h.window(), "Retry"))
        .expect("retry button");
    h.click(
        retry_node.x + retry_node.width * 0.5,
        retry_node.y + retry_node.height * 0.5,
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route)
    });

    let subs_before_spot = rig.subscribe_count(&rig.binance_perp_route);
    rig.load_binance_mixed_perp_and_spot(
        vec![bin_btc.clone()],
        vec![binance_spot_listing("BTCUSDT", "BTC", "USDT")],
    );
    h.pump_frames(6, 16.6);
    assert_eq!(
        rig.subscribe_count(&rig.binance_perp_route),
        subs_before_spot
    );

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Long,
        "61000.0",
        "1.000",
        1_700_000_000_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("61000.0"))
    });
    assert_has_a11y_role(h.window(), accesskit::Role::Grid, "liquidations");

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(80);
    assert_contains_text(h.window(), "标的");
    assert_contains_text(h.window(), "价值");
    assert_contains_text(h.window(), "时间");
    h.run_standard_ui_gates();

    h.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    h.pump_until_idle(80);
    let expected_time =
        format_time_sec(ts(1_700_000_000_000), UtcOffset::from_hms(8, 0, 0).unwrap());
    assert_contains_text(h.window(), expected_time.as_str());

    let window_btn = widget_ref(&h).window_btn_node();
    h.click_node(window_btn);
    h.pump_until_idle(40);
    h.click_text("1h");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config().stats_window, StatsTimeWindow::Hour1);

    h.set_reduce_motion(true);
    h.pump_until_idle(40);
    let triggers_before = widget_ref(&h).flash_triggers_total();
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "62000.0",
        "1.000",
        1_700_000_010_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("62000.0"))
    });
    assert_eq!(widget_ref(&h).flash_triggers_total(), triggers_before);
}

#[test]
fn theme_locale_switch_and_unmount_zero_orphan_overlays() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let okx_eth = okx_linear_swap_listing("ETH-USDT-SWAP", "ETH", "USDT", "0.01", "1", "0.1");
    rig.load_binance(vec![bin_btc]);
    rig.load_okx(vec![okx_eth]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (900.0, 620.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });
    h.pump_until_idle(40);
    let base_nodes = h.dom_nodes().len();

    open_filter_popover(&mut h);
    let venue_sel = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel.root());
    h.pump_until_idle(40);
    assert!(venue_sel.is_open());

    h.set_market_scheme(MarketColorScheme::Asia);
    h.pump_until_idle(40);
    assert!(!h.window().has_open_popups());
    assert!(!widget_ref(&h).is_filter_popup_open());
    assert_eq!(h.dom_nodes().len(), base_nodes);

    open_filter_popover(&mut h);
    let venue_sel2 = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel2.root());
    h.pump_until_idle(40);
    assert!(venue_sel2.is_open());

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    assert!(!h.window().has_open_popups());
    assert!(!widget_ref(&h).is_filter_popup_open());
    assert_eq!(h.dom_nodes().len(), base_nodes);

    open_symbol_picker_from_toolbar(&mut h);
    h.set_language(Locale::En);
    h.pump_until_idle(60);
    assert!(!h.window().has_open_popups());
    assert!(widget_ref(&h).symbol_picker().is_none());
    assert_eq!(h.dom_nodes().len(), base_nodes);

    open_filter_popover(&mut h);
    let pop_root = widget_ref(&h)
        .filter_popover_root_node()
        .expect("popover root");
    let venue_sel3 = widget_ref(&h)
        .filter_popover_venue_select()
        .expect("venue select");
    h.click_node(venue_sel3.root());
    h.pump_until_idle(40);
    assert!(h.window().has_open_popups());

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
        let _ = h
            .manager
            .add_workspace("Empty", window, reactive, &h.registry, &h.host)
            .expect("switch to empty workspace");
    }
    h.pump_until_idle(40);
    assert!(!h.window().has_open_popups());
    assert!(!h.window().is_alive(pop_root));
    assert!(h.window().children(h.window().portal_root()).is_empty());
}

#[test]
fn bottom_left_stats_window_standard_ghost_select_contract() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    rig.load_binance(vec![bin_btc.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (520.0, 440.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route)
    });
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "65000.0",
        "1.000",
        1_700_000_001_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("65000.0"))
    });
    h.pump_until_idle(60);

    let summary_bar = widget_ref(&h).summary_bar_node();
    let window_btn = widget_ref(&h).window_btn_node();
    let (short_metric, _) = widget_ref(&h).summary_metric_nodes();
    assert!(is_descendant(h.window(), window_btn, summary_bar));
    let btn_r = h.rect_of(window_btn);
    let short_r = h.rect_of(short_metric);
    assert!(btn_r.origin.x.value() + btn_r.size.width.value() <= short_r.origin.x.value() + 0.5);

    assert_eq!(
        h.window().a11y_role(window_btn),
        Some(accesskit::Role::ComboBox)
    );
    assert_eq!(h.window().a11y_label(window_btn), Some("Statistics window"));
    let win_theme = {
        let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
        h.host.current_theme(reactive)
    };
    let btn_vis = h.window().visual_style(window_btn).expect("select vis");
    assert_eq!(btn_vis.background, win_theme.palette.control);
    assert_eq!(btn_vis.border.width.value(), 0.0);

    let children = h.window().children(window_btn);
    assert_eq!(children.len(), 2);
    assert!(h.window().text_content(children[0]).is_some());
    assert_eq!(
        h.window().image_content(children[1]).unwrap().resource_id,
        IconName::ChevronUp.resource_id()
    );

    let slot_rect = h.rect_of(widget_ref(&h).lane_slot_node(StreamLane::Primary));
    h.hover(
        slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5,
        slot_rect.origin.y.value() + 12.0,
    );
    h.pump_until_idle(30);
    assert!(widget_ref(&h).hover_card_visible());

    h.click_node(window_btn);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).hover_card_visible());
    assert!(h.window().has_open_popups());
    assert_eq!(
        h.window().image_content(children[1]).unwrap().resource_id,
        IconName::ChevronDown.resource_id()
    );
    let popup_root = h.window().top_popup_root().expect("select popup");
    assert_eq!(
        h.window().a11y_role(popup_root),
        Some(accesskit::Role::ListBox)
    );
    let pop_r = h.rect_of(popup_root);
    assert!(pop_r.origin.y.value() + pop_r.size.height.value() <= btn_r.origin.y.value() + 1.0);
    assert!((pop_r.origin.x.value() - btn_r.origin.x.value()).abs() <= 6.0);

    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h).config().stats_window,
        StatsTimeWindow::Minute15
    );
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config().stats_window, StatsTimeWindow::Hour1);
    assert!(!h.window().has_open_popups());
    assert_eq!(
        h.window().image_content(children[1]).unwrap().resource_id,
        IconName::ChevronUp.resource_id()
    );

    h.click_node(window_btn);
    h.pump_until_idle(40);
    assert!(h.window().has_open_popups());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!h.window().has_open_popups());
    assert_eq!(
        h.window().image_content(children[1]).unwrap().resource_id,
        IconName::ChevronUp.resource_id()
    );

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    let zh_btn = widget_ref(&h).window_btn_node();
    assert_eq!(h.window().a11y_label(zh_btn), Some("统计时间窗"));
    h.click_node(zh_btn);
    h.pump_until_idle(40);
    let zh_all_opt = find_node_by_a11y(h.window(), accesskit::Role::ListBoxOption, "全部")
        .expect("zh all option");
    h.click(
        zh_all_opt.x + zh_all_opt.width * 0.5,
        zh_all_opt.y + zh_all_opt.height * 0.5,
    );
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config().stats_window, StatsTimeWindow::All);
    assert!(!h.window().has_open_popups());
}

#[test]
fn floating_scrollbar_drag_split_hiding_and_last_row_reachability() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    rig.load_binance(vec![bin_btc.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (520.0, 360.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route)
    });

    for i in 0..80_i64 {
        let side = if i % 2 == 0 {
            PositionSide::Short
        } else {
            PositionSide::Long
        };
        let price = format!("{:.1}", 60000.0 + i as f64);
        rig.push_force_order(
            &rig.binance_perp_route,
            &bin_btc.key,
            side,
            &price,
            "1.000",
            1_700_000_000_000 + i * 100,
        );
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("60079.0"))
    });
    h.pump_until_idle(60);

    let (primary_sb, split_short_sb, split_long_sb, split_btn) = {
        let w = widget_ref(&h);
        (
            w.lane_scrollbar(StreamLane::Primary).clone(),
            w.lane_scrollbar(StreamLane::SplitShort).clone(),
            w.lane_scrollbar(StreamLane::SplitLong).clone(),
            w.mode_button_node(LiquidationsDisplayMode::Split),
        )
    };
    assert!(primary_sb.is_visible());
    assert!(!split_short_sb.is_visible());
    assert!(!split_long_sb.is_visible());

    drag_fo_scrollbar(&mut h, &primary_sb, 500.0);
    assert!(widget_ref(&h).scroll_state(StreamLane::Primary).offset > 0);
    assert_contains_text(h.window(), "60000.0");

    let jump_pill = widget_ref(&h).lane_jump_pill_node(StreamLane::Primary);
    h.click_node(jump_pill);
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).scroll_state(StreamLane::Primary).offset, 0);

    h.click_node(split_btn);
    h.pump_until_idle(60);
    assert!(!primary_sb.is_visible());
    assert!(split_short_sb.is_visible());
    assert!(split_long_sb.is_visible());

    drag_fo_scrollbar(&mut h, &split_short_sb, 500.0);
    assert!(widget_ref(&h).scroll_state(StreamLane::SplitShort).offset > 0);
    assert_eq!(widget_ref(&h).scroll_state(StreamLane::SplitLong).offset, 0);
}

#[test]
fn venue_lifecycle_referenced_venues_static_multiselect_and_notice_actions() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (960.0, 640.0),
    );
    assert_eq!(widget_ref(&h).referenced_venues(), VenueMask::EMPTY);
    assert_contains_text(h.window(), "No Market Connected");
    assert_contains_text(h.window(), "Connect Binance");
    assert_contains_text(h.window(), "Connect OKX");

    h.click_a11y(accesskit::Role::Button, "Connect OKX");
    h.pump_frames(2, 16.6);
    assert_eq!(
        h.spy.venue_requests(),
        vec![VenueHostRequest::Connect(VenueId::Okx)]
    );

    h.trigger_surface_action(&h.primary_pane.clone(), ACTION_OPEN_CONNECTION_CENTER);
    assert_eq!(
        h.spy.venue_requests().last(),
        Some(&VenueHostRequest::OpenConnectionCenter)
    );

    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    rig.load_binance(vec![bin_btc]);
    h.bump_catalog();
    h.pump_until(Duration::from_secs(2), |_| {
        rig.has_channel(&rig.binance_perp_route)
    });
    assert!(h.pump_until_idle(20).idle);

    open_filter_popover(&mut h);
    let venue_combo = find_node_by_a11y(h.window(), accesskit::Role::ComboBox, "Venues")
        .or_else(|| find_node_by_a11y(h.window(), accesskit::Role::ComboBox, "All venues"))
        .expect("venues combo");
    h.click_node(venue_combo.id);
    h.pump_until_idle(30);
    h.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    h.pump_until_idle(30);

    assert_eq!(widget_ref(&h).config().selected_venues, vec![VenueId::Okx]);
    assert_eq!(
        widget_ref(&h).referenced_venues(),
        VenueMask::single(VenueId::Okx)
    );
    assert_eq!(
        h.spy.venue_requests(),
        vec![
            VenueHostRequest::Connect(VenueId::Okx),
            VenueHostRequest::OpenConnectionCenter,
            VenueHostRequest::Connect(VenueId::Okx),
        ]
    );
    assert_contains_text(h.window(), "OKX Disconnected");
    assert_contains_text(h.window(), "Connect OKX");

    h.set_venue_state(VenueId::Okx, VenueLoadState::Loading);
    assert_contains_text(h.window(), "Connecting OKX");

    let okx_eth = okx_linear_swap_listing("ETH-USDT-SWAP", "ETH", "USDT", "0.01", "1", "0.1");
    rig.load_okx(vec![okx_eth]);
    h.bump_catalog();
    h.set_venue_state(VenueId::Okx, VenueLoadState::Loaded);
    h.pump_until(Duration::from_secs(2), |_| {
        rig.has_channel(&rig.okx_swap_route)
    });
    assert!(h.pump_until_idle(20).idle);

    rig.hub.set_catalog(Vec::new(), Vec::new());
    h.bump_catalog();
    h.set_venue_state(VenueId::Okx, VenueLoadState::Unloaded);
    assert_eq!(widget_ref(&h).config().selected_venues, vec![VenueId::Okx]);
    assert_contains_text(h.window(), "Connect OKX");
}

#[test]
fn partial_disconnect_with_existing_other_venue_rows_and_empty_all_filter_reconnect() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let okx_eth = okx_linear_swap_listing("ETH-USDT-SWAP", "ETH", "USDT", "0.01", "1", "0.1");
    rig.hub.set_venue_load_fixture(
        VenueId::Binance,
        vec![ScopeDescriptor {
            route: rig.binance_perp_route.clone(),
            capabilities: crate::core_math::PERP_CAPS,
            has_catalog: true,
        }],
        vec![bin_btc.clone()],
    );
    rig.hub.set_venue_load_fixture(
        VenueId::Okx,
        vec![ScopeDescriptor {
            route: rig.okx_swap_route.clone(),
            capabilities: crate::core_math::PERP_CAPS,
            has_catalog: true,
        }],
        vec![okx_eth.clone()],
    );

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig {
            selected_symbols: vec![sym("ETH/USDT:USDT")],
            min_notional: MinNotionalFilter::N10K,
            ..LiquidationsConfig::default()
        },
        (960.0, 640.0),
    );
    assert!(h.spy.venue_requests().is_empty());
    assert_eq!(widget_ref(&h).referenced_venues(), VenueMask::EMPTY);

    h.runtime
        .block_on(rig.hub.load(VenueId::Binance))
        .expect("load binance");
    h.runtime
        .block_on(rig.hub.load(VenueId::Okx))
        .expect("load okx");
    h.sync_venue_directory(&rig.hub);
    h.bump_catalog();
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });

    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "60000.0",
        "1.000",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_eth.key,
        PositionSide::Long,
        "3000.0",
        "500",
        1_700_000_002_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("ETH/USDT:USDT"))
    });
    assert_not_contains_text(h.window(), "BTC/USDT:USDT");
    h.pump_until_idle(80);

    open_filter_popover(&mut h);
    let venue_combo = find_node_by_a11y(h.window(), accesskit::Role::ComboBox, "Venues")
        .or_else(|| find_node_by_a11y(h.window(), accesskit::Role::ComboBox, "All venues"))
        .expect("venues combo");
    h.click_node(venue_combo.id);
    h.pump_until_idle(30);
    h.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    h.pump_until_idle(30);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(30);

    h.runtime.block_on(rig.hub.disconnect(VenueId::Okx));
    h.sync_venue_directory(&rig.hub);
    h.bump_catalog();
    h.pump_frames(6, 16.6);

    assert_eq!(widget_ref(&h).config().selected_venues, vec![VenueId::Okx]);
    assert_eq!(
        widget_ref(&h).config().selected_symbols,
        vec![sym("ETH/USDT:USDT")]
    );
    assert_eq!(
        widget_ref(&h).config().min_notional,
        MinNotionalFilter::N10K
    );
    assert_contains_text(h.window(), "OKX Disconnected");
    assert_contains_text(h.window(), "Connect OKX");
}

#[test]
fn empty_all_venues_filters_both_loaded_streams_and_inmemory_rapid_reconnect_resumes() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    let okx_eth = okx_linear_swap_listing("ETH-USDT-SWAP", "ETH", "USDT", "0.01", "1", "0.1");
    rig.hub.set_venue_load_fixture(
        VenueId::Binance,
        vec![ScopeDescriptor {
            route: rig.binance_perp_route.clone(),
            capabilities: crate::core_math::PERP_CAPS,
            has_catalog: true,
        }],
        vec![bin_btc.clone()],
    );
    rig.hub.set_venue_load_fixture(
        VenueId::Okx,
        vec![ScopeDescriptor {
            route: rig.okx_swap_route.clone(),
            capabilities: crate::core_math::PERP_CAPS,
            has_catalog: true,
        }],
        vec![okx_eth.clone()],
    );

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig {
            selected_venues: Vec::new(),
            min_notional: MinNotionalFilter::N10K,
            ..LiquidationsConfig::default()
        },
        (960.0, 640.0),
    );
    assert!(h.spy.venue_requests().is_empty());
    assert_eq!(widget_ref(&h).referenced_venues(), VenueMask::EMPTY);

    for _ in 0..2 {
        h.runtime
            .block_on(rig.hub.load(VenueId::Binance))
            .expect("load binance");
        h.runtime
            .block_on(rig.hub.load(VenueId::Okx))
            .expect("load okx");
        h.sync_venue_directory(&rig.hub);
        h.bump_catalog();
        h.pump_until(Duration::from_secs(3), |_| {
            rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
        });

        rig.push_force_order(
            &rig.binance_perp_route,
            &bin_btc.key,
            PositionSide::Short,
            "60000.0",
            "1.000",
            1_700_000_001_000,
        );
        rig.push_force_order(
            &rig.okx_swap_route,
            &okx_eth.key,
            PositionSide::Long,
            "3000.0",
            "500",
            1_700_000_002_000,
        );
        h.pump_until(Duration::from_secs(3), |harness| {
            let texts = harness.visible_texts();
            texts.iter().any(|t| t.contains("BTC/USDT:USDT"))
                && texts.iter().any(|t| t.contains("ETH/USDT:USDT"))
        });

        h.runtime.block_on(rig.hub.disconnect(VenueId::Binance));
        h.runtime.block_on(rig.hub.disconnect(VenueId::Okx));
        h.sync_venue_directory(&rig.hub);
        h.bump_catalog();
        h.pump_frames(4, 16.6);
        assert_contains_text(h.window(), "No Market Connected");

        h.set_venue_needs_credentials(VenueId::Binance, true);
        h.pump_frames(2, 16.6);
        h.set_venue_needs_credentials(VenueId::Binance, false);
        h.pump_frames(2, 16.6);

        let cfg = widget_ref(&h).config();
        assert!(cfg.selected_venues.is_empty());
        assert_eq!(cfg.min_notional, MinNotionalFilter::N10K);
    }

    h.runtime
        .block_on(rig.hub.load(VenueId::Binance))
        .expect("reload binance");
    h.runtime
        .block_on(rig.hub.load(VenueId::Okx))
        .expect("reload okx");
    h.sync_venue_directory(&rig.hub);
    h.bump_catalog();
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "61000.0",
        "1.000",
        1_700_000_005_000,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("61000.0"))
    });
}

#[test]
fn hover_card_layout_long_symbol_badges_venue_row_and_locale_parity() {
    let rig = Arc::new(FakeLiquidationsRig::new());
    let long_base = "SUPERLONGLISTINGTOKENNAME2026";
    let okx_long = okx_linear_swap_listing(
        "SUPERLONGLISTINGTOKENNAME2026-USDT-SWAP",
        long_base,
        "USDT",
        "0.0001",
        "1",
        "10",
    );
    let bin_btc = binance_perp_listing("BTCUSDT", "BTC", "USDT", "0.1", "0.001");
    rig.load_okx(vec![okx_long.clone()]);
    rig.load_binance(vec![bin_btc.clone()]);

    let mut h = make_harness(
        Arc::clone(&rig),
        None,
        LiquidationsConfig::default(),
        (760.0, 480.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        rig.has_channel(&rig.binance_perp_route) && rig.has_channel(&rig.okx_swap_route)
    });

    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_long.key,
        PositionSide::Short,
        "100.0000",
        "600",
        1_700_000_001_000,
    );
    rig.push_force_order(
        &rig.binance_perp_route,
        &bin_btc.key,
        PositionSide::Short,
        "65000.0",
        "2.000",
        1_700_000_002_000,
    );
    rig.push_force_order(
        &rig.okx_swap_route,
        &okx_long.key,
        PositionSide::Long,
        "0.1966",
        "233",
        1_700_000_003_000,
    );

    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("0.1966"))
    });
    h.pump_until_idle(60);

    let hover_slot = |harness: &mut WidgetHarness, slot: usize| {
        let row_node = widget_ref(harness)
            .lane_row_node(StreamLane::Primary, slot)
            .expect("lane row node");
        let r = harness.rect_of(row_node);
        harness.hover(
            r.origin.x.value() + r.size.width.value() * 0.5,
            r.origin.y.value() + r.size.height.value() * 0.5,
        );
        harness.pump_until_idle(30);
    };

    let text_of_child = |harness: &WidgetHarness, box_node: NodeId| -> String {
        harness
            .dom_nodes()
            .into_iter()
            .find(|n| n.parent == Some(box_node))
            .and_then(|n| n.text)
            .unwrap_or_default()
    };

    hover_slot(&mut h, 0);
    assert!(widget_ref(&h).hover_card_visible());
    assert_no_visible_text_overlap(h.window());

    let card_node = widget_ref(&h).hover_card_node().expect("hover card root");
    let card_rect = h.rect_of(card_node);
    assert!(
        (card_rect.size.width.value() - HOVER_CARD_WIDTH_PX).abs() <= 1.0,
        "card width must remain 264px, got {}",
        card_rect.size.width.value()
    );

    let sym_node = widget_ref(&h)
        .hover_card_symbol_node()
        .expect("symbol node");
    let sym_rect = h.rect_of(sym_node);
    let sym_content = h
        .window()
        .text_content(sym_node)
        .expect("symbol text content");
    assert_eq!(
        sym_content.text.as_str(),
        "SUPERLONGLISTINGTOKENNAME2026/USDT:USDT"
    );
    let sym_style = sym_content
        .style_override
        .as_ref()
        .expect("symbol style override");
    assert_eq!(sym_style.overflow, TextOverflow::Ellipsis);
    assert_eq!(sym_style.max_lines, Some(1));
    assert_contained_within(h.window(), sym_node, card_node, 1.0);

    let badge_row_node = widget_ref(&h)
        .hover_card_badge_row_node()
        .expect("badge row node");
    let badge_row_rect = h.rect_of(badge_row_node);
    let (tier_badge, side_badge) = widget_ref(&h)
        .hover_card_active_badges()
        .expect("active badges");
    assert!(tier_badge.is_none());
    assert_eq!(text_of_child(&h, side_badge), "Long liquidated (Sell)");
    let side_rect = h.rect_of(side_badge);
    assert_contained_within(h.window(), side_badge, badge_row_node, 1.0);
    assert!(
        (side_rect.origin.x.value() - badge_row_rect.origin.x.value()).abs() <= 1.0,
        "normal order side badge must sit flush left without blank gap: side_x={} row_x={}",
        side_rect.origin.x.value(),
        badge_row_rect.origin.x.value()
    );

    let divider_rect = h.rect_of(
        widget_ref(&h)
            .hover_card_divider_node()
            .expect("divider node"),
    );
    let label_nodes = *widget_ref(&h)
        .hover_card_label_nodes()
        .expect("label nodes");
    let value_nodes = *widget_ref(&h)
        .hover_card_value_nodes()
        .expect("value nodes");

    assert!(
        sym_rect.origin.y.value() + sym_rect.size.height.value()
            <= badge_row_rect.origin.y.value() + 0.5
    );
    assert!(
        badge_row_rect.origin.y.value() + badge_row_rect.size.height.value()
            <= divider_rect.origin.y.value() + 0.5
    );

    let expected_en_labels = [
        "Venue",
        "Price",
        "Notional (USD)",
        "Qty",
        "Contracts",
        "Time",
    ];
    let mut prev_y = divider_rect.origin.y.value();
    for (idx, expected) in expected_en_labels.iter().enumerate() {
        let lr = h.rect_of(label_nodes[idx]);
        assert_eq!(h.window().text(label_nodes[idx]), Some(*expected));
        assert!(lr.origin.y.value() > prev_y);
        assert_contained_within(h.window(), label_nodes[idx], card_node, 1.0);
        prev_y = lr.origin.y.value();
    }

    let (chip_node, icon_node, name_node) = widget_ref(&h)
        .hover_card_active_venue_chip()
        .expect("active venue chip");
    assert_eq!(h.window().text(name_node), Some("OKX"));
    let venue_lbl_rect = h.rect_of(label_nodes[0]);
    let chip_rect = h.rect_of(chip_node);
    let icon_rect = h.rect_of(icon_node);
    let name_rect = h.rect_of(name_node);
    assert_contained_within(h.window(), chip_node, card_node, 1.0);
    assert!(
        venue_lbl_rect.origin.x.value() + venue_lbl_rect.size.width.value() + 4.0
            <= chip_rect.origin.x.value()
    );
    assert!(
        icon_rect.origin.x.value() + icon_rect.size.width.value()
            <= name_rect.origin.x.value() + 0.5
    );

    let notional_lbl_rect = h.rect_of(label_nodes[2]);
    assert!(
        notional_lbl_rect.size.width.value() > 65.0,
        "Notional (USD) label must not be truncated to initial narrower box: w={}",
        notional_lbl_rect.size.width.value()
    );

    for idx in 0..5 {
        let lr = h.rect_of(label_nodes[idx + 1]);
        let vr = h.rect_of(value_nodes[idx]);
        assert_contained_within(h.window(), value_nodes[idx], card_node, 1.0);
        assert!(
            lr.origin.x.value() + lr.size.width.value() + 7.0 <= vr.origin.x.value() + 0.5,
            "label {idx} must not collide with value: lbl_right={} val_left={}",
            lr.origin.x.value() + lr.size.width.value(),
            vr.origin.x.value()
        );
        let vc = h
            .window()
            .text_content(value_nodes[idx])
            .expect("value text content");
        let vs = vc.style_override.as_ref().expect("value style override");
        if idx == 2 || idx == 3 {
            assert_eq!(vs.overflow, TextOverflow::Ellipsis);
            assert_eq!(vs.max_lines, Some(1));
        }
    }

    hover_slot(&mut h, 1);
    assert_no_visible_text_overlap(h.window());
    let (large_tier, large_side) = widget_ref(&h)
        .hover_card_active_badges()
        .expect("large badges");
    let large_tier_node = large_tier.expect("large tier badge visible");
    assert_eq!(text_of_child(&h, large_tier_node), "Large");
    assert_eq!(text_of_child(&h, large_side), "Short liquidated (Buy)");
    let large_tier_rect = h.rect_of(large_tier_node);
    let large_side_rect = h.rect_of(large_side);
    let badge_row_rect_1 = h.rect_of(
        widget_ref(&h)
            .hover_card_badge_row_node()
            .expect("badge row 1"),
    );
    assert!((large_tier_rect.origin.x.value() - badge_row_rect_1.origin.x.value()).abs() <= 1.0);
    assert!(
        large_tier_rect.origin.x.value() + large_tier_rect.size.width.value() + 3.0
            <= large_side_rect.origin.x.value() + 0.5
    );
    let (_, _, bin_name_node) = widget_ref(&h)
        .hover_card_active_venue_chip()
        .expect("binance chip");
    assert_eq!(h.window().text(bin_name_node), Some("Binance"));

    hover_slot(&mut h, 2);
    assert_no_visible_text_overlap(h.window());
    let (whale_tier, whale_side) = widget_ref(&h)
        .hover_card_active_badges()
        .expect("whale badges");
    let whale_tier_node = whale_tier.expect("whale tier badge visible");
    assert_eq!(text_of_child(&h, whale_tier_node), "Whale");
    assert_eq!(text_of_child(&h, whale_side), "Short liquidated (Buy)");
    let whale_tier_rect = h.rect_of(whale_tier_node);
    let whale_side_rect = h.rect_of(whale_side);
    let badge_row_rect_2 = h.rect_of(
        widget_ref(&h)
            .hover_card_badge_row_node()
            .expect("badge row 2"),
    );
    assert!((whale_tier_rect.origin.x.value() - badge_row_rect_2.origin.x.value()).abs() <= 1.0);
    assert!(
        whale_tier_rect.origin.x.value() + whale_tier_rect.size.width.value() + 3.0
            <= whale_side_rect.origin.x.value() + 0.5
    );

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(30);
    assert!(widget_ref(&h).hover_card_visible());
    assert_no_visible_text_overlap(h.window());
    let expected_zh_labels = [
        "交易所",
        "价格",
        "名义价值 (USD)",
        "数量",
        "原始张数",
        "时间",
    ];
    let zh_labels = *widget_ref(&h)
        .hover_card_label_nodes()
        .expect("zh label nodes");
    for (idx, expected) in expected_zh_labels.iter().enumerate() {
        assert_eq!(h.window().text(zh_labels[idx]), Some(*expected));
    }
    let (zh_tier, zh_side) = widget_ref(&h)
        .hover_card_active_badges()
        .expect("zh whale badges");
    let zh_tier_node = zh_tier.expect("zh whale tier badge");
    assert_eq!(text_of_child(&h, zh_tier_node), "巨鲸");
    assert_eq!(text_of_child(&h, zh_side), "爆空（强平买入）");
    let zh_tier_rect = h.rect_of(zh_tier_node);
    let zh_side_rect = h.rect_of(zh_side);
    assert!(
        zh_tier_rect.origin.x.value() + zh_tier_rect.size.width.value() + 3.0
            <= zh_side_rect.origin.x.value() + 0.5
    );

    h.set_market_scheme(MarketColorScheme::Asia);
    h.pump_until_idle(20);
    let asia_theme = {
        let (_, reactive) = h.headless.window_and_reactive_mut(h.win).unwrap();
        h.host.current_theme(reactive)
    };
    let notional_node = widget_ref(&h)
        .hover_card_value_nodes()
        .expect("asia values")[1];
    let notional_color = h
        .window()
        .text_content(notional_node)
        .and_then(|c| c.style_override.as_ref())
        .map(|s| s.color)
        .expect("notional color");
    assert_eq!(notional_color, asia_theme.market_color(true));

    h.set_language(Locale::En);
    h.set_market_scheme(MarketColorScheme::International);
    h.pump_until_idle(20);
}
