pub mod book;
pub mod config;
pub mod depth;
pub mod flash;
pub mod grouping;
pub mod hover_card;
pub mod sync;
pub mod view;
pub mod widget;

pub use crate::{
    config::{OrderBookDisplayMode, OrderBookTabConfig},
    widget::OrderBookWidget,
};
