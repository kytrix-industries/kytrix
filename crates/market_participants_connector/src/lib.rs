pub mod account;
#[cfg(feature = "test-support")]
pub mod adapter;
#[cfg(not(feature = "test-support"))]
pub(crate) mod adapter;
mod capability;
pub mod catalog;
pub(crate) mod client;
pub(crate) mod connection;
pub mod connector;
pub mod error;
pub mod market;
#[cfg(feature = "test-support")]
pub mod market_participants;
#[cfg(not(feature = "test-support"))]
pub(crate) mod market_participants;
#[cfg(feature = "test-support")]
pub mod protocol;
#[cfg(not(feature = "test-support"))]
pub(crate) mod protocol;
pub mod routing;
pub mod runtime;
pub mod trading;
pub mod venue;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
