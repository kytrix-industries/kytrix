use std::{
    fmt::Write as _,
    hint::black_box,
    time::{Duration, Instant},
};

use data_core::time::UnixMillis;
use kytrix_client::{
    wire::{
        codec::{decode_server_frame_with, encode_client_frame_into, encode_server_frame_into},
        schema as wire,
    },
    ws::replay_cache::ReplayCache,
};
use kytrix_model::domains::{ShippingArea, ShippingPosition, ShippingShip, ShippingUpdate};
use smol_str::SmolStr;

struct PerfMetric {
    name: &'static str,
    median_us: f64,
    ci_low_us: Option<f64>,
    ci_high_us: Option<f64>,
    max_us_redline: f64,
}

struct PerfSuite {
    os: &'static str,
    arch: &'static str,
    backend: &'static str,
    profile: String,
    rounds: usize,
    metrics: Vec<PerfMetric>,
}

impl PerfSuite {
    fn new() -> Self {
        let profile = match std::env::var("KYTRIX_PERF_PROFILE") {
            Ok(v) if !v.trim().is_empty() => v.trim().to_owned(),
            _ if cfg!(debug_assertions) => String::from("dev"),
            _ => String::from("perf-gate"),
        };
        let rounds = std::env::var("KYTRIX_PERF_ROUNDS")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(1)
            .max(1);
        Self {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            backend: "none",
            profile,
            rounds,
            metrics: Vec::new(),
        }
    }

    fn spin_warmup_cpu() {
        if !cfg!(debug_assertions) {
            let start = Instant::now();
            let mut acc = 0x9E37_79B9_7F4A_7C15u64;
            while start.elapsed() < Duration::from_millis(40) {
                for _ in 0..1024 {
                    acc = black_box(
                        acc.wrapping_mul(6_364_136_223_846_793_005)
                            .wrapping_add(1_442_695_040_888_963_407),
                    );
                }
            }
            black_box(acc);
        }
    }

    fn measure_batched_us(
        &mut self,
        name: &'static str,
        warmup: usize,
        iters: usize,
        max_us_redline: f64,
        mut f: impl FnMut(),
    ) {
        if self.rounds <= 1 {
            let median_us = measure_batched_once_us(warmup, iters, cfg!(debug_assertions), &mut f);
            self.metrics.push(PerfMetric {
                name,
                median_us,
                ci_low_us: None,
                ci_high_us: None,
                max_us_redline,
            });
            return;
        }
        let _ = measure_batched_once_us(warmup, iters, cfg!(debug_assertions), &mut f);
        let mut vals = Vec::with_capacity(self.rounds);
        for round_idx in 0..self.rounds {
            if round_idx > 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            vals.push(measure_batched_once_us(
                warmup,
                iters,
                cfg!(debug_assertions),
                &mut f,
            ));
        }
        let (median_us, ci_low_us, ci_high_us) = summarize_rounds(vals);
        self.metrics.push(PerfMetric {
            name,
            median_us,
            ci_low_us,
            ci_high_us,
            max_us_redline,
        });
    }

    fn to_json(&self) -> String {
        let mut out = String::with_capacity(2048);
        out.push_str("{\"os\":\"");
        push_json_escaped(&mut out, self.os);
        out.push_str("\",\"arch\":\"");
        push_json_escaped(&mut out, self.arch);
        out.push_str("\",\"backend\":\"");
        push_json_escaped(&mut out, self.backend);
        out.push_str("\",\"profile\":\"");
        push_json_escaped(&mut out, &self.profile);
        out.push_str("\",\"metrics\":[");
        for (i, m) in self.metrics.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"name\":\"");
            push_json_escaped(&mut out, m.name);
            let _ = write!(out, "\",\"median_us\":{:.3}", m.median_us);
            if let (Some(lo), Some(hi)) = (m.ci_low_us, m.ci_high_us) {
                let _ = write!(out, ",\"ci_low_us\":{lo:.3},\"ci_high_us\":{hi:.3}");
            }
            let _ = write!(out, ",\"max_us_redline\":{:.3}}}", m.max_us_redline);
        }
        out.push_str("]}");
        out
    }

    fn finish(self) {
        let xtask_mode = std::env::var_os("KYTRIX_PERF_GATE_XTASK").is_some();
        let enforce_redlines = !cfg!(debug_assertions);
        for m in &self.metrics {
            let passed = m.median_us.is_finite() && m.median_us <= m.max_us_redline;
            let tag = if passed { "PASS" } else { "FAIL" };
            println!(
                "[{tag}] {} median={:.3}us redline={:.3}us",
                m.name, m.median_us, m.max_us_redline
            );
        }
        if xtask_mode {
            println!("\nPERF_GATE_JSON:{}", self.to_json());
            return;
        }
        if enforce_redlines {
            for m in &self.metrics {
                assert!(
                    m.median_us.is_finite() && m.median_us <= m.max_us_redline,
                    "perf redline `{}` failed: median={:.2}us > {:.2}us",
                    m.name,
                    m.median_us,
                    m.max_us_redline
                );
            }
        }
    }
}

fn measure_batched_once_us(warmup: usize, iters: usize, debug: bool, f: &mut impl FnMut()) -> f64 {
    if debug {
        f();
        let mut samples = Vec::with_capacity(3);
        for _ in 0..3 {
            let t0 = Instant::now();
            f();
            samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
        }
        samples.sort_by(f64::total_cmp);
        return samples[samples.len() / 2];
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
    let n = iters.max(1);
    let mut samples = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        samples.push((t0.elapsed().as_secs_f64() * 1_000_000.0) / (batch as f64));
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn summarize_rounds(mut vals: Vec<f64>) -> (f64, Option<f64>, Option<f64>) {
    vals.sort_by(f64::total_cmp);
    let mid = vals.len() / 2;
    let median_us = if vals.len() % 2 == 1 {
        vals[mid]
    } else {
        (vals[mid - 1] + vals[mid]) * 0.5
    };
    if vals.len() >= 4 {
        (median_us, Some(vals[1]), Some(vals[vals.len() - 2]))
    } else {
        (median_us, vals.first().copied(), vals.last().copied())
    }
}

fn push_json_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
}

fn make_wire_ship(idx: u32) -> wire::ShippingShip {
    wire::ShippingShip {
        mmsi: 200_000_000 + idx,
        name: format!("VESSEL-{idx:04}"),
        ship_type: 70,
        flag: Some("PA".to_owned()),
        destination: Some("FUJAIRAH".to_owned()),
        imo: Some(9_000_000 + idx),
        callsign: Some(format!("CALL{idx:03}")),
        length_m: Some(250),
        width_m: Some(36),
        static_updated_at_ms: 1_700_000_000_000,
    }
}

fn make_wire_pos(idx: u32) -> wire::ShippingPosition {
    wire::ShippingPosition {
        mmsi: 200_000_000 + idx,
        lat_microdeg: 26_000_000 + (idx as i32) * 100,
        lon_microdeg: 56_000_000 + (idx as i32) * 100,
        heading: Some((idx % 360) as u16),
        updated_at_ms: 1_700_000_000_000 + (idx as i64),
    }
}

fn make_wire_x_posts_batch_50() -> wire::XPostsBatch {
    let profiles: Vec<wire::XUserProfile> = (1u64..=15)
        .map(|id| wire::XUserProfile {
            x_user_id: id,
            username: format!("trader_{id}"),
            display_name: format!("Trader {id}"),
            avatar_url: format!("https://pbs.twimg.com/profile_images/{id}/avatar.jpg"),
            verified: id % 2 == 0,
            revision: 3,
            description: "Macro & crypto commentary".to_owned(),
            followers_count: 10_000 * id,
            following_count: 250,
            protected: false,
        })
        .collect();

    let posts: Vec<wire::XPost> = (1u64..=50)
        .map(|i| {
            let content = wire::XPostContent {
                post_id: 1_900_000_000_000 + i,
                timestamp_ms: 1_700_000_000_000 + (i as i64) * 1000,
                x_user_id: ((i - 1) % 15) + 1,
                text_segments: vec![
                    wire::XTextSegment {
                        text: format!("Market note #{i} watching liquidity and rates "),
                        url: None,
                    },
                    wire::XTextSegment {
                        text: "https://example.com/chart".to_owned(),
                        url: Some("https://example.com/chart".to_owned()),
                    },
                ],
                media: if i % 3 == 0 {
                    vec![wire::XMedia::Image {
                        image_url: format!("https://pbs.twimg.com/media/{i}.jpg"),
                        width: 1200,
                        height: 675,
                    }]
                } else {
                    Vec::new()
                },
            };
            let reference = if i % 5 == 0 {
                Some(wire::XPostReference::Quote(wire::XPostContent {
                    post_id: 1_800_000_000_000 + i,
                    timestamp_ms: 1_700_000_000_000,
                    x_user_id: ((i + 1) % 15) + 1,
                    text_segments: vec![wire::XTextSegment {
                        text: "Prior context post".to_owned(),
                        url: None,
                    }],
                    media: Vec::new(),
                }))
            } else {
                None
            };
            wire::XPost { content, reference }
        })
        .collect();

    wire::XPostsBatch { posts, profiles }
}

fn make_wire_crypto_etf_full() -> wire::CryptoEtfSnapshot {
    let build_table = |asset: wire::EtfAsset, ticker_count: usize, row_count: usize| {
        let tickers: Vec<String> = (0..ticker_count).map(|t| format!("ETF{t:02}")).collect();
        let rows: Vec<wire::EtfFlowRow> = (0..row_count)
            .map(|r| wire::EtfFlowRow {
                date: wire::CalendarDate {
                    year: 2026,
                    month: ((r % 12) + 1) as u8,
                    day: ((r % 28) + 1) as u8,
                },
                values: (0..ticker_count)
                    .map(|c| {
                        if (r + c) % 7 == 0 {
                            None
                        } else {
                            Some(((r as f64) * 1.5) - (c as f64) * 3.25)
                        }
                    })
                    .collect(),
                total: Some(125.75),
            })
            .collect();
        wire::EtfAssetTable {
            asset,
            tickers,
            rows,
        }
    };

    wire::CryptoEtfSnapshot {
        assets: vec![
            build_table(wire::EtfAsset::Btc, 11, 120),
            build_table(wire::EtfAsset::Eth, 9, 120),
            build_table(wire::EtfAsset::Sol, 6, 60),
            build_table(wire::EtfAsset::Hype, 3, 30),
        ],
        updated_at_ms: 1_700_000_000_000,
    }
}

fn main() {
    PerfSuite::spin_warmup_cpu();
    let mut suite = PerfSuite::new();

    let client_frame = wire::ClientFrame {
        id: 42,
        request: wire::ClientRequest::SetSubscriptions {
            topics: vec![
                wire::Topic::News,
                wire::Topic::MarketIndicesCatalog,
                wire::Topic::MarketIndex("SPX".to_owned()),
                wire::Topic::CryptoEtf,
                wire::Topic::EconomicCalendar,
                wire::Topic::FearAndGreed,
                wire::Topic::PentagonPizzaIndex,
                wire::Topic::ShippingChokepoints(wire::ShippingArea::Hormuz),
                wire::Topic::EthereumWallet,
                wire::Topic::SolanaWallet,
                wire::Topic::XFeed,
            ],
        },
    };
    let mut enc_buf = bitcode::Buffer::new();
    suite.measure_batched_us("kytrix_wire_encode_client_frame_us", 128, 64, 10.0, || {
        let bytes = encode_client_frame_into(black_box(&client_frame), &mut enc_buf).unwrap();
        black_box(bytes);
    });

    let mut prep_buf = bitcode::Buffer::new();
    let shipping_delta_frame =
        wire::ServerFrame::Push(wire::PushEvent::ShippingChokepoints(wire::ShippingUpdate {
            area: wire::ShippingArea::Hormuz,
            epoch: 1,
            seq: 20,
            base_seq: 19,
            keyframe: false,
            ships: (0..10).map(make_wire_ship).collect(),
            positions: (0..200).map(make_wire_pos).collect(),
            removed: (495..500).map(|i| 200_000_000 + i).collect(),
            timestamp_ms: 1_700_000_020_000,
        }));
    let shipping_delta_bytes = encode_server_frame_into(&shipping_delta_frame, &mut prep_buf);
    let mut dec_buf = bitcode::Buffer::new();
    suite.measure_batched_us(
        "kytrix_wire_decode_shipping_delta_200_us",
        64,
        48,
        50.0,
        || {
            let decoded =
                decode_server_frame_with(black_box(&shipping_delta_bytes), &mut dec_buf).unwrap();
            black_box(decoded);
        },
    );

    let shipping_kf_frame =
        wire::ServerFrame::Push(wire::PushEvent::ShippingChokepoints(wire::ShippingUpdate {
            area: wire::ShippingArea::Hormuz,
            epoch: 1,
            seq: 1,
            base_seq: 0,
            keyframe: true,
            ships: (0..500).map(make_wire_ship).collect(),
            positions: (0..500).map(make_wire_pos).collect(),
            removed: Vec::new(),
            timestamp_ms: 1_700_000_001_000,
        }));
    let shipping_kf_bytes = encode_server_frame_into(&shipping_kf_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_shipping_keyframe_500_us",
        32,
        32,
        400.0,
        || {
            let decoded =
                decode_server_frame_with(black_box(&shipping_kf_bytes), &mut dec_buf).unwrap();
            black_box(decoded);
        },
    );

    let x_posts_frame = wire::ServerFrame::Response {
        id: 7,
        result: Ok(wire::ResponsePayload::XPosts(make_wire_x_posts_batch_50())),
    };
    let x_posts_bytes = encode_server_frame_into(&x_posts_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_x_posts_batch_50_us",
        32,
        32,
        200.0,
        || {
            let decoded =
                decode_server_frame_with(black_box(&x_posts_bytes), &mut dec_buf).unwrap();
            black_box(decoded);
        },
    );

    let etf_frame =
        wire::ServerFrame::Push(wire::PushEvent::CryptoEtf(make_wire_crypto_etf_full()));
    let etf_bytes = encode_server_frame_into(&etf_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_crypto_etf_full_us",
        32,
        32,
        500.0,
        || {
            let decoded = decode_server_frame_with(black_box(&etf_bytes), &mut dec_buf).unwrap();
            black_box(decoded);
        },
    );

    let ts = UnixMillis::new(1_700_000_000_000).unwrap();
    let initial_kf = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        seq: 1,
        base_seq: 0,
        keyframe: true,
        ships: (0..500)
            .map(|idx| ShippingShip {
                mmsi: 200_000_000 + idx,
                name: SmolStr::new(format!("VESSEL-{idx:04}")),
                ship_type: 70,
                flag: Some(SmolStr::new_static("PA")),
                destination: Some(SmolStr::new_static("FUJAIRAH")),
                imo: Some(9_000_000 + idx),
                callsign: Some(SmolStr::new_static("CALL")),
                length_m: Some(250),
                width_m: Some(36),
                static_updated_at_ms: ts,
            })
            .collect(),
        positions: (0..500)
            .map(|idx| ShippingPosition {
                mmsi: 200_000_000 + idx,
                lat_microdeg: 26_000_000 + (idx as i32) * 100,
                lon_microdeg: 56_000_000 + (idx as i32) * 100,
                heading: Some((idx % 360) as u16),
                updated_at_ms: ts,
            })
            .collect(),
        removed: Vec::new(),
        timestamp_ms: ts,
    };
    let mut cache = ReplayCache::new();
    cache.apply_shipping(&initial_kf).unwrap();
    let mut delta = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        seq: 2,
        base_seq: 1,
        keyframe: false,
        ships: Vec::new(),
        positions: (0..200)
            .map(|idx| ShippingPosition {
                mmsi: 200_000_000 + idx,
                lat_microdeg: 26_001_000 + (idx as i32) * 100,
                lon_microdeg: 56_001_000 + (idx as i32) * 100,
                heading: Some(((idx + 1) % 360) as u16),
                updated_at_ms: ts,
            })
            .collect(),
        removed: Vec::new(),
        timestamp_ms: ts,
    };
    let mut seq = 1u64;
    suite.measure_batched_us(
        "kytrix_replay_cache_shipping_apply_200_us",
        64,
        48,
        80.0,
        || {
            delta.base_seq = seq;
            seq += 1;
            delta.seq = seq;
            cache.apply_shipping(black_box(&delta)).unwrap();
        },
    );

    suite.finish();
}
