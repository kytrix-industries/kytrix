pub mod config;
pub mod detail;
pub mod dialog;
pub mod model;
pub mod service;
pub mod timeline;
pub mod view;
mod widget;

pub use crate::{
    config::{
        AddressValidationError, HyperliquidWalletConfig, MAX_WALLET_ADDRESSES,
        normalize_wallet_address,
    },
    model::{DetailTab, HyperliquidWalletWarm, WalletError},
    widget::HyperliquidWalletWidget,
};
