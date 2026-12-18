use std::{cmp::Ordering, collections::BTreeMap};

use data_core::time::UnixMillis;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

pub const MAX_X_SEARCH_PROFILES: usize = 10;
pub const MAX_X_SELECTIONS: usize = 5_000;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum NewsKind {
    #[serde(rename = "general")]
    General,
    #[serde(rename = "crypto")]
    Crypto,
    #[serde(rename = "political")]
    Political,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewsItem {
    pub kind: NewsKind,
    pub title: Option<SmolStr>,
    pub content: SmolStr,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LocalizedLabel {
    pub en: SmolStr,
    pub zh: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinancialIndexCategory {
    pub code: SmolStr,
    pub name: LocalizedLabel,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinancialIndexDefinition {
    pub code: SmolStr,
    pub category: SmolStr,
    pub name: LocalizedLabel,
    pub request_code: SmolStr,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FinancialIndicesCatalog {
    pub categories: Vec<FinancialIndexCategory>,
    pub indices: Vec<FinancialIndexDefinition>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinancialIndexTick {
    pub code: SmolStr,
    pub last_cents: u32,
    pub open_cents: u32,
    pub high_cents: u32,
    pub low_cents: u32,
    pub close_cents: u32,
    pub is_trading: bool,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BtcEtfRow {
    pub ibit: SmolStr,
    pub fbtc: SmolStr,
    pub bitb: SmolStr,
    pub arkb: SmolStr,
    pub btco: SmolStr,
    pub ezbc: SmolStr,
    pub brrr: SmolStr,
    pub hodl: SmolStr,
    pub btcw: SmolStr,
    pub msbt: SmolStr,
    pub gbtc: SmolStr,
    pub btc: SmolStr,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EthEtfRow {
    pub etha: SmolStr,
    pub ethb: SmolStr,
    pub feth: SmolStr,
    pub ethw: SmolStr,
    pub teth: SmolStr,
    pub ethv: SmolStr,
    pub qeth: SmolStr,
    pub ezet: SmolStr,
    pub ethe: SmolStr,
    pub eth: SmolStr,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SolEtfRow {
    pub bsol: SmolStr,
    pub vsol: SmolStr,
    pub fsol: SmolStr,
    pub tsol: SmolStr,
    pub soez: SmolStr,
    pub gsol: SmolStr,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HypeEtfRow {
    pub bhyp: SmolStr,
    pub thyp: SmolStr,
    pub hypg: SmolStr,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CryptocurrencyEtf {
    pub btc: BTreeMap<SmolStr, BtcEtfRow>,
    pub eth: BTreeMap<SmolStr, EthEtfRow>,
    pub sol: BTreeMap<SmolStr, SolEtfRow>,
    pub hype: BTreeMap<SmolStr, HypeEtfRow>,
    pub timestamp: UnixMillis,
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
    pub year: u32,
    pub month: u32,
    pub day: u32,
    pub seconds_of_day: Option<u32>,
    pub country_code: SmolStr,
    pub name: SmolStr,
    pub importance: CalendarImportance,
    pub reference: Option<SmolStr>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FinancialCalendar {
    pub events: Vec<CalendarEvent>,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FearAndGreedPoint {
    pub date: SmolStr,
    pub score: u32,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FearAndGreedIndex {
    pub current: u32,
    pub yesterday: Option<FearAndGreedPoint>,
    pub last_week: Option<FearAndGreedPoint>,
    pub last_month: Option<FearAndGreedPoint>,
    pub last_year: Option<FearAndGreedPoint>,
    pub yearly_high: Option<FearAndGreedPoint>,
    pub yearly_low: Option<FearAndGreedPoint>,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PentagonPizzaIndex {
    pub defcon_level: u32,
    pub observed_at: UnixMillis,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ShippingArea {
    Hormuz,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShippingShip {
    pub mmsi: u32,
    pub imo: u32,
    pub call_sign: SmolStr,
    pub name: SmolStr,
    pub destination: SmolStr,
    pub ship_type: u32,
    pub flag_mid: u32,
    pub draught: u32,
    pub dim_to_bow: u32,
    pub dim_to_stern: u32,
    pub dim_to_port: u32,
    pub dim_to_starboard: u32,
    pub eta_month: u32,
    pub eta_day: u32,
    pub eta_hour: u32,
    pub eta_minute: u32,
    pub static_updated_at: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShippingPosition {
    pub mmsi: u32,
    pub latitude_microdeg: i32,
    pub longitude_microdeg: i32,
    pub sog: u32,
    pub cog: u32,
    pub heading: u32,
    pub nav_status: u32,
    pub last_update: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShippingUpdate {
    pub area: ShippingArea,
    pub epoch: u64,
    pub sequence: u64,
    pub base: u64,
    pub keyframe: bool,
    pub ships: Vec<ShippingShip>,
    pub positions: Vec<ShippingPosition>,
    pub removed: Vec<u32>,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum WalletChain {
    Ethereum,
    Solana,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WalletSelection {
    pub address: SmolStr,
    pub created_at: UnixMillis,
}

pub fn compare_wallet_selections(a: &WalletSelection, b: &WalletSelection) -> Ordering {
    b.created_at
        .cmp(&a.created_at)
        .then_with(|| a.address.cmp(&b.address))
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WalletSelectionsPage {
    pub selections: Vec<WalletSelection>,
    pub limit: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WalletTransfer {
    pub chain: WalletChain,
    pub event_id: SmolStr,
    pub from_address: SmolStr,
    pub to_address: SmolStr,
    pub amount: SmolStr,
    pub token_symbol: SmolStr,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XUserProfile {
    pub x_user_id: SmolStr,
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
    pub x_user_id: SmolStr,
    pub status: XSelectionStatus,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
    pub profile: Option<XUserProfile>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct XSelectionsPage {
    pub selections: Vec<XSelection>,
    pub limit: usize,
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
pub enum XPostReference {
    Repost(Box<XPost>),
    Quote(Box<XPost>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XPost {
    pub post_id: SmolStr,
    pub timestamp: UnixMillis,
    pub x_user_id: SmolStr,
    pub text_segments: Vec<XTextSegment>,
    pub media: Vec<XMedia>,
    pub reference: Option<XPostReference>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct XPostsBatch {
    pub posts: Vec<XPost>,
    pub profiles: Vec<XUserProfile>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum XStreamEvent {
    Profile(XUserProfile),
    Post(XPost),
}
