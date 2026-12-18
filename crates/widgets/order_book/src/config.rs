use data_core::decimal::Decimal;
use serde::{Deserialize, Serialize};
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

use crate::{
    depth::{TARGET_DEFAULT_DEPTH, UI_MAX_DEPTH},
    grouping::is_exact_multiple,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderBookDisplayMode {
    #[default]
    Both,
    BidsOnly,
    AsksOnly,
}

impl OrderBookDisplayMode {
    pub const ALL: [Self; 3] = [Self::Both, Self::BidsOnly, Self::AsksOnly];

    pub const fn shows_asks(self) -> bool {
        !matches!(self, Self::BidsOnly)
    }

    pub const fn shows_bids(self) -> bool {
        !matches!(self, Self::AsksOnly)
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Both => "widget.order_book.mode_both",
            Self::BidsOnly => "widget.order_book.mode_bids",
            Self::AsksOnly => "widget.order_book.mode_asks",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderBookTabConfig {
    #[serde(
        rename = "price_step",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub price_step: Option<Decimal>,
    #[serde(
        rename = "window_size",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub window_size: Option<usize>,
    #[serde(rename = "display_mode", default)]
    pub display_mode: OrderBookDisplayMode,
}

impl WidgetConfig for OrderBookTabConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

impl OrderBookTabConfig {
    pub fn normalize(&mut self, price_tick: Option<Decimal>) -> bool {
        let mut changed = false;
        if let Some(step) = self.price_step {
            if step <= Decimal::ZERO {
                self.price_step = None;
                changed = true;
            } else {
                let norm = step.normalize();
                if let Some(tick) = price_tick.filter(|&t| t > Decimal::ZERO) {
                    if !is_exact_multiple(norm, tick) || norm == tick.normalize() {
                        self.price_step = None;
                        changed = true;
                    } else if norm.scale() != step.scale() {
                        self.price_step = Some(norm);
                    }
                } else if norm.scale() != step.scale() {
                    self.price_step = Some(norm);
                }
            }
        }
        if let Some(window) = self.window_size
            && (window == 0 || window > UI_MAX_DEPTH || window == TARGET_DEFAULT_DEPTH)
        {
            self.window_size = None;
            changed = true;
        }
        changed
    }
}
