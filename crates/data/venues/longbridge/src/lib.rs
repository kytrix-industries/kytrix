mod adapter;
mod auth;
mod candle_synth;
mod catalog;
mod credentials;
mod endpoints;
mod protocol;
mod session;

#[cfg(test)]
mod longbridge_tests;

pub use adapter::LongbridgeAdapter;
pub use auth::{SocketToken, sign_request};
pub use candle_synth::{
    CandleSynthesizer, MarketCalendar, TradeEffect, UsSession, bucket_open_time_ms,
    classify_us_trade_type,
};
pub use catalog::{SymDirEntry, parse_nasdaq_listed, parse_other_listed};
pub use credentials::{
    LONGBRIDGE_SECRET_VENUE, LongbridgeCredentials, SLOT_ACCESS_TOKEN, SLOT_APP_KEY,
    SLOT_APP_SECRET, access_token_secret_key, app_key_secret_key, app_secret_secret_key,
    load_credentials,
};
pub use endpoints::LongbridgeEndpoints;
pub use protocol::{
    DecodedFrame, FLAG_GZIP, FLAG_VERIFY, MAX_BODY_BYTES, PACKET_TYPE_PUSH, PACKET_TYPE_REQUEST,
    PACKET_TYPE_RESPONSE, decode_frame, encode_request,
};
