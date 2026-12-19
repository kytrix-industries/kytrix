use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashSet},
    path::PathBuf,
};

use proptest::prelude::*;
use semver::Version;
use smol_str::SmolStr;
use url::Url;
use uuid::Uuid;

use crate::{
    address::{AddressError, EvmAddress, SolanaAddress},
    decimal::{
        Decimal, decimal_ceil_to_tick, decimal_floor_to_tick, format_decimal_places, parse_decimal,
        parse_non_negative_decimal, parse_positive_decimal,
    },
    download::{
        DownloadFailure, DownloadId, DownloadRequest, DownloadStatus, DownloadTask,
        ReleaseFetchError, ReleaseFormat, ReleaseManifest,
    },
    error::LocalizedError,
    stream::{PushOutcome, StreamCloseReason, StreamEvent, StreamState, data_stream_channel},
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};

#[test]
fn decimal_parse_and_sign_filter_edge_cases() {
    assert_eq!(parse_decimal(""), None);
    assert_eq!(parse_decimal("  \t\n "), None);
    assert_eq!(parse_decimal(" 123.45 "), Some(Decimal::new(12345, 2)));
    assert_eq!(parse_decimal("-98.765"), Some(Decimal::new(-98765, 3)));
    assert_eq!(parse_decimal("1.25e-2"), Some(Decimal::new(125, 4)));
    assert_eq!(parse_decimal("1.25E2"), Some(Decimal::new(125, 0)));
    assert_eq!(parse_decimal("nope"), None);
    assert_eq!(parse_decimal("1.2.3"), None);
    assert_eq!(parse_decimal("1e"), None);

    assert_eq!(parse_non_negative_decimal("0"), Some(Decimal::ZERO));
    assert_eq!(parse_non_negative_decimal("0.00"), Some(Decimal::ZERO));
    assert_eq!(parse_non_negative_decimal("-1"), None);
    assert_eq!(parse_non_negative_decimal("-0.0001"), None);
    assert_eq!(parse_non_negative_decimal("bad"), None);

    assert_eq!(parse_positive_decimal("0.1"), Some(Decimal::new(1, 1)));
    assert_eq!(parse_positive_decimal("0"), None);
    assert_eq!(parse_positive_decimal("-0.1"), None);
    assert_eq!(parse_positive_decimal("bad"), None);
}

#[test]
fn decimal_tick_rounding_and_formatting_boundaries() {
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
    assert_eq!(
        decimal_floor_to_tick(Decimal::new(1025, 2), tick),
        Some(Decimal::new(1025, 2))
    );
    assert_eq!(
        decimal_ceil_to_tick(Decimal::new(1025, 2), tick),
        Some(Decimal::new(1025, 2))
    );
    assert_eq!(
        decimal_floor_to_tick(Decimal::new(-1037, 2), tick),
        Some(Decimal::new(-1050, 2))
    );
    assert_eq!(
        decimal_ceil_to_tick(Decimal::new(-1037, 2), tick),
        Some(Decimal::new(-1025, 2))
    );

    assert_eq!(decimal_floor_to_tick(price, Decimal::ZERO), None);
    assert_eq!(decimal_ceil_to_tick(price, Decimal::ZERO), None);
    assert_eq!(decimal_floor_to_tick(price, Decimal::new(-1, 2)), None);
    assert_eq!(decimal_ceil_to_tick(price, Decimal::new(-1, 2)), None);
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
    assert_eq!(
        format_decimal_places(Decimal::new(-12345, 3), 2).as_str(),
        "-12.35"
    );
    assert_eq!(
        format_decimal_places(Decimal::new(12345, 3), 0).as_str(),
        "12"
    );
    assert_eq!(format_decimal_places(Decimal::ZERO, 4).as_str(), "0.0000");

    let max_zero_scale = format_decimal_places(Decimal::MAX, 0);
    assert_eq!(parse_decimal(max_zero_scale.as_str()), Some(Decimal::MAX));

    let padded = format_decimal_places(Decimal::new(123456789, 0), 8);
    assert_eq!(padded.as_str(), "123456789.00000000");
    assert_eq!(
        parse_decimal(padded.as_str()),
        Some(Decimal::new(123456789, 0))
    );

    let padded_frac = format_decimal_places(Decimal::new(123, 1), 4);
    assert_eq!(padded_frac.as_str(), "12.3000");

    let max_28 = format_decimal_places(Decimal::MAX, 28);
    assert_eq!(max_28.len(), 58);
    assert_eq!(
        max_28.as_str(),
        format!("{}.{}", Decimal::MAX, "0".repeat(28))
    );

    let max_40 = format_decimal_places(Decimal::MAX, 40);
    assert_eq!(max_40.len(), 70);
    assert_eq!(
        max_40.as_str(),
        format!("{}.{}", Decimal::MAX, "0".repeat(40))
    );

    let min_40 = format_decimal_places(Decimal::MIN, 40);
    assert_eq!(min_40.len(), 71);
    assert_eq!(
        min_40.as_str(),
        format!("{}.{}", Decimal::MIN, "0".repeat(40))
    );
}

proptest! {
    #[test]
    fn decimal_parse_and_scientific_roundtrip(
        mantissa in -9_999_999_999_999_i128..=9_999_999_999_999_i128,
        scale in 0u32..=12u32,
    ) {
        let value = Decimal::from_i128_with_scale(mantissa, scale);
        let text = value.to_string();
        prop_assert_eq!(parse_decimal(&text), Some(value));

        let sci = format!("{mantissa}e-{scale}");
        prop_assert_eq!(parse_decimal(&sci), Some(value));

        let non_neg = parse_non_negative_decimal(&text);
        if value.is_sign_negative() {
            prop_assert_eq!(non_neg, None);
        } else {
            prop_assert_eq!(non_neg, Some(value));
        }

        let pos = parse_positive_decimal(&text);
        if value > Decimal::ZERO {
            prop_assert_eq!(pos, Some(value));
        } else {
            prop_assert_eq!(pos, None);
        }
    }

    #[test]
    fn decimal_tick_rounding_invariants(
        mantissa in -10_000_000i64..=10_000_000i64,
        scale in 0u32..=6u32,
        tick_mantissa in 1i64..=10_000i64,
        tick_scale in 0u32..=4u32,
    ) {
        let value = Decimal::from_i128_with_scale(i128::from(mantissa), scale);
        let tick = Decimal::from_i128_with_scale(i128::from(tick_mantissa), tick_scale);

        let floored = decimal_floor_to_tick(value, tick).unwrap();
        let ceiled = decimal_ceil_to_tick(value, tick).unwrap();

        prop_assert!(floored <= value);
        prop_assert!(value <= ceiled);
        prop_assert!(ceiled - floored <= tick);

        if let Some(exact) = value.checked_mul(Decimal::from(1)) {
            let multiple = decimal_floor_to_tick(exact, tick).unwrap();
            prop_assert_eq!(decimal_floor_to_tick(multiple, tick), Some(multiple));
            prop_assert_eq!(decimal_ceil_to_tick(multiple, tick), Some(multiple));
        }
    }

    #[test]
    fn decimal_format_places_precision_and_roundtrip(
        mantissa in -1_000_000_000i64..=1_000_000_000i64,
        scale in 0u32..=8u32,
        places in 0u32..=36u32,
    ) {
        let value = Decimal::from_i128_with_scale(i128::from(mantissa), scale);
        let formatted = format_decimal_places(value, places);
        if places <= 18 {
            prop_assert!(parse_decimal(formatted.as_str()).is_some());
        }

        if places > 0 {
            let (_, frac) = formatted.as_str().split_once('.').unwrap();
            prop_assert_eq!(frac.len(), places as usize);
        } else {
            prop_assert!(!formatted.as_str().contains('.'));
        }
    }
}

#[test]
fn unix_millis_constructors_saturation_and_serde() {
    assert_eq!(UnixMillis::default(), UnixMillis::ZERO);
    assert!(UnixMillis::now().as_i64() > 0);
    assert_eq!(UnixMillis::new(-1), None);
    assert_eq!(UnixMillis::new(0), Some(UnixMillis::ZERO));

    let ts = UnixMillis::new(1_700_000_000_000).unwrap();
    assert_eq!(ts.as_i64(), 1_700_000_000_000);
    assert_eq!(ts.as_secs(), 1_700_000_000);

    assert_eq!(UnixMillis::from_secs(-1), None);
    assert_eq!(UnixMillis::from_secs(0), Some(UnixMillis::ZERO));
    assert_eq!(UnixMillis::from_secs(12), UnixMillis::new(12_000));
    assert_eq!(
        UnixMillis::from_secs(i64::MAX / 1000),
        UnixMillis::new((i64::MAX / 1000) * 1000)
    );
    assert_eq!(UnixMillis::from_secs((i64::MAX / 1000) + 1), None);
    assert_eq!(UnixMillis::from_secs(i64::MAX), None);

    assert_eq!(ts.checked_add_ms(500), UnixMillis::new(1_700_000_000_500));
    assert_eq!(ts.checked_add_ms(-500), UnixMillis::new(1_699_999_999_500));
    assert_eq!(ts.checked_add_ms(i64::MAX), None);
    assert_eq!(UnixMillis::ZERO.checked_add_ms(-1), None);
    assert_eq!(ts.checked_sub_ms(1000), UnixMillis::new(1_699_999_999_000));
    assert_eq!(ts.checked_sub_ms(-500), UnixMillis::new(1_700_000_000_500));
    assert_eq!(UnixMillis::ZERO.checked_sub_ms(1), None);
    assert_eq!(ts.checked_sub_ms(i64::MIN), None);

    let mut set = HashSet::new();
    set.insert(ts);
    assert!(set.contains(&ts));
    assert!(ts > UnixMillis::ZERO);
    assert_eq!(ts.cmp(&UnixMillis::ZERO), Ordering::Greater);
    assert_eq!(ts.partial_cmp(&UnixMillis::ZERO), Some(Ordering::Greater));

    let json = serde_json::to_string(&ts).unwrap();
    assert_eq!(serde_json::from_str::<UnixMillis>(&json).unwrap(), ts);
    assert!(serde_json::from_str::<UnixMillis>("-5").is_err());
    assert!(serde_json::from_str::<UnixMillis>("\"bad\"").is_err());
}

proptest! {
    #[test]
    fn unix_millis_arithmetic_and_ordering_invariants(
        ms in 0i64..=4_000_000_000_000i64,
        other_ms in 0i64..=4_000_000_000_000i64,
        delta in 0i64..=1_000_000_000i64,
    ) {
        let ts = UnixMillis::new(ms).unwrap();
        let other = UnixMillis::new(other_ms).unwrap();

        prop_assert_eq!(ts.as_i64(), ms);
        prop_assert_eq!(ts.as_secs(), ms / 1000);
        prop_assert_eq!(ts.cmp(&other), ms.cmp(&other_ms));

        let floored_secs = UnixMillis::from_secs(ts.as_secs()).unwrap();
        prop_assert!(floored_secs <= ts);
        prop_assert!(ts.as_i64() - floored_secs.as_i64() < 1000);

        let added = ts.checked_add_ms(delta).unwrap();
        prop_assert!(added >= ts);
        prop_assert_eq!(added.checked_sub_ms(delta), Some(ts));

        let json = serde_json::to_string(&ts).unwrap();
        prop_assert_eq!(serde_json::from_str::<UnixMillis>(&json).unwrap(), ts);
    }
}

#[test]
fn evm_and_solana_address_edge_cases() {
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
    assert_eq!(EvmAddress::parse_case_insensitive(evm_str).unwrap(), evm);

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
        EvmAddress::parse_case_insensitive("0x1234"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse_case_insensitive("0xzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"),
        Err(AddressError::InvalidEvmAddress)
    );

    let mut evm_set = HashSet::new();
    evm_set.insert(evm);
    assert!(evm_set.contains(&evm));
    let evm_zero = EvmAddress::from_bytes([0u8; 20]);
    assert!(evm > evm_zero);
    assert_eq!(evm.cmp(&evm_zero), Ordering::Greater);
    assert_eq!(evm.partial_cmp(&evm_zero), Some(Ordering::Greater));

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
    sol_set.insert(sol);
    assert!(sol_set.contains(&sol));
    let sol_zero = SolanaAddress::from_bytes([0u8; 32]);
    assert!(sol > sol_zero);
    assert_eq!(sol.cmp(&sol_zero), Ordering::Greater);
    assert_eq!(sol.partial_cmp(&sol_zero), Some(Ordering::Greater));

    let sol_json = serde_json::to_string(&sol).unwrap();
    assert_eq!(
        serde_json::from_str::<SolanaAddress>(&sol_json).unwrap(),
        sol
    );
    assert!(serde_json::from_str::<SolanaAddress>("\"bad\"").is_err());
    assert!(serde_json::from_str::<SolanaAddress>("123").is_err());
}

proptest! {
    #[test]
    fn evm_address_roundtrip_and_ordering(a in any::<[u8; 20]>(), b in any::<[u8; 20]>()) {
        let addr_a = EvmAddress::from_bytes(a);
        let addr_b = EvmAddress::from_bytes(b);
        prop_assert_eq!(addr_a.as_bytes(), &a);
        prop_assert_eq!(addr_a.cmp(&addr_b), a.cmp(&b));

        let hex = addr_a.to_hex();
        prop_assert_eq!(hex.len(), 42);
        prop_assert!(hex.starts_with("0x"));
        prop_assert_eq!(EvmAddress::parse(hex.as_str()), Ok(addr_a));

        let mixed = format!(" 0X{} ", hex[2..].to_ascii_uppercase());
        prop_assert_eq!(EvmAddress::parse_case_insensitive(&mixed), Ok(addr_a));

        let json = serde_json::to_string(&addr_a).unwrap();
        prop_assert_eq!(serde_json::from_str::<EvmAddress>(&json).unwrap(), addr_a);
    }

    #[test]
    fn evm_address_rejects_malformed_inputs(raw in "\\PC{0,64}") {
        let is_valid_strict = raw.len() == 42
            && raw.starts_with("0x")
            && raw.as_bytes()[2..]
                .iter()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b));
        if !is_valid_strict {
            prop_assert_eq!(EvmAddress::parse(&raw), Err(AddressError::InvalidEvmAddress));
        }

        let trimmed = raw.trim();
        let is_valid_ci = trimmed.len() == 42
            && (trimmed.starts_with("0x") || trimmed.starts_with("0X"))
            && trimmed.as_bytes()[2..].iter().all(u8::is_ascii_hexdigit);
        if !is_valid_ci {
            prop_assert_eq!(
                EvmAddress::parse_case_insensitive(&raw),
                Err(AddressError::InvalidEvmAddress)
            );
        }
    }

    #[test]
    fn solana_address_roundtrip_and_ordering(a in any::<[u8; 32]>(), b in any::<[u8; 32]>()) {
        let addr_a = SolanaAddress::from_bytes(a);
        let addr_b = SolanaAddress::from_bytes(b);
        prop_assert_eq!(addr_a.as_bytes(), &a);
        prop_assert_eq!(addr_a.cmp(&addr_b), a.cmp(&b));

        let b58 = addr_a.to_base58();
        prop_assert!(!b58.is_empty() && b58.len() <= 44);
        prop_assert_eq!(SolanaAddress::parse(b58.as_str()), Ok(addr_a));

        let json = serde_json::to_string(&addr_a).unwrap();
        prop_assert_eq!(serde_json::from_str::<SolanaAddress>(&json).unwrap(), addr_a);
    }

    #[test]
    fn solana_address_rejects_malformed_inputs(raw in "[0OIl+/=]{1,48}|.{45,64}") {
        prop_assert_eq!(
            SolanaAddress::parse(&raw),
            Err(AddressError::InvalidSolanaAddress)
        );
    }
}

#[tokio::test]
async fn data_stream_backpressure_gap_and_close_draining() {
    let (prod, mut stream) = data_stream_channel::<u32>(0);
    assert_eq!(stream.state(), StreamState::Connecting);
    let state_rx = stream.subscribe_state();
    assert_eq!(*state_rx.borrow(), StreamState::Connecting);
    assert!(!prod.is_closed());
    assert!(!prod.cancel_token().is_cancelled());

    prod.set_state(StreamState::Reconnecting { attempt: 2 });
    assert_eq!(
        stream.recv().await,
        Some(StreamEvent::Status(StreamState::Reconnecting {
            attempt: 2
        }))
    );

    prod.set_state(StreamState::Live);
    assert_eq!(
        stream.recv().await,
        Some(StreamEvent::Status(StreamState::Live))
    );

    assert_eq!(prod.try_push(10), PushOutcome::Delivered);
    assert_eq!(prod.try_push(20), PushOutcome::BackpressureGap);
    assert_eq!(stream.state(), StreamState::Resyncing);
    assert_eq!(stream.recv().await, Some(StreamEvent::GapDetected));
    assert_eq!(stream.recv().await, Some(StreamEvent::Item(10)));

    assert_eq!(prod.try_push(30), PushOutcome::Delivered);
    prod.close(StreamCloseReason::Completed);
    assert_eq!(
        stream.recv().await,
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::Completed
        )))
    );
    assert_eq!(stream.recv().await, Some(StreamEvent::Item(30)));
    assert_eq!(stream.recv().await, None);
}

#[tokio::test]
async fn data_stream_mark_gap_wakes_pending_receiver() {
    let (prod, mut stream) = data_stream_channel::<u32>(2);
    let recv_task = tokio::spawn(async move {
        let ev = stream.recv().await;
        (ev, stream)
    });
    tokio::task::yield_now().await;
    prod.mark_gap();
    let (ev, mut stream) = recv_task.await.unwrap();
    assert_eq!(ev, Some(StreamEvent::GapDetected));
    assert_eq!(stream.state(), StreamState::Resyncing);

    prod.close(StreamCloseReason::Disconnected);
    assert_eq!(
        stream.recv().await,
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::Disconnected
        )))
    );
    assert_eq!(stream.recv().await, None);
}

#[tokio::test]
async fn data_stream_gap_followed_by_status_or_close_is_not_swallowed() {
    let (prod_live, mut stream_live) = data_stream_channel::<u32>(2);
    prod_live.mark_gap();
    prod_live.set_state(StreamState::Live);
    assert_eq!(stream_live.recv().await, Some(StreamEvent::GapDetected));
    assert_eq!(
        stream_live.recv().await,
        Some(StreamEvent::Status(StreamState::Live))
    );

    let (prod_bp_close, mut stream_bp_close) = data_stream_channel::<u32>(1);
    assert_eq!(prod_bp_close.try_push(1), PushOutcome::Delivered);
    assert_eq!(prod_bp_close.try_push(2), PushOutcome::BackpressureGap);
    prod_bp_close.close(StreamCloseReason::ResyncFailed);
    assert_eq!(stream_bp_close.recv().await, Some(StreamEvent::GapDetected));
    assert_eq!(
        stream_bp_close.recv().await,
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::ResyncFailed
        )))
    );
    assert_eq!(stream_bp_close.recv().await, Some(StreamEvent::Item(1)));
    assert_eq!(stream_bp_close.recv().await, None);

    let (prod_inflight_close, mut stream_inflight_close) = data_stream_channel::<u32>(2);
    let recv_task_close = tokio::spawn(async move {
        let ev = stream_inflight_close.recv().await;
        (ev, stream_inflight_close)
    });
    tokio::task::yield_now().await;
    prod_inflight_close.mark_gap();
    prod_inflight_close.close(StreamCloseReason::ResyncFailed);
    let (first_ev, mut stream_inflight_close) = recv_task_close.await.unwrap();
    assert_eq!(first_ev, Some(StreamEvent::GapDetected));
    assert_eq!(
        stream_inflight_close.recv().await,
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::ResyncFailed
        )))
    );
    assert_eq!(stream_inflight_close.recv().await, None);

    let (prod_inflight_live, mut stream_inflight_live) = data_stream_channel::<u32>(2);
    let recv_task_live = tokio::spawn(async move {
        let ev = stream_inflight_live.recv().await;
        (ev, stream_inflight_live)
    });
    tokio::task::yield_now().await;
    prod_inflight_live.mark_gap();
    prod_inflight_live.set_state(StreamState::Live);
    let (first_live, mut stream_inflight_live) = recv_task_live.await.unwrap();
    assert_eq!(first_live, Some(StreamEvent::GapDetected));
    assert_eq!(
        stream_inflight_live.recv().await,
        Some(StreamEvent::Status(StreamState::Live))
    );
}

#[tokio::test]
async fn data_stream_cancel_and_drop_close_producer() {
    let (prod_cancel, stream_cancel) = data_stream_channel::<u32>(1);
    stream_cancel.cancel();
    assert!(prod_cancel.is_closed());
    assert_eq!(prod_cancel.try_push(1), PushOutcome::Closed);
    drop(stream_cancel);

    let (prod_drop, stream_drop) = data_stream_channel::<u32>(2);
    let cancel_before = prod_drop.cancel_token();
    drop(stream_drop);
    assert!(cancel_before.is_cancelled());
    assert!(prod_drop.is_closed());
    assert_eq!(prod_drop.try_push(1), PushOutcome::Closed);
}

#[test]
fn localized_error_keys_and_display_are_complete_and_unique() {
    let address_errors = [
        AddressError::InvalidEvmAddress,
        AddressError::InvalidSolanaAddress,
    ];
    let stream_reasons = [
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
    let download_failures = [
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
    let release_errors = [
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

    let mut seen_keys = HashSet::new();

    for err in address_errors {
        assert!(!err.to_string().is_empty());
        assert!(err.i18n_key().starts_with("error.address."));
        assert!(seen_keys.insert(err.i18n_key()));
    }
    for reason in stream_reasons {
        assert!(reason.i18n_key().starts_with("error.stream."));
        assert!(seen_keys.insert(reason.i18n_key()));
    }
    for failure in download_failures {
        assert!(!failure.to_string().is_empty());
        assert!(failure.i18n_key().starts_with("error.download."));
        assert!(seen_keys.insert(failure.i18n_key()));
    }
    for err in release_errors {
        assert!(!err.to_string().is_empty());
        assert!(err.i18n_key().starts_with("error.updater."));
        assert!(seen_keys.insert(err.i18n_key()));
    }

    assert_eq!(seen_keys.len(), 28);
}

#[test]
fn download_task_and_release_manifest_state_transitions() {
    let id1 = DownloadId::new_v4();
    let id2 = DownloadId::from_uuid(id1.as_uuid());
    assert_eq!(id1, id2);
    assert_eq!(id1.cmp(&id2), Ordering::Equal);
    assert_eq!(id1.partial_cmp(&id2), Some(Ordering::Equal));

    let nil_id = DownloadId::from_uuid(Uuid::nil());
    assert_eq!(nil_id.as_uuid(), Uuid::nil());
    let mut ids = HashSet::new();
    ids.insert(id1);
    ids.insert(nil_id);
    assert_eq!(ids.len(), 2);

    let id_json = serde_json::to_string(&id1).unwrap();
    assert_eq!(serde_json::from_str::<DownloadId>(&id_json).unwrap(), id1);

    let req = DownloadRequest {
        id: id1,
        url: Url::parse("https://example.com/file.bin").unwrap(),
        destination: PathBuf::from("file.bin"),
        route_key: SmolStr::new_static("download"),
        expected_size: Some(100),
        expected_sha256: Some([1u8; 32]),
        max_bytes: 1024,
    };
    assert_eq!(req.expected_size, Some(100));
    assert_eq!(req.max_bytes, 1024);

    let mut task = DownloadTask {
        id: id1,
        url: req.url,
        destination: req.destination,
        status: DownloadStatus::Downloading,
        downloaded_bytes: 0,
        total_bytes: Some(100),
        mb_per_second: 0.0,
    };

    for next_status in [
        DownloadStatus::Pausing,
        DownloadStatus::Paused,
        DownloadStatus::Downloading,
        DownloadStatus::Deleting,
        DownloadStatus::Completed,
        DownloadStatus::Failed(DownloadFailure::Io),
    ] {
        let prev = task.clone();
        task.status = next_status;
        assert_ne!(task, prev);
    }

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

    let empty_manifest = ReleaseManifest {
        version: Version::new(1, 0, 0),
        notes: BTreeMap::new(),
        pub_date: None,
        platforms: BTreeMap::new(),
    };
    assert_eq!(empty_manifest.note_for("en"), None);
    assert_eq!(empty_manifest.asset_for("windows-x86_64"), None);
}

#[test]
fn ws_connection_metrics_state_transitions() {
    assert_eq!(WsMetricKind::default(), WsMetricKind::ActiveStream);
    assert_eq!(WsMetricKind::IdleProbe, WsMetricKind::IdleProbe);
    assert_ne!(WsMetricKind::ActiveStream, WsMetricKind::IdleProbe);

    let mut metrics = WsConnectionMetrics {
        id: SmolStr::new_static("binance:spot"),
        label: SmolStr::new_static("Binance"),
        short_label: SmolStr::new_static("BN"),
        scope: SmolStr::new_static("SPOT"),
        kind: WsMetricKind::default(),
        state: WsConnectionState::Connecting,
        rtt_ms: None,
        updated_at: UnixMillis::new(1_700_000_000_000).unwrap(),
    };
    assert_eq!(metrics.kind, WsMetricKind::ActiveStream);

    let connecting = metrics.clone();
    metrics.state = WsConnectionState::Connected;
    metrics.rtt_ms = Some(18);
    metrics.updated_at = metrics.updated_at.checked_add_ms(250).unwrap();
    assert_ne!(metrics, connecting);
    assert_eq!(metrics.state, WsConnectionState::Connected);
    assert_eq!(metrics.rtt_ms, Some(18));

    let connected = metrics.clone();
    metrics.kind = WsMetricKind::IdleProbe;
    metrics.state = WsConnectionState::Reconnecting;
    metrics.rtt_ms = None;
    metrics.updated_at = metrics.updated_at.checked_add_ms(1000).unwrap();
    assert_ne!(metrics, connected);
    assert_eq!(metrics.kind, WsMetricKind::IdleProbe);
    assert_eq!(metrics.state, WsConnectionState::Reconnecting);
    assert_eq!(metrics.rtt_ms, None);
}

#[test]
fn extreme_decimal_unix_millis_and_address_boundaries() {
    assert_eq!(
        parse_decimal("1e28"),
        Some(Decimal::from_i128_with_scale(
            10_000_000_000_000_000_000_000_000_000,
            0
        ))
    );
    assert_eq!(
        parse_decimal("-1e28"),
        Some(Decimal::from_i128_with_scale(
            -10_000_000_000_000_000_000_000_000_000,
            0
        ))
    );
    assert_eq!(parse_decimal("1e29"), None);
    assert_eq!(parse_decimal("1e-29"), None);
    assert_eq!(parse_decimal("1e-28"), Some(Decimal::new(1, 28)));
    assert_eq!(parse_decimal("+123.45"), Some(Decimal::new(12345, 2)));
    assert_eq!(parse_decimal("1_000"), Some(Decimal::new(1000, 0)));
    assert_eq!(parse_decimal("NaN"), None);
    assert_eq!(parse_decimal("Infinity"), None);
    assert_eq!(parse_non_negative_decimal("-0"), Some(Decimal::ZERO));
    assert_eq!(parse_positive_decimal("-0"), None);

    let ten = Decimal::new(10, 0);
    assert_eq!(decimal_floor_to_tick(Decimal::MIN, ten), None);
    assert_eq!(
        decimal_ceil_to_tick(Decimal::MIN, ten),
        Some(Decimal::from_i128_with_scale(
            -79_228_162_514_264_337_593_543_950_330,
            0
        ))
    );
    assert_eq!(
        decimal_floor_to_tick(Decimal::MAX, ten),
        Some(Decimal::from_i128_with_scale(
            79_228_162_514_264_337_593_543_950_330,
            0
        ))
    );
    assert_eq!(decimal_ceil_to_tick(Decimal::MAX, ten), None);
    assert_eq!(
        decimal_floor_to_tick(Decimal::MIN, Decimal::ONE),
        Some(Decimal::MIN)
    );
    assert_eq!(
        decimal_ceil_to_tick(Decimal::MAX, Decimal::ONE),
        Some(Decimal::MAX)
    );

    let min_fmt = format_decimal_places(Decimal::MIN, 0);
    assert_eq!(parse_decimal(min_fmt.as_str()), Some(Decimal::MIN));
    let tiny_dp28 = format_decimal_places(Decimal::new(1, 28), 28);
    assert_eq!(parse_decimal(tiny_dp28.as_str()), Some(Decimal::new(1, 28)));

    assert_eq!(UnixMillis::new(i64::MIN), None);
    let max_ts = UnixMillis::new(i64::MAX).unwrap();
    assert_eq!(max_ts.as_i64(), i64::MAX);
    assert_eq!(max_ts.as_secs(), i64::MAX / 1000);
    assert_eq!(max_ts.checked_add_ms(1), None);
    assert_eq!(max_ts.checked_add_ms(0), Some(max_ts));
    assert_eq!(max_ts.checked_add_ms(-1), UnixMillis::new(i64::MAX - 1));
    assert_eq!(max_ts.checked_sub_ms(-1), None);
    assert_eq!(UnixMillis::ZERO.checked_add_ms(i64::MAX), Some(max_ts));
    assert_eq!(UnixMillis::ZERO.checked_sub_ms(i64::MIN), None);
    assert_eq!(UnixMillis::from_secs(i64::MIN), None);
    assert_eq!(
        serde_json::from_str::<UnixMillis>(&i64::MAX.to_string()).unwrap(),
        max_ts
    );
    assert!(serde_json::from_str::<UnixMillis>(&i64::MIN.to_string()).is_err());

    assert_eq!(
        EvmAddress::parse("0X0123456789abcdef0123456789abcdef01234567"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse(" 0x0123456789abcdef0123456789abcdef01234567"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse("0x0123456789abcdef0123456789abcdef0123456\n"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse_case_insensitive("0x0123456789abcdef0123456789abcdef0123456é"),
        Err(AddressError::InvalidEvmAddress)
    );

    let all_zero_sol = "1".repeat(32);
    assert_eq!(
        SolanaAddress::parse(&all_zero_sol),
        Ok(SolanaAddress::from_bytes([0u8; 32]))
    );
    assert_eq!(
        SolanaAddress::parse(&"1".repeat(31)),
        Err(AddressError::InvalidSolanaAddress)
    );
    assert_eq!(
        SolanaAddress::parse(&"z".repeat(44)),
        Err(AddressError::InvalidSolanaAddress)
    );
    assert_eq!(
        SolanaAddress::parse(&format!(" {all_zero_sol} ")),
        Err(AddressError::InvalidSolanaAddress)
    );
}
