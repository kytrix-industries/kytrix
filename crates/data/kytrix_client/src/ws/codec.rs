use data_core::{
    address::{EvmAddress, SolanaAddress},
    time::UnixMillis,
};
use kytrix_model::{
    domains::{
        CalendarDate, CalendarEvent, CalendarImportance, CryptoEtfSnapshot,
        EconomicCalendarSnapshot, EtfAsset, EtfAssetTable, EtfFlowRow, FearAndGreedPoint,
        FearAndGreedSnapshot, LocalizedLabel, MarketIndexCategory, MarketIndexDefinition,
        MarketIndexQuote, MarketIndicesCatalog, NewsEvent, NewsItem, NewsKind, NewsSource,
        PentagonPizzaIndexSnapshot, ShippingArea, ShippingPosition, ShippingShip, ShippingUpdate,
        WalletChain, WalletSelection, WalletTransfer, XFeedEvent, XMedia, XPost, XPostContent,
        XPostReference, XPostsBatch, XRepostedPost, XSelection, XSelectionStatus, XTextSegment,
        XUserProfile, compare_wallet_selections,
    },
    error::{KytrixError, MutationUnknown},
    session::{
        AccountIdentity, LinkedIdentity, OAuthProvider, PlanCode, PlanFeatures, SessionEntitlements,
    },
};
use smol_str::SmolStr;
use url::Url;

use crate::{
    auth::service::is_valid_lowercase_uuid,
    wire::{
        codec::decode_server_frame_with,
        schema::{
            self as wire, MAX_NONCE_LEN, MAX_TOPIC_CODE_LEN, MAX_X_POSTS_LIMIT,
            MAX_X_SEARCH_QUERY_LEN, WireError,
        },
    },
    ws::protocol::{RpcFailure, SubscriptionTopic},
};

pub const MAX_X_MEDIA_URL_BYTES: usize = 2_048;
pub const MAX_X_MEDIA_DIMENSION: u32 = 16_384;
pub const MAX_X_MEDIA_PIXELS: u64 = 100_000_000;
pub const MAX_AMOUNT_STR_BYTES: usize = 128;

const ETH_MAX_UINT256_DECIMAL: &str =
    "115792089237316195423570985008687907853269984665640564039457584007913129639935";
const SOL_MAX_U64_DECIMAL: &str = "18446744073709551615";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodedAuthChallenge {
    pub nonce: SmolStr,
    pub expires_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DecodedPushEvent {
    News(NewsEvent),
    MarketIndicesCatalog(MarketIndicesCatalog),
    MarketIndexQuote(MarketIndexQuote),
    CryptoEtf(CryptoEtfSnapshot),
    EconomicCalendar(EconomicCalendarSnapshot),
    FearAndGreed(FearAndGreedSnapshot),
    PentagonPizzaIndex(PentagonPizzaIndexSnapshot),
    ShippingChokepoints(ShippingUpdate),
    WalletTransfer(WalletTransfer),
    XFeed(XFeedEvent),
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

pub fn decode_server_frame(
    raw: &[u8],
    buf: &mut bitcode::Buffer,
) -> Result<wire::ServerFrame, KytrixError> {
    decode_server_frame_with(raw, buf).map_err(map_wire_error)
}

fn map_wire_error(err: WireError) -> KytrixError {
    match err {
        WireError::FrameTooLarge { .. } => protocol_err("server frame exceeds max size"),
        WireError::DecodeFailed => protocol_err("malformed server wire frame"),
        WireError::InvalidField(field) => {
            let reason = format!("invalid server wire field: {field}");
            KytrixError::Protocol {
                reason: SmolStr::new(reason),
            }
        }
        WireError::LimitExceeded(field) => {
            let reason = format!("server wire limit exceeded: {field}");
            KytrixError::Protocol {
                reason: SmolStr::new(reason),
            }
        }
    }
}

pub(crate) fn decode_error_code(code: wire::ErrorCode) -> RpcFailure {
    match code {
        wire::ErrorCode::Unauthorized => RpcFailure::Rejected(KytrixError::Authentication),
        wire::ErrorCode::InvalidInput => RpcFailure::Rejected(invalid_arg("invalid input")),
        wire::ErrorCode::FeatureNotEntitled => {
            RpcFailure::Rejected(KytrixError::EntitlementRequired)
        }
        wire::ErrorCode::QuotaExceeded => RpcFailure::Rejected(KytrixError::QuotaExceeded),
        wire::ErrorCode::NotFound => RpcFailure::Rejected(KytrixError::NotFound),
        wire::ErrorCode::Conflict => RpcFailure::Rejected(invalid_arg("conflict")),
        wire::ErrorCode::RateLimited => RpcFailure::Rejected(KytrixError::RateLimited),
        wire::ErrorCode::UpstreamUnavailable => {
            RpcFailure::Rejected(KytrixError::UpstreamUnavailable)
        }
        wire::ErrorCode::Timeout => RpcFailure::Rejected(KytrixError::Timeout),
        wire::ErrorCode::Internal => RpcFailure::Unknown(MutationUnknown::ServerUnknown),
    }
}

pub(crate) fn decode_topic_error(code: wire::ErrorCode) -> KytrixError {
    match decode_error_code(code) {
        RpcFailure::Rejected(err) => err,
        RpcFailure::Unknown(_) => protocol_err("internal server topic error"),
    }
}

pub fn decode_auth_challenge(
    nonce: String,
    expires_at_ms: i64,
    now_secs: i64,
) -> Result<DecodedAuthChallenge, KytrixError> {
    if nonce.is_empty()
        || nonce.len() > MAX_NONCE_LEN
        || !nonce.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(protocol_err("invalid auth challenge nonce"));
    }
    let now_ms = now_secs.saturating_mul(1_000);
    if expires_at_ms <= now_ms {
        return Err(protocol_err("auth challenge already expired"));
    }
    Ok(DecodedAuthChallenge {
        nonce: SmolStr::new(nonce),
        expires_at_ms,
    })
}

pub fn decode_session_state(
    state: wire::SessionState,
) -> Result<(AccountIdentity, SessionEntitlements), KytrixError> {
    if !is_valid_lowercase_uuid(&state.identity.user_id) {
        return Err(protocol_err("invalid session user_id"));
    }
    let display_name = state.identity.display_name.trim();
    if display_name.is_empty() || display_name.chars().any(char::is_control) {
        return Err(protocol_err("invalid session display_name"));
    }

    let plan = decode_plan_code(state.identity.plan);

    let mut identities = Vec::with_capacity(state.identity.identities.len());
    for linked in state.identity.identities {
        if let Some(handle) = &linked.display_handle
            && handle.chars().any(char::is_control)
        {
            return Err(protocol_err("invalid session linked handle"));
        }
        identities.push(LinkedIdentity {
            provider: decode_oauth_provider(linked.provider),
            display_handle: linked.display_handle.map(SmolStr::new),
        });
    }

    let next_change_at = match state.next_change_at_ms {
        Some(ms) => Some(decode_timestamp(ms)?),
        None => None,
    };

    let identity = AccountIdentity {
        user_id: SmolStr::new(state.identity.user_id),
        display_name: SmolStr::new(display_name),
        plan,
        identities,
    };
    let entitlements = SessionEntitlements {
        revision: state.revision,
        plan,
        features: PlanFeatures {
            news: state.features.news,
            crypto_etf: state.features.crypto_etf,
            economic_calendar: state.features.economic_calendar,
            fear_and_greed: state.features.fear_and_greed,
            pentagon_pizza_index: state.features.pentagon_pizza_index,
            shipping_chokepoints: state.features.shipping_chokepoints,
            market_indices: state.features.market_indices,
            ethereum_wallet: state.features.ethereum_wallet,
            solana_wallet: state.features.solana_wallet,
            x_feed: state.features.x_feed,
        },
        next_change_at,
    };
    Ok((identity, entitlements))
}

fn decode_plan_code(plan: wire::PlanCode) -> PlanCode {
    match plan {
        wire::PlanCode::Free => PlanCode::Free,
        wire::PlanCode::Plus => PlanCode::Plus,
        wire::PlanCode::Pro => PlanCode::Pro,
    }
}

fn decode_oauth_provider(provider: wire::OAuthProvider) -> OAuthProvider {
    match provider {
        wire::OAuthProvider::Google => OAuthProvider::Google,
        wire::OAuthProvider::GitHub => OAuthProvider::GitHub,
        wire::OAuthProvider::Microsoft => OAuthProvider::Microsoft,
        wire::OAuthProvider::Telegram => OAuthProvider::Telegram,
        wire::OAuthProvider::Discord => OAuthProvider::Discord,
        wire::OAuthProvider::X => OAuthProvider::X,
    }
}

pub(crate) fn encode_topic(topic: &SubscriptionTopic) -> wire::Topic {
    match topic {
        SubscriptionTopic::News => wire::Topic::News,
        SubscriptionTopic::MarketIndicesCatalog => wire::Topic::MarketIndicesCatalog,
        SubscriptionTopic::MarketIndex(code) => wire::Topic::MarketIndex(code.to_string()),
        SubscriptionTopic::CryptoEtf => wire::Topic::CryptoEtf,
        SubscriptionTopic::EconomicCalendar => wire::Topic::EconomicCalendar,
        SubscriptionTopic::FearAndGreed => wire::Topic::FearAndGreed,
        SubscriptionTopic::PentagonPizzaIndex => wire::Topic::PentagonPizzaIndex,
        SubscriptionTopic::ShippingChokepoints(area) => {
            wire::Topic::ShippingChokepoints(encode_shipping_area(*area))
        }
        SubscriptionTopic::EthereumWallet => wire::Topic::EthereumWallet,
        SubscriptionTopic::SolanaWallet => wire::Topic::SolanaWallet,
        SubscriptionTopic::XFeed => wire::Topic::XFeed,
    }
}

pub(crate) fn decode_topic(topic: wire::Topic) -> Result<SubscriptionTopic, KytrixError> {
    match topic {
        wire::Topic::News => Ok(SubscriptionTopic::News),
        wire::Topic::MarketIndicesCatalog => Ok(SubscriptionTopic::MarketIndicesCatalog),
        wire::Topic::MarketIndex(code) => {
            let valid =
                validate_index_code(&code).map_err(|_| protocol_err("invalid index topic"))?;
            Ok(SubscriptionTopic::MarketIndex(valid))
        }
        wire::Topic::CryptoEtf => Ok(SubscriptionTopic::CryptoEtf),
        wire::Topic::EconomicCalendar => Ok(SubscriptionTopic::EconomicCalendar),
        wire::Topic::FearAndGreed => Ok(SubscriptionTopic::FearAndGreed),
        wire::Topic::PentagonPizzaIndex => Ok(SubscriptionTopic::PentagonPizzaIndex),
        wire::Topic::ShippingChokepoints(area) => Ok(SubscriptionTopic::ShippingChokepoints(
            decode_shipping_area(area),
        )),
        wire::Topic::EthereumWallet => Ok(SubscriptionTopic::EthereumWallet),
        wire::Topic::SolanaWallet => Ok(SubscriptionTopic::SolanaWallet),
        wire::Topic::XFeed => Ok(SubscriptionTopic::XFeed),
    }
}

pub fn decode_push_event(event: wire::PushEvent) -> Result<DecodedPushEvent, KytrixError> {
    match event {
        wire::PushEvent::News(ev) => decode_news_event(ev).map(DecodedPushEvent::News),
        wire::PushEvent::MarketIndicesCatalog(cat) => {
            decode_market_indices_catalog(cat).map(DecodedPushEvent::MarketIndicesCatalog)
        }
        wire::PushEvent::MarketIndexQuote(q) => {
            decode_market_index_quote(q).map(DecodedPushEvent::MarketIndexQuote)
        }
        wire::PushEvent::CryptoEtf(etf) => decode_crypto_etf(etf).map(DecodedPushEvent::CryptoEtf),
        wire::PushEvent::EconomicCalendar(cal) => {
            decode_economic_calendar(cal).map(DecodedPushEvent::EconomicCalendar)
        }
        wire::PushEvent::FearAndGreed(fg) => {
            decode_fear_and_greed(fg).map(DecodedPushEvent::FearAndGreed)
        }
        wire::PushEvent::PentagonPizzaIndex(pizza) => {
            decode_pentagon_pizza_index(pizza).map(DecodedPushEvent::PentagonPizzaIndex)
        }
        wire::PushEvent::ShippingChokepoints(ship) => {
            decode_shipping_update(ship).map(DecodedPushEvent::ShippingChokepoints)
        }
        wire::PushEvent::WalletTransfer(wt) => {
            decode_wallet_transfer(wt).map(DecodedPushEvent::WalletTransfer)
        }
        wire::PushEvent::XFeed(x) => decode_x_feed_event(x).map(DecodedPushEvent::XFeed),
    }
}

fn decode_timestamp(ms: i64) -> Result<UnixMillis, KytrixError> {
    UnixMillis::new(ms).ok_or_else(|| protocol_err("negative timestamp_ms"))
}

fn decode_calendar_date(date: wire::CalendarDate) -> CalendarDate {
    CalendarDate {
        year: date.year,
        month: date.month,
        day: date.day,
    }
}

fn decode_localized_label(label: wire::LocalizedLabel) -> LocalizedLabel {
    LocalizedLabel {
        en: SmolStr::new(label.en),
        zh: SmolStr::new(label.zh),
    }
}

pub fn decode_news_event(event: wire::NewsEvent) -> Result<NewsEvent, KytrixError> {
    match event {
        wire::NewsEvent::Snapshot(items) => {
            let mut decoded = Vec::with_capacity(items.len());
            for item in items {
                decoded.push(decode_news_item(item)?);
            }
            Ok(NewsEvent::Snapshot(decoded))
        }
        wire::NewsEvent::Item(item) => decode_news_item(item).map(NewsEvent::Item),
    }
}

pub fn decode_news_item(item: wire::NewsItem) -> Result<NewsItem, KytrixError> {
    if let Some(url) = &item.url
        && !validate_http_or_https_url(url)
    {
        return Err(protocol_err("invalid news item url"));
    }
    Ok(NewsItem {
        id: SmolStr::new(item.id),
        kind: match item.kind {
            wire::NewsKind::General => NewsKind::General,
            wire::NewsKind::Crypto => NewsKind::Crypto,
            wire::NewsKind::Political => NewsKind::Political,
        },
        source: match item.source {
            wire::NewsSource::Telegram => NewsSource::Telegram,
            wire::NewsSource::FinancialJuice => NewsSource::FinancialJuice,
        },
        channel: item.channel.map(SmolStr::new),
        title: item.title.map(SmolStr::new),
        content: SmolStr::new(item.content),
        url: item.url.map(SmolStr::new),
        published_at_ms: decode_timestamp(item.published_at_ms)?,
    })
}

pub fn decode_market_indices_catalog(
    catalog: wire::MarketIndicesCatalog,
) -> Result<MarketIndicesCatalog, KytrixError> {
    let mut categories = Vec::with_capacity(catalog.categories.len());
    for cat in catalog.categories {
        categories.push(MarketIndexCategory {
            code: SmolStr::new(cat.code),
            name: decode_localized_label(cat.name),
        });
    }
    let mut indices = Vec::with_capacity(catalog.indices.len());
    for def in catalog.indices {
        let code =
            validate_index_code(&def.code).map_err(|_| protocol_err("invalid catalog code"))?;
        indices.push(MarketIndexDefinition {
            code,
            category: SmolStr::new(def.category),
            name: decode_localized_label(def.name),
        });
    }
    Ok(MarketIndicesCatalog {
        revision: catalog.revision,
        categories,
        indices,
    })
}

pub fn decode_market_index_quote(
    quote: wire::MarketIndexQuote,
) -> Result<MarketIndexQuote, KytrixError> {
    let code = validate_index_code(&quote.code).map_err(|_| protocol_err("invalid quote code"))?;
    if !quote.last_price.is_finite()
        || !quote.open_price.is_finite()
        || !quote.high_price.is_finite()
        || !quote.low_price.is_finite()
        || !quote.prev_close_price.is_finite()
        || !quote.change_pct.is_finite()
    {
        return Err(protocol_err("non-finite market index quote"));
    }
    Ok(MarketIndexQuote {
        code,
        last_price: quote.last_price,
        open_price: quote.open_price,
        high_price: quote.high_price,
        low_price: quote.low_price,
        prev_close_price: quote.prev_close_price,
        change_pct: quote.change_pct,
        is_trading: quote.is_trading,
        timestamp_ms: decode_timestamp(quote.timestamp_ms)?,
    })
}

pub fn decode_crypto_etf(
    snapshot: wire::CryptoEtfSnapshot,
) -> Result<CryptoEtfSnapshot, KytrixError> {
    let mut assets = Vec::with_capacity(snapshot.assets.len());
    for table in snapshot.assets {
        let asset = match table.asset {
            wire::EtfAsset::Btc => EtfAsset::Btc,
            wire::EtfAsset::Eth => EtfAsset::Eth,
            wire::EtfAsset::Sol => EtfAsset::Sol,
            wire::EtfAsset::Hype => EtfAsset::Hype,
        };
        let tickers: Vec<SmolStr> = table.tickers.into_iter().map(SmolStr::new).collect();
        let mut rows = Vec::with_capacity(table.rows.len());
        for row in table.rows {
            if row.values.len() != tickers.len() {
                return Err(protocol_err("crypto etf row width mismatch"));
            }
            if row.values.iter().any(|v| v.is_some_and(|n| !n.is_finite()))
                || row.total.is_some_and(|n| !n.is_finite())
            {
                return Err(protocol_err("non-finite crypto etf flow"));
            }
            rows.push(EtfFlowRow {
                date: decode_calendar_date(row.date),
                values: row.values,
                total: row.total,
            });
        }
        assets.push(EtfAssetTable {
            asset,
            tickers,
            rows,
        });
    }
    Ok(CryptoEtfSnapshot {
        assets,
        updated_at_ms: decode_timestamp(snapshot.updated_at_ms)?,
    })
}

pub fn decode_economic_calendar(
    snapshot: wire::EconomicCalendarSnapshot,
) -> Result<EconomicCalendarSnapshot, KytrixError> {
    let mut events = Vec::with_capacity(snapshot.events.len());
    for ev in snapshot.events {
        events.push(CalendarEvent {
            date: decode_calendar_date(ev.date),
            seconds_of_day: ev.seconds_of_day,
            country_code: SmolStr::new(ev.country_code),
            name: SmolStr::new(ev.name),
            importance: match ev.importance {
                wire::CalendarImportance::Unspecified => CalendarImportance::Unspecified,
                wire::CalendarImportance::Low => CalendarImportance::Low,
                wire::CalendarImportance::Medium => CalendarImportance::Medium,
                wire::CalendarImportance::High => CalendarImportance::High,
            },
            reference: ev.reference.map(SmolStr::new),
            actual: ev.actual.map(SmolStr::new),
            forecast: ev.forecast.map(SmolStr::new),
            previous: ev.previous.map(SmolStr::new),
        });
    }
    Ok(EconomicCalendarSnapshot {
        events,
        updated_at_ms: decode_timestamp(snapshot.updated_at_ms)?,
    })
}

pub fn decode_fear_and_greed(
    snapshot: wire::FearAndGreedSnapshot,
) -> Result<FearAndGreedSnapshot, KytrixError> {
    let map_point = |pt: wire::FearAndGreedPoint| FearAndGreedPoint {
        date: decode_calendar_date(pt.date),
        score: pt.score,
    };
    Ok(FearAndGreedSnapshot {
        current: snapshot.current,
        yesterday: snapshot.yesterday.map(map_point),
        last_week: snapshot.last_week.map(map_point),
        last_month: snapshot.last_month.map(map_point),
        last_year: snapshot.last_year.map(map_point),
        yearly_high: snapshot.yearly_high.map(map_point),
        yearly_low: snapshot.yearly_low.map(map_point),
        updated_at_ms: decode_timestamp(snapshot.updated_at_ms)?,
    })
}

pub fn decode_pentagon_pizza_index(
    snapshot: wire::PentagonPizzaIndexSnapshot,
) -> Result<PentagonPizzaIndexSnapshot, KytrixError> {
    Ok(PentagonPizzaIndexSnapshot {
        defcon_level: snapshot.defcon_level,
        observed_at_ms: decode_timestamp(snapshot.observed_at_ms)?,
        updated_at_ms: decode_timestamp(snapshot.updated_at_ms)?,
    })
}

pub(crate) fn encode_shipping_area(area: ShippingArea) -> wire::ShippingArea {
    match area {
        ShippingArea::Hormuz => wire::ShippingArea::Hormuz,
    }
}

pub(crate) fn decode_shipping_area(area: wire::ShippingArea) -> ShippingArea {
    match area {
        wire::ShippingArea::Hormuz => ShippingArea::Hormuz,
    }
}

pub fn decode_shipping_update(update: wire::ShippingUpdate) -> Result<ShippingUpdate, KytrixError> {
    let mut ships = Vec::with_capacity(update.ships.len());
    for s in update.ships {
        ships.push(ShippingShip {
            mmsi: s.mmsi,
            name: SmolStr::new(s.name),
            ship_type: s.ship_type,
            flag: s.flag.map(SmolStr::new),
            destination: s.destination.map(SmolStr::new),
            imo: s.imo,
            callsign: s.callsign.map(SmolStr::new),
            length_m: s.length_m,
            width_m: s.width_m,
            static_updated_at_ms: decode_timestamp(s.static_updated_at_ms)?,
        });
    }
    let mut positions = Vec::with_capacity(update.positions.len());
    for p in update.positions {
        positions.push(ShippingPosition {
            mmsi: p.mmsi,
            lat_microdeg: p.lat_microdeg,
            lon_microdeg: p.lon_microdeg,
            heading: p.heading,
            updated_at_ms: decode_timestamp(p.updated_at_ms)?,
        });
    }
    Ok(ShippingUpdate {
        area: decode_shipping_area(update.area),
        epoch: update.epoch,
        seq: update.seq,
        base_seq: update.base_seq,
        keyframe: update.keyframe,
        ships,
        positions,
        removed: update.removed,
        timestamp_ms: decode_timestamp(update.timestamp_ms)?,
    })
}

pub(crate) fn encode_wallet_chain(chain: WalletChain) -> wire::WalletChain {
    match chain {
        WalletChain::Ethereum => wire::WalletChain::Ethereum,
        WalletChain::Solana => wire::WalletChain::Solana,
    }
}

fn decode_wallet_chain(chain: wire::WalletChain) -> WalletChain {
    match chain {
        wire::WalletChain::Ethereum => WalletChain::Ethereum,
        wire::WalletChain::Solana => WalletChain::Solana,
    }
}

pub fn decode_wallet_selections(
    chain: WalletChain,
    items: Vec<wire::WalletSelection>,
) -> Result<Vec<WalletSelection>, KytrixError> {
    let mut decoded = Vec::with_capacity(items.len());
    for item in items {
        let address = normalize_server_wallet_address(chain, &item.address)?;
        decoded.push(WalletSelection {
            address,
            created_at_ms: decode_timestamp(item.created_at_ms)?,
        });
    }
    decoded.sort_by(compare_wallet_selections);
    Ok(decoded)
}

fn normalize_server_wallet_address(chain: WalletChain, raw: &str) -> Result<SmolStr, KytrixError> {
    match chain {
        WalletChain::Ethereum => EvmAddress::parse_case_insensitive(raw)
            .map(|addr| addr.to_hex())
            .map_err(|_| protocol_err("invalid ethereum address in server payload")),
        WalletChain::Solana => {
            if !is_canonical_solana_address(raw) {
                return Err(protocol_err("invalid solana address in server payload"));
            }
            Ok(SmolStr::new(raw))
        }
    }
}

pub fn decode_wallet_transfer(
    transfer: wire::WalletTransfer,
) -> Result<WalletTransfer, KytrixError> {
    let chain = decode_wallet_chain(transfer.chain);
    let from_address = match transfer.from_address {
        Some(addr) => Some(normalize_server_wallet_address(chain, &addr)?),
        None => None,
    };
    let to_address = match transfer.to_address {
        Some(addr) => Some(normalize_server_wallet_address(chain, &addr)?),
        None => None,
    };
    let max_int = match chain {
        WalletChain::Ethereum => ETH_MAX_UINT256_DECIMAL,
        WalletChain::Solana => SOL_MAX_U64_DECIMAL,
    };
    if !validate_decimal_uint_bound(&transfer.amount, max_int) {
        return Err(protocol_err("invalid wallet transfer amount"));
    }
    Ok(WalletTransfer {
        chain,
        event_id: SmolStr::new(transfer.event_id),
        tx_hash: SmolStr::new(transfer.tx_hash),
        from_address,
        to_address,
        amount: SmolStr::new(transfer.amount),
        token_symbol: SmolStr::new(transfer.token_symbol),
        timestamp_ms: decode_timestamp(transfer.timestamp_ms)?,
    })
}

pub fn decode_x_user_profile(profile: wire::XUserProfile) -> Result<XUserProfile, KytrixError> {
    if !profile.avatar_url.is_empty() && !validate_http_or_https_url(&profile.avatar_url) {
        return Err(protocol_err("invalid x user avatar url"));
    }
    Ok(XUserProfile {
        x_user_id: profile.x_user_id,
        username: SmolStr::new(profile.username),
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

pub fn decode_x_user_profiles(
    profiles: Vec<wire::XUserProfile>,
) -> Result<Vec<XUserProfile>, KytrixError> {
    let mut decoded = Vec::with_capacity(profiles.len());
    for profile in profiles {
        decoded.push(decode_x_user_profile(profile)?);
    }
    Ok(decoded)
}

pub fn decode_x_selections(
    selections: Vec<wire::XSelection>,
) -> Result<Vec<XSelection>, KytrixError> {
    let mut decoded = Vec::with_capacity(selections.len());
    for sel in selections {
        let profile = match sel.profile {
            Some(p) => Some(decode_x_user_profile(p)?),
            None => None,
        };
        decoded.push(XSelection {
            x_user_id: sel.x_user_id,
            status: match sel.status {
                wire::XSelectionStatus::Pending => XSelectionStatus::Pending,
                wire::XSelectionStatus::Active => XSelectionStatus::Active,
                wire::XSelectionStatus::Paused => XSelectionStatus::Paused,
            },
            created_at_ms: decode_timestamp(sel.created_at_ms)?,
            updated_at_ms: decode_timestamp(sel.updated_at_ms)?,
            profile,
        });
    }
    Ok(decoded)
}

fn decode_x_media(media: wire::XMedia) -> Result<XMedia, KytrixError> {
    match media {
        wire::XMedia::Image {
            image_url,
            width,
            height,
        } => {
            if !validate_https_url(&image_url) || !validate_media_dims(width, height) {
                return Err(protocol_err("invalid x image media"));
            }
            Ok(XMedia::Image {
                image_url: SmolStr::new(image_url),
                width,
                height,
            })
        }
        wire::XMedia::Video {
            playback_url,
            thumbnail_url,
            width,
            height,
        } => {
            if !validate_https_url(&playback_url)
                || !validate_https_url(&thumbnail_url)
                || !validate_media_dims(width, height)
            {
                return Err(protocol_err("invalid x video media"));
            }
            Ok(XMedia::Video {
                playback_url: SmolStr::new(playback_url),
                thumbnail_url: SmolStr::new(thumbnail_url),
                width,
                height,
            })
        }
        wire::XMedia::Gif {
            animation_url,
            image_url,
            width,
            height,
        } => {
            if !validate_https_url(&animation_url)
                || !validate_https_url(&image_url)
                || !validate_media_dims(width, height)
            {
                return Err(protocol_err("invalid x gif media"));
            }
            Ok(XMedia::Gif {
                animation_url: SmolStr::new(animation_url),
                image_url: SmolStr::new(image_url),
                width,
                height,
            })
        }
    }
}

fn decode_x_post_content(content: wire::XPostContent) -> Result<XPostContent, KytrixError> {
    let mut text_segments = Vec::with_capacity(content.text_segments.len());
    for seg in content.text_segments {
        if let Some(url) = &seg.url
            && !validate_http_or_https_url(url)
        {
            return Err(protocol_err("invalid x text segment url"));
        }
        text_segments.push(XTextSegment {
            text: SmolStr::new(seg.text),
            url: seg.url.map(SmolStr::new),
        });
    }
    let mut media = Vec::with_capacity(content.media.len());
    for item in content.media {
        media.push(decode_x_media(item)?);
    }
    Ok(XPostContent {
        post_id: content.post_id,
        timestamp_ms: decode_timestamp(content.timestamp_ms)?,
        x_user_id: content.x_user_id,
        text_segments,
        media,
    })
}

pub fn decode_x_post(post: wire::XPost) -> Result<XPost, KytrixError> {
    let content = decode_x_post_content(post.content)?;
    let reference = match post.reference {
        Some(wire::XPostReference::Repost(reposted)) => {
            let inner = decode_x_post_content(reposted.content)?;
            let quote = match reposted.quote {
                Some(q) => Some(decode_x_post_content(q)?),
                None => None,
            };
            Some(XPostReference::Repost(XRepostedPost {
                content: inner,
                quote,
            }))
        }
        Some(wire::XPostReference::Quote(q)) => {
            Some(XPostReference::Quote(decode_x_post_content(q)?))
        }
        None => None,
    };
    Ok(XPost { content, reference })
}

pub fn decode_x_posts_batch(batch: wire::XPostsBatch) -> Result<XPostsBatch, KytrixError> {
    let mut posts = Vec::with_capacity(batch.posts.len());
    for post in batch.posts {
        posts.push(decode_x_post(post)?);
    }
    let profiles = decode_x_user_profiles(batch.profiles)?;
    Ok(XPostsBatch { posts, profiles })
}

pub fn decode_x_feed_event(event: wire::XFeedEvent) -> Result<XFeedEvent, KytrixError> {
    match event {
        wire::XFeedEvent::Profile(p) => decode_x_user_profile(p).map(XFeedEvent::Profile),
        wire::XFeedEvent::Post { post, profiles } => Ok(XFeedEvent::Post {
            post: decode_x_post(post)?,
            profiles: decode_x_user_profiles(profiles)?,
        }),
    }
}

pub fn validate_index_code(raw: &str) -> Result<SmolStr, KytrixError> {
    if raw.is_empty()
        || raw.len() > MAX_TOPIC_CODE_LEN
        || !raw.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(invalid_arg("invalid market index code"));
    }
    Ok(SmolStr::new(raw))
}

pub fn validate_x_search_query(raw: &str) -> Result<SmolStr, KytrixError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_X_SEARCH_QUERY_LEN
        || trimmed.chars().any(char::is_control)
    {
        return Err(invalid_arg("invalid x search query"));
    }
    Ok(SmolStr::new(trimmed))
}

pub fn validate_x_user_id_num(x_user_id: u64) -> Result<u64, KytrixError> {
    if (1..=i64::MAX as u64).contains(&x_user_id) {
        Ok(x_user_id)
    } else {
        Err(invalid_arg("invalid x user id"))
    }
}

pub fn validate_x_posts_limit(limit: Option<u16>) -> Result<Option<u16>, KytrixError> {
    if limit.is_none_or(|l| (1..=MAX_X_POSTS_LIMIT).contains(&l)) {
        Ok(limit)
    } else {
        Err(invalid_arg("invalid x posts limit"))
    }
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

pub(crate) fn validate_http_or_https_url(raw: &str) -> bool {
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
