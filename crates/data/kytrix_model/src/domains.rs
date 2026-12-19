use std::cmp::Ordering;

use data_core::time::UnixMillis;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

pub const MAX_X_SEARCH_PROFILES: usize = 10;
pub const MAX_X_SELECTIONS: usize = 5_000;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CalendarDate {
    pub year: i16,
    pub month: u8,
    pub day: u8,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum NewsKind {
    #[serde(rename = "general")]
    General,
    #[serde(rename = "crypto")]
    Crypto,
    #[serde(rename = "political")]
    Political,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum NewsSource {
    #[serde(rename = "telegram")]
    Telegram,
    #[serde(rename = "financial_juice")]
    FinancialJuice,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewsItem {
    pub id: SmolStr,
    pub kind: NewsKind,
    pub source: NewsSource,
    pub channel: Option<SmolStr>,
    pub title: Option<SmolStr>,
    pub content: SmolStr,
    pub url: Option<SmolStr>,
    pub published_at_ms: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NewsEvent {
    Snapshot(Vec<NewsItem>),
    Item(NewsItem),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LocalizedLabel {
    pub en: SmolStr,
    pub zh: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketIndexCategory {
    pub code: SmolStr,
    pub name: LocalizedLabel,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketIndexDefinition {
    pub code: SmolStr,
    pub category: SmolStr,
    pub name: LocalizedLabel,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MarketIndicesCatalog {
    pub revision: u64,
    pub categories: Vec<MarketIndexCategory>,
    pub indices: Vec<MarketIndexDefinition>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MarketIndexQuote {
    pub code: SmolStr,
    pub last_price: f64,
    pub open_price: f64,
    pub high_price: f64,
    pub low_price: f64,
    pub prev_close_price: f64,
    pub change_pct: f64,
    pub is_trading: bool,
    pub timestamp_ms: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EtfAsset {
    Btc,
    Eth,
    Sol,
    Hype,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EtfFlowRow {
    pub date: CalendarDate,
    pub values: Vec<Option<f64>>,
    pub total: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EtfAssetTable {
    pub asset: EtfAsset,
    pub tickers: Vec<SmolStr>,
    pub rows: Vec<EtfFlowRow>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CryptoEtfSnapshot {
    pub assets: Vec<EtfAssetTable>,
    pub updated_at_ms: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CalendarImportance {
    Unspecified,
    Low,
    Medium,
    High,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CalendarEvent {
    pub date: CalendarDate,
    pub seconds_of_day: Option<u32>,
    pub country_code: SmolStr,
    pub name: SmolStr,
    pub importance: CalendarImportance,
    pub reference: Option<SmolStr>,
    pub actual: Option<SmolStr>,
    pub forecast: Option<SmolStr>,
    pub previous: Option<SmolStr>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EconomicCalendarSnapshot {
    pub events: Vec<CalendarEvent>,
    pub updated_at_ms: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FearAndGreedPoint {
    pub date: CalendarDate,
    pub score: u8,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FearAndGreedSnapshot {
    pub current: u8,
    pub yesterday: Option<FearAndGreedPoint>,
    pub last_week: Option<FearAndGreedPoint>,
    pub last_month: Option<FearAndGreedPoint>,
    pub last_year: Option<FearAndGreedPoint>,
    pub yearly_high: Option<FearAndGreedPoint>,
    pub yearly_low: Option<FearAndGreedPoint>,
    pub updated_at_ms: UnixMillis,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PentagonPizzaIndexSnapshot {
    pub defcon_level: u8,
    pub observed_at_ms: UnixMillis,
    pub updated_at_ms: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ShippingArea {
    Hormuz,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShippingShip {
    pub mmsi: u32,
    pub name: SmolStr,
    pub ship_type: u8,
    pub flag: Option<SmolStr>,
    pub destination: Option<SmolStr>,
    pub imo: Option<u32>,
    pub callsign: Option<SmolStr>,
    pub length_m: Option<u16>,
    pub width_m: Option<u16>,
    pub static_updated_at_ms: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShippingPosition {
    pub mmsi: u32,
    pub lat_microdeg: i32,
    pub lon_microdeg: i32,
    pub heading: Option<u16>,
    pub updated_at_ms: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShippingUpdate {
    pub area: ShippingArea,
    pub epoch: u64,
    pub seq: u64,
    pub base_seq: u64,
    pub keyframe: bool,
    pub ships: Vec<ShippingShip>,
    pub positions: Vec<ShippingPosition>,
    pub removed: Vec<u32>,
    pub timestamp_ms: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum WalletChain {
    Ethereum,
    Solana,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WalletSelection {
    pub address: SmolStr,
    pub created_at_ms: UnixMillis,
}

pub fn compare_wallet_selections(a: &WalletSelection, b: &WalletSelection) -> Ordering {
    b.created_at_ms
        .cmp(&a.created_at_ms)
        .then_with(|| a.address.cmp(&b.address))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WalletTransfer {
    pub chain: WalletChain,
    pub event_id: SmolStr,
    pub tx_hash: SmolStr,
    pub from_address: Option<SmolStr>,
    pub to_address: Option<SmolStr>,
    pub amount: SmolStr,
    pub token_symbol: SmolStr,
    pub timestamp_ms: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XUserProfile {
    pub x_user_id: u64,
    pub username: SmolStr,
    pub display_name: SmolStr,
    pub avatar_url: SmolStr,
    pub verified: bool,
    pub revision: u64,
    pub description: SmolStr,
    pub followers_count: u64,
    pub following_count: u64,
    pub protected: bool,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum XSelectionStatus {
    Pending,
    Active,
    Paused,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XSelection {
    pub x_user_id: u64,
    pub status: XSelectionStatus,
    pub created_at_ms: UnixMillis,
    pub updated_at_ms: UnixMillis,
    pub profile: Option<XUserProfile>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XTextSegment {
    pub text: SmolStr,
    pub url: Option<SmolStr>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum XMedia {
    Image {
        image_url: SmolStr,
        width: u32,
        height: u32,
    },
    Video {
        playback_url: SmolStr,
        thumbnail_url: SmolStr,
        width: u32,
        height: u32,
    },
    Gif {
        animation_url: SmolStr,
        image_url: SmolStr,
        width: u32,
        height: u32,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XPostContent {
    pub post_id: u64,
    pub timestamp_ms: UnixMillis,
    pub x_user_id: u64,
    pub text_segments: Vec<XTextSegment>,
    pub media: Vec<XMedia>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XRepostedPost {
    pub content: XPostContent,
    pub quote: Option<XPostContent>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum XPostReference {
    Repost(XRepostedPost),
    Quote(XPostContent),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XPost {
    pub content: XPostContent,
    pub reference: Option<XPostReference>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct XPostsBatch {
    pub posts: Vec<XPost>,
    pub profiles: Vec<XUserProfile>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum XFeedEvent {
    Profile(XUserProfile),
    Post {
        post: XPost,
        profiles: Vec<XUserProfile>,
    },
}
