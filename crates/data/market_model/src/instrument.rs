use ahash::AHashMap;
use data_core::Decimal;
use serde::{Deserialize, Serialize};
use smol_str::{SmolStr, format_smolstr};

use crate::venue::{CapabilityId, CapabilitySet, ScopeDescriptor, VenueId, VenueRoute};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum InstrumentKind {
    #[serde(rename = "spot")]
    Spot,
    #[serde(rename = "perpetual")]
    Perpetual,
    #[serde(rename = "outcome")]
    Outcome,
}

impl InstrumentKind {
    pub const fn is_derivative(self) -> bool {
        matches!(self, Self::Perpetual)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum ListingStatus {
    #[serde(rename = "trading")]
    Trading,
    #[serde(rename = "scheduled")]
    Scheduled,
    #[serde(rename = "halted")]
    Halted,
    #[serde(rename = "expired")]
    Expired,
    #[serde(rename = "settled")]
    Settled,
}

impl ListingStatus {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Expired | Self::Settled)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum QuantityKind {
    #[serde(rename = "base_units")]
    BaseUnits,
    #[serde(rename = "quote_notional")]
    QuoteNotional,
    #[serde(rename = "contracts")]
    Contracts,
    #[serde(rename = "outcome_shares")]
    OutcomeShares,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct ListingKey {
    pub route: VenueRoute,
    pub symbol: SmolStr,
}

impl ListingKey {
    pub fn new(route: VenueRoute, symbol: impl Into<SmolStr>) -> Self {
        Self {
            route,
            symbol: symbol.into(),
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct InstrumentSelection {
    pub listing: ListingKey,
}

impl InstrumentSelection {
    pub fn new(listing: ListingKey) -> Self {
        Self { listing }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListingInfo {
    pub key: ListingKey,
    pub kind: InstrumentKind,
    pub status: ListingStatus,
    pub base: SmolStr,
    pub quote: SmolStr,
    pub settle: Option<SmolStr>,
    pub display_name: SmolStr,
    pub native_symbol: SmolStr,
    pub price_tick: Decimal,
    pub qty_step: Decimal,
    pub contract_size: Option<Decimal>,
    pub quantity_kind: QuantityKind,
    pub capabilities: CapabilitySet,
}

impl ListingInfo {
    pub fn price_decimals(&self) -> u32 {
        self.price_tick.normalize().scale()
    }

    pub fn qty_decimals(&self) -> u32 {
        self.qty_step.normalize().scale()
    }

    pub fn unified_symbol(&self) -> SmolStr {
        match self.kind {
            InstrumentKind::Spot => {
                if self.key.route.venue == VenueId::Longbridge {
                    self.native_symbol.clone()
                } else {
                    format_smolstr!("{}/{}", self.base, self.quote)
                }
            }
            InstrumentKind::Perpetual => {
                let settle = self
                    .settle
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(self.quote.as_str());
                format_smolstr!("{}/{}:{settle}", self.base, self.quote)
            }
            InstrumentKind::Outcome => {
                if !self.display_name.is_empty() {
                    self.display_name.clone()
                } else {
                    self.native_symbol.clone()
                }
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct CatalogSnapshot {
    generation: u64,
    scopes: Vec<ScopeDescriptor>,
    listings: Vec<ListingInfo>,
    index: AHashMap<ListingKey, usize>,
}

impl CatalogSnapshot {
    pub fn new(generation: u64, scopes: Vec<ScopeDescriptor>, listings: Vec<ListingInfo>) -> Self {
        let mut index = AHashMap::with_capacity(listings.len());
        for (i, item) in listings.iter().enumerate() {
            index.insert(item.key.clone(), i);
        }
        Self {
            generation,
            scopes,
            listings,
            index,
        }
    }

    pub const fn generation(&self) -> u64 {
        self.generation
    }

    pub fn scopes(&self) -> &[ScopeDescriptor] {
        &self.scopes
    }

    pub fn scope(&self, route: &VenueRoute) -> Option<&ScopeDescriptor> {
        self.scopes.iter().find(|s| &s.route == route)
    }

    pub fn listings(&self) -> &[ListingInfo] {
        &self.listings
    }

    pub fn get(&self, key: &ListingKey) -> Option<&ListingInfo> {
        self.index.get(key).map(|&idx| &self.listings[idx])
    }

    pub fn listings_for_route<'a>(
        &'a self,
        route: &'a VenueRoute,
    ) -> impl Iterator<Item = &'a ListingInfo> {
        self.listings.iter().filter(move |l| &l.key.route == route)
    }

    pub fn is_route_loaded(&self, route: &VenueRoute) -> bool {
        self.scope(route).is_some()
    }

    pub fn filter(
        &self,
        capability: Option<CapabilityId>,
        kind: Option<InstrumentKind>,
        venue: Option<VenueId>,
    ) -> Vec<&ListingInfo> {
        self.listings
            .iter()
            .filter(|l| {
                capability.is_none_or(|c| l.capabilities.contains(c))
                    && kind.is_none_or(|k| l.kind == k)
                    && venue.is_none_or(|v| l.key.route.venue == v)
            })
            .collect()
    }
}
