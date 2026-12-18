use ahash::AHashMap;
use data_core::decimal::Decimal;
use serde::{Deserialize, Serialize};
use smol_str::{SmolStr, format_smolstr};

use crate::venue::{CapabilityId, CapabilitySet, ScopeDescriptor, VenueId, VenueRoute};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstrumentKind {
    Spot,
    Perpetual,
    Future,
    Option,
    Outcome,
}

impl InstrumentKind {
    pub const fn is_derivative(self) -> bool {
        matches!(self, Self::Perpetual | Self::Future | Self::Option)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContractDate {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}

impl ContractDate {
    pub const fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        if month >= 1 && month <= 12 && day >= 1 && day <= 31 {
            Some(Self { year, month, day })
        } else {
            None
        }
    }

    pub fn format_yymmdd(self) -> SmolStr {
        format_smolstr!("{:02}{:02}{:02}", self.year % 100, self.month, self.day)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OptionKind {
    Call,
    Put,
}

impl OptionKind {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Call => "C",
            Self::Put => "P",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Instrument {
    Spot {
        base: SmolStr,
        quote: SmolStr,
        disambiguator: Option<SmolStr>,
    },
    Perpetual {
        base: SmolStr,
        quote: SmolStr,
        settle: SmolStr,
    },
    Future {
        base: SmolStr,
        quote: SmolStr,
        settle: SmolStr,
        expiry: ContractDate,
    },
    Option {
        base: SmolStr,
        quote: SmolStr,
        settle: SmolStr,
        expiry: ContractDate,
        strike: Decimal,
        option_kind: OptionKind,
    },
    Outcome {
        title: SmolStr,
        side: SmolStr,
        quote: SmolStr,
        disambiguator: Option<SmolStr>,
    },
}

impl Instrument {
    pub const fn kind(&self) -> InstrumentKind {
        match self {
            Self::Spot { .. } => InstrumentKind::Spot,
            Self::Perpetual { .. } => InstrumentKind::Perpetual,
            Self::Future { .. } => InstrumentKind::Future,
            Self::Option { .. } => InstrumentKind::Option,
            Self::Outcome { .. } => InstrumentKind::Outcome,
        }
    }

    pub fn base(&self) -> &str {
        match self {
            Self::Spot { base, .. }
            | Self::Perpetual { base, .. }
            | Self::Future { base, .. }
            | Self::Option { base, .. } => base.as_str(),
            Self::Outcome { side, .. } => side.as_str(),
        }
    }

    pub fn quote(&self) -> &str {
        match self {
            Self::Spot { quote, .. }
            | Self::Perpetual { quote, .. }
            | Self::Future { quote, .. }
            | Self::Option { quote, .. }
            | Self::Outcome { quote, .. } => quote.as_str(),
        }
    }

    pub fn settle(&self) -> Option<&str> {
        match self {
            Self::Perpetual { settle, .. }
            | Self::Future { settle, .. }
            | Self::Option { settle, .. } => Some(settle.as_str()),
            Self::Spot { .. } | Self::Outcome { .. } => None,
        }
    }

    pub const fn expiry(&self) -> Option<ContractDate> {
        match self {
            Self::Future { expiry, .. } | Self::Option { expiry, .. } => Some(*expiry),
            Self::Spot { .. } | Self::Perpetual { .. } | Self::Outcome { .. } => None,
        }
    }

    pub const fn option_kind(&self) -> Option<OptionKind> {
        match self {
            Self::Option { option_kind, .. } => Some(*option_kind),
            Self::Spot { .. }
            | Self::Perpetual { .. }
            | Self::Future { .. }
            | Self::Outcome { .. } => None,
        }
    }

    pub const fn strike(&self) -> Option<Decimal> {
        match self {
            Self::Option { strike, .. } => Some(*strike),
            Self::Spot { .. }
            | Self::Perpetual { .. }
            | Self::Future { .. }
            | Self::Outcome { .. } => None,
        }
    }

    pub fn unified_symbol(&self) -> SmolStr {
        match self {
            Self::Spot {
                base,
                quote,
                disambiguator: None,
            } => format_smolstr!("{base}/{quote}"),
            Self::Spot {
                base,
                quote,
                disambiguator: Some(tag),
            } => format_smolstr!("{base}/{quote}#{tag}"),
            Self::Perpetual {
                base,
                quote,
                settle,
            } => format_smolstr!("{base}/{quote}:{settle}"),
            Self::Future {
                base,
                quote,
                settle,
                expiry,
            } => format_smolstr!("{base}/{quote}:{settle}-{}", expiry.format_yymmdd()),
            Self::Option {
                base,
                quote,
                settle,
                expiry,
                strike,
                option_kind,
            } => format_smolstr!(
                "{base}/{quote}:{settle}-{}-{}-{}",
                expiry.format_yymmdd(),
                strike.normalize(),
                option_kind.code()
            ),
            Self::Outcome {
                title,
                side,
                disambiguator: None,
                ..
            } => format_smolstr!("{title} ({side})"),
            Self::Outcome {
                title,
                side,
                disambiguator: Some(tag),
                ..
            } => format_smolstr!("{title} ({side})#{tag}"),
        }
    }

    pub fn listing_key(&self, route: VenueRoute) -> ListingKey {
        ListingKey::new(route, self.unified_symbol())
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
    pub instrument: Instrument,
    pub status: ListingStatus,
    pub description: Option<SmolStr>,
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

    pub const fn kind(&self) -> InstrumentKind {
        self.instrument.kind()
    }

    pub fn base(&self) -> &str {
        self.instrument.base()
    }

    pub fn quote(&self) -> &str {
        self.instrument.quote()
    }

    pub fn settle(&self) -> Option<&str> {
        self.instrument.settle()
    }

    pub fn unified_symbol(&self) -> SmolStr {
        self.instrument.unified_symbol()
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
                    && kind.is_none_or(|k| l.kind() == k)
                    && venue.is_none_or(|v| l.key.route.venue == v)
            })
            .collect()
    }
}
