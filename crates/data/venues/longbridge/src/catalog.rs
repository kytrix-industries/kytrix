use std::time::Duration;

use ahash::AHashSet;
use data_core::decimal::Decimal;
use http::HeaderMap;
use market_model::{
    error::MarketError,
    instrument::{Instrument, ListingInfo, ListingStatus, QuantityKind},
    venue::{CapabilityId, CapabilitySet, LONGBRIDGE_US, ScopeDescriptor, VenueId, VenueRoute},
};
use market_runtime::adapter::{LoadedCatalog, VenueContext};
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use transport::http::HttpProfile;
use url::Url;

use crate::endpoints::{
    LongbridgeEndpoints, map_transport_error, normalize_ticker_code, symdir_route_key,
};

const SYMDIR_MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const SYMDIR_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const SYMDIR_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Eq, PartialEq)]
pub struct SymDirEntry {
    pub code: SmolStr,
    pub name: SmolStr,
    pub mic: &'static str,
}

pub(crate) const fn us_capabilities() -> CapabilitySet {
    CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::OrderBook)
        .with(CapabilityId::MarketTrade)
        .with(CapabilityId::Tickers)
}

pub fn parse_nasdaq_listed(text: &str) -> Vec<SymDirEntry> {
    let mut entries = Vec::new();
    let mut lines = text.lines();
    let _ = lines.next();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("File Creation Time") {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('|').collect();
        if cols.len() < 7 {
            continue;
        }
        if cols[3].trim() == "Y" || cols[6].trim() == "Y" {
            continue;
        }
        let Some(code) = normalize_ticker_code(cols[0]) else {
            continue;
        };
        let name = SmolStr::new(cols[1].trim());
        entries.push(SymDirEntry {
            code,
            name,
            mic: "XNAS",
        });
    }
    entries
}

pub fn parse_other_listed(text: &str) -> Vec<SymDirEntry> {
    let mut entries = Vec::new();
    let mut lines = text.lines();
    let _ = lines.next();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("File Creation Time") {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('|').collect();
        if cols.len() < 7 {
            continue;
        }
        if cols[4].trim() == "Y" || cols[6].trim() == "Y" {
            continue;
        }
        let Some(mic) = other_exchange_mic(cols[2].trim()) else {
            continue;
        };
        let Some(code) = normalize_ticker_code(cols[0]) else {
            continue;
        };
        let name = SmolStr::new(cols[1].trim());
        entries.push(SymDirEntry { code, name, mic });
    }
    entries
}

fn other_exchange_mic(exchange: &str) -> Option<&'static str> {
    match exchange {
        "A" => Some("XASE"),
        "N" => Some("XNYS"),
        "P" => Some("ARCX"),
        "Z" => Some("BATS"),
        "V" => Some("IEXG"),
        "F" => Some("TXSE"),
        _ => None,
    }
}

async fn fetch_symdir_text(
    ctx: &VenueContext,
    raw_url: &str,
    cancel: &CancellationToken,
) -> Result<String, MarketError> {
    let url = Url::parse(raw_url).map_err(|_| MarketError::InvalidRequest {
        reason: SmolStr::new_static("invalid symdir url"),
    })?;
    let profile = HttpProfile {
        name: "longbridge-symdir",
        connect_timeout: SYMDIR_CONNECT_TIMEOUT,
        request_timeout: Some(SYMDIR_REQUEST_TIMEOUT),
        max_redirects: 4,
        max_body_bytes: SYMDIR_MAX_BODY_BYTES,
    };
    let response = ctx
        .transport
        .http()
        .get_with_redirects(
            &symdir_route_key(),
            url,
            profile,
            HeaderMap::new(),
            None,
            cancel,
        )
        .await
        .map_err(map_transport_error)?;

    if !response.status.is_success() {
        return Err(MarketError::Network {
            reason: format_smolstr!("symdir http {}", response.status.as_u16()),
            retryable: response.status.is_server_error(),
        });
    }

    let bytes = response
        .read_bytes_limited(SYMDIR_MAX_BODY_BYTES, cancel)
        .await
        .map_err(map_transport_error)?;

    String::from_utf8(bytes.to_vec()).map_err(|_| MarketError::Protocol {
        reason: SmolStr::new_static("symdir response is not valid utf-8"),
    })
}

pub(crate) async fn fetch_us_catalog(
    ctx: &VenueContext,
    endpoints: &LongbridgeEndpoints,
    cancel: &CancellationToken,
) -> Result<LoadedCatalog, MarketError> {
    let (nasdaq_text, other_text) = tokio::try_join!(
        fetch_symdir_text(ctx, endpoints.nasdaq_listed_url.as_str(), cancel),
        fetch_symdir_text(ctx, endpoints.other_listed_url.as_str(), cancel),
    )?;

    let nasdaq = parse_nasdaq_listed(&nasdaq_text);
    let other = parse_other_listed(&other_text);

    let route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let caps = us_capabilities();
    let total = nasdaq.len() + other.len();
    let mut seen = AHashSet::with_capacity(total);
    let mut listings = Vec::with_capacity(total);

    for entry in nasdaq.into_iter().chain(other) {
        if !seen.insert(entry.code.clone()) {
            continue;
        }
        let instrument = Instrument::Spot {
            base: entry.code.clone(),
            quote: SmolStr::new_static("USD"),
            disambiguator: None,
        };
        let key = instrument.listing_key(route.clone());
        let description = (!entry.name.is_empty()).then_some(entry.name);
        let native_symbol = format_smolstr!("{}.US", entry.code);
        listings.push(ListingInfo {
            key,
            instrument,
            status: ListingStatus::Trading,
            description,
            native_symbol,
            price_tick: Decimal::new(1, 2),
            qty_step: Decimal::ONE,
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        });
    }

    Ok(LoadedCatalog {
        scopes: vec![ScopeDescriptor {
            route,
            capabilities: caps,
            has_catalog: true,
        }],
        listings,
    })
}
