mod error;
pub mod hyperliquid;
mod instrument;
mod market;
mod ports;
mod prediction;
mod venue;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

#[cfg(test)]
mod market_model_tests;

pub use error::{MarketError, VenueLoadState};
pub use instrument::{
    CatalogSnapshot, ContractDate, Instrument, InstrumentKind, InstrumentSelection, ListingInfo,
    ListingKey, ListingStatus, OptionKind, QuantityKind,
};
pub use market::{
    Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
    OpenInterestPoint, OrderBookLevel, OrderBookSnapshot, OrderBookUpdate, PositionSide,
    StatisticsTimeFrame, StatsQuery, TakerVolumePoint, Ticker, TimeFrame, TradeSide,
};
pub use ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory};
pub use prediction::{
    PredictionCategory, PredictionEventCard, PredictionEventDetail, PredictionEventRef,
    PredictionEventsPage, PredictionEventsQuery, PredictionLeg, PredictionLegRef, PredictionMarket,
    PredictionMarketRef, PredictionOptionSummary, PredictionOrderBook, PredictionOrderBookUpdate,
    PredictionPricePoint, PredictionRange, PredictionSeries,
};
pub use venue::{
    BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
    HYPERLIQUID_CORE_SPOT, LONGBRIDGE_US, OKX_SPOT, OKX_SWAP, POLYMARKET_PREDICT, ScopeDescriptor,
    VenueDescriptor, VenueId, VenueRoute, VenueScope, supported_venues, venue_descriptor,
    venue_requires_credentials, venues_supporting,
};
