use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use ahash::{AHashMap, AHashSet};
use i18n::t_smol;
use market_participants_connector::{
    account::{
        domain::{
            HyperliquidAssetContext, HyperliquidHistoricalOrder, HyperliquidLedgerEvent,
            HyperliquidOpenOrder, HyperliquidPerpetualPosition, HyperliquidPerpetualState,
            HyperliquidSpotPair, HyperliquidSpotState, HyperliquidUserFill,
        },
        shared::PositionDirection,
    },
    catalog::{batch::CatalogEntry, display::catalog::DisplaySnapshot},
    connector::MarketParticipantsConnector,
};
use market_participants_model::{
    asset::AssetId,
    decimal::{Price, ProfitOrLoss, Quantity, SignedQuantity, Tick},
    identifier::{VenueId, WalletAddress},
    instrument::{InstrumentKind, InstrumentTerms},
    listing::{
        route::{VenueListingKey, VenueRoute},
        rules::ListingPrecision,
        venue::PriceBasis,
    },
    market::{account::AssetAmount, price::MarketPrice, units::QuantityUnit},
    routing::CapabilityId,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use widget::services::LanguageState;

pub const MAX_HISTORY: usize = 100;
pub const WALLET_CARD_HEIGHT: f32 = 225.0;
pub const ACCOUNT_HEADER_HEIGHT: f32 = 88.0;

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum WalletError {
    #[error("route catalog mismatch for {route}")]
    RouteMismatch { route: VenueRoute },
    #[error("listing missing from catalog for {route}")]
    ListingMissing {
        route: VenueRoute,
        listing: Box<VenueListingKey>,
    },
    #[error("wallet data codec error during {operation}")]
    Codec { operation: &'static str },
    #[error("dex read failed for {route}: {detail}")]
    DexRead { route: VenueRoute, detail: SmolStr },
    #[error("subscription buffer full during {operation} (capacity {capacity})")]
    SubscriptionBufferFull {
        operation: &'static str,
        capacity: usize,
    },
    #[error("wallet subscription closed")]
    SubscriptionClosed,
    #[error("wallet stream closed")]
    StreamClosed,
    #[error("{0}")]
    Account(SmolStr),
}

impl WalletError {
    pub fn localize(&self, lang: &LanguageState) -> SmolStr {
        let translate = lang.translate();
        let market = lang.text("venue.hyperliquid");
        match self {
            Self::RouteMismatch { route } => t_smol!(
                translate,
                "widget.hyperliquid_wallet.error_route_mismatch",
                market = market,
                route = route_label(route, lang)
            ),
            Self::ListingMissing { route, .. } => t_smol!(
                translate,
                "widget.hyperliquid_wallet.error_listing_missing",
                market = market,
                route = route_label(route, lang)
            ),
            Self::Codec { operation } => t_smol!(
                translate,
                "widget.hyperliquid_wallet.error_codec",
                market = market,
                operation = operation
            ),
            Self::DexRead { route, detail } => t_smol!(
                translate,
                "widget.hyperliquid_wallet.error_dex_read",
                market = market,
                dex = route_label(route, lang),
                cause = detail
            ),
            Self::SubscriptionBufferFull {
                operation,
                capacity,
            } => t_smol!(
                translate,
                "widget.hyperliquid_wallet.error_subscription_buffer_full",
                market = market,
                operation = operation,
                capacity = capacity
            ),
            Self::SubscriptionClosed => t_smol!(
                translate,
                "widget.hyperliquid_wallet.error_subscription_closed",
                market = market
            ),
            Self::StreamClosed => t_smol!(
                translate,
                "widget.hyperliquid_wallet.error_stream_closed",
                market = market
            ),
            Self::Account(detail) => detail.clone(),
        }
    }
}

pub fn route_label(route: &VenueRoute, lang: &LanguageState) -> SmolStr {
    let venue_key = format_smolstr!("venue.{}", route.venue.as_str());
    let venue = lang.text(venue_key.as_str());
    format_smolstr!("{venue} · {}", route.scope.as_str())
}

pub fn hyperliquid_unloaded_notice(lang: &LanguageState) -> SmolStr {
    let market = lang.text("venue.hyperliquid");
    t_smol!(
        lang.translate(),
        "window.market_participants.unloaded",
        market = market
    )
}

pub fn hyperliquid_wallet_routes(connector: &MarketParticipantsConnector) -> Vec<VenueRoute> {
    let mut routes: Vec<VenueRoute> = connector
        .venues()
        .entries()
        .iter()
        .filter(|(route, entry)| {
            route.venue == VenueId::Hyperliquid
                && entry.catalog_source.is_some()
                && entry
                    .capabilities
                    .iter()
                    .any(|support| support.capability == CapabilityId::Wallet)
                && connector.catalog().listings(route).is_ok()
        })
        .map(|(route, _)| route.clone())
        .collect();
    routes.sort_unstable();
    routes
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DetailTab {
    Spot,
    Perpetual,
    OpenOrders,
    Trades,
    HistoricalOrders,
    Ledger,
}

impl DetailTab {
    pub const ALL: [Self; 6] = [
        Self::Spot,
        Self::Perpetual,
        Self::OpenOrders,
        Self::Trades,
        Self::HistoricalOrders,
        Self::Ledger,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::Spot => 0,
            Self::Perpetual => 1,
            Self::OpenOrders => 2,
            Self::Trades => 3,
            Self::HistoricalOrders => 4,
            Self::Ledger => 5,
        }
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::Spot),
            1 => Some(Self::Perpetual),
            2 => Some(Self::OpenOrders),
            3 => Some(Self::Trades),
            4 => Some(Self::HistoricalOrders),
            5 => Some(Self::Ledger),
            _ => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Spot => "spot",
            Self::Perpetual => "perpetual",
            Self::OpenOrders => "open_orders",
            Self::Trades => "trades",
            Self::HistoricalOrders => "historical_orders",
            Self::Ledger => "ledger",
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Spot => "widget.hyperliquid_wallet.tab_spot",
            Self::Perpetual => "widget.hyperliquid_wallet.tab_perpetual",
            Self::OpenOrders => "widget.hyperliquid_wallet.tab_open_orders",
            Self::Trades => "widget.hyperliquid_wallet.tab_trades",
            Self::HistoricalOrders => "widget.hyperliquid_wallet.tab_historical_orders",
            Self::Ledger => "widget.hyperliquid_wallet.tab_ledger",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WalletPage {
    #[default]
    Overview,
    Detail {
        address: WalletAddress,
        tab: DetailTab,
    },
}

#[derive(Clone, Debug, Default)]
pub struct WalletRouteKinds {
    spot: Vec<VenueRoute>,
    perpetual: Vec<VenueRoute>,
}

impl WalletRouteKinds {
    pub fn of(catalogs: &[(VenueRoute, Arc<[CatalogEntry]>)]) -> Self {
        let mut kinds = Self::default();
        for (route, catalog) in catalogs {
            let is_spot = catalog
                .iter()
                .any(|entry| matches!(entry.instrument.terms(), InstrumentTerms::Spot(_)));
            if is_spot {
                kinds.spot.push(route.clone());
            } else {
                kinds.perpetual.push(route.clone());
            }
        }
        kinds
    }

    pub fn spot(&self) -> &[VenueRoute] {
        &self.spot
    }

    pub fn perpetual(&self) -> &[VenueRoute] {
        &self.perpetual
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ListingTerms {
    precision: ListingPrecision,
    quote_asset: AssetId,
    basis: PriceBasis,
}

#[derive(Clone, Debug)]
pub struct AssetLabels {
    generation: DisplaySnapshot,
}

impl AssetLabels {
    pub fn new(generation: DisplaySnapshot) -> Self {
        Self { generation }
    }

    pub fn label(&self, asset: &AssetId) -> Option<SmolStr> {
        self.generation
            .resolver()
            .asset_code(asset)
            .ok()
            .map(|code| SmolStr::new(code.as_str()))
    }
}

#[derive(Clone, Debug)]
pub struct DisplayPrecision {
    listings: Arc<AHashMap<VenueListingKey, ListingTerms>>,
    assets: Arc<AHashMap<AssetId, Tick>>,
    listing_assets: Arc<AHashMap<VenueListingKey, AssetId>>,
    quote_assets: Arc<[AssetId]>,
    pairs: Arc<AHashMap<(AssetId, AssetId), VenueListingKey>>,
    listing_kinds: Arc<AHashMap<VenueListingKey, InstrumentKind>>,
    settlement_assets: Arc<AHashMap<VenueListingKey, AssetId>>,
    stable_assets: Arc<AHashSet<AssetId>>,
    labels: AssetLabels,
    amount_tick: Tick,
}

impl PartialEq for DisplayPrecision {
    fn eq(&self, other: &Self) -> bool {
        self.listings == other.listings
            && self.assets == other.assets
            && self.listing_assets == other.listing_assets
            && self.quote_assets == other.quote_assets
            && self.pairs == other.pairs
            && self.listing_kinds == other.listing_kinds
            && self.settlement_assets == other.settlement_assets
            && self.stable_assets == other.stable_assets
            && self.amount_tick == other.amount_tick
    }
}

impl Eq for DisplayPrecision {}

impl DisplayPrecision {
    pub fn from_catalogs(
        labels: AssetLabels,
        catalogs: impl IntoIterator<Item = (VenueRoute, Arc<[CatalogEntry]>)>,
    ) -> Result<Self, WalletError> {
        let catalogs: Vec<(VenueRoute, Arc<[CatalogEntry]>)> = catalogs.into_iter().collect();
        let cap: usize = catalogs.iter().map(|(_, entries)| entries.len()).sum();
        let mut listings: AHashMap<VenueListingKey, ListingTerms> = AHashMap::with_capacity(cap);
        let mut assets: AHashMap<AssetId, Tick> = AHashMap::with_capacity(cap);
        let mut listing_assets: AHashMap<VenueListingKey, AssetId> = AHashMap::with_capacity(cap);
        let mut quote_assets: Vec<AssetId> = Vec::with_capacity(cap);
        let mut pairs: AHashMap<(AssetId, AssetId), VenueListingKey> = AHashMap::with_capacity(cap);
        let mut listing_kinds: AHashMap<VenueListingKey, InstrumentKind> =
            AHashMap::with_capacity(cap);
        let mut settlement_assets: AHashMap<VenueListingKey, AssetId> =
            AHashMap::with_capacity(cap);
        let mut stable_assets: AHashSet<AssetId> = AHashSet::with_capacity(cap);

        for (route, catalog) in catalogs {
            for entry in catalog.iter() {
                let key = &entry.listing.key;
                if key.route != route {
                    return Err(WalletError::RouteMismatch { route });
                }
                let rules = &entry.snapshot.rules;
                let terms = ListingTerms {
                    precision: ListingPrecision::of(rules),
                    quote_asset: rules.common.price.quote_asset.clone(),
                    basis: rules.common.price.basis.clone(),
                };
                let qty_tick = terms.precision.quantity_tick;
                listings.insert(key.clone(), terms);
                listing_kinds.insert(key.clone(), entry.instrument.kind());
                match entry.instrument.terms() {
                    InstrumentTerms::Spot(spot) => {
                        assets
                            .entry(spot.base().clone())
                            .and_modify(|existing| *existing = (*existing).min(qty_tick))
                            .or_insert(qty_tick);
                        stable_assets.insert(spot.quote().clone());
                        listing_assets.insert(key.clone(), spot.base().clone());
                        settlement_assets.insert(key.clone(), spot.quote().clone());
                        pairs.insert((spot.base().clone(), spot.quote().clone()), key.clone());
                        if !quote_assets.contains(spot.quote()) {
                            quote_assets.push(spot.quote().clone());
                        }
                    }
                    InstrumentTerms::Perpetual(perp) => {
                        stable_assets.insert(perp.settlement_asset().clone());
                        settlement_assets.insert(key.clone(), perp.settlement_asset().clone());
                        if let Some(asset) = perp.underlying().reference().asset() {
                            listing_assets.insert(key.clone(), asset.clone());
                        }
                    }
                    InstrumentTerms::Future(_)
                    | InstrumentTerms::Option(_)
                    | InstrumentTerms::Outcome(_) => {}
                }
            }
        }

        Ok(Self {
            listings: Arc::new(listings),
            assets: Arc::new(assets),
            listing_assets: Arc::new(listing_assets),
            quote_assets: quote_assets.into(),
            pairs: Arc::new(pairs),
            listing_kinds: Arc::new(listing_kinds),
            settlement_assets: Arc::new(settlement_assets),
            stable_assets: Arc::new(stable_assets),
            labels,
            amount_tick: money_tick()?,
        })
    }

    pub fn money_only(labels: AssetLabels) -> Result<Self, WalletError> {
        Ok(Self {
            listings: Arc::new(AHashMap::new()),
            assets: Arc::new(AHashMap::new()),
            listing_assets: Arc::new(AHashMap::new()),
            quote_assets: Arc::from(Vec::new()),
            pairs: Arc::new(AHashMap::new()),
            listing_kinds: Arc::new(AHashMap::new()),
            settlement_assets: Arc::new(AHashMap::new()),
            stable_assets: Arc::new(AHashSet::new()),
            labels,
            amount_tick: money_tick()?,
        })
    }

    pub fn asset_label(&self, asset: &AssetId, lang: &LanguageState) -> SmolStr {
        self.labels
            .label(asset)
            .unwrap_or_else(|| lang.text("error.display.unknown_asset"))
    }

    pub fn listing_label(&self, listing: &VenueListingKey, lang: &LanguageState) -> SmolStr {
        self.listing_assets
            .get(listing)
            .and_then(|asset| self.labels.label(asset))
            .unwrap_or_else(|| lang.text("error.display.unknown_listing"))
    }

    pub fn listing_collateral_label(
        &self,
        listing: &VenueListingKey,
        lang: &LanguageState,
    ) -> SmolStr {
        match self.settlement_assets.get(listing) {
            Some(asset) => self.asset_label(asset, lang),
            None => SmolStr::new_static("-"),
        }
    }

    pub fn listing_kind(&self, listing: &VenueListingKey) -> InstrumentKind {
        self.listing_kinds
            .get(listing)
            .copied()
            .unwrap_or(InstrumentKind::Spot)
    }

    pub fn quantity_unit_label(
        &self,
        unit: &QuantityUnit,
        lang: &LanguageState,
    ) -> Option<SmolStr> {
        match unit {
            QuantityUnit::AssetUnits { asset } | QuantityUnit::Notional { asset } => {
                Some(self.asset_label(asset, lang))
            }
            QuantityUnit::Contracts => Some(SmolStr::new_static("contracts")),
            QuantityUnit::OutcomeTokens { .. } => None,
        }
    }

    pub fn format_asset_quantity(
        &self,
        asset: &AssetId,
        value: SignedQuantity,
    ) -> Result<SmolStr, WalletError> {
        let tick = if self.stable_assets.contains(asset) {
            self.amount_tick
        } else {
            self.asset_quantity_tick(asset)?
        };
        Ok(format_grouped_decimal(
            value.format_and_round_tick(tick).as_str(),
        ))
    }

    pub fn format_asset_price(
        &self,
        asset: &AssetId,
        value: Price,
    ) -> Result<SmolStr, WalletError> {
        let tick = if self.stable_assets.contains(asset) {
            self.amount_tick
        } else {
            self.asset_quantity_tick(asset)?
        };
        Ok(format_grouped_decimal(
            value.format_and_round_tick(tick).as_str(),
        ))
    }

    pub fn format_money_quantity(&self, value: Quantity) -> SmolStr {
        format_grouped_decimal(value.format_and_round_tick(self.amount_tick).as_str())
    }

    pub fn format_money_signed_quantity(&self, value: SignedQuantity) -> SmolStr {
        format_grouped_decimal(value.format_and_round_tick(self.amount_tick).as_str())
    }

    pub fn format_money_profit(&self, value: SignedQuantity) -> SmolStr {
        if value.is_zero() {
            return SmolStr::new_static("0");
        }
        let formatted =
            format_grouped_decimal(value.format_and_round_tick(self.amount_tick).as_str());
        if value.inner().is_positive() {
            format_smolstr!("+{formatted}")
        } else {
            formatted
        }
    }

    pub fn format_profit_or_loss(&self, value: ProfitOrLoss) -> SmolStr {
        self.format_money_profit(SignedQuantity::from_inner(value.inner()))
    }

    pub fn format_listing_price(
        &self,
        listing: &VenueListingKey,
        value: Price,
    ) -> Result<SmolStr, WalletError> {
        let tick = self.listing_terms(listing)?.precision.price_tick;
        Ok(format_grouped_decimal(
            value.format_and_round_tick(tick).as_str(),
        ))
    }

    pub fn format_listing_quantity(
        &self,
        listing: &VenueListingKey,
        value: Quantity,
    ) -> Result<SmolStr, WalletError> {
        let tick = self.listing_terms(listing)?.precision.quantity_tick;
        Ok(format_grouped_decimal(
            value.format_and_round_tick(tick).as_str(),
        ))
    }

    pub fn format_listing_signed_quantity(
        &self,
        listing: &VenueListingKey,
        value: SignedQuantity,
    ) -> Result<SmolStr, WalletError> {
        let tick = self.listing_terms(listing)?.precision.quantity_tick;
        Ok(format_grouped_decimal(
            value.format_and_round_tick(tick).as_str(),
        ))
    }

    fn listing_asset(&self, listing: &VenueListingKey) -> Option<&AssetId> {
        self.listing_assets.get(listing)
    }

    fn listing_quote_asset(&self, listing: &VenueListingKey) -> Option<&AssetId> {
        Some(&self.listings.get(listing)?.quote_asset)
    }

    fn listing_price_basis(&self, listing: &VenueListingKey) -> Option<&PriceBasis> {
        Some(&self.listings.get(listing)?.basis)
    }

    fn pair_listing(&self, base: &AssetId, quote: &AssetId) -> Option<&VenueListingKey> {
        self.pairs.get(&(base.clone(), quote.clone()))
    }

    fn quote_priority(&self, asset: &AssetId) -> Option<usize> {
        self.quote_assets.iter().position(|quote| quote == asset)
    }

    fn asset_quantity_tick(&self, asset: &AssetId) -> Result<Tick, WalletError> {
        self.assets.get(asset).copied().ok_or(WalletError::Codec {
            operation: "display a Hyperliquid asset not listed in catalog",
        })
    }

    fn listing_terms(&self, listing: &VenueListingKey) -> Result<ListingTerms, WalletError> {
        self.listings
            .get(listing)
            .cloned()
            .ok_or_else(|| WalletError::ListingMissing {
                route: listing.route.clone(),
                listing: Box::new(listing.clone()),
            })
    }

    fn validate_detail(&self, data: &DetailData) -> Result<(), WalletError> {
        match data {
            DetailData::Spot(snapshot) => {
                for row in snapshot
                    .rows
                    .iter()
                    .filter(|row| !self.stable_assets.contains(&row.asset))
                {
                    self.asset_quantity_tick(&row.asset)?;
                }
            }
            DetailData::Perpetual(state) => {
                for position in &state.positions {
                    self.listing_terms(&position.listing)?;
                }
            }
            DetailData::OpenOrders(orders) => {
                for order in orders {
                    self.listing_terms(&order.listing)?;
                }
            }
            DetailData::Trades(fills) => {
                for fill in fills {
                    self.listing_terms(&fill.listing)?;
                }
            }
            DetailData::HistoricalOrders(orders) => {
                for order in orders {
                    self.listing_terms(&order.listing)?;
                }
            }
            DetailData::Ledger(_) => {}
        }
        Ok(())
    }
}

fn money_tick() -> Result<Tick, WalletError> {
    Tick::from_inner(10_000_000_000_000_000).map_err(|_| WalletError::Codec {
        operation: "index Hyperliquid wallet money precision",
    })
}

pub fn format_grouped_decimal(value: &str) -> SmolStr {
    let (sign, unsigned) = value
        .strip_prefix('-')
        .map_or(("", value), |rest| ("-", rest));
    let (integer, fraction) = unsigned
        .split_once('.')
        .map_or((unsigned, None), |(int_part, frac)| (int_part, Some(frac)));
    let mut formatted = String::with_capacity(value.len() + integer.len() / 3);
    formatted.push_str(sign);
    for (idx, ch) in integer.chars().enumerate() {
        if idx > 0 && (integer.len() - idx).is_multiple_of(3) {
            formatted.push(',');
        }
        formatted.push(ch);
    }
    if let Some(frac) = fraction {
        formatted.push('.');
        formatted.push_str(frac);
    }
    SmolStr::new(formatted)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountSummary {
    pub spot_value: Option<Quantity>,
    pub perpetual_value: Option<Quantity>,
    pub unrealized_pnl: Option<ProfitOrLoss>,
}

impl AccountSummary {
    pub fn from_states(
        spot: &HyperliquidSpotState,
        perpetual: &HyperliquidPerpetualState,
        pairs: &[HyperliquidSpotPair],
        contexts: &[HyperliquidAssetContext],
        precision: &DisplayPrecision,
    ) -> Self {
        let spot_val = compute_spot_value(spot, pairs, contexts, precision);
        let (perp_val, upnl) = compute_perpetual_values(perpetual, contexts, precision);
        Self {
            spot_value: spot_val,
            perpetual_value: perp_val,
            unrealized_pnl: upnl,
        }
    }
}

fn compute_spot_value(
    state: &HyperliquidSpotState,
    pairs: &[HyperliquidSpotPair],
    contexts: &[HyperliquidAssetContext],
    precision: &DisplayPrecision,
) -> Option<Quantity> {
    let mut total = SignedQuantity::ZERO;
    let mut saw_priced = false;
    for balance in &state.balances {
        let Some((price, _)) = spot_asset_price(&balance.asset, pairs, contexts, precision) else {
            continue;
        };
        let value = balance.total.checked_mul_price(price.value)?;
        total = total.checked_add(value)?;
        saw_priced = true;
    }
    if !saw_priced && !state.balances.is_empty() {
        return None;
    }
    (total.inner() >= 0).then(|| Quantity::from_inner(total.inner() as u128))
}

fn signed_position_size(position: &HyperliquidPerpetualPosition) -> SignedQuantity {
    let magnitude = SignedQuantity::from_inner(
        i128::try_from(position.size.value.inner()).unwrap_or(i128::MAX),
    );
    match position.direction {
        PositionDirection::Long => magnitude,
        PositionDirection::Short => magnitude.checked_neg().unwrap_or(magnitude),
    }
}

fn compute_perpetual_values(
    state: &HyperliquidPerpetualState,
    contexts: &[HyperliquidAssetContext],
    precision: &DisplayPrecision,
) -> (Option<Quantity>, Option<ProfitOrLoss>) {
    if state.positions.is_empty() {
        return (Some(Quantity::ZERO), Some(ProfitOrLoss::ZERO));
    }
    let mut value = Quantity::ZERO;
    let mut pnl = ProfitOrLoss::ZERO;
    let mut saw_value = false;
    let mut saw_pnl = false;
    for position in &state.positions {
        let live_price = listing_context_price(contexts, precision, &position.listing)
            .map(|(price, _)| price)
            .or_else(|| position.mark_price.clone());

        if let Some(price) = live_price {
            if let Some(notional) = position.size.value.checked_mul_price(price.value)
                && let Some(next) = value.checked_add(notional)
            {
                value = next;
                saw_value = true;
            }
            if let Some(entry) = position.entry_price.as_ref() {
                let signed_pnl = if price.value >= entry.value {
                    price
                        .value
                        .checked_sub(entry.value)
                        .and_then(|delta| signed_position_size(position).checked_mul_price(delta))
                } else {
                    entry
                        .value
                        .checked_sub(price.value)
                        .and_then(|delta| signed_position_size(position).checked_mul_price(delta))
                        .and_then(SignedQuantity::checked_neg)
                };
                if let Some(signed_pnl) = signed_pnl {
                    let signed = ProfitOrLoss::from_inner(signed_pnl.inner());
                    if let Some(next_pnl) = pnl.checked_add(signed) {
                        pnl = next_pnl;
                        saw_pnl = true;
                    }
                }
            }
        } else {
            if let Some(pos_val) = position.position_value.as_ref()
                && pos_val.value.inner() >= 0
                && let Some(next) =
                    value.checked_add(Quantity::from_inner(pos_val.value.inner() as u128))
            {
                value = next;
                saw_value = true;
            }
            let raw_pnl = ProfitOrLoss::from_inner(position.unrealized_pnl.value.inner());
            if let Some(next_pnl) = pnl.checked_add(raw_pnl) {
                pnl = next_pnl;
                saw_pnl = true;
            }
        }
    }
    (saw_value.then_some(value), saw_pnl.then_some(pnl))
}

fn listing_context_price(
    contexts: &[HyperliquidAssetContext],
    precision: &DisplayPrecision,
    listing: &VenueListingKey,
) -> Option<(MarketPrice, VenueListingKey)> {
    let asset = precision.listing_asset(listing)?;
    let quoted = match contexts.iter().find(|ctx| &ctx.listing == listing) {
        Some(ctx) => ctx,
        None => {
            let mut same_asset = contexts.iter().filter(|ctx| {
                precision
                    .listing_asset(&ctx.listing)
                    .is_some_and(|ctx_asset| ctx_asset == asset)
            });
            let only = same_asset.next()?;
            if same_asset.next().is_some() {
                return None;
            }
            only
        }
    };
    let val = quoted.mark_price.as_ref().or(quoted.mid_price.as_ref())?;
    let price = MarketPrice {
        value: val.value,
        quote_asset: precision.listing_quote_asset(&quoted.listing)?.clone(),
        basis: precision.listing_price_basis(&quoted.listing)?.clone(),
    };
    Some((price, quoted.listing.clone()))
}

fn spot_asset_price(
    asset: &AssetId,
    pairs: &[HyperliquidSpotPair],
    contexts: &[HyperliquidAssetContext],
    precision: &DisplayPrecision,
) -> Option<(MarketPrice, Option<VenueListingKey>)> {
    if precision.stable_assets.contains(asset) {
        return Some((
            MarketPrice {
                value: Price::from(1_u8),
                quote_asset: asset.clone(),
                basis: PriceBasis::PerAssetUnit,
            },
            None,
        ));
    }
    let mut candidates: Vec<(usize, (MarketPrice, VenueListingKey))> = pairs
        .iter()
        .filter(|pair| &pair.base_token == asset)
        .filter_map(|pair| {
            let priority = precision.quote_priority(&pair.quote_token)?;
            let listing = precision.pair_listing(&pair.base_token, &pair.quote_token)?;
            let price = listing_context_price(contexts, precision, listing)?;
            Some((priority, price))
        })
        .collect();
    candidates.sort_unstable_by_key(|(priority, _)| *priority);
    let first = candidates.first()?;
    let priority = first.0;
    if candidates
        .iter()
        .filter(|(cand, _)| *cand == priority)
        .count()
        > 1
    {
        return None;
    }
    Some((first.1.0.clone(), Some(first.1.1.clone())))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalletOverviewSnapshot {
    pub summary: AccountSummary,
    pub precision: DisplayPrecision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineSnapshot {
    pub window_start: i64,
    pub window_end: i64,
    pub fills: Arc<[HyperliquidUserFill]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpotBalanceRow {
    pub asset: AssetId,
    pub total: SignedQuantity,
    pub value: Option<SignedQuantity>,
    pub price: Option<MarketPrice>,
    pub price_listing: Option<VenueListingKey>,
    pub asset_share: Option<SmolStr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpotSnapshot {
    pub rows: Arc<[SpotBalanceRow]>,
    pub pairs: Arc<[HyperliquidSpotPair]>,
}

impl SpotSnapshot {
    pub fn new(
        mut state: HyperliquidSpotState,
        pairs: Vec<HyperliquidSpotPair>,
        contexts: Vec<HyperliquidAssetContext>,
        precision: &DisplayPrecision,
    ) -> Result<Self, WalletError> {
        state.balances.retain(|balance| {
            precision.assets.contains_key(&balance.asset)
                || precision.stable_assets.contains(&balance.asset)
        });
        let rows: Vec<SpotBalanceRow> = state
            .balances
            .into_iter()
            .map(|balance| SpotBalanceRow {
                asset: balance.asset,
                total: balance.total,
                value: None,
                price: None,
                price_listing: None,
                asset_share: None,
            })
            .collect();
        let mut snapshot = Self {
            rows: rows.into(),
            pairs: pairs.into(),
        };
        snapshot.apply_contexts(&contexts, precision)?;
        Ok(snapshot)
    }

    pub fn apply_contexts(
        &mut self,
        contexts: &[HyperliquidAssetContext],
        precision: &DisplayPrecision,
    ) -> Result<(), WalletError> {
        let mut rows = self.rows.to_vec();
        let mut total_value = SignedQuantity::ZERO;
        for row in &mut rows {
            let priced = spot_asset_price(&row.asset, &self.pairs, contexts, precision);
            let value = priced
                .as_ref()
                .map(|(price, _)| {
                    row.total
                        .checked_mul_price(price.value)
                        .ok_or(WalletError::Codec {
                            operation: "calculate Hyperliquid spot balance value",
                        })
                })
                .transpose()?;
            if let Some(val) = value {
                total_value = total_value.checked_add(val).ok_or(WalletError::Codec {
                    operation: "calculate Hyperliquid spot total value",
                })?;
            }
            row.value = value;
            row.price_listing = priced.as_ref().and_then(|(_, listing)| listing.clone());
            row.price = priced.map(|(price, _)| price);
            row.asset_share = None;
        }
        if !total_value.is_zero() {
            for row in &mut rows {
                row.asset_share = row
                    .value
                    .map(|val| checked_percentage(val, total_value))
                    .transpose()?;
            }
        }
        self.rows = rows.into();
        Ok(())
    }
}

fn checked_percentage(
    value: SignedQuantity,
    total: SignedQuantity,
) -> Result<SmolStr, WalletError> {
    let hundredths = value
        .inner()
        .checked_mul(10_000)
        .and_then(|v| v.checked_div(total.inner()))
        .ok_or(WalletError::Codec {
            operation: "calculate Hyperliquid spot asset share",
        })?;
    let sign = if hundredths.is_negative() { "-" } else { "" };
    let magnitude = hundredths.unsigned_abs();
    let raw = format_smolstr!("{sign}{}.{:02}", magnitude / 100, magnitude % 100);
    Ok(format_smolstr!("{}%", format_grouped_decimal(raw.as_str())))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DetailData {
    Spot(SpotSnapshot),
    Perpetual(HyperliquidPerpetualState),
    OpenOrders(Vec<HyperliquidOpenOrder>),
    Trades(Vec<HyperliquidUserFill>),
    HistoricalOrders(Vec<HyperliquidHistoricalOrder>),
    Ledger(Vec<HyperliquidLedgerEvent>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetailSnapshot {
    pub data: DetailData,
    pub precision: DisplayPrecision,
}

impl DetailSnapshot {
    pub fn new(data: DetailData, precision: DisplayPrecision) -> Result<Self, WalletError> {
        precision.validate_detail(&data)?;
        Ok(Self { data, precision })
    }

    pub fn apply_contexts(
        &mut self,
        contexts: &[HyperliquidAssetContext],
    ) -> Result<(), WalletError> {
        let precision = &self.precision;
        match &mut self.data {
            DetailData::Spot(snapshot) => snapshot.apply_contexts(contexts, precision),
            DetailData::Perpetual(state) => {
                for position in &mut state.positions {
                    let Some((price, _)) =
                        listing_context_price(contexts, precision, &position.listing)
                    else {
                        continue;
                    };
                    position.mark_price = Some(price.clone());
                    let size = position.size.value;
                    position.position_value = size.checked_mul_price(price.value).and_then(|val| {
                        i128::try_from(val.inner()).ok().map(|signed| AssetAmount {
                            asset: price.quote_asset.clone(),
                            value: SignedQuantity::from_inner(signed),
                        })
                    });
                    if let Some(entry) = position.entry_price.clone() {
                        let pnl = if price.value >= entry.value {
                            price.value.checked_sub(entry.value).and_then(|delta| {
                                signed_position_size(position).checked_mul_price(delta)
                            })
                        } else {
                            entry
                                .value
                                .checked_sub(price.value)
                                .and_then(|delta| {
                                    signed_position_size(position).checked_mul_price(delta)
                                })
                                .and_then(SignedQuantity::checked_neg)
                        };
                        position.unrealized_pnl = AssetAmount {
                            asset: price.quote_asset,
                            value: pnl.unwrap_or(SignedQuantity::ZERO),
                        };
                    }
                }
                Ok(())
            }
            DetailData::OpenOrders(_)
            | DetailData::Trades(_)
            | DetailData::HistoricalOrders(_)
            | DetailData::Ledger(_) => Ok(()),
        }
    }
}

pub fn sort_and_limit_fills(mut fills: Vec<HyperliquidUserFill>) -> Vec<HyperliquidUserFill> {
    fills.sort_unstable_by(|left, right| {
        right
            .timestamp
            .cmp(&left.timestamp)
            .then_with(|| right.tid.cmp(&left.tid))
    });
    fills.truncate(MAX_HISTORY);
    fills
}

pub fn sort_and_limit_open_orders(
    mut orders: Vec<HyperliquidOpenOrder>,
) -> Vec<HyperliquidOpenOrder> {
    orders.sort_unstable_by(|left, right| {
        right
            .timestamp
            .cmp(&left.timestamp)
            .then_with(|| right.order_id.cmp(&left.order_id))
    });
    orders.truncate(MAX_HISTORY);
    orders
}

pub fn sort_and_limit_historical_orders(
    mut orders: Vec<HyperliquidHistoricalOrder>,
) -> Vec<HyperliquidHistoricalOrder> {
    orders.sort_unstable_by(|left, right| {
        right
            .timestamp
            .cmp(&left.timestamp)
            .then_with(|| right.order_id.cmp(&left.order_id))
    });
    orders.truncate(MAX_HISTORY);
    orders
}

pub fn sort_and_limit_ledger(
    mut events: Vec<HyperliquidLedgerEvent>,
) -> Vec<HyperliquidLedgerEvent> {
    events.sort_unstable_by_key(|event| std::cmp::Reverse(event.timestamp));
    events.truncate(MAX_HISTORY);
    events
}

pub fn now_millis() -> Option<i64> {
    let value = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis();
    i64::try_from(value).ok()
}

pub fn format_absolute_time(timestamp: i64, zone: UtcOffset) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp) * 1_000_000)
        .ok()
        .map(|dt| dt.to_offset(zone))
        .map_or_else(
            || SmolStr::new_static("--"),
            |dt| {
                format_smolstr!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                    dt.year(),
                    u8::from(dt.month()),
                    dt.day(),
                    dt.hour(),
                    dt.minute(),
                    dt.second()
                )
            },
        )
}

pub fn format_clock_time(timestamp: i64, zone: UtcOffset) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp) * 1_000_000)
        .ok()
        .map(|dt| dt.to_offset(zone))
        .map_or_else(
            || SmolStr::new_static("--"),
            |dt| format_smolstr!("{:02}:{:02}:{:02}", dt.hour(), dt.minute(), dt.second()),
        )
}

#[derive(Clone, Default)]
pub struct HyperliquidWalletWarm {
    pub overviews: AHashMap<WalletAddress, Arc<WalletOverviewSnapshot>>,
    pub timelines: AHashMap<WalletAddress, Arc<TimelineSnapshot>>,
    pub details: AHashMap<(WalletAddress, DetailTab), Arc<DetailSnapshot>>,
    pub page: WalletPage,
    pub overview_scroll_y: f32,
}
