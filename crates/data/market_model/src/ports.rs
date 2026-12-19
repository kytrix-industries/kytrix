use std::sync::Arc;

use data_core::{address::EvmAddress, download::BoxFuture, stream::DataStream, time::UnixMillis};
use tokio::sync::watch;

use crate::{
    error::{MarketError, VenueLoadState},
    hyperliquid::{
        HyperliquidHistoricalOrder, HyperliquidLedgerEvent, HyperliquidOpenOrder,
        HyperliquidPerpetualState, HyperliquidSpotPair, HyperliquidSpotState, HyperliquidUserFill,
        HyperliquidWalletUpdate,
    },
    instrument::{CatalogSnapshot, ListingKey},
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, StatsQuery, TakerVolumePoint,
        Ticker, TimeFrame,
    },
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries,
    },
    venue::{VenueId, VenueRoute},
};

pub trait VenueDirectory: Send + Sync {
    fn venues(&self) -> Vec<VenueId>;
    fn venue_state(&self, venue: VenueId) -> VenueLoadState;
    fn is_loaded(&self, venue: VenueId) -> bool {
        matches!(self.venue_state(venue), VenueLoadState::Loaded)
    }
    fn subscribe_states(&self) -> watch::Receiver<Arc<[(VenueId, VenueLoadState)]>>;
    fn needs_credentials(&self, venue: VenueId) -> bool;
    fn load(&self, venue: VenueId) -> BoxFuture<'_, Result<(), MarketError>>;
    fn cancel_load(&self, venue: VenueId);
    fn disconnect(&self, venue: VenueId) -> BoxFuture<'_, ()>;
    fn probe_idle_venues(&self) {}
}

pub trait CatalogReader: Send + Sync {
    fn snapshot(&self) -> Arc<CatalogSnapshot>;
    fn subscribe_generation(&self) -> watch::Receiver<u64>;
    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError>;
    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError>;
    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError>;
}

pub trait MarketDataSource: Send + Sync {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>>;
    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>>;

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>>;
    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>>;

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>>;
    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>>;

    fn subscribe_force_orders(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>>;

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>>;
    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>>;
    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>>;

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>>;
    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>>;
    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>>;
    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>>;
    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>>;

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>>;
    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>>;
    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>>;
    fn subscribe_prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>>;
    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>>;
    fn subscribe_prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>>;
}

pub trait HyperliquidWalletSource: Send + Sync {
    fn spot_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidSpotState, MarketError>>;
    fn perpetual_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPerpetualState, MarketError>>;
    fn spot_pairs(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidSpotPair>, MarketError>>;
    fn open_orders(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidOpenOrder>, MarketError>>;
    fn historical_orders(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidHistoricalOrder>, MarketError>>;
    fn user_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        aggregate_by_time: bool,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidUserFill>, MarketError>>;
    fn user_fills_by_time(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidUserFill>, MarketError>>;
    fn user_ledger(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidLedgerEvent>, MarketError>>;
    fn subscribe_user_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;
    fn subscribe_user_ledger(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;
    fn subscribe_fast_contexts(
        &self,
        routes: Vec<VenueRoute>,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;
}
