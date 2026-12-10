mod adapter;
mod categories;
mod clob;
mod gamma;
mod http_client;
mod ws;

#[cfg(test)]
mod polymarket_tests;

pub use adapter::{
    DEFAULT_CLOB_HTTP_ORIGIN, DEFAULT_CLOB_WS_URL, DEFAULT_GAMMA_HTTP_ORIGIN, PolymarketAdapter,
    PolymarketEndpoints,
};
