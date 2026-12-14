use data_core::Decimal;
use serde::{Deserialize, Serialize};
use widget::prelude::{WidgetConfig, WidgetConfigSchemaVersion};

use crate::grouping::is_exact_multiple;

pub const STANDARD_WINDOW_SIZES: [usize; 3] = [25, 50, 100];
pub const SHALLOW_WINDOW_SIZES: [usize; 3] = [5, 10, 20];
pub const DEFAULT_WINDOW_SIZE: usize = 25;
pub const SHALLOW_DEPTH_THRESHOLD: u16 = 25;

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderBookTabConfig {
    #[serde(
        rename = "price_step",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub price_step: Option<Decimal>,
    #[serde(rename = "window_size", default = "default_window_size")]
    pub window_size: usize,
    #[serde(rename = "display_mode", default)]
    pub display_mode: OrderBookDisplayMode,
}

const fn default_window_size() -> usize {
    DEFAULT_WINDOW_SIZE
}

impl Default for OrderBookTabConfig {
    fn default() -> Self {
        Self {
            price_step: None,
            window_size: DEFAULT_WINDOW_SIZE,
            display_mode: OrderBookDisplayMode::Both,
        }
    }
}

impl WidgetConfig for OrderBookTabConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

impl OrderBookTabConfig {
    pub const fn allowed_window_sizes(route_depth: Option<u16>) -> &'static [usize] {
        match route_depth {
            Some(depth) if depth < SHALLOW_DEPTH_THRESHOLD => &SHALLOW_WINDOW_SIZES,
            _ => &STANDARD_WINDOW_SIZES,
        }
    }

    pub fn default_window_for_depth(route_depth: Option<u16>) -> usize {
        match route_depth {
            Some(depth) if depth < SHALLOW_DEPTH_THRESHOLD => {
                let limit = usize::from(depth);
                SHALLOW_WINDOW_SIZES
                    .iter()
                    .copied()
                    .rev()
                    .find(|&size| size <= limit)
                    .unwrap_or(SHALLOW_WINDOW_SIZES[0])
            }
            _ => DEFAULT_WINDOW_SIZE,
        }
    }

    pub fn normalize(&mut self, price_tick: Option<Decimal>, route_depth: Option<u16>) -> bool {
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
        let allowed = Self::allowed_window_sizes(route_depth);
        if !allowed.contains(&self.window_size) {
            self.window_size = Self::default_window_for_depth(route_depth);
            changed = true;
        }
        changed
    }
}
