use widget::registry::{WidgetRegistry, WidgetRegistryError};

pub fn build_registry() -> Result<WidgetRegistry, WidgetRegistryError> {
    let mut registry = WidgetRegistry::new();

    registry.register_widget::<widget_candlestick::widget::CandlestickWidget>()?;
    registry.register_widget::<widget_order_book::widget::OrderBookWidget>()?;
    registry.register_widget::<widget_market_trades::widget::MarketTradesWidget>()?;
    registry.register_widget::<widget_watchlist::widget::WatchlistWidget>()?;
    registry.register_widget::<widget_liquidations::widget::LiquidationsWidget>()?;
    registry.register_widget::<widget_volume_heatmap::widget::VolumeHeatmapWidget>()?;

    registry.register_widget::<widget_perpetual_metrics::widget::OpenInterestWidget>()?;
    registry.register_widget::<widget_perpetual_metrics::widget::TopTraderAccountRatioWidget>()?;
    registry.register_widget::<widget_perpetual_metrics::widget::TopTraderPositionRatioWidget>()?;
    registry.register_widget::<widget_perpetual_metrics::widget::LongShortAccountRatioWidget>()?;
    registry.register_widget::<widget_perpetual_metrics::widget::TakerVolumeWidget>()?;

    registry.register_widget::<widget_crypto_etf::widget::CryptoEtfWidget>()?;
    registry.register_widget::<widget_market_indices::widget::MarketIndicesWidget>()?;
    registry.register_widget::<widget_fear_and_greed::widget::FearAndGreedWidget>()?;
    registry.register_widget::<widget_prediction_market::widget::PredictionMarketWidget>()?;
    registry.register_widget::<widget_economic_calendar::widget::EconomicCalendarWidget>()?;

    registry.register_widget::<widget_ethereum_wallet::widget::EthereumWalletWidget>()?;
    registry.register_widget::<widget_solana_wallet::widget::SolanaWalletWidget>()?;
    registry.register_widget::<widget_hyperliquid_wallet::widget::HyperliquidWalletWidget>()?;

    registry.register_widget::<widget_news::widget::NewsWidget>()?;
    registry.register_widget::<widget_x_feed::widget::XFeedWidget>()?;
    registry.register_widget::<widget_shipping_chokepoints::widget::ShippingChokepointsWidget>()?;
    registry.register_widget::<widget_pentagon_pizza_index::widget::PentagonPizzaIndexWidget>()?;

    Ok(registry)
}

pub fn registry() -> Result<WidgetRegistry, WidgetRegistryError> {
    build_registry()
}
