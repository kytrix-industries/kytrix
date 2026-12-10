mod adapter;
mod catalog;
mod client;
mod config;
mod market_feed;
mod prediction;
mod rate_limit;
mod wallet;
mod wire;

#[cfg(test)]
mod hyperliquid_tests;

pub use adapter::HyperliquidAdapter;
pub use config::{
    DEFAULT_HTTP_URL, DEFAULT_WS_URL, HYPERLIQUID_MAX_CANDLE_LIMIT, HYPERLIQUID_MAX_FAST_CTX_BYTES,
    HYPERLIQUID_MAX_FILLS_WINDOW_MS, HYPERLIQUID_MAX_ORDER_BOOK_DEPTH, HYPERLIQUID_MAX_PERP_DEXS,
    HYPERLIQUID_OUTCOME_CORE, HYPERLIQUID_OUTCOME_VENUE_PREFIX, HYPERLIQUID_PERP_DEX_PREFIX,
    HyperliquidEndpoints, RateLimitConfig,
};
