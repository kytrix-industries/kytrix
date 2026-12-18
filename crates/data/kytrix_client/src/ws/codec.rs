use std::collections::BTreeMap;

use ahash::AHashSet;
use data_core::{
    address::{EvmAddress, SolanaAddress},
    time::UnixMillis,
};
use kytrix_model::{
    domains::{
        BtcEtfRow, CalendarEvent, CalendarImportance, CryptocurrencyEtf, EthEtfRow,
        FearAndGreedIndex, FearAndGreedPoint, FinancialCalendar, FinancialIndexCategory,
        FinancialIndexDefinition, FinancialIndexTick, FinancialIndicesCatalog, HypeEtfRow,
        LocalizedLabel, MAX_X_SEARCH_PROFILES, MAX_X_SELECTIONS, NewsItem, NewsKind,
        PentagonPizzaIndex, ShippingArea, ShippingPosition, ShippingShip, ShippingUpdate,
        SolEtfRow, WalletChain, WalletSelection, WalletSelectionsPage, WalletTransfer, XMedia,
        XPost, XPostReference, XPostsBatch, XSelection, XSelectionStatus, XSelectionsPage,
        XTextSegment, XUserProfile, compare_wallet_selections,
    },
    error::{KytrixError, MutationUnknown},
    session::{EntitlementFeature, EntitlementValue, PlanCode, SessionEntitlements},
};
use kytrix_proto as proto;
use prost::Message as _;
use smol_str::SmolStr;
use url::Url;

use crate::ws::protocol::{RpcFailure, SubscriptionTopic};

pub const MAX_WALLET_SELECTIONS: usize = 5_000;
pub const MAX_X_POSTS: usize = 50;
pub const MAX_X_POST_PROFILES: usize = 150;
pub const MAX_X_TEXT_SEGMENTS: usize = 1_000;
pub const MAX_X_MEDIA_ITEMS: usize = 4;
pub const MAX_X_POST_DEPTH: usize = 2;
pub const MAX_X_MEDIA_URL_BYTES: usize = 2_048;
pub const MAX_X_MEDIA_DIMENSION: u32 = 16_384;
pub const MAX_X_MEDIA_PIXELS: u64 = 100_000_000;
pub const MAX_AUTH_NONCE_BYTES: usize = 200;
pub const MAX_EVENT_ID_BYTES: usize = 512;
pub const MAX_TOKEN_SYMBOL_BYTES: usize = 64;
pub const MAX_INDEX_CODE_BYTES: usize = 64;
pub const MAX_X_QUERY_BYTES: usize = 100;
pub const MAX_X_USERNAME_BYTES: usize = 15;
pub const MAX_X_USER_ID_BYTES: usize = 32;
pub const MAX_AMOUNT_STR_BYTES: usize = 128;

const ETH_MAX_UINT256_DECIMAL: &str =
    "115792089237316195423570985008687907853269984665640564039457584007913129639935";
const SOL_MAX_U64_DECIMAL: &str = "18446744073709551615";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodedAuthChallenge {
    pub nonce: SmolStr,
    pub expires_at: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecodedEvent {
    News(NewsItem),
    FinancialIndex(FinancialIndexTick),
    XPost(XPost),
    XUserProfile(XUserProfile),
    WalletTransfer(WalletTransfer),
    Shipping(ShippingUpdate),
}

pub enum DecodedServerMessage {
    Response {
        id: u32,
        payload: proto::response::Response,
    },
    Event(DecodedEvent),
    SessionState(SessionEntitlements),
    AuthChallenge(DecodedAuthChallenge),
}

pub(crate) fn protocol_err(reason: &'static str) -> KytrixError {
    KytrixError::Protocol {
        reason: SmolStr::new_static(reason),
    }
}

pub(crate) fn invalid_arg(reason: &'static str) -> KytrixError {
    KytrixError::InvalidArgument {
        reason: SmolStr::new_static(reason),
    }
}

pub fn decode_server_message(
    raw: &[u8],
    now_secs: i64,
) -> Result<DecodedServerMessage, KytrixError> {
    let envelope = proto::ServerMessage::decode(raw)
        .map_err(|_| protocol_err("malformed server protobuf frame"))?;
    let Some(message) = envelope.message else {
        return Err(protocol_err("empty server message"));
    };
    match message {
        proto::server_message::Message::Response(resp) => {
            if resp.id == 0 {
                return Err(protocol_err("response id must be non-zero"));
            }
            let Some(payload) = resp.response else {
                return Err(protocol_err("empty response payload"));
            };
            Ok(DecodedServerMessage::Response {
                id: resp.id,
                payload,
            })
        }
        proto::server_message::Message::Event(ev) => {
            decode_event(ev).map(DecodedServerMessage::Event)
        }
        proto::server_message::Message::SessionState(ss) => {
            decode_session_state(ss).map(DecodedServerMessage::SessionState)
        }
        proto::server_message::Message::AuthChallenge(ch) => {
            decode_auth_challenge(ch, now_secs).map(DecodedServerMessage::AuthChallenge)
        }
    }
}

pub(crate) fn decode_error_code(raw: i32) -> RpcFailure {
    match proto::ErrorCode::try_from(raw) {
        Ok(proto::ErrorCode::RateLimit) => RpcFailure::Rejected(KytrixError::RateLimited),
        Ok(proto::ErrorCode::EntitlementRequired) => {
            RpcFailure::Rejected(KytrixError::EntitlementRequired)
        }
        Ok(proto::ErrorCode::FinancialIndexTopicLimitExceeded) => {
            RpcFailure::Rejected(KytrixError::TopicLimitExceeded)
        }
        Ok(proto::ErrorCode::InvalidTopic) => RpcFailure::Rejected(invalid_arg("invalid topic")),
        Ok(proto::ErrorCode::AuthenticationUnavailable) => {
            RpcFailure::Rejected(KytrixError::Authentication)
        }
        Ok(proto::ErrorCode::InvalidRequest) => {
            RpcFailure::Rejected(protocol_err("invalid request"))
        }
        Ok(proto::ErrorCode::NotReady) => RpcFailure::Rejected(KytrixError::UpstreamUnavailable),
        Ok(proto::ErrorCode::InvalidArgument) => {
            RpcFailure::Rejected(invalid_arg("invalid argument"))
        }
        Ok(proto::ErrorCode::NotFound) => RpcFailure::Rejected(KytrixError::NotFound),
        Ok(proto::ErrorCode::QuotaExceeded) => RpcFailure::Rejected(KytrixError::QuotaExceeded),
        Ok(proto::ErrorCode::ProtectedAccount) => {
            RpcFailure::Rejected(KytrixError::ProtectedAccount)
        }
        Ok(proto::ErrorCode::UpstreamUnavailable) => {
            RpcFailure::Rejected(KytrixError::UpstreamUnavailable)
        }
        Ok(proto::ErrorCode::Timeout) => RpcFailure::Rejected(KytrixError::Timeout),
        Ok(proto::ErrorCode::MutationUnknown) => {
            RpcFailure::Unknown(MutationUnknown::ServerUnknown)
        }
        Ok(proto::ErrorCode::Protocol) => {
            RpcFailure::Rejected(protocol_err("server protocol error"))
        }
        Ok(proto::ErrorCode::Unspecified) | Err(_) => {
            RpcFailure::Rejected(protocol_err("unknown server error code"))
        }
    }
}

pub fn decode_auth_challenge(
    challenge: proto::AuthChallenge,
    now_secs: i64,
) -> Result<DecodedAuthChallenge, KytrixError> {
    if challenge.nonce.is_empty()
        || challenge.nonce.len() > MAX_AUTH_NONCE_BYTES
        || !challenge.nonce.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(protocol_err("invalid auth challenge nonce"));
    }
    if challenge.expires_at <= now_secs {
        return Err(protocol_err("auth challenge already expired"));
    }
    Ok(DecodedAuthChallenge {
        nonce: SmolStr::new(challenge.nonce),
        expires_at: challenge.expires_at,
    })
}

pub fn decode_session_state(
    state: proto::SessionState,
) -> Result<SessionEntitlements, KytrixError> {
    let plan = match proto::types::v1::EntitlementPlanCode::try_from(state.entitlement_plan_code) {
        Ok(proto::types::v1::EntitlementPlanCode::Free) => PlanCode::Free,
        Ok(proto::types::v1::EntitlementPlanCode::Plus) => PlanCode::Plus,
        Ok(proto::types::v1::EntitlementPlanCode::Pro) => PlanCode::Pro,
        Ok(proto::types::v1::EntitlementPlanCode::Unspecified) | Err(_) => {
            return Err(protocol_err("invalid entitlement plan code"));
        }
    };

    let mut values = BTreeMap::new();
    for (key, val) in state.entitlement_values {
        if key.is_empty() {
            return Err(protocol_err("empty entitlement feature key"));
        }
        let mapped = match val.value {
            Some(proto::types::v1::entitlement_feature_value::Value::Enabled(b)) => {
                EntitlementValue::Enabled(b)
            }
            Some(proto::types::v1::entitlement_feature_value::Value::Limit(n)) => {
                EntitlementValue::Limit(n)
            }
            None => return Err(protocol_err("missing entitlement feature value")),
        };
        values.insert(SmolStr::new(key), mapped);
    }

    let mut catalog = Vec::with_capacity(state.entitlement_features.len());
    for feat in state.entitlement_features {
        if feat.key.is_empty() {
            return Err(protocol_err("empty entitlement catalog key"));
        }
        match proto::types::v1::EntitlementFeatureValueType::try_from(feat.value_type) {
            Ok(
                proto::types::v1::EntitlementFeatureValueType::Bool
                | proto::types::v1::EntitlementFeatureValueType::Limit,
            ) => {}
            Ok(proto::types::v1::EntitlementFeatureValueType::Unspecified) | Err(_) => {
                return Err(protocol_err("invalid entitlement value type"));
            }
        }
        catalog.push(EntitlementFeature {
            key: SmolStr::new(feat.key),
            display_name_en: SmolStr::new(feat.display_name_en),
            display_name_zh: SmolStr::new(feat.display_name_zh),
            description: SmolStr::new(feat.description),
            unit: SmolStr::new(feat.unit),
            min_value: feat.min_value,
            max_value: feat.max_value,
            sort_order: feat.sort_order,
        });
    }

    let next_change_at = match state.next_change_at {
        Some(secs) => Some(
            UnixMillis::from_secs(secs)
                .ok_or_else(|| protocol_err("invalid session next_change_at"))?,
        ),
        None => None,
    };

    Ok(SessionEntitlements {
        revision: state.entitlement_revision,
        plan,
        values,
        catalog,
        next_change_at,
    })
}

pub fn decode_shipping_area(raw: i32) -> Result<ShippingArea, KytrixError> {
    match proto::types::v1::GlobalShippingChokepointArea::try_from(raw) {
        Ok(proto::types::v1::GlobalShippingChokepointArea::Hormuz) => Ok(ShippingArea::Hormuz),
        Ok(proto::types::v1::GlobalShippingChokepointArea::Unspecified) | Err(_) => {
            Err(protocol_err("invalid shipping chokepoint area"))
        }
    }
}

pub const fn encode_shipping_area(area: ShippingArea) -> i32 {
    match area {
        ShippingArea::Hormuz => proto::types::v1::GlobalShippingChokepointArea::Hormuz as i32,
    }
}

pub fn encode_topic(topic: &SubscriptionTopic) -> proto::Topic {
    let inner = match topic {
        SubscriptionTopic::News => proto::topic::Topic::News(proto::NewsTopic {}),
        SubscriptionTopic::FinancialIndex(code) => {
            proto::topic::Topic::FinancialIndex(proto::FinancialIndexTopic {
                code: code.to_string(),
            })
        }
        SubscriptionTopic::X => proto::topic::Topic::X(proto::XTopic {}),
        SubscriptionTopic::EthereumWallet => {
            proto::topic::Topic::EthereumWallet(proto::EthereumWalletTopic {})
        }
        SubscriptionTopic::GlobalShippingChokepoint(area) => {
            proto::topic::Topic::GlobalShippingChokepoint(proto::GlobalShippingChokepointTopic {
                area: encode_shipping_area(*area),
            })
        }
        SubscriptionTopic::SolanaWallet => {
            proto::topic::Topic::SolanaWallet(proto::SolanaWalletTopic {})
        }
    };
    proto::Topic { topic: Some(inner) }
}

pub fn decode_topic(topic: proto::Topic) -> Result<SubscriptionTopic, KytrixError> {
    let Some(inner) = topic.topic else {
        return Err(protocol_err("empty topic"));
    };
    match inner {
        proto::topic::Topic::News(_) => Ok(SubscriptionTopic::News),
        proto::topic::Topic::FinancialIndex(fi) => {
            validate_index_code(fi.code.as_str()).map(SubscriptionTopic::FinancialIndex)
        }
        proto::topic::Topic::X(_) => Ok(SubscriptionTopic::X),
        proto::topic::Topic::EthereumWallet(_) => Ok(SubscriptionTopic::EthereumWallet),
        proto::topic::Topic::GlobalShippingChokepoint(sh) => {
            decode_shipping_area(sh.area).map(SubscriptionTopic::GlobalShippingChokepoint)
        }
        proto::topic::Topic::SolanaWallet(_) => Ok(SubscriptionTopic::SolanaWallet),
    }
}

pub fn decode_event(event: proto::Event) -> Result<DecodedEvent, KytrixError> {
    let Some(inner) = event.event else {
        return Err(protocol_err("empty event"));
    };
    match inner {
        proto::event::Event::News(news) => decode_news(news).map(DecodedEvent::News),
        proto::event::Event::FinancialIndex(fi) => {
            decode_financial_index_tick(fi).map(DecodedEvent::FinancialIndex)
        }
        proto::event::Event::XPost(post) => decode_x_post(post, 0).map(DecodedEvent::XPost),
        proto::event::Event::XUserProfile(profile) => {
            decode_x_user_profile(profile).map(DecodedEvent::XUserProfile)
        }
        proto::event::Event::EthereumWalletEvent(ev) => {
            decode_eth_wallet_event(ev).map(DecodedEvent::WalletTransfer)
        }
        proto::event::Event::SolanaWalletEvent(ev) => {
            decode_sol_wallet_event(ev).map(DecodedEvent::WalletTransfer)
        }
        proto::event::Event::GlobalShippingChokepointEvent(ev) => {
            decode_shipping_event(ev).map(DecodedEvent::Shipping)
        }
    }
}

pub fn decode_news(news: proto::types::v1::News) -> Result<NewsItem, KytrixError> {
    let kind = match proto::types::v1::NewsKind::try_from(news.kind) {
        Ok(proto::types::v1::NewsKind::General) => NewsKind::General,
        Ok(proto::types::v1::NewsKind::Crypto) => NewsKind::Crypto,
        Ok(proto::types::v1::NewsKind::Political) => NewsKind::Political,
        Ok(proto::types::v1::NewsKind::Unspecified) | Err(_) => {
            return Err(protocol_err("invalid news kind"));
        }
    };
    if news.content.is_empty() {
        return Err(protocol_err("empty news content"));
    }
    let timestamp =
        UnixMillis::new(news.timestamp).ok_or_else(|| protocol_err("invalid news timestamp"))?;
    Ok(NewsItem {
        kind,
        title: news.title.map(SmolStr::new),
        content: SmolStr::new(news.content),
        timestamp,
    })
}

pub fn decode_financial_indices(
    resp: proto::GetFinancialIndicesResponse,
) -> Result<FinancialIndicesCatalog, KytrixError> {
    let indices = resp
        .indices
        .ok_or_else(|| protocol_err("missing financial indices payload"))?;

    let mut categories = Vec::with_capacity(indices.categories.len());
    for cat in indices.categories {
        if cat.code.is_empty() {
            return Err(protocol_err("empty financial index category code"));
        }
        let name = cat
            .name
            .ok_or_else(|| protocol_err("missing category localized name"))?;
        categories.push(FinancialIndexCategory {
            code: SmolStr::new(cat.code),
            name: LocalizedLabel {
                en: SmolStr::new(name.en),
                zh: SmolStr::new(name.zh),
            },
        });
    }

    let mut defs = Vec::with_capacity(indices.indices.len());
    for def in indices.indices {
        let code = validate_index_code(def.code.as_str())?;
        if def.category.is_empty() {
            return Err(protocol_err("empty financial index category"));
        }
        let request_code = validate_index_code(def.request_code.as_str())?;
        let name = def
            .name
            .ok_or_else(|| protocol_err("missing index localized name"))?;
        defs.push(FinancialIndexDefinition {
            code,
            category: SmolStr::new(def.category),
            name: LocalizedLabel {
                en: SmolStr::new(name.en),
                zh: SmolStr::new(name.zh),
            },
            request_code,
        });
    }

    Ok(FinancialIndicesCatalog {
        categories,
        indices: defs,
    })
}

pub fn decode_financial_index_tick(
    fi: proto::types::v1::FinancialIndex,
) -> Result<FinancialIndexTick, KytrixError> {
    let code = validate_index_code(fi.code.as_str())?;
    let timestamp = UnixMillis::new(fi.timestamp)
        .ok_or_else(|| protocol_err("invalid financial index timestamp"))?;
    Ok(FinancialIndexTick {
        code,
        last_cents: fi.last_price,
        open_cents: fi.open_price,
        high_cents: fi.high_price,
        low_cents: fi.low_price,
        close_cents: fi.close_price,
        is_trading: fi.is_trading,
        timestamp,
    })
}

pub fn decode_cryptocurrency_etf(
    resp: proto::GetCryptocurrencyEtfResponse,
) -> Result<CryptocurrencyEtf, KytrixError> {
    let etf = resp
        .cryptocurrency_etf
        .ok_or_else(|| protocol_err("missing cryptocurrency etf payload"))?;
    let timestamp =
        UnixMillis::new(etf.timestamp).ok_or_else(|| protocol_err("invalid etf timestamp"))?;

    let mut btc = BTreeMap::new();
    for (date, row) in etf.btc {
        if date.is_empty() {
            return Err(protocol_err("empty etf date key"));
        }
        btc.insert(
            SmolStr::new(date),
            BtcEtfRow {
                ibit: SmolStr::new(row.ibit),
                fbtc: SmolStr::new(row.fbtc),
                bitb: SmolStr::new(row.bitb),
                arkb: SmolStr::new(row.arkb),
                btco: SmolStr::new(row.btco),
                ezbc: SmolStr::new(row.ezbc),
                brrr: SmolStr::new(row.brrr),
                hodl: SmolStr::new(row.hodl),
                btcw: SmolStr::new(row.btcw),
                msbt: SmolStr::new(row.msbt),
                gbtc: SmolStr::new(row.gbtc),
                btc: SmolStr::new(row.btc),
            },
        );
    }

    let mut eth = BTreeMap::new();
    for (date, row) in etf.eth {
        if date.is_empty() {
            return Err(protocol_err("empty etf date key"));
        }
        eth.insert(
            SmolStr::new(date),
            EthEtfRow {
                etha: SmolStr::new(row.etha),
                ethb: SmolStr::new(row.ethb),
                feth: SmolStr::new(row.feth),
                ethw: SmolStr::new(row.ethw),
                teth: SmolStr::new(row.teth),
                ethv: SmolStr::new(row.ethv),
                qeth: SmolStr::new(row.qeth),
                ezet: SmolStr::new(row.ezet),
                ethe: SmolStr::new(row.ethe),
                eth: SmolStr::new(row.eth),
            },
        );
    }

    let mut sol = BTreeMap::new();
    for (date, row) in etf.sol {
        if date.is_empty() {
            return Err(protocol_err("empty etf date key"));
        }
        sol.insert(
            SmolStr::new(date),
            SolEtfRow {
                bsol: SmolStr::new(row.bsol),
                vsol: SmolStr::new(row.vsol),
                fsol: SmolStr::new(row.fsol),
                tsol: SmolStr::new(row.tsol),
                soez: SmolStr::new(row.soez),
                gsol: SmolStr::new(row.gsol),
            },
        );
    }

    let mut hype = BTreeMap::new();
    for (date, row) in etf.hype {
        if date.is_empty() {
            return Err(protocol_err("empty etf date key"));
        }
        hype.insert(
            SmolStr::new(date),
            HypeEtfRow {
                bhyp: SmolStr::new(row.bhyp),
                thyp: SmolStr::new(row.thyp),
                hypg: SmolStr::new(row.hypg),
            },
        );
    }

    Ok(CryptocurrencyEtf {
        btc,
        eth,
        sol,
        hype,
        timestamp,
    })
}

pub fn decode_financial_calendar(
    resp: proto::GetFinancialCalendarResponse,
) -> Result<FinancialCalendar, KytrixError> {
    let cal = resp
        .financial_calendar
        .ok_or_else(|| protocol_err("missing financial calendar payload"))?;
    let timestamp = UnixMillis::new(cal.timestamp)
        .ok_or_else(|| protocol_err("invalid financial calendar timestamp"))?;

    let mut events = Vec::with_capacity(cal.events.len());
    for ev in cal.events {
        if ev.year == 0
            || !(1..=12).contains(&ev.month)
            || !(1..=31).contains(&ev.day)
            || ev.country_code.is_empty()
            || ev.name.is_empty()
        {
            return Err(protocol_err("invalid financial calendar event"));
        }
        if let Some(secs) = ev.seconds_of_day
            && secs >= 86_400
        {
            return Err(protocol_err("invalid calendar seconds_of_day"));
        }
        let importance =
            match proto::types::v1::FinancialCalendarEventImportance::try_from(ev.importance) {
                Ok(proto::types::v1::FinancialCalendarEventImportance::Unspecified) => {
                    CalendarImportance::Unspecified
                }
                Ok(proto::types::v1::FinancialCalendarEventImportance::Low) => {
                    CalendarImportance::Low
                }
                Ok(proto::types::v1::FinancialCalendarEventImportance::Medium) => {
                    CalendarImportance::Medium
                }
                Ok(proto::types::v1::FinancialCalendarEventImportance::High) => {
                    CalendarImportance::High
                }
                Err(_) => return Err(protocol_err("invalid calendar importance")),
            };
        events.push(CalendarEvent {
            year: ev.year,
            month: ev.month,
            day: ev.day,
            seconds_of_day: ev.seconds_of_day,
            country_code: SmolStr::new(ev.country_code),
            name: SmolStr::new(ev.name),
            importance,
            reference: ev.reference.map(SmolStr::new),
        });
    }

    Ok(FinancialCalendar { events, timestamp })
}

pub fn decode_fear_and_greed(
    resp: proto::GetCoinMarketCapFearAndGreedIndexResponse,
) -> Result<FearAndGreedIndex, KytrixError> {
    let idx = resp
        .coin_market_cap_fear_and_greed_index
        .ok_or_else(|| protocol_err("missing fear and greed payload"))?;
    if idx.current > 100 {
        return Err(protocol_err("fear and greed score out of range"));
    }
    let timestamp = UnixMillis::new(idx.timestamp)
        .ok_or_else(|| protocol_err("invalid fear and greed timestamp"))?;

    Ok(FearAndGreedIndex {
        current: idx.current,
        yesterday: idx.yesterday.map(decode_fng_point).transpose()?,
        last_week: idx.last_week.map(decode_fng_point).transpose()?,
        last_month: idx.last_month.map(decode_fng_point).transpose()?,
        last_year: idx.last_year.map(decode_fng_point).transpose()?,
        yearly_high: idx.yearly_high.map(decode_fng_point).transpose()?,
        yearly_low: idx.yearly_low.map(decode_fng_point).transpose()?,
        timestamp,
    })
}

fn decode_fng_point(
    pt: proto::types::v1::CoinMarketCapFearAndGreedIndexPoint,
) -> Result<FearAndGreedPoint, KytrixError> {
    if pt.date.is_empty() || pt.score > 100 {
        return Err(protocol_err("invalid fear and greed point"));
    }
    Ok(FearAndGreedPoint {
        date: SmolStr::new(pt.date),
        score: pt.score,
    })
}

pub fn decode_pentagon_pizza(
    resp: proto::GetPentagonPizzaIndexResponse,
) -> Result<PentagonPizzaIndex, KytrixError> {
    let idx = resp
        .pentagon_pizza_index
        .ok_or_else(|| protocol_err("missing pentagon pizza payload"))?;
    let observed_at = UnixMillis::new(idx.observed_at)
        .ok_or_else(|| protocol_err("invalid pentagon pizza observed_at"))?;
    let timestamp = UnixMillis::new(idx.timestamp)
        .ok_or_else(|| protocol_err("invalid pentagon pizza timestamp"))?;
    Ok(PentagonPizzaIndex {
        defcon_level: idx.defcon_level,
        observed_at,
        timestamp,
    })
}

pub fn decode_shipping_event(
    ev: proto::types::v1::GlobalShippingChokepointEvent,
) -> Result<ShippingUpdate, KytrixError> {
    let area = decode_shipping_area(ev.area)?;
    let timestamp = UnixMillis::new(ev.timestamp)
        .ok_or_else(|| protocol_err("invalid shipping event timestamp"))?;

    let mut ships = Vec::with_capacity(ev.ships.len());
    for ship in ev.ships {
        if ship.mmsi == 0 {
            return Err(protocol_err("invalid shipping mmsi"));
        }
        let static_updated_at = UnixMillis::new(ship.static_updated_at)
            .ok_or_else(|| protocol_err("invalid shipping static_updated_at"))?;
        ships.push(ShippingShip {
            mmsi: ship.mmsi,
            imo: ship.imo,
            call_sign: SmolStr::new(ship.call_sign),
            name: SmolStr::new(ship.name),
            destination: SmolStr::new(ship.destination),
            ship_type: ship.ship_type,
            flag_mid: ship.flag_mid,
            draught: ship.draught,
            dim_to_bow: ship.dim_to_bow,
            dim_to_stern: ship.dim_to_stern,
            dim_to_port: ship.dim_to_port,
            dim_to_starboard: ship.dim_to_starboard,
            eta_month: ship.eta_month,
            eta_day: ship.eta_day,
            eta_hour: ship.eta_hour,
            eta_minute: ship.eta_minute,
            static_updated_at,
        });
    }

    let mut positions = Vec::with_capacity(ev.positions.len());
    for pos in ev.positions {
        if pos.mmsi == 0
            || !(-90_000_000..=90_000_000).contains(&pos.latitude)
            || !(-180_000_000..=180_000_000).contains(&pos.longitude)
        {
            return Err(protocol_err("invalid shipping position"));
        }
        let last_update = UnixMillis::new(pos.last_update)
            .ok_or_else(|| protocol_err("invalid shipping last_update"))?;
        positions.push(ShippingPosition {
            mmsi: pos.mmsi,
            latitude_microdeg: pos.latitude,
            longitude_microdeg: pos.longitude,
            sog: pos.sog,
            cog: pos.cog,
            heading: pos.heading,
            nav_status: pos.nav_status,
            last_update,
        });
    }

    if ev.removed.contains(&0) {
        return Err(protocol_err("invalid removed shipping mmsi"));
    }

    Ok(ShippingUpdate {
        area,
        epoch: ev.epoch,
        sequence: ev.sequence,
        base: ev.base,
        keyframe: ev.keyframe,
        ships,
        positions,
        removed: ev.removed,
        timestamp,
    })
}

pub fn decode_eth_wallet_selections(
    resp: proto::GetEthereumWalletSelectionsResponse,
) -> Result<WalletSelectionsPage, KytrixError> {
    if resp.selections.len() > MAX_WALLET_SELECTIONS {
        return Err(protocol_err("too many ethereum wallet selections"));
    }
    let mut selections = Vec::with_capacity(resp.selections.len());
    for sel in resp.selections {
        selections.push(decode_eth_selection_item(sel)?);
    }
    selections.sort_by(compare_wallet_selections);
    Ok(WalletSelectionsPage {
        selections,
        limit: resp.ethereum_wallet_monitor_address_limit as usize,
    })
}

pub fn decode_eth_wallet_selection(
    resp: proto::AddEthereumWalletSelectionResponse,
) -> Result<WalletSelection, KytrixError> {
    let sel = resp
        .selection
        .ok_or_else(|| protocol_err("missing added ethereum wallet selection"))?;
    decode_eth_selection_item(sel)
}

fn decode_eth_selection_item(
    sel: proto::types::v1::EthereumWalletSelection,
) -> Result<WalletSelection, KytrixError> {
    EvmAddress::parse(sel.address.as_str())
        .map_err(|_| protocol_err("non-canonical ethereum wallet address"))?;
    let created_at = UnixMillis::new(sel.created_at)
        .ok_or_else(|| protocol_err("invalid wallet selection timestamp"))?;
    Ok(WalletSelection {
        address: SmolStr::new(sel.address),
        created_at,
    })
}

pub fn decode_eth_wallet_event(
    ev: proto::types::v1::EthereumWalletEvent,
) -> Result<WalletTransfer, KytrixError> {
    if ev.event_id.is_empty()
        || ev.event_id.len() > MAX_EVENT_ID_BYTES
        || ev.token_symbol.is_empty()
        || ev.token_symbol.len() > MAX_TOKEN_SYMBOL_BYTES
    {
        return Err(protocol_err("invalid ethereum wallet event metadata"));
    }
    EvmAddress::parse(ev.from_address.as_str())
        .map_err(|_| protocol_err("invalid ethereum from_address"))?;
    EvmAddress::parse(ev.to_address.as_str())
        .map_err(|_| protocol_err("invalid ethereum to_address"))?;
    if !validate_decimal_uint_bound(ev.amount.as_str(), ETH_MAX_UINT256_DECIMAL) {
        return Err(protocol_err("invalid ethereum transfer amount"));
    }
    let timestamp = UnixMillis::from_secs(ev.timestamp)
        .ok_or_else(|| protocol_err("invalid ethereum transfer timestamp"))?;
    Ok(WalletTransfer {
        chain: WalletChain::Ethereum,
        event_id: SmolStr::new(ev.event_id),
        from_address: SmolStr::new(ev.from_address),
        to_address: SmolStr::new(ev.to_address),
        amount: SmolStr::new(ev.amount),
        token_symbol: SmolStr::new(ev.token_symbol),
        timestamp,
    })
}

pub fn decode_sol_wallet_selections(
    resp: proto::GetSolanaWalletSelectionsResponse,
) -> Result<WalletSelectionsPage, KytrixError> {
    if resp.selections.len() > MAX_WALLET_SELECTIONS {
        return Err(protocol_err("too many solana wallet selections"));
    }
    let mut selections = Vec::with_capacity(resp.selections.len());
    for sel in resp.selections {
        selections.push(decode_sol_selection_item(sel)?);
    }
    selections.sort_by(compare_wallet_selections);
    Ok(WalletSelectionsPage {
        selections,
        limit: resp.solana_wallet_monitor_address_limit as usize,
    })
}

pub fn decode_sol_wallet_selection(
    resp: proto::AddSolanaWalletSelectionResponse,
) -> Result<WalletSelection, KytrixError> {
    let sel = resp
        .selection
        .ok_or_else(|| protocol_err("missing added solana wallet selection"))?;
    decode_sol_selection_item(sel)
}

fn decode_sol_selection_item(
    sel: proto::types::v1::SolanaWalletSelection,
) -> Result<WalletSelection, KytrixError> {
    if !is_canonical_solana_address(sel.address.as_str()) {
        return Err(protocol_err("non-canonical solana wallet address"));
    }
    let created_at = UnixMillis::new(sel.created_at)
        .ok_or_else(|| protocol_err("invalid wallet selection timestamp"))?;
    Ok(WalletSelection {
        address: SmolStr::new(sel.address),
        created_at,
    })
}

pub fn decode_sol_wallet_event(
    ev: proto::types::v1::SolanaWalletEvent,
) -> Result<WalletTransfer, KytrixError> {
    if ev.event_id.is_empty()
        || ev.event_id.len() > MAX_EVENT_ID_BYTES
        || ev.token_symbol.is_empty()
        || ev.token_symbol.len() > MAX_TOKEN_SYMBOL_BYTES
    {
        return Err(protocol_err("invalid solana wallet event metadata"));
    }
    if !is_canonical_solana_address(ev.from_address.as_str())
        || !is_canonical_solana_address(ev.to_address.as_str())
    {
        return Err(protocol_err("invalid solana transfer address"));
    }
    if !validate_decimal_uint_bound(ev.amount.as_str(), SOL_MAX_U64_DECIMAL) {
        return Err(protocol_err("invalid solana transfer amount"));
    }
    let timestamp = UnixMillis::from_secs(ev.timestamp)
        .ok_or_else(|| protocol_err("invalid solana transfer timestamp"))?;
    Ok(WalletTransfer {
        chain: WalletChain::Solana,
        event_id: SmolStr::new(ev.event_id),
        from_address: SmolStr::new(ev.from_address),
        to_address: SmolStr::new(ev.to_address),
        amount: SmolStr::new(ev.amount),
        token_symbol: SmolStr::new(ev.token_symbol),
        timestamp,
    })
}

pub fn decode_x_search_users(
    resp: proto::SearchXUserResponse,
) -> Result<Vec<XUserProfile>, KytrixError> {
    if resp.profiles.len() > MAX_X_SEARCH_PROFILES {
        return Err(protocol_err("too many x search profiles"));
    }
    let mut profiles = Vec::with_capacity(resp.profiles.len());
    for profile in resp.profiles {
        profiles.push(decode_x_user_profile(profile)?);
    }
    Ok(profiles)
}

pub fn decode_x_selections(
    resp: proto::GetXUserSelectionsResponse,
) -> Result<XSelectionsPage, KytrixError> {
    if resp.selections.len() > MAX_X_SELECTIONS {
        return Err(protocol_err("too many x selections"));
    }
    let mut selections = Vec::with_capacity(resp.selections.len());
    for sel in resp.selections {
        selections.push(decode_x_selection_item(sel)?);
    }
    Ok(XSelectionsPage {
        selections,
        limit: resp.x_account_limit as usize,
    })
}

pub fn decode_x_selection(
    resp: proto::AddXUserSelectionResponse,
) -> Result<XSelection, KytrixError> {
    let sel = resp
        .selection
        .ok_or_else(|| protocol_err("missing added x selection"))?;
    decode_x_selection_item(sel)
}

fn decode_x_selection_item(
    sel: proto::types::v1::XUserSelection,
) -> Result<XSelection, KytrixError> {
    let x_user_id = validate_x_user_id(sel.x_user_id.as_str())
        .map_err(|_| protocol_err("invalid x selection user_id"))?;
    let status = match proto::types::v1::XUserSelectionStatus::try_from(sel.selection_status) {
        Ok(proto::types::v1::XUserSelectionStatus::Pending) => XSelectionStatus::Pending,
        Ok(proto::types::v1::XUserSelectionStatus::Active) => XSelectionStatus::Active,
        Ok(proto::types::v1::XUserSelectionStatus::Paused) => XSelectionStatus::Paused,
        Ok(proto::types::v1::XUserSelectionStatus::Unspecified) | Err(_) => {
            return Err(protocol_err("invalid x selection status"));
        }
    };
    let created_at = UnixMillis::new(sel.created_at)
        .ok_or_else(|| protocol_err("invalid x selection created_at"))?;
    let updated_at = UnixMillis::new(sel.updated_at)
        .ok_or_else(|| protocol_err("invalid x selection updated_at"))?;
    let profile = sel.profile.map(decode_x_user_profile).transpose()?;

    match (status, &profile) {
        (XSelectionStatus::Active, Some(p)) if p.x_user_id == x_user_id => {}
        (XSelectionStatus::Pending | XSelectionStatus::Paused, None) => {}
        _ => return Err(protocol_err("inconsistent x selection status and profile")),
    }

    Ok(XSelection {
        x_user_id,
        status,
        created_at,
        updated_at,
        profile,
    })
}

pub fn decode_x_user_profile(
    profile: proto::types::v1::XUserProfile,
) -> Result<XUserProfile, KytrixError> {
    let x_user_id = validate_x_user_id(profile.x_user_id.as_str())
        .map_err(|_| protocol_err("invalid x profile user_id"))?;
    let username = validate_x_username(profile.username.as_str())
        .map_err(|_| protocol_err("invalid x profile username"))?;
    if !profile.avatar_url.is_empty() && !validate_https_url(profile.avatar_url.as_str()) {
        return Err(protocol_err("invalid x profile avatar_url"));
    }
    Ok(XUserProfile {
        x_user_id,
        username,
        display_name: SmolStr::new(profile.display_name),
        avatar_url: SmolStr::new(profile.avatar_url),
        verified: profile.verified,
        revision: profile.revision,
        description: SmolStr::new(profile.description),
        followers_count: profile.followers_count,
        following_count: profile.following_count,
        protected: profile.protected,
    })
}

pub fn decode_x_posts(resp: proto::GetXPostsResponse) -> Result<XPostsBatch, KytrixError> {
    let batch = resp
        .posts
        .ok_or_else(|| protocol_err("missing x posts payload"))?;
    if batch.posts.len() > MAX_X_POSTS || batch.profiles.len() > MAX_X_POST_PROFILES {
        return Err(protocol_err("x posts batch exceeds limit"));
    }

    let mut posts = Vec::with_capacity(batch.posts.len());
    let mut author_ids = AHashSet::with_capacity(batch.posts.len());
    for raw_post in batch.posts {
        let post = decode_x_post(raw_post, 0)?;
        collect_post_authors(&post, &mut author_ids);
        posts.push(post);
    }

    let mut profiles = Vec::with_capacity(batch.profiles.len());
    let mut profile_ids = AHashSet::with_capacity(batch.profiles.len());
    for raw_profile in batch.profiles {
        let profile = decode_x_user_profile(raw_profile)?;
        if !profile_ids.insert(profile.x_user_id.clone()) {
            return Err(protocol_err("duplicate x profile in posts batch"));
        }
        profiles.push(profile);
    }

    if profile_ids != author_ids {
        return Err(protocol_err("x posts profiles do not match post authors"));
    }

    Ok(XPostsBatch { posts, profiles })
}

fn collect_post_authors(post: &XPost, out: &mut AHashSet<SmolStr>) {
    out.insert(post.x_user_id.clone());
    if let Some(reference) = &post.reference {
        match reference {
            XPostReference::Repost(inner) | XPostReference::Quote(inner) => {
                collect_post_authors(inner, out);
            }
        }
    }
}

pub fn decode_x_post(post: proto::types::v1::XPost, depth: usize) -> Result<XPost, KytrixError> {
    if depth > MAX_X_POST_DEPTH {
        return Err(protocol_err("x post reference depth exceeded"));
    }
    if post.post_id.is_empty() || post.post_id.len() > 64 {
        return Err(protocol_err("invalid x post_id"));
    }
    let x_user_id = validate_x_user_id(post.x_user_id.as_str())
        .map_err(|_| protocol_err("invalid x post user_id"))?;
    let timestamp = UnixMillis::from_secs(post.timestamp)
        .ok_or_else(|| protocol_err("invalid x post timestamp"))?;

    if post.text_segments.len() > MAX_X_TEXT_SEGMENTS {
        return Err(protocol_err("too many x text segments"));
    }
    let mut text_segments = Vec::with_capacity(post.text_segments.len());
    for seg in post.text_segments {
        if let Some(url) = &seg.url
            && !validate_http_or_https_url(url.as_str())
        {
            return Err(protocol_err("invalid x text segment url"));
        }
        text_segments.push(XTextSegment {
            text: SmolStr::new(seg.text),
            url: seg.url.map(SmolStr::new),
        });
    }

    if post.media.len() > MAX_X_MEDIA_ITEMS {
        return Err(protocol_err("too many x media items"));
    }
    let mut media = Vec::with_capacity(post.media.len());
    for item in post.media {
        media.push(decode_x_media(item)?);
    }

    let reference = match post.reference {
        Some(proto::types::v1::x_post::Reference::Repost(inner)) => Some(XPostReference::Repost(
            Box::new(decode_x_post(*inner, depth + 1)?),
        )),
        Some(proto::types::v1::x_post::Reference::Quote(inner)) => Some(XPostReference::Quote(
            Box::new(decode_x_post(*inner, depth + 1)?),
        )),
        None => None,
    };

    Ok(XPost {
        post_id: SmolStr::new(post.post_id),
        timestamp,
        x_user_id,
        text_segments,
        media,
        reference,
    })
}

fn decode_x_media(media: proto::types::v1::XPostMedia) -> Result<XMedia, KytrixError> {
    let Some(content) = media.content else {
        return Err(protocol_err("empty x media content"));
    };
    match content {
        proto::types::v1::x_post_media::Content::Image(img) => {
            if !validate_https_url(img.image_url.as_str())
                || !validate_media_dims(img.width, img.height)
            {
                return Err(protocol_err("invalid x image media"));
            }
            Ok(XMedia::Image {
                image_url: SmolStr::new(img.image_url),
                width: img.width,
                height: img.height,
            })
        }
        proto::types::v1::x_post_media::Content::Video(vid) => {
            if !validate_https_url(vid.playback_url.as_str())
                || !validate_https_url(vid.thumbnail_url.as_str())
                || !validate_media_dims(vid.width, vid.height)
            {
                return Err(protocol_err("invalid x video media"));
            }
            Ok(XMedia::Video {
                playback_url: SmolStr::new(vid.playback_url),
                thumbnail_url: SmolStr::new(vid.thumbnail_url),
                width: vid.width,
                height: vid.height,
            })
        }
        proto::types::v1::x_post_media::Content::Gif(gif) => {
            if !validate_https_url(gif.animation_url.as_str())
                || !validate_https_url(gif.image_url.as_str())
                || !validate_media_dims(gif.width, gif.height)
            {
                return Err(protocol_err("invalid x gif media"));
            }
            Ok(XMedia::Gif {
                animation_url: SmolStr::new(gif.animation_url),
                image_url: SmolStr::new(gif.image_url),
                width: gif.width,
                height: gif.height,
            })
        }
    }
}

pub fn validate_index_code(raw: &str) -> Result<SmolStr, KytrixError> {
    if raw.is_empty()
        || raw.len() > MAX_INDEX_CODE_BYTES
        || !raw.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(invalid_arg("invalid financial index code"));
    }
    Ok(SmolStr::new(raw))
}

pub fn validate_x_search_query(raw: &str) -> Result<SmolStr, KytrixError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_X_QUERY_BYTES {
        return Err(invalid_arg("invalid x search query"));
    }
    Ok(SmolStr::new(trimmed))
}

pub fn validate_x_username(raw: &str) -> Result<SmolStr, KytrixError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_X_USERNAME_BYTES
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(invalid_arg("invalid x username"));
    }
    Ok(SmolStr::new(trimmed))
}

pub fn validate_x_user_id(raw: &str) -> Result<SmolStr, KytrixError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_X_USER_ID_BYTES
        || !trimmed.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid_arg("invalid x user id"));
    }
    Ok(SmolStr::new(trimmed))
}

pub fn normalize_wallet_address(chain: WalletChain, raw: &str) -> Result<SmolStr, KytrixError> {
    match chain {
        WalletChain::Ethereum => EvmAddress::parse_case_insensitive(raw)
            .map(|addr| addr.to_hex())
            .map_err(|_| invalid_arg("invalid ethereum address")),
        WalletChain::Solana => {
            let trimmed = raw.trim();
            if !is_canonical_solana_address(trimmed) {
                return Err(invalid_arg("invalid solana address"));
            }
            Ok(SmolStr::new(trimmed))
        }
    }
}

pub fn is_canonical_solana_address(raw: &str) -> bool {
    SolanaAddress::parse(raw)
        .ok()
        .is_some_and(|addr| addr.to_base58().as_str() == raw)
}

pub fn validate_decimal_uint_bound(raw: &str, max_int: &str) -> bool {
    if raw.is_empty() || raw.len() > MAX_AMOUNT_STR_BYTES {
        return false;
    }
    let (int_part, frac_part) = match raw.split_once('.') {
        Some((int_p, frac_p)) => (int_p, Some(frac_p)),
        None => (raw, None),
    };
    if int_part.is_empty()
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || (int_part.len() > 1 && int_part.starts_with('0'))
    {
        return false;
    }
    if let Some(frac) = frac_part
        && (frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    if int_part.len() > max_int.len() {
        return false;
    }
    if int_part.len() == max_int.len() {
        match int_part.cmp(max_int) {
            std::cmp::Ordering::Greater => return false,
            std::cmp::Ordering::Equal => {
                if let Some(frac) = frac_part
                    && frac.bytes().any(|b| b != b'0')
                {
                    return false;
                }
            }
            std::cmp::Ordering::Less => {}
        }
    }
    true
}

pub fn validate_media_dims(width: u32, height: u32) -> bool {
    if width == 0 && height == 0 {
        return true;
    }
    (1..=MAX_X_MEDIA_DIMENSION).contains(&width)
        && (1..=MAX_X_MEDIA_DIMENSION).contains(&height)
        && u64::from(width) * u64::from(height) <= MAX_X_MEDIA_PIXELS
}

pub fn validate_https_url(raw: &str) -> bool {
    if raw.len() > MAX_X_MEDIA_URL_BYTES {
        return false;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}

fn validate_http_or_https_url(raw: &str) -> bool {
    if raw.len() > MAX_X_MEDIA_URL_BYTES {
        return false;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}
