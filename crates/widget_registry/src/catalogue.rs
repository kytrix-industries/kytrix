use widget::registry::{WidgetRegistry, WidgetRegistryError};

pub fn build_registry() -> Result<WidgetRegistry, WidgetRegistryError> {
    let mut registry = WidgetRegistry::new();

    registry.register_widget::<widget_candlestick::CandlestickWidget>()?;
    registry.register_widget::<widget_order_book::OrderBookWidget>()?;
    registry.register_widget::<widget_market_trades::MarketTradesWidget>()?;
    registry.register_widget::<widget_watchlist::WatchlistWidget>()?;
    registry.register_widget::<widget_liquidations::LiquidationsWidget>()?;
    registry.register_widget::<widget_volume_heatmap::VolumeHeatmapWidget>()?;

    registry.register_widget::<widget_perpetual_metrics::OpenInterestWidget>()?;
    registry.register_widget::<widget_perpetual_metrics::TopTraderAccountRatioWidget>()?;
    registry.register_widget::<widget_perpetual_metrics::TopTraderPositionRatioWidget>()?;
    registry.register_widget::<widget_perpetual_metrics::LongShortAccountRatioWidget>()?;
    registry.register_widget::<widget_perpetual_metrics::TakerVolumeWidget>()?;

    registry.register_widget::<widget_crypto_etf::CryptoEtfWidget>()?;
    registry.register_widget::<widget_market_indices::MarketIndicesWidget>()?;
    registry.register_widget::<widget_fear_and_greed::FearAndGreedWidget>()?;
    registry.register_widget::<widget_prediction_market::PredictionMarketWidget>()?;
    registry.register_widget::<widget_economic_calendar::EconomicCalendarWidget>()?;

    registry.register_widget::<widget_ethereum_wallet::EthereumWalletWidget>()?;
    registry.register_widget::<widget_solana_wallet::SolanaWalletWidget>()?;
    registry.register_widget::<widget_hyperliquid_wallet::HyperliquidWalletWidget>()?;

    registry.register_widget::<widget_news::NewsWidget>()?;
    registry.register_widget::<widget_x_feed::XFeedWidget>()?;
    registry.register_widget::<widget_shipping_chokepoints::ShippingChokepointsWidget>()?;
    registry.register_widget::<widget_pentagon_pizza_index::PentagonPizzaIndexWidget>()?;

    Ok(registry)
}

pub fn registry() -> Result<WidgetRegistry, WidgetRegistryError> {
    build_registry()
}
