use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
};

use semver::Version;
use smol_str::SmolStr;
use url::Url;
use uuid::Uuid;

use crate::{
    AddressError, Decimal, DownloadFailure, DownloadId, DownloadRequest, DownloadStatus,
    DownloadTask, EvmAddress, LocalizedError, PushOutcome, ReleaseFetchError, ReleaseFormat,
    ReleaseManifest, SolanaAddress, StreamCloseReason, StreamEvent, StreamState, UnixMillis,
    data_stream_channel, decimal_ceil_to_tick, decimal_floor_to_tick, format_decimal_places,
    parse_decimal, parse_non_negative_decimal, parse_positive_decimal,
};

fn clone_val<T: Clone>(v: &T) -> T {
    v.clone()
}

#[test]
fn decimal_helpers_and_formatting() {
    assert_eq!(parse_decimal("  "), None);
    assert_eq!(parse_decimal("123.45"), Some(Decimal::new(12345, 2)));
    assert_eq!(parse_decimal("1.25e-2"), Some(Decimal::new(125, 4)));
    assert_eq!(parse_decimal("1.25E2"), Some(Decimal::new(125, 0)));
    assert_eq!(parse_decimal("nope"), None);

    assert_eq!(parse_non_negative_decimal("0"), Some(Decimal::ZERO));
    assert_eq!(parse_non_negative_decimal("-1"), None);
    assert_eq!(parse_non_negative_decimal("bad"), None);
    assert_eq!(parse_positive_decimal("0.1"), Some(Decimal::new(1, 1)));
    assert_eq!(parse_positive_decimal("0"), None);
    assert_eq!(parse_positive_decimal("bad"), None);

    let tick = Decimal::new(25, 2);
    let price = Decimal::new(1037, 2);
    assert_eq!(
        decimal_floor_to_tick(price, tick),
        Some(Decimal::new(1025, 2))
    );
    assert_eq!(
        decimal_ceil_to_tick(price, tick),
        Some(Decimal::new(1050, 2))
    );
    assert_eq!(decimal_floor_to_tick(price, Decimal::ZERO), None);
    assert_eq!(decimal_ceil_to_tick(price, Decimal::ZERO), None);
    assert_eq!(
        decimal_floor_to_tick(Decimal::MAX, Decimal::new(1, 28)),
        None
    );
    assert_eq!(
        decimal_ceil_to_tick(Decimal::MAX, Decimal::new(1, 28)),
        None
    );

    assert_eq!(
        format_decimal_places(Decimal::new(12345, 3), 2).as_str(),
        "12.35"
    );
    assert_eq!(format_decimal_places(Decimal::ZERO, 4).as_str(), "0.0000");
}

#[test]
fn unix_millis_arithmetic_and_serde() {
    assert_eq!(UnixMillis::default(), UnixMillis::ZERO);
    assert!(UnixMillis::now().as_i64() > 0);
    assert_eq!(UnixMillis::new(-1), None);
    let ts = UnixMillis::new(1_700_000_000_000).unwrap();
    assert_eq!(ts.as_i64(), 1_700_000_000_000);
    assert_eq!(ts.as_secs(), 1_700_000_000);
    assert_eq!(UnixMillis::from_secs(-1), None);
    assert_eq!(UnixMillis::from_secs(i64::MAX), None);
    assert_eq!(UnixMillis::from_secs(12), UnixMillis::new(12_000));
    assert_eq!(ts.checked_add_ms(500), UnixMillis::new(1_700_000_000_500));
    assert_eq!(ts.checked_add_ms(i64::MAX), None);
    assert_eq!(ts.checked_sub_ms(1000), UnixMillis::new(1_699_999_999_000));
    assert_eq!(UnixMillis::ZERO.checked_sub_ms(1), None);

    let mut set = HashSet::new();
    set.insert(clone_val(&ts));
    assert!(ts > UnixMillis::ZERO);
    assert_eq!(ts.cmp(&UnixMillis::ZERO), std::cmp::Ordering::Greater);
    assert_eq!(
        ts.partial_cmp(&UnixMillis::ZERO),
        Some(std::cmp::Ordering::Greater)
    );
    assert!(!format!("{ts:?}").is_empty());

    let json = serde_json::to_string(&ts).unwrap();
    assert_eq!(serde_json::from_str::<UnixMillis>(&json).unwrap(), ts);
    assert!(serde_json::from_str::<UnixMillis>("-5").is_err());
    assert!(serde_json::from_str::<UnixMillis>("\"bad\"").is_err());
}

#[test]
fn evm_and_solana_addresses() {
    let evm_str = "0x0123456789abcdef0123456789abcdef01234567";
    let evm = EvmAddress::parse(evm_str).unwrap();
    assert_eq!(evm.to_hex().as_str(), evm_str);
    assert_eq!(evm.to_string(), evm_str);
    assert_eq!(format!("{evm:?}"), evm_str);
    assert_eq!(EvmAddress::from_bytes(*evm.as_bytes()), evm);
    assert_eq!(
        EvmAddress::parse_case_insensitive(" 0X0123456789ABCDEF0123456789abcdef01234567 ").unwrap(),
        evm
    );
    assert_eq!(
        EvmAddress::parse_case_insensitive("0x0123456789abcdef0123456789abcdef01234567").unwrap(),
        evm
    );

    assert_eq!(
        EvmAddress::parse("no-prefix"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse("0x1234"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse("0x0123456789ABCDEF0123456789abcdef01234567"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse_case_insensitive("missing"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse_case_insensitive("0xzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"),
        Err(AddressError::InvalidEvmAddress)
    );

    let mut evm_set = HashSet::new();
    evm_set.insert(clone_val(&evm));
    let evm_zero = EvmAddress::from_bytes([0u8; 20]);
    assert!(evm > evm_zero);
    assert_eq!(evm.cmp(&evm_zero), std::cmp::Ordering::Greater);
    assert_eq!(
        evm.partial_cmp(&evm_zero),
        Some(std::cmp::Ordering::Greater)
    );

    let evm_json = serde_json::to_string(&evm).unwrap();
    assert_eq!(serde_json::from_str::<EvmAddress>(&evm_json).unwrap(), evm);
    assert!(serde_json::from_str::<EvmAddress>("\"bad\"").is_err());
    assert!(serde_json::from_str::<EvmAddress>("123").is_err());

    let sol_bytes = [7u8; 32];
    let sol = SolanaAddress::from_bytes(sol_bytes);
    let sol_str = sol.to_base58();
    assert_eq!(SolanaAddress::parse(sol_str.as_str()).unwrap(), sol);
    assert_eq!(sol.as_bytes(), &sol_bytes);
    assert_eq!(sol.to_string(), sol_str.as_str());
    assert_eq!(format!("{sol:?}"), sol_str.as_str());
    assert_eq!(
        SolanaAddress::parse(""),
        Err(AddressError::InvalidSolanaAddress)
    );
    assert_eq!(
        SolanaAddress::parse(&"1".repeat(45)),
        Err(AddressError::InvalidSolanaAddress)
    );
    assert_eq!(
        SolanaAddress::parse("0OIl"),
        Err(AddressError::InvalidSolanaAddress)
    );
    assert_eq!(
        SolanaAddress::parse("1111"),
        Err(AddressError::InvalidSolanaAddress)
    );

    let mut sol_set = HashSet::new();
    sol_set.insert(clone_val(&sol));
    let sol_zero = SolanaAddress::from_bytes([0u8; 32]);
    assert!(sol > sol_zero);
    assert_eq!(sol.cmp(&sol_zero), std::cmp::Ordering::Greater);
    assert_eq!(
        sol.partial_cmp(&sol_zero),
        Some(std::cmp::Ordering::Greater)
    );

    let sol_json = serde_json::to_string(&sol).unwrap();
    assert_eq!(
        serde_json::from_str::<SolanaAddress>(&sol_json).unwrap(),
        sol
    );
    assert!(serde_json::from_str::<SolanaAddress>("\"bad\"").is_err());
    assert!(serde_json::from_str::<SolanaAddress>("123").is_err());

    for err in [
        AddressError::InvalidEvmAddress,
        AddressError::InvalidSolanaAddress,
    ] {
        assert!(!err.to_string().is_empty());
        assert!(!err.i18n_key().is_empty());
        assert_eq!(clone_val(&err), err);
        assert!(!format!("{err:?}").is_empty());
    }
}

#[tokio::test]
async fn data_stream_delivery_backpressure_and_close() {
    let reasons = [
        StreamCloseReason::Completed,
        StreamCloseReason::Cancelled,
        StreamCloseReason::Disconnected,
        StreamCloseReason::Authentication,
        StreamCloseReason::EntitlementRequired,
        StreamCloseReason::RouteChanged,
        StreamCloseReason::ResyncFailed,
        StreamCloseReason::Protocol,
        StreamCloseReason::ServiceClosed,
    ];
    for r in reasons {
        assert!(!r.i18n_key().is_empty());
        assert_eq!(clone_val(&r), r);
        assert!(!format!("{r:?}").is_empty());
    }

    let (prod, mut stream) = data_stream_channel::<u32>(1);
    assert_eq!(stream.state(), StreamState::Connecting);
    let state_rx = stream.subscribe_state();
    assert_eq!(*state_rx.borrow(), StreamState::Connecting);
    assert!(!prod.is_closed());
    assert!(!prod.cancel_token().is_cancelled());

    prod.set_state(StreamState::Live);
    assert_eq!(
        stream.recv().await,
        Some(StreamEvent::Status(StreamState::Live))
    );

    assert_eq!(prod.try_push(10), PushOutcome::Delivered);
    assert_eq!(prod.try_push(20), PushOutcome::BackpressureGap);
    assert_eq!(stream.recv().await, Some(StreamEvent::GapDetected));
    assert_eq!(stream.recv().await, Some(StreamEvent::Item(10)));

    let recv_task = tokio::spawn(async move {
        let ev = stream.recv().await;
        (ev, stream)
    });
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    prod.mark_gap();
    let (ev, mut stream) = recv_task.await.unwrap();
    assert_eq!(ev, Some(StreamEvent::GapDetected));

    prod.close(StreamCloseReason::Completed);
    assert_eq!(
        stream.recv().await,
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::Completed
        )))
    );
    assert_eq!(stream.recv().await, None);

    let (prod2, stream2) = data_stream_channel::<u32>(1);
    stream2.cancel();
    assert!(prod2.is_closed());
    assert_eq!(prod2.try_push(1), PushOutcome::Closed);
    drop(stream2);

    let (prod3, stream3) = data_stream_channel::<u32>(1);
    drop(stream3);
    assert!(prod3.is_closed());

    let (prod4, stream4) = data_stream_channel::<u32>(1);
    stream4.cancel();
    drop(stream4);
    assert_eq!(prod4.try_push(9), PushOutcome::Closed);

    let (prod5, stream5) = data_stream_channel::<u32>(1);
    let _rx_drop = stream5;
    drop(_rx_drop);
    let (prod6, stream6) = data_stream_channel::<u32>(2);
    let prod6_tx_closed = {
        let cancel_before = prod6.cancel_token();
        drop(stream6);
        assert!(cancel_before.is_cancelled());
        prod6.try_push(1)
    };
    assert_eq!(prod6_tx_closed, PushOutcome::Closed);
    let _ = prod5;

    let ev_clone = StreamEvent::Item(1u32).clone();
    assert_eq!(ev_clone, StreamEvent::Item(1u32));
    assert!(!format!("{ev_clone:?}").is_empty());
    let po = PushOutcome::Delivered;
    assert_eq!(clone_val(&po), po);
    assert!(!format!("{po:?}").is_empty());
    let st = StreamState::Reconnecting { attempt: 2 };
    assert_eq!(clone_val(&st), st);
    assert!(!format!("{st:?}").is_empty());
}

#[test]
fn download_and_release_contracts() {
    let id1 = DownloadId::new_v4();
    let id2 = DownloadId::from_uuid(id1.as_uuid());
    assert_eq!(id1, id2);
    assert_eq!(clone_val(&id1), id1);
    assert_eq!(id1.cmp(&id2), std::cmp::Ordering::Equal);
    assert_eq!(id1.partial_cmp(&id2), Some(std::cmp::Ordering::Equal));
    let mut ids = HashSet::new();
    ids.insert(id1);
    let id_json = serde_json::to_string(&id1).unwrap();
    assert_eq!(serde_json::from_str::<DownloadId>(&id_json).unwrap(), id1);
    assert!(!format!("{id1:?}").is_empty());
    let _ = DownloadId::from_uuid(Uuid::nil());

    let failures = [
        DownloadFailure::InvalidDestination,
        DownloadFailure::Proxy,
        DownloadFailure::Network,
        DownloadFailure::HttpStatus(404),
        DownloadFailure::Redirect,
        DownloadFailure::RangeRejected,
        DownloadFailure::TooLarge,
        DownloadFailure::SizeMismatch,
        DownloadFailure::ChecksumMismatch,
        DownloadFailure::Io,
        DownloadFailure::Cancelled,
        DownloadFailure::DuplicateId,
    ];
    for f in failures {
        assert!(!f.to_string().is_empty());
        assert!(!f.i18n_key().is_empty());
        assert_eq!(clone_val(&f), f);
        assert!(!format!("{f:?}").is_empty());
    }

    let statuses = [
        DownloadStatus::Downloading,
        DownloadStatus::Pausing,
        DownloadStatus::Paused,
        DownloadStatus::Deleting,
        DownloadStatus::Completed,
        DownloadStatus::Failed(DownloadFailure::Io),
    ];
    for s in statuses {
        assert_eq!(clone_val(&s), s);
        assert!(!format!("{s:?}").is_empty());
    }

    let req = DownloadRequest {
        id: id1,
        url: Url::parse("https://example.com/file.bin").unwrap(),
        destination: PathBuf::from("file.bin"),
        route_key: SmolStr::new_static("download"),
        expected_size: Some(100),
        expected_sha256: Some([1u8; 32]),
        max_bytes: 1024,
    };
    assert_eq!(req.clone(), req);
    assert!(!format!("{req:?}").is_empty());

    let task = DownloadTask {
        id: id1,
        url: req.url,
        destination: req.destination,
        status: DownloadStatus::Downloading,
        downloaded_bytes: 50,
        total_bytes: Some(100),
        mb_per_second: 1.5,
    };
    assert_eq!(task.clone(), task);
    assert!(!format!("{task:?}").is_empty());

    let manifest_json = r#"{
        "version": "1.2.0",
        "notes": { "en": "English", "zh-CN": "中文" },
        "pub_date": "2026-01-01T00:00:00Z",
        "platforms": {
            "windows-x86_64": { "url": "https://example.com/a.exe", "format": "nsis" },
            "macos-aarch64": { "url": "https://example.com/a.app", "format": "app" },
            "linux-x86_64": { "url": "https://example.com/a.AppImage", "format": "appimage" }
        }
    }"#;
    let manifest: ReleaseManifest = serde_json::from_str(manifest_json).unwrap();
    assert_eq!(manifest.version, Version::new(1, 2, 0));
    assert_eq!(manifest.note_for("zh-CN"), Some("中文"));
    assert_eq!(manifest.note_for("fr"), Some("English"));
    assert_eq!(
        manifest.asset_for("windows-x86_64").unwrap().format,
        ReleaseFormat::Nsis
    );
    assert_eq!(
        manifest.asset_for("macos-aarch64").unwrap().format,
        ReleaseFormat::App
    );
    assert_eq!(
        manifest.asset_for("linux-x86_64").unwrap().format,
        ReleaseFormat::AppImage
    );
    assert_eq!(manifest.asset_for("unknown"), None);
    let rt = serde_json::to_string(&manifest).unwrap();
    assert_eq!(
        serde_json::from_str::<ReleaseManifest>(&rt).unwrap(),
        manifest
    );
    assert_eq!(manifest.clone(), manifest);
    assert!(!format!("{manifest:?}").is_empty());

    let asset = manifest.platforms["windows-x86_64"].clone();
    assert_eq!(clone_val(&asset.format), ReleaseFormat::Nsis);
    assert!(!format!("{asset:?}").is_empty());

    let r_errs = [
        ReleaseFetchError::Transport {
            reason: SmolStr::new_static("t"),
        },
        ReleaseFetchError::HttpStatus(500),
        ReleaseFetchError::InvalidManifest {
            reason: SmolStr::new_static("bad"),
        },
        ReleaseFetchError::UnsupportedPlatform {
            platform: SmolStr::new_static("mips"),
        },
        ReleaseFetchError::Cancelled,
    ];
    for e in &r_errs {
        assert!(!e.to_string().is_empty());
        assert!(!e.i18n_key().is_empty());
        assert_eq!(e, &e.clone());
        assert!(!format!("{e:?}").is_empty());
    }

    let empty_manifest = ReleaseManifest {
        version: Version::new(1, 0, 0),
        notes: BTreeMap::new(),
        pub_date: None,
        platforms: BTreeMap::new(),
    };
    assert_eq!(empty_manifest.note_for("en"), None);
}

#[test]
fn ws_connection_metrics_roundtrip_and_traits() {
    use crate::{WsConnectionMetrics, WsConnectionState};

    for state in [
        WsConnectionState::Connecting,
        WsConnectionState::Connected,
        WsConnectionState::Reconnecting,
    ] {
        assert_eq!(clone_val(&state), state);
        assert!(!format!("{state:?}").is_empty());
    }
    assert_ne!(WsConnectionState::Connecting, WsConnectionState::Connected);

    let metrics = WsConnectionMetrics {
        id: SmolStr::new_static("binance:spot"),
        label: SmolStr::new_static("Binance"),
        short_label: SmolStr::new_static("BN"),
        scope: SmolStr::new_static("SPOT"),
        state: WsConnectionState::Connected,
        rtt_ms: Some(18),
        updated_at: UnixMillis::new(1_700_000_000_000).unwrap(),
    };
    assert_eq!(clone_val(&metrics), metrics);
    assert!(!format!("{metrics:?}").is_empty());
    let mut different = metrics.clone();
    different.rtt_ms = Some(42);
    assert_ne!(metrics, different);
}
