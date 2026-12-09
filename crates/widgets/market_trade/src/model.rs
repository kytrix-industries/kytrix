use std::collections::BTreeMap;

use ahash::AHashMap;
use market_participants_model::{
    decimal::{UnixMillis, validate_timestamp},
    listing::route::VenueListingKey,
    market::{
        book::ListingTrade,
        units::{MarketTradeId, Side},
    },
};

pub const MAX_TRADES: usize = 200;

pub type TradeSortKey = (UnixMillis, MarketTradeId);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TradeInsertOutcome {
    InsertedTop(Side),
    Inserted,
    Updated,
    DroppedOlder,
    Ignored,
}

#[derive(Clone, Debug, Default)]
pub struct TradeStore {
    entries: BTreeMap<TradeSortKey, ListingTrade>,
    id_timestamps: AHashMap<MarketTradeId, UnixMillis>,
    newest_first_keys: Vec<TradeSortKey>,
}

impl TradeStore {
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            id_timestamps: AHashMap::with_capacity(MAX_TRADES),
            newest_first_keys: Vec::with_capacity(MAX_TRADES),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.id_timestamps.clear();
        self.newest_first_keys.clear();
    }

    pub fn replace_with_history_and_live(
        &mut self,
        expected_listing: &VenueListingKey,
        history: Vec<ListingTrade>,
        buffered: Vec<ListingTrade>,
    ) {
        self.entries.clear();
        self.id_timestamps.clear();
        for trade in history.into_iter().chain(buffered) {
            let _ = self.insert_without_rebuilding_order(expected_listing, trade);
        }
        self.rebuild_order();
    }

    pub fn insert_live(
        &mut self,
        expected_listing: &VenueListingKey,
        trade: ListingTrade,
    ) -> TradeInsertOutcome {
        let outcome = self.insert_without_rebuilding_order(expected_listing, trade);
        if !matches!(
            outcome,
            TradeInsertOutcome::DroppedOlder | TradeInsertOutcome::Ignored
        ) {
            self.rebuild_order();
        }
        outcome
    }

    pub fn get_newest_first(&self, index: usize) -> Option<&ListingTrade> {
        let key = self.newest_first_keys.get(index)?;
        self.entries.get(key)
    }

    fn insert_without_rebuilding_order(
        &mut self,
        expected_listing: &VenueListingKey,
        trade: ListingTrade,
    ) -> TradeInsertOutcome {
        if trade.listing != *expected_listing
            || validate_timestamp(trade.timestamp, "trade.timestamp").is_err()
            || trade.validate().is_err()
        {
            return TradeInsertOutcome::Ignored;
        }

        let side = trade.side;
        let incoming_key = (trade.timestamp, trade.id.clone());

        if let Some(previous_timestamp) = self.id_timestamps.get(&trade.id).copied() {
            if previous_timestamp != trade.timestamp {
                self.entries.remove(&(previous_timestamp, trade.id.clone()));
            }
            self.id_timestamps.insert(trade.id.clone(), trade.timestamp);
            self.entries.insert(incoming_key, trade);
            return TradeInsertOutcome::Updated;
        }

        if self.entries.len() >= MAX_TRADES
            && let Some((oldest_key, _)) = self.entries.first_key_value()
            && incoming_key <= *oldest_key
        {
            return TradeInsertOutcome::DroppedOlder;
        }

        self.id_timestamps.insert(trade.id.clone(), trade.timestamp);
        self.entries.insert(incoming_key.clone(), trade);

        while self.entries.len() > MAX_TRADES {
            if let Some((evicted_key, _)) = self.entries.pop_first() {
                self.id_timestamps.remove(&evicted_key.1);
            }
        }

        let is_top = self
            .entries
            .last_key_value()
            .is_some_and(|(newest_key, _)| *newest_key == incoming_key);
        if is_top {
            TradeInsertOutcome::InsertedTop(side)
        } else {
            TradeInsertOutcome::Inserted
        }
    }

    fn rebuild_order(&mut self) {
        self.newest_first_keys.clear();
        self.newest_first_keys.reserve(self.entries.len());
        self.newest_first_keys
            .extend(self.entries.keys().rev().cloned());
    }
}
