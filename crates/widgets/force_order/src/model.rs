use std::collections::BTreeMap;

use ahash::AHashMap;
use i18n::t_smol;
use market_participants_connector::{
    catalog::{display::catalog::DisplaySnapshot, error::CatalogError},
    connector::MarketParticipantsConnector,
    market::error::MarketError,
};
use market_participants_model::{
    decimal::{UnixMillis, validate_timestamp},
    instrument::InstrumentKind,
    listing::{
        route::{VenueListingKey, VenueRoute},
        rules::ListingPrecision,
    },
    market::{book::ListingForceOrder, units::PositionSide},
    routing::CapabilityId,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use widget::prelude::{FailureSpec, LanguageState, LocalizedText};

pub const MAX_FORCE_ORDERS: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForceOrderListingMeta {
    pub label: Option<SmolStr>,
    pub precision: Option<ListingPrecision>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForceOrderEntry {
    pub order: ListingForceOrder,
    pub meta: ForceOrderListingMeta,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForceOrderRow {
    pub id: u64,
    pub order: ListingForceOrder,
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
        if validate_timestamp(entry.order.timestamp, "force_order.timestamp").is_err() {
            return ForceOrderInsertOutcome::DroppedOlder;
        }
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

    pub fn refresh_metadata(&mut self, connector: &MarketParticipantsConnector) {
        let display = connector.catalog().cached_display();
        for row in self.entries.values_mut() {
            let listing = &row.order.listing;
            if let Some(meta) = resolve_listing_meta(&display, connector, listing) {
                row.meta = meta;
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
    #[error("market is not loaded")]
    MarketNotLoaded,
    #[error("capability {capability} is not supported for route {route}")]
    UnsupportedCapability { route: SmolStr, capability: SmolStr },
    #[error("force order stream disconnected: {cause}")]
    Disconnected { cause: SmolStr },
    #[error("{operation} timed out after {timeout_ms}ms")]
    Timeout { operation: SmolStr, timeout_ms: u64 },
    #[error("market participant service is closed")]
    ServiceClosed,
    #[error("network error: {cause}")]
    Network { cause: SmolStr },
    #[error("protocol error while performing {operation}")]
    Protocol { operation: SmolStr },
    #[error("configuration error: {detail}")]
    Configuration { detail: SmolStr },
    #[error("catalog error: {detail}")]
    Catalog { detail: SmolStr },
}

impl ForceOrderError {
    pub fn from_market_error(error: &MarketError) -> Self {
        if error.is_venue_not_loaded() {
            return Self::MarketNotLoaded;
        }
        match error {
            MarketError::Catalog(catalog_error)
                if matches!(
                    catalog_error.as_ref(),
                    CatalogError::RouteNotRegistered { .. } | CatalogError::CatalogNotLoaded { .. }
                ) =>
            {
                Self::MarketNotLoaded
            }
            MarketError::UnsupportedCapability { route, capability } => {
                Self::UnsupportedCapability {
                    route: format_smolstr!("{route}"),
                    capability: format_smolstr!("{capability}"),
                }
            }
            MarketError::Disconnected(reason) => Self::Disconnected {
                cause: format_smolstr!("{reason}"),
            },
            MarketError::Timeout {
                operation,
                timeout_ms,
            } => Self::Timeout {
                operation: operation.clone(),
                timeout_ms: *timeout_ms,
            },
            MarketError::ServiceClosed => Self::ServiceClosed,
            MarketError::Network(network) => Self::Network {
                cause: format_smolstr!("{network}"),
            },
            MarketError::Protocol { operation } => Self::Protocol {
                operation: operation.clone(),
            },
            MarketError::Configuration(detail) => Self::Configuration {
                detail: detail.clone(),
            },
            MarketError::Catalog(catalog_error) => Self::Catalog {
                detail: format_smolstr!("{catalog_error}"),
            },
            MarketError::CatalogSource(source_error) => Self::Catalog {
                detail: format_smolstr!("{source_error}"),
            },
            MarketError::ListingRouteMismatch { .. }
            | MarketError::Model(_)
            | MarketError::InvalidRequest { .. } => Self::Configuration {
                detail: format_smolstr!("{error}"),
            },
        }
    }

    pub const fn code(&self) -> &'static str {
        match self {
            Self::MarketNotLoaded => "market_not_loaded",
            Self::UnsupportedCapability { .. } => "unsupported_capability",
            Self::Disconnected { .. } => "disconnected",
            Self::Timeout { .. } => "timeout",
            Self::ServiceClosed => "service_closed",
            Self::Network { .. } => "network",
            Self::Protocol { .. } => "protocol",
            Self::Configuration { .. } => "configuration",
            Self::Catalog { .. } => "catalog",
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let tr = lang.translate();
        match self {
            Self::MarketNotLoaded => lang.text("instrument_selector.market_not_loaded"),
            Self::UnsupportedCapability { route, capability } => t_smol!(
                tr,
                "error.market.unsupported_capability",
                capability = capability,
                route = route,
            ),
            Self::Disconnected { cause } => {
                t_smol!(tr, "error.market.disconnected", cause = cause)
            }
            Self::Timeout {
                operation,
                timeout_ms,
            } => t_smol!(
                tr,
                "error.market.timeout",
                operation = operation,
                timeout_ms = timeout_ms,
            ),
            Self::ServiceClosed => lang.text("error.market.service_closed"),
            Self::Network { cause } => t_smol!(tr, "error.disconnect.network", cause = cause),
            Self::Protocol { operation } => t_smol!(
                tr,
                "error.market.protocol",
                operation = operation,
                reason = operation,
            ),
            Self::Configuration { detail } => {
                t_smol!(tr, "error.market.configuration", detail = detail)
            }
            Self::Catalog { detail } => detail.clone(),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

pub fn discover_force_order_routes(connector: &MarketParticipantsConnector) -> Vec<VenueRoute> {
    let mut routes: Vec<VenueRoute> = connector
        .venues()
        .entries()
        .iter()
        .filter(|(route, entry)| {
            entry
                .capabilities
                .iter()
                .any(|support| support.capability == CapabilityId::ForceOrder)
                && connector.catalog().cached_listings(route).is_some()
        })
        .map(|(route, _)| route.clone())
        .collect();
    routes.sort();
    routes
}

pub fn collect_perpetual_listings(
    connector: &MarketParticipantsConnector,
    route: &VenueRoute,
) -> AHashMap<VenueListingKey, ForceOrderListingMeta> {
    let Some(entries) = connector.catalog().cached_listings(route) else {
        return AHashMap::new();
    };
    let display = connector.catalog().cached_display();
    let mut listings = AHashMap::with_capacity(entries.len());
    for entry in entries.iter() {
        if entry.instrument.kind() != InstrumentKind::Perpetual {
            continue;
        }
        let key = entry.listing.key.clone();
        let label = display
            .listing_instrument(&key)
            .ok()
            .map(|name| SmolStr::new(name.as_str()))
            .or_else(|| {
                connector
                    .catalog()
                    .native_symbol(&key)
                    .map(|symbol| SmolStr::new(symbol.as_str()))
            });
        let precision = display
            .listing_precision(&key)
            .or_else(|| Some(ListingPrecision::of(&entry.snapshot.rules)));
        listings.insert(key, ForceOrderListingMeta { label, precision });
    }
    listings
}

fn resolve_listing_meta(
    display: &DisplaySnapshot,
    connector: &MarketParticipantsConnector,
    key: &VenueListingKey,
) -> Option<ForceOrderListingMeta> {
    let label = display
        .listing_instrument(key)
        .ok()
        .map(|name| SmolStr::new(name.as_str()))
        .or_else(|| {
            connector
                .catalog()
                .native_symbol(key)
                .map(|symbol| SmolStr::new(symbol.as_str()))
        });
    let precision = display.listing_precision(key);
    if label.is_none() && precision.is_none() {
        return None;
    }
    Some(ForceOrderListingMeta { label, precision })
}
