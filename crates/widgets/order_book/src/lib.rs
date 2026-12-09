pub mod book;
pub mod config;
pub mod sync;
pub mod widget;

pub use crate::{config::OrderBookTabConfig, widget::OrderBookWidget};

pub mod view {
    pub use crate::{OrderBookTabConfig as OrderBookConfig, OrderBookWidget};
}
