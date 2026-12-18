use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use ahash::{AHashMap, AHashSet};
use data_core::{
    address::EvmAddress,
    decimal::{Decimal, format_decimal_places},
    error::LocalizedError as _,
};
use market_model::{
    error::MarketError,
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidHistoricalOrder, HyperliquidLedgerEvent,
        HyperliquidOpenOrder, HyperliquidPerpetualPosition, HyperliquidPerpetualState,
        HyperliquidSpotPair, HyperliquidSpotState, HyperliquidUserFill,
    },
    instrument::{CatalogSnapshot, InstrumentKind, ListingKey, QuantityKind},
    market::PositionSide,
    ports::CatalogReader,
    venue::{CapabilityId, VenueId, VenueRoute},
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
    #[error("route catalog mismatch for {route:?}")]
    RouteMismatch { route: VenueRoute },
    #[error("listing missing from catalog for {route:?}")]
    ListingMissing {
        route: VenueRoute,
        listing: Box<ListingKey>,
    },
    #[error("wallet data codec error during {operation}")]
    Codec { operation: &'static str },
    #[error("dex read failed for {route:?}: {source}")]
    DexRead {
        route: VenueRoute,
        source: MarketError,
    },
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
    Market(MarketError),
}

impl WalletError {
    pub fn localize(&self, lang: &LanguageState) -> SmolStr {
        let translate = lang.translate();
        let market = lang.text("venue.hyperliquid");
        match self {
            Self::RouteMismatch { route } => i18n::t!(
                translate,
                "widget.hyperliquid_wallet.error_route_mismatch",
                market = market,
                route = route_label(route, lang)
            ),
            Self::ListingMissing { route, .. } => i18n::t!(
                translate,
                "widget.hyperliquid_wallet.error_listing_missing",
                market = market,
                route = route_label(route, lang)
            ),
            Self::Codec { operation } => i18n::t!(
                translate,
                "widget.hyperliquid_wallet.error_codec",
                market = market,
                operation = operation
            ),
            Self::DexRead { route, source } => i18n::t!(
                translate,
                "widget.hyperliquid_wallet.error_dex_read",
                market = market,
                dex = route_label(route, lang),
                cause = localize_market_error(source, lang)
            ),
            Self::SubscriptionBufferFull {
                operation,
                capacity,
            } => i18n::t!(
                translate,
                "widget.hyperliquid_wallet.error_subscription_buffer_full",
                market = market,
                operation = operation,
                capacity = capacity
            ),
            Self::SubscriptionClosed => i18n::t!(
                translate,
                "widget.hyperliquid_wallet.error_subscription_closed",
                market = market
            ),
            Self::StreamClosed => i18n::t!(
                translate,
                "widget.hyperliquid_wallet.error_stream_closed",
                market = market
            ),
            Self::Market(err) => localize_market_error(err, lang),
        }
    }
}

pub fn localize_market_error(error: &MarketError, lang: &LanguageState) -> SmolStr {
    let key = error.i18n_key();
    match error {
        MarketError::Network { reason, .. } => lang.translate().format(key, &[("cause", reason)]),
        MarketError::Protocol { reason } | MarketError::InvalidRequest { reason } => {
            lang.translate().format(key, &[("operation", reason)])
        }
        _ => lang.text(key),
    }
}

pub fn route_label(route: &VenueRoute, lang: &LanguageState) -> SmolStr {
    let venue = lang.text(route.venue.display_name_key());
    format_smolstr!("{venue} · {}", route.scope.as_str())
}

pub fn hyperliquid_unloaded_notice(lang: &LanguageState) -> SmolStr {
    let market = lang.text("venue.hyperliquid");
    i18n::t!(
        lang.translate(),
        "window.market_participants.unloaded",
        market = market
    )
}

pub fn hyperliquid_wallet_routes(catalog: &dyn CatalogReader) -> Vec<VenueRoute> {
    let snapshot = catalog.snapshot();
    let mut routes: Vec<VenueRoute> = snapshot
        .scopes()
        .iter()
        .filter(|scope| {
            scope.route.venue == VenueId::Hyperliquid
                && scope.has_catalog
                && scope.capabilities.contains(CapabilityId::Wallet)
        })
        .map(|scope| scope.route.clone())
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
        address: EvmAddress,
        tab: DetailTab,
    },
}

#[derive(Clone, Debug, Default)]
pub struct WalletRouteKinds {
    spot: Vec<VenueRoute>,
    perpetual: Vec<VenueRoute>,
}

impl WalletRouteKinds {
    pub fn of(snapshot: &CatalogSnapshot, routes: &[VenueRoute]) -> Self {
        let mut kinds = Self::default();
        for route in routes {
            let is_spot = snapshot
                .listings_for_route(route)
                .any(|listing| listing.kind() == InstrumentKind::Spot);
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
    price_tick: Decimal,
    qty_step: Decimal,
    base: SmolStr,
    quote: SmolStr,
    kind: InstrumentKind,
    quantity_kind: QuantityKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayPrecision {
    listings: Arc<AHashMap<ListingKey, ListingTerms>>,
    assets: Arc<AHashMap<SmolStr, Decimal>>,
    quote_assets: Arc<[SmolStr]>,
    pairs: Arc<AHashMap<(SmolStr, SmolStr), ListingKey>>,
    stable_assets: Arc<AHashSet<SmolStr>>,
    amount_tick: Decimal,
}

impl DisplayPrecision {
    pub fn from_snapshot(
        snapshot: &CatalogSnapshot,
        routes: &[VenueRoute],
    ) -> Result<Self, WalletError> {
        let cap = snapshot.listings().len();
        let mut listings: AHashMap<ListingKey, ListingTerms> = AHashMap::with_capacity(cap);
        let mut assets: AHashMap<SmolStr, Decimal> = AHashMap::with_capacity(cap);
        let mut quote_assets: Vec<SmolStr> = Vec::with_capacity(cap);
        let mut pairs: AHashMap<(SmolStr, SmolStr), ListingKey> = AHashMap::with_capacity(cap);
        let mut stable_assets: AHashSet<SmolStr> = AHashSet::with_capacity(cap);

        for route in routes {
            for info in snapshot.listings_for_route(route) {
                if &info.key.route != route {
                    return Err(WalletError::RouteMismatch {
                        route: route.clone(),
                    });
                }
                let qty_tick = info.qty_step;
                let base = SmolStr::new(info.base());
                let quote = SmolStr::new(info.quote());
                let kind = info.kind();
                listings.insert(
                    info.key.clone(),
                    ListingTerms {
                        price_tick: info.price_tick,
                        qty_step: qty_tick,
                        base: base.clone(),
                        quote: quote.clone(),
                        kind,
                        quantity_kind: info.quantity_kind,
                    },
                );
                match kind {
                    InstrumentKind::Spot => {
                        assets
                            .entry(base.clone())
                            .and_modify(|existing| *existing = (*existing).min(qty_tick))
                            .or_insert(qty_tick);
                        stable_assets.insert(quote.clone());
                        pairs.insert((base, quote.clone()), info.key.clone());
                        if !quote_assets.contains(&quote) {
                            quote_assets.push(quote);
                        }
                    }
                    InstrumentKind::Perpetual | InstrumentKind::Future | InstrumentKind::Option => {
                        stable_assets.insert(quote);
                    }
                    InstrumentKind::Outcome => {}
                }
            }
        }

        Ok(Self {
            listings: Arc::new(listings),
            assets: Arc::new(assets),
            quote_assets: quote_assets.into(),
            pairs: Arc::new(pairs),
            stable_assets: Arc::new(stable_assets),
            amount_tick: money_tick(),
        })
    }

    pub fn money_only() -> Self {
        Self {
            listings: Arc::new(AHashMap::new()),
            assets: Arc::new(AHashMap::new()),
            quote_assets: Arc::from(Vec::new()),
            pairs: Arc::new(AHashMap::new()),
            stable_assets: Arc::new(AHashSet::new()),
            amount_tick: money_tick(),
        }
    }

    pub fn asset_label(&self, asset: &str, lang: &LanguageState) -> SmolStr {
        if asset.is_empty() {
            lang.text("error.display.unknown_asset")
        } else {
            SmolStr::new(asset)
        }
    }

    pub fn listing_label(&self, listing: &ListingKey) -> SmolStr {
        listing.symbol.clone()
    }

    pub fn listing_quote_label(&self, listing: &ListingKey, lang: &LanguageState) -> SmolStr {
        self.listings
            .get(listing)
            .map(|t| t.quote.clone())
            .unwrap_or_else(|| lang.text("error.display.unknown_asset"))
    }

    pub fn listing_collateral_label(&self, listing: &ListingKey) -> SmolStr {
        match self.listings.get(listing) {
            Some(terms) => terms.quote.clone(),
            None => SmolStr::new_static("-"),
        }
    }

    pub fn listing_kind(&self, listing: &ListingKey) -> InstrumentKind {
        self.listings
            .get(listing)
            .map(|t| t.kind)
            .unwrap_or(InstrumentKind::Spot)
    }

    pub fn listing_quantity_unit_label(&self, listing: &ListingKey) -> Option<SmolStr> {
        let terms = self.listings.get(listing)?;
        match terms.quantity_kind {
            QuantityKind::BaseUnits => Some(terms.base.clone()),
            QuantityKind::QuoteNotional | QuantityKind::OutcomeShares => None,
            QuantityKind::Contracts => Some(SmolStr::new_static("contracts")),
        }
    }

    pub fn format_asset_quantity(
        &self,
        asset: &str,
        value: Decimal,
    ) -> Result<SmolStr, WalletError> {
        let tick = if self.stable_assets.contains(asset) {
            self.amount_tick
        } else {
            self.asset_quantity_tick(asset)?
        };
        Ok(format_decimal_with_tick(value, tick))
    }

    pub fn format_asset_price(&self, asset: &str, value: Decimal) -> Result<SmolStr, WalletError> {
        let tick = if self.stable_assets.contains(asset) {
            self.amount_tick
        } else {
            self.asset_quantity_tick(asset)?
        };
        Ok(format_decimal_with_tick(value, tick))
    }

    pub fn format_money(&self, value: Decimal) -> SmolStr {
        format_decimal_with_tick(value, self.amount_tick)
    }

    pub fn format_money_profit(&self, value: Decimal) -> SmolStr {
        if value.is_zero() {
            return SmolStr::new_static("0");
        }
        let formatted = format_decimal_with_tick(value, self.amount_tick);
        if value > Decimal::ZERO {
            format_smolstr!("+{formatted}")
        } else {
            formatted
        }
    }

    pub fn format_listing_price(
        &self,
        listing: &ListingKey,
        value: Decimal,
    ) -> Result<SmolStr, WalletError> {
        let tick = self.listing_terms(listing)?.price_tick;
        Ok(format_decimal_with_tick(value, tick))
    }

    pub fn format_listing_quantity(
        &self,
        listing: &ListingKey,
        value: Decimal,
    ) -> Result<SmolStr, WalletError> {
        let tick = self.listing_terms(listing)?.qty_step;
        Ok(format_decimal_with_tick(value, tick))
    }

    fn listing_asset(&self, listing: &ListingKey) -> Option<&str> {
        self.listings.get(listing).map(|t| t.base.as_str())
    }

    fn pair_listing(&self, base: &str, quote: &str) -> Option<&ListingKey> {
        self.pairs.get(&(SmolStr::new(base), SmolStr::new(quote)))
    }

    fn quote_priority(&self, asset: &str) -> Option<usize> {
        self.quote_assets
            .iter()
            .position(|quote| quote.as_str() == asset)
    }

    fn asset_quantity_tick(&self, asset: &str) -> Result<Decimal, WalletError> {
        self.assets.get(asset).copied().ok_or(WalletError::Codec {
            operation: "display a Hyperliquid asset not listed in catalog",
        })
    }

    fn listing_terms(&self, listing: &ListingKey) -> Result<&ListingTerms, WalletError> {
        self.listings
            .get(listing)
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
                    self.asset_quantity_tick(row.asset.as_str())?;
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

const fn money_tick() -> Decimal {
    Decimal::from_parts(1, 0, 0, false, 2)
}

fn format_decimal_with_tick(value: Decimal, tick: Decimal) -> SmolStr {
    if tick <= Decimal::ZERO {
        return format_grouped_decimal(format_smolstr!("{}", value.normalize()).as_str());
    }
    let norm = tick.normalize();
    let places = norm.scale();
    let snapped = if norm.mantissa() == 1 {
        value
    } else {
        value
            .checked_div(tick)
            .and_then(|q| q.round().checked_mul(tick))
            .unwrap_or(value)
    };
    format_grouped_decimal(format_decimal_places(snapped, places).as_str())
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
    pub spot_value: Option<Decimal>,
    pub perpetual_value: Option<Decimal>,
    pub unrealized_pnl: Option<Decimal>,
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
) -> Option<Decimal> {
    let mut total = Decimal::ZERO;
    let mut saw_priced = false;
    for balance in &state.balances {
        let Some((price, _)) = spot_asset_price(balance.asset.as_str(), pairs, contexts, precision)
        else {
            continue;
        };
        let value = balance.total.checked_mul(price)?;
        total = total.checked_add(value)?;
        saw_priced = true;
    }
    if !saw_priced && !state.balances.is_empty() {
        return None;
    }
    (total >= Decimal::ZERO).then_some(total)
}

fn signed_position_size(position: &HyperliquidPerpetualPosition) -> Decimal {
    let magnitude = position.size.abs();
    match position.side {
        PositionSide::Long => magnitude,
        PositionSide::Short => -magnitude,
    }
}

fn compute_perpetual_values(
    state: &HyperliquidPerpetualState,
    contexts: &[HyperliquidAssetContext],
    precision: &DisplayPrecision,
) -> (Option<Decimal>, Option<Decimal>) {
    if state.positions.is_empty() {
        return (Some(Decimal::ZERO), Some(Decimal::ZERO));
    }
    let mut value = Decimal::ZERO;
    let mut pnl = Decimal::ZERO;
    let mut saw_value = false;
    let mut saw_pnl = false;
    for position in &state.positions {
        let live_price = listing_context_price(contexts, precision, &position.listing)
            .map(|(price, _)| price)
            .or(position.mark_price);

        if let Some(price) = live_price {
            if let Some(notional) = position.size.abs().checked_mul(price)
                && let Some(next) = value.checked_add(notional)
            {
                value = next;
                saw_value = true;
            }
            if let Some(entry) = position.entry_price
                && let Some(delta) = price.checked_sub(entry)
                && let Some(signed_pnl) = signed_position_size(position).checked_mul(delta)
                && let Some(next_pnl) = pnl.checked_add(signed_pnl)
            {
                pnl = next_pnl;
                saw_pnl = true;
            }
        } else {
            if let Some(pos_val) = position.position_value
                && pos_val >= Decimal::ZERO
                && let Some(next) = value.checked_add(pos_val)
            {
                value = next;
                saw_value = true;
            }
            if let Some(next_pnl) = pnl.checked_add(position.unrealized_pnl) {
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
    listing: &ListingKey,
) -> Option<(Decimal, ListingKey)> {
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
    let price = quoted.mark_price.or(quoted.mid_price)?;
    Some((price, quoted.listing.clone()))
}

fn spot_asset_price(
    asset: &str,
    pairs: &[HyperliquidSpotPair],
    contexts: &[HyperliquidAssetContext],
    precision: &DisplayPrecision,
) -> Option<(Decimal, Option<ListingKey>)> {
    if precision.stable_assets.contains(asset) {
        return Some((Decimal::ONE, None));
    }
    let mut candidates: Vec<(usize, (Decimal, ListingKey))> = pairs
        .iter()
        .filter(|pair| pair.base.as_str() == asset)
        .filter_map(|pair| {
            let priority = precision.quote_priority(pair.quote.as_str())?;
            let listing = precision.pair_listing(pair.base.as_str(), pair.quote.as_str())?;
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
    Some((first.1.0, Some(first.1.1.clone())))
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
    pub asset: SmolStr,
    pub total: Decimal,
    pub value: Option<Decimal>,
    pub price: Option<Decimal>,
    pub price_listing: Option<ListingKey>,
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
        let mut total_value = Decimal::ZERO;
        for row in &mut rows {
            let priced = spot_asset_price(row.asset.as_str(), &self.pairs, contexts, precision);
            let value = priced
                .as_ref()
                .map(|(price, _)| {
                    row.total.checked_mul(*price).ok_or(WalletError::Codec {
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

fn checked_percentage(value: Decimal, total: Decimal) -> Result<SmolStr, WalletError> {
    let pct = value
        .checked_mul(Decimal::from(100))
        .and_then(|v| v.checked_div(total))
        .ok_or(WalletError::Codec {
            operation: "calculate Hyperliquid spot asset share",
        })?;
    Ok(format_smolstr!(
        "{}%",
        format_grouped_decimal(format_decimal_places(pct, 2).as_str())
    ))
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
                    position.mark_price = Some(price);
                    position.position_value = position.size.abs().checked_mul(price);
                    if let Some(entry) = position.entry_price {
                        position.unrealized_pnl = price
                            .checked_sub(entry)
                            .and_then(|delta| signed_position_size(position).checked_mul(delta))
                            .unwrap_or(Decimal::ZERO);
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
    pub overviews: AHashMap<EvmAddress, Arc<WalletOverviewSnapshot>>,
    pub timelines: AHashMap<EvmAddress, Arc<TimelineSnapshot>>,
    pub details: AHashMap<(EvmAddress, DetailTab), Arc<DetailSnapshot>>,
    pub page: WalletPage,
    pub overview_scroll_y: f32,
}
