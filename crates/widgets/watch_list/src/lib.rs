pub mod config;
pub mod model;
pub mod service;
pub mod table;
pub mod view;
mod widget;

pub use crate::{
    config::{MAX_WATCH_LIST_ENTRIES, WatchListConfig},
    model::{MarketTableKind, WatchListError, WatchListWarm},
    widget::WatchListWidget,
};
