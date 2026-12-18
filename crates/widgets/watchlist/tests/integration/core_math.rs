use data_core::{decimal::Decimal, time::UnixMillis};
use i18n::{locale::Locale, translate::Translate};
use market_model::{
    instrument::ListingKey,
    market::Ticker,
    ports::CatalogReader,
    venue::{BINANCE_SPOT, VenueId, VenueRoute},
};
use proptest::prelude::*;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    reactive::ReactiveRuntime,
    runtime::types::Dispatcher,
    theme::{ThemeConfig, ThemeSignal},
};
use widget::{persistence::VersionedWidgetConfig, services::WidgetHost};
use widget_watchlist::{
    config::{
        MAX_WATCHLIST_ENTRIES, MAX_WATCHLISTS, SortDirection, WatchlistConfig,
        WatchlistGroupConfig, WatchlistSort, WatchlistSortColumn,
    },
    engine::{FilterPolarity, WatchlistEngine},
    flash::{
        FlashCandidate, FlashReconcileFlags, NORMAL_FLASH_DURATION_S, SlotFlashAction,
        WatchlistFlashTracker,
    },
    format::{PriceDirection, decimal_to_f64, format_ticker_metrics, format_updated_time},
};

use crate::common::{FakeMarketRig, dec, make_ticker, spot_entry};

#[test]
fn config_validation_multi_list_global_100_cap_and_dedupe() {
    let empty: WatchlistConfig = serde_json::from_str("{}").expect("empty default config");
    assert_eq!(empty.lists.len(), 1);
    assert!(empty.lists[0].entries.is_empty());

    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let k1 = ListingKey::new(route.clone(), "BTC/USDT");
    let k2 = ListingKey::new(route.clone(), "ETH/USDT");

    let valid = WatchlistConfig {
        lists: vec![
            WatchlistGroupConfig {
                id: SmolStr::new_static("core"),
                name: SmolStr::new_static("Core"),
                entries: vec![k1.clone(), k2.clone()],
                pinned: vec![k1.clone()],
                sort: Some(WatchlistSort::new(
                    WatchlistSortColumn::ChangePercent,
                    SortDirection::Desc,
                )),
            },
            WatchlistGroupConfig {
                id: SmolStr::new_static("alt"),
                name: SmolStr::new_static("Alt"),
                entries: vec![k1.clone()],
                pinned: Vec::new(),
                sort: None,
            },
        ],
        active_list_id: SmolStr::new_static("core"),
    };
    let encoded = VersionedWidgetConfig::encode(&valid).expect("encode config");
    assert_eq!(encoded.decode::<WatchlistConfig>(), Some(valid));

    let dup_in_list = serde_json::json!({
        "lists": [{ "id": "a", "entries": [k1, k1] }],
        "active_list_id": "a"
    })
    .to_string();
    assert!(serde_json::from_str::<WatchlistConfig>(&dup_in_list).is_err());

    let orphan_pin = serde_json::json!({
        "lists": [{ "id": "a", "entries": [k1], "pinned": [k2] }],
        "active_list_id": "a"
    })
    .to_string();
    assert!(serde_json::from_str::<WatchlistConfig>(&orphan_pin).is_err());

    let too_many_lists: Vec<WatchlistGroupConfig> = (0..=MAX_WATCHLISTS)
        .map(|i| WatchlistGroupConfig {
            id: format_smolstr!("l{i}"),
            name: format_smolstr!("List {i}"),
            entries: Vec::new(),
            pinned: Vec::new(),
            sort: None,
        })
        .collect();
    let over_lists_json = serde_json::json!({
        "lists": too_many_lists,
        "active_list_id": "l0"
    })
    .to_string();
    assert!(serde_json::from_str::<WatchlistConfig>(&over_lists_json).is_err());

    let exact_100: Vec<ListingKey> = (0..MAX_WATCHLIST_ENTRIES)
        .map(|i| ListingKey::new(route.clone(), format!("SYM{i}/USDT")))
        .collect();
    let shared_lists = serde_json::json!({
        "lists": [
            { "id": "a", "entries": exact_100 },
            { "id": "b", "entries": [exact_100[0], exact_100[1]] }
        ],
        "active_list_id": "a"
    })
    .to_string();
    assert!(serde_json::from_str::<WatchlistConfig>(&shared_lists).is_ok());

    let extra = ListingKey::new(route, "OVER101/USDT");
    let over_100_across_lists = serde_json::json!({
        "lists": [
            { "id": "a", "entries": exact_100 },
            { "id": "b", "entries": [extra] }
        ],
        "active_list_id": "a"
    })
    .to_string();
    assert!(serde_json::from_str::<WatchlistConfig>(&over_100_across_lists).is_err());
}

#[test]
fn sort_cycle_and_flash_tracker_transfer_invariants() {
    let mut cur = WatchlistSort::cycle(None, WatchlistSortColumn::Price);
    assert_eq!(
        cur,
        Some(WatchlistSort::new(
            WatchlistSortColumn::Price,
            SortDirection::Desc
        ))
    );
    cur = WatchlistSort::cycle(cur, WatchlistSortColumn::Price);
    assert_eq!(
        cur,
        Some(WatchlistSort::new(
            WatchlistSortColumn::Price,
            SortDirection::Asc
        ))
    );
    cur = WatchlistSort::cycle(cur, WatchlistSortColumn::Price);
    assert_eq!(cur, None);

    let inst = WatchlistSort::cycle(None, WatchlistSortColumn::Instrument);
    assert_eq!(
        inst,
        Some(WatchlistSort::new(
            WatchlistSortColumn::Instrument,
            SortDirection::Asc
        ))
    );

    let mut tracker = WatchlistFlashTracker::new();
    let mut actions = Vec::new();
    tracker.reconcile(
        &[10, 20],
        &[None, None],
        &[FlashCandidate {
            key: 10,
            is_up: true,
        }],
        FlashReconcileFlags {
            now_s: 1.0,
            allow_trigger: true,
            reduce_motion: false,
        },
        &mut actions,
    );
    assert!(matches!(
        actions[0],
        SlotFlashAction::TriggerFresh { is_up: true, .. }
    ));
    assert_eq!(actions[1], SlotFlashAction::EnsureOff);

    tracker.reconcile(
        &[20, 10],
        &[Some(10), Some(20)],
        &[],
        FlashReconcileFlags {
            now_s: 1.0 + NORMAL_FLASH_DURATION_S * 0.5,
            allow_trigger: true,
            reduce_motion: false,
        },
        &mut actions,
    );
    assert_eq!(actions[0], SlotFlashAction::EnsureOff);
    assert!(matches!(
        actions[1],
        SlotFlashAction::TransferRemaining {
            is_up: true,
            remaining_s,
            ..
        } if remaining_s > 0.0 && remaining_s < NORMAL_FLASH_DURATION_S
    ));

    tracker.reconcile(
        &[20, 10],
        &[Some(20), Some(10)],
        &[],
        FlashReconcileFlags {
            now_s: 1.25,
            allow_trigger: true,
            reduce_motion: true,
        },
        &mut actions,
    );
    assert_eq!(
        actions,
        vec![SlotFlashAction::EnsureOff, SlotFlashAction::EnsureOff]
    );
}

#[test]
fn formatting_metrics_and_updated_time() {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let key = ListingKey::new(route, "BTC/USDT");
    let up = make_ticker(key.clone(), Some(1), "100.00", "105.00", "50", Some("5250"));
    let m_up = format_ticker_metrics(&up, Some(dec("0.01")));
    assert_eq!(m_up.direction, PriceDirection::Up);
    assert_eq!(m_up.change_percent.as_str(), "+5.00%");

    let zero_open = make_ticker(key, Some(2), "0", "105.00", "10", None);
    let m_zero = format_ticker_metrics(&zero_open, Some(dec("0.01")));
    assert_eq!(m_zero.change_percent.as_str(), "--");
    assert_eq!(m_zero.notional.as_str(), "--");

    assert_eq!(
        format_updated_time(UnixMillis::ZERO, UtcOffset::UTC).as_str(),
        "--"
    );
    let ts = UnixMillis::new(1_700_000_000_000).expect("ts");
    let utc_str = format_updated_time(ts, UtcOffset::UTC);
    let plus8_str = format_updated_time(ts, UtcOffset::from_hms(8, 0, 0).unwrap());
    assert_eq!(utc_str.len(), 8);
    assert_ne!(utc_str, plus8_str);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn prop_engine_pin_sort_and_polarity_invariants(
        opens in prop::collection::vec(100i64..1_000i64, 4..24),
        lasts in prop::collection::vec(50i64..1_500i64, 4..24),
        pin_mask in any::<u32>(),
        pol_idx in 0usize..3,
        sort_asc in any::<bool>(),
    ) {
        let n = opens.len().min(lasts.len());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let mut reactive = ReactiveRuntime::new();
        let theme = ThemeSignal::new(&mut reactive, ThemeConfig::default());
        let store = i18n_locales::catalog::embedded();
        let host = WidgetHost::new(
            &mut reactive,
            rt.handle().clone(),
            Dispatcher::new(),
            theme,
            Translate::new(store, Locale::En),
        );

        let rig = FakeMarketRig::new();
        let entries: Vec<_> = (0..n)
            .map(|i| spot_entry(&rig.binance_spot, &format!("S{i:02}"), "USDT", &format!("S{i:02}USDT")))
            .collect();
        let keys: Vec<ListingKey> = entries.iter().map(|e| e.key.clone()).collect();
        let pinned: Vec<ListingKey> = keys
            .iter()
            .enumerate()
            .filter(|(i, _)| (pin_mask & (1u32 << (*i % 32))) != 0)
            .map(|(_, k)| k.clone())
            .collect();
        rig.load_binance(entries);
        let snap = rig.snapshot();

        let mut cfg = WatchlistConfig::from_entries(keys.clone());
        cfg.lists[0].pinned = pinned;
        cfg.lists[0].sort = Some(WatchlistSort::new(
            WatchlistSortColumn::ChangePercent,
            if sort_asc { SortDirection::Asc } else { SortDirection::Desc },
        ));

        let mut engine = WatchlistEngine::from_config(cfg, None, &host);
        let _ = engine.reconcile_catalog(Some(&snap), &host, 0.0);
        let mut flashes = Vec::new();
        for i in 0..n {
            let t = make_ticker(
                keys[i].clone(),
                Some(1),
                &opens[i].to_string(),
                &lasts[i].to_string(),
                "100",
                Some("10000"),
            );
            let _ = engine.apply_ticker_update(&keys[i], 1, t, &[], &mut flashes);
        }
        let _ = engine.finish_live_batch(true, 1.0, false);

        let pol = match pol_idx {
            0 => FilterPolarity::All,
            1 => FilterPolarity::UpOnly,
            _ => FilterPolarity::DownOnly,
        };
        let _ = engine.set_polarity(pol, 2.0);
        let proj = engine.projected();
        prop_assert!(proj.len() <= n);

        let active_list_pinned = engine.active_list().pinned.clone();
        let mut seen_unpinned = false;
        for &uid in proj {
            let entry = engine.entry(uid).expect("entry");
            if !active_list_pinned.contains(&uid) {
                seen_unpinned = true;
            } else {
                prop_assert!(!seen_unpinned);
            }
            if let Some(m) = entry.metrics.as_ref() {
                match pol {
                    FilterPolarity::UpOnly => prop_assert_eq!(m.direction, PriceDirection::Up),
                    FilterPolarity::DownOnly => prop_assert_eq!(m.direction, PriceDirection::Down),
                    FilterPolarity::All => {}
                }
            }
        }
    }

    #[test]
    fn prop_format_ticker_metrics_safe(
        open in 0i64..1_000_000i64,
        last in 0i64..1_000_000i64,
        vol in 0i64..1_000_000i64,
        scale in 0u32..6,
    ) {
        let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let key = ListingKey::new(route, "PROP/USDT");
        let open_d = Decimal::new(open, scale);
        let last_d = Decimal::new(last, scale);
        let vol_d = Decimal::new(vol, scale);
        let ticker = Ticker {
            listing: key,
            timestamp: UnixMillis::new(1_700_000_000_000).unwrap(),
            monotonic_id: Some(1),
            open: open_d,
            high: Some(open_d.max(last_d)),
            low: Some(open_d.min(last_d)),
            last: last_d,
            volume: vol_d,
            quote_volume: Some(vol_d),
            mark_price: None,
            index_price: None,
        };
        let m = format_ticker_metrics(&ticker, Some(Decimal::new(1, 2)));
        prop_assert!(m.last_f64.is_finite());
        prop_assert!(decimal_to_f64(last_d).is_finite());
        prop_assert!(!m.price.text.is_empty());
        prop_assert!(!m.change_percent.is_empty());
    }
}
