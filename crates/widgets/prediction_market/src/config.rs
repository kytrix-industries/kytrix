use app_config::widget::{WidgetConfig, WidgetConfigSchemaVersion};
use market_participants_model::prediction::{
    PredictionEventRef, PredictionMarketRef, PredictionRange,
};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

pub const MIN_ORDER_BOOK_RATIO: f32 = 0.2;
pub const MAX_ORDER_BOOK_RATIO: f32 = 0.8;
pub const DEFAULT_ORDER_BOOK_RATIO: f32 = 0.5;
pub const GROUPING_MULTIPLIERS: [u32; 3] = [1, 10, 100];
pub const DEFAULT_ORDER_BOOK_GROUPING: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PredictionMarketConfig {
    #[serde(rename = "event", default)]
    pub event: Option<PredictionEventRef>,
    #[serde(rename = "event_title", default)]
    pub event_title: Option<SmolStr>,
    #[serde(rename = "market", default)]
    pub market: Option<PredictionMarketRef>,
    #[serde(rename = "range", default)]
    pub range: PredictionRange,
    #[serde(rename = "order_book_visible", default = "default_order_book_visible")]
    pub order_book_visible: bool,
    #[serde(rename = "order_book_ratio", default = "default_order_book_ratio")]
    pub order_book_ratio: f32,
    #[serde(
        rename = "order_book_grouping",
        default = "default_order_book_grouping"
    )]
    pub order_book_grouping: u32,
}

const fn default_order_book_visible() -> bool {
    true
}

const fn default_order_book_ratio() -> f32 {
    DEFAULT_ORDER_BOOK_RATIO
}

const fn default_order_book_grouping() -> u32 {
    DEFAULT_ORDER_BOOK_GROUPING
}

impl Default for PredictionMarketConfig {
    fn default() -> Self {
        Self {
            event: None,
            event_title: None,
            market: None,
            range: PredictionRange::default(),
            order_book_visible: default_order_book_visible(),
            order_book_ratio: default_order_book_ratio(),
            order_book_grouping: default_order_book_grouping(),
        }
    }
}

impl WidgetConfig for PredictionMarketConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

pub fn clamp_order_book_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() {
        ratio.clamp(MIN_ORDER_BOOK_RATIO, MAX_ORDER_BOOK_RATIO)
    } else {
        DEFAULT_ORDER_BOOK_RATIO
    }
}

impl PredictionMarketConfig {
    pub fn normalize(&mut self) -> bool {
        let mut changed = false;
        let clamped = clamp_order_book_ratio(self.order_book_ratio);
        if clamped != self.order_book_ratio || !self.order_book_ratio.is_finite() {
            self.order_book_ratio = clamped;
            changed = true;
        }
        if !GROUPING_MULTIPLIERS.contains(&self.order_book_grouping) {
            self.order_book_grouping = DEFAULT_ORDER_BOOK_GROUPING;
            changed = true;
        }
        if let Some(market) = &self.market {
            let matches_event = self
                .event
                .as_ref()
                .is_some_and(|event| &market.event == event);
            if !matches_event {
                self.market = None;
                changed = true;
            }
        }
        if self.event.is_none() && self.event_title.is_some() {
            self.event_title = None;
            changed = true;
        }
        changed
    }
}
