use widget::registry::{WidgetRegistry, WidgetRegistryError};

pub fn build_registry() -> Result<WidgetRegistry, WidgetRegistryError> {
    let mut registry = WidgetRegistry::new();

    registry.register_widget::<candlestick::CandlestickWidget>()?;
    registry.register_widget::<order_book::OrderBookWidget>()?;
    registry.register_widget::<market_trade::MarketTradeWidget>()?;
    registry.register_widget::<watch_list::WatchListWidget>()?;
    registry.register_widget::<force_order::ForceOrderWidget>()?;
    registry.register_widget::<volume_heatmap::VolumeHeatmapWidget>()?;

    registry.register_widget::<perpetual_statistics::OpenInterestWidget>()?;
    registry.register_widget::<perpetual_statistics::TopTraderAccountRatioWidget>()?;
    registry.register_widget::<perpetual_statistics::TopTraderPositionRatioWidget>()?;
    registry.register_widget::<perpetual_statistics::LongShortAccountRatioWidget>()?;
    registry.register_widget::<perpetual_statistics::TakerVolumeWidget>()?;

    registry.register_widget::<cryptocurrency_etf::CryptocurrencyEtfWidget>()?;
    registry.register_widget::<financial_index::FinancialIndexWidget>()?;
    registry.register_widget::<coin_market_cap_fear_and_greed_index::CoinMarketCapFearAndGreedIndexWidget>()?;
    registry.register_widget::<prediction_market::PredictionMarketWidget>()?;
    registry.register_widget::<financial_calendar::FinancialCalendarWidget>()?;

    registry.register_widget::<ethereum_wallet::EthereumWalletWidget>()?;
    registry.register_widget::<solana_wallet::SolanaWalletWidget>()?;
    registry.register_widget::<hyperliquid_wallet::HyperliquidWalletWidget>()?;

    registry.register_widget::<news::NewsWidget>()?;
    registry.register_widget::<x::XWidget>()?;
    registry.register_widget::<global_shipping_chokepoint::GlobalShippingChokepointWidget>()?;
    registry.register_widget::<pentagon_pizza_index::PentagonPizzaIndexWidget>()?;

    Ok(registry)
}

pub fn registry() -> Result<WidgetRegistry, WidgetRegistryError> {
    build_registry()
}
