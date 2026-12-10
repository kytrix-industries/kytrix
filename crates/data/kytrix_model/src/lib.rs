mod domains;
mod error;
mod ports;
mod session;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

#[cfg(test)]
mod kytrix_model_tests;

pub use domains::{
    BtcEtfRow, CalendarEvent, CalendarImportance, CryptocurrencyEtf, EthEtfRow, FearAndGreedIndex,
    FearAndGreedPoint, FinancialCalendar, FinancialIndexCategory, FinancialIndexDefinition,
    FinancialIndexTick, FinancialIndicesCatalog, HypeEtfRow, LocalizedLabel, MAX_X_SEARCH_PROFILES,
    MAX_X_SELECTIONS, NewsItem, NewsKind, PentagonPizzaIndex, ShippingArea, ShippingPosition,
    ShippingShip, ShippingUpdate, SolEtfRow, WalletChain, WalletSelection, WalletSelectionsPage,
    WalletTransfer, XMedia, XPost, XPostReference, XPostsBatch, XSelection, XSelectionStatus,
    XSelectionsPage, XStreamEvent, XTextSegment, XUserProfile, compare_wallet_selections,
};
pub use error::{KytrixError, MutationOutcome, MutationUnknown};
pub use ports::{KytrixAuthService, KytrixDataSource, LoginCompletion, MediaStore};
pub use session::{
    AccountIdentity, AuthSessionState, EntitlementFeature, EntitlementValue, LoginFlowStarted,
    PlanCode, SessionEntitlements, WalletKind,
};
