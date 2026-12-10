use std::collections::BTreeMap;

use ahash::AHashMap;
use data_core::{Decimal, LocalizedError as _, StreamCloseReason, UnixMillis};
use market_model::{
    CapabilityId, CatalogSnapshot, ForceOrder, InstrumentKind, ListingInfo, ListingKey,
    MarketError, PositionSide, VenueRoute,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use widget::prelude::{FailureSpec, LanguageState, LocalizedText};

use crate::format::{route_display_label, venue_display_name};

pub const MAX_FORCE_ORDERS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForceOrderPrecision {
    pub price_tick: Decimal,
    pub qty_step: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForceOrderListingMeta {
    pub label: Option<SmolStr>,
    pub precision: Option<ForceOrderPrecision>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForceOrderEntry {
    pub order: ForceOrder,
    pub meta: ForceOrderListingMeta,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForceOrderRow {
    pub id: u64,
    pub order: ForceOrder,
    pub meta: ForceOrderListingMeta,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForceOrderInsertOutcome {
    InsertedTop(PositionSide),
    Inserted,
    DroppedOlder,
}

#[derive(Clone, Debug)]
pub struct ForceOrderStore {
    entries: BTreeMap<(UnixMillis, u64), ForceOrderRow>,
    newest_first_keys: Vec<(UnixMillis, u64)>,
    next_id: u64,
    max_orders: usize,
}

impl Default for ForceOrderStore {
    fn default() -> Self {
        Self::new(MAX_FORCE_ORDERS)
    }
}

impl ForceOrderStore {
    pub fn new(max_orders: usize) -> Self {
        let clamped = max_orders.clamp(1, MAX_FORCE_ORDERS);
        Self {
            entries: BTreeMap::new(),
            newest_first_keys: Vec::with_capacity(clamped),
            next_id: 1,
            max_orders: clamped,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.newest_first_keys.clear();
    }

    pub fn insert(&mut self, entry: ForceOrderEntry) -> ForceOrderInsertOutcome {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let key = (entry.order.timestamp, id);

        if self.entries.len() == self.max_orders {
            if self
                .entries
                .first_key_value()
                .is_some_and(|(oldest, _)| key < *oldest)
            {
                return ForceOrderInsertOutcome::DroppedOlder;
            }
            self.entries.pop_first();
        }

        let side = entry.order.position_side;
        self.entries.insert(
            key,
            ForceOrderRow {
                id,
                order: entry.order,
                meta: entry.meta,
            },
        );
        self.rebuild_index();

        if self.newest_first_keys.first() == Some(&key) {
            ForceOrderInsertOutcome::InsertedTop(side)
        } else {
            ForceOrderInsertOutcome::Inserted
        }
    }

    pub fn get_newest_first(&self, index: usize) -> Option<&ForceOrderRow> {
        let key = self.newest_first_keys.get(index)?;
        self.entries.get(key)
    }

    pub fn position_by_id(&self, id: u64) -> Option<usize> {
        self.newest_first_keys
            .iter()
            .position(|key| self.entries.get(key).is_some_and(|row| row.id == id))
    }

    pub fn refresh_metadata(&mut self, snapshot: &CatalogSnapshot) {
        for row in self.entries.values_mut() {
            if let Some(info) = snapshot.get(&row.order.listing) {
                row.meta = listing_meta_from_info(info);
            }
        }
    }

    fn rebuild_index(&mut self) {
        self.newest_first_keys.clear();
        self.newest_first_keys
            .extend(self.entries.keys().rev().copied());
    }
}

#[derive(Clone, Debug)]
pub struct ForceOrderWarm {
    pub store: ForceOrderStore,
    pub scroll_y: f32,
    pub selected_row_id: Option<u64>,
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ForceOrderError {
    #[error(transparent)]
    Market(#[from] MarketError),
    #[error("force order stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
}

impl ForceOrderError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Market(MarketError::VenueNotLoaded(_)) => "market_not_loaded",
            Self::Market(MarketError::CredentialsRequired(_)) => "credentials_required",
            Self::Market(MarketError::UnsupportedCapability { .. }) => "unsupported_capability",
            Self::Market(MarketError::ListingNotFound(_)) => "listing_not_found",
            Self::Market(MarketError::NoOrderBook) => "no_order_book",
            Self::Market(MarketError::RateLimited) => "rate_limited",
            Self::Market(MarketError::Network { .. }) => "network",
            Self::Market(MarketError::Timeout) => "timeout",
            Self::Market(MarketError::Protocol { .. }) => "protocol",
            Self::Market(MarketError::InvalidRequest { .. }) => "invalid_request",
            Self::Market(MarketError::Cancelled) => "cancelled",
            Self::Market(MarketError::ServiceClosed) => "service_closed",
            Self::StreamClosed(_) => "disconnected",
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Market(error) => localize_market_error(error, lang),
            Self::StreamClosed(reason) => {
                if let Some(text) = lang.translate().try_text(reason.i18n_key()) {
                    text
                } else {
                    let cause = format_smolstr!("{reason:?}");
                    lang.translate()
                        .format("error.market.disconnected", &[("cause", &cause)])
                }
            }
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

fn localize_market_error(error: &MarketError, lang: &LanguageState) -> SmolStr {
    let key = error.i18n_key();
    match error {
        MarketError::VenueNotLoaded(_) => lang.text("instrument_selector.market_not_loaded"),
        MarketError::CredentialsRequired(venue) => {
            let market = venue_display_name(*venue, lang);
            lang.translate().format(key, &[("market", &market)])
        }
        MarketError::UnsupportedCapability { route, capability } => {
            let route_label = route_display_label(route, lang);
            let cap_label = format_smolstr!("{capability:?}");
            lang.translate()
                .format(key, &[("capability", &cap_label), ("route", &route_label)])
        }
        MarketError::Network { reason, .. } => lang.translate().format(key, &[("cause", reason)]),
        MarketError::Protocol { reason } => lang.translate().format(key, &[("operation", reason)]),
        _ => lang.text(key),
    }
}

pub fn discover_force_order_routes(snapshot: &CatalogSnapshot) -> Vec<VenueRoute> {
    let mut routes: Vec<VenueRoute> = snapshot
        .scopes()
        .iter()
        .filter(|scope| scope.capabilities.contains(CapabilityId::ForceOrder))
        .map(|scope| scope.route.clone())
        .collect();
    routes.sort();
    routes
}

pub fn collect_perpetual_listings(
    snapshot: &CatalogSnapshot,
    route: &VenueRoute,
) -> AHashMap<ListingKey, ForceOrderListingMeta> {
    let mut listings = AHashMap::new();
    for info in snapshot.listings_for_route(route) {
        if info.kind != InstrumentKind::Perpetual {
            continue;
        }
        listings.insert(info.key.clone(), listing_meta_from_info(info));
    }
    listings
}

pub fn listing_meta_from_info(info: &ListingInfo) -> ForceOrderListingMeta {
    let label = if !info.display_name.is_empty() {
        Some(info.display_name.clone())
    } else if !info.native_symbol.is_empty() {
        Some(info.native_symbol.clone())
    } else {
        Some(info.key.symbol.clone())
    };
    let precision = (info.price_tick > Decimal::ZERO && info.qty_step > Decimal::ZERO).then_some(
        ForceOrderPrecision {
            price_tick: info.price_tick,
            qty_step: info.qty_step,
        },
    );
    ForceOrderListingMeta { label, precision }
}
