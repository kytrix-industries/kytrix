use std::collections::{BTreeMap, VecDeque};

use ahash::{AHashMap, AHashSet};
use data_core::time::UnixMillis;
use kytrix_model::domains::{
    CryptoEtfSnapshot, EconomicCalendarSnapshot, FearAndGreedSnapshot, MarketIndexQuote,
    MarketIndicesCatalog, NewsEvent, NewsItem, PentagonPizzaIndexSnapshot, ShippingArea,
    ShippingPosition, ShippingShip, ShippingUpdate,
};
use smol_str::SmolStr;

use crate::ws::{codec::DecodedPushEvent, protocol::SubscriptionTopic};

pub const NEWS_REPLAY_LIMIT: usize = 20;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShippingSyncError {
    SequenceGap,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ShippingSnapshot {
    epoch: u64,
    seq: u64,
    timestamp_ms: UnixMillis,
    ships: BTreeMap<u32, ShippingShip>,
    positions: BTreeMap<u32, ShippingPosition>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShippingAreaState {
    area: ShippingArea,
    snapshot: Option<ShippingSnapshot>,
}

impl ShippingAreaState {
    pub fn new(area: ShippingArea) -> Self {
        Self {
            area,
            snapshot: None,
        }
    }

    pub fn area(&self) -> ShippingArea {
        self.area
    }

    pub fn apply(&mut self, update: &ShippingUpdate) -> Result<(), ShippingSyncError> {
        if update.area != self.area {
            self.snapshot = None;
            return Err(ShippingSyncError::SequenceGap);
        }
        if update.keyframe {
            let mut ships = BTreeMap::new();
            for ship in &update.ships {
                ships.insert(ship.mmsi, ship.clone());
            }
            let mut positions = BTreeMap::new();
            for pos in &update.positions {
                positions.insert(pos.mmsi, *pos);
            }
            for mmsi in &update.removed {
                ships.remove(mmsi);
                positions.remove(mmsi);
            }
            self.snapshot = Some(ShippingSnapshot {
                epoch: update.epoch,
                seq: update.seq,
                timestamp_ms: update.timestamp_ms,
                ships,
                positions,
            });
            return Ok(());
        }

        let Some(snap) = &mut self.snapshot else {
            return Err(ShippingSyncError::SequenceGap);
        };
        if update.epoch != snap.epoch || update.base_seq != snap.seq || update.seq <= snap.seq {
            self.snapshot = None;
            return Err(ShippingSyncError::SequenceGap);
        }

        for mmsi in &update.removed {
            snap.ships.remove(mmsi);
            snap.positions.remove(mmsi);
        }
        for ship in &update.ships {
            snap.ships.insert(ship.mmsi, ship.clone());
        }
        for pos in &update.positions {
            snap.positions.insert(pos.mmsi, *pos);
        }
        snap.seq = update.seq;
        snap.timestamp_ms = update.timestamp_ms;
        Ok(())
    }

    pub fn synthesize_keyframe(&self) -> Option<ShippingUpdate> {
        let snap = self.snapshot.as_ref()?;
        Some(ShippingUpdate {
            area: self.area,
            epoch: snap.epoch,
            seq: snap.seq,
            base_seq: 0,
            keyframe: true,
            ships: snap.ships.values().cloned().collect(),
            positions: snap.positions.values().copied().collect(),
            removed: Vec::new(),
            timestamp_ms: snap.timestamp_ms,
        })
    }

    pub fn reset(&mut self) {
        self.snapshot = None;
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReplayCache {
    news: Option<VecDeque<NewsItem>>,
    market_indices_catalog: Option<MarketIndicesCatalog>,
    market_index_quotes: AHashMap<SmolStr, MarketIndexQuote>,
    crypto_etf: Option<CryptoEtfSnapshot>,
    economic_calendar: Option<EconomicCalendarSnapshot>,
    fear_and_greed: Option<FearAndGreedSnapshot>,
    pentagon_pizza_index: Option<PentagonPizzaIndexSnapshot>,
    shipping_areas: BTreeMap<ShippingArea, ShippingAreaState>,
}

impl ReplayCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply_push(&mut self, event: &DecodedPushEvent) -> Result<(), ShippingSyncError> {
        match event {
            DecodedPushEvent::News(ev) => self.apply_news(ev),
            DecodedPushEvent::MarketIndicesCatalog(cat) => {
                self.market_indices_catalog = Some(cat.clone());
            }
            DecodedPushEvent::MarketIndexQuote(quote) => {
                self.market_index_quotes
                    .insert(quote.code.clone(), quote.clone());
            }
            DecodedPushEvent::CryptoEtf(snapshot) => {
                self.crypto_etf = Some(snapshot.clone());
            }
            DecodedPushEvent::EconomicCalendar(snapshot) => {
                self.economic_calendar = Some(snapshot.clone());
            }
            DecodedPushEvent::FearAndGreed(snapshot) => {
                self.fear_and_greed = Some(*snapshot);
            }
            DecodedPushEvent::PentagonPizzaIndex(snapshot) => {
                self.pentagon_pizza_index = Some(*snapshot);
            }
            DecodedPushEvent::ShippingChokepoints(update) => {
                self.apply_shipping(update)?;
            }
            DecodedPushEvent::WalletTransfer(_) | DecodedPushEvent::XFeed(_) => {}
        }
        Ok(())
    }

    pub fn apply_news(&mut self, event: &NewsEvent) {
        match event {
            NewsEvent::Snapshot(items) => {
                let mut ring = VecDeque::with_capacity(items.len().min(NEWS_REPLAY_LIMIT));
                for item in items {
                    if let Some(pos) = ring
                        .iter()
                        .position(|existing: &NewsItem| existing.id == item.id)
                    {
                        ring.remove(pos);
                    }
                    ring.push_back(item.clone());
                    while ring.len() > NEWS_REPLAY_LIMIT {
                        ring.pop_front();
                    }
                }
                self.news = Some(ring);
            }
            NewsEvent::Item(item) => {
                let ring = self
                    .news
                    .get_or_insert_with(|| VecDeque::with_capacity(NEWS_REPLAY_LIMIT));
                if let Some(pos) = ring.iter().position(|existing| existing.id == item.id) {
                    ring.remove(pos);
                }
                ring.push_back(item.clone());
                while ring.len() > NEWS_REPLAY_LIMIT {
                    ring.pop_front();
                }
            }
        }
    }

    pub fn apply_shipping(&mut self, update: &ShippingUpdate) -> Result<(), ShippingSyncError> {
        let state = self
            .shipping_areas
            .entry(update.area)
            .or_insert_with(|| ShippingAreaState::new(update.area));
        state.apply(update)
    }

    pub fn replay_news(&self) -> Option<NewsEvent> {
        self.news
            .as_ref()
            .map(|ring| NewsEvent::Snapshot(ring.iter().cloned().collect()))
    }

    pub fn market_indices_catalog(&self) -> Option<&MarketIndicesCatalog> {
        self.market_indices_catalog.as_ref()
    }

    pub fn market_index_quote(&self, code: &str) -> Option<&MarketIndexQuote> {
        self.market_index_quotes.get(code)
    }

    pub fn crypto_etf(&self) -> Option<&CryptoEtfSnapshot> {
        self.crypto_etf.as_ref()
    }

    pub fn economic_calendar(&self) -> Option<&EconomicCalendarSnapshot> {
        self.economic_calendar.as_ref()
    }

    pub fn fear_and_greed(&self) -> Option<&FearAndGreedSnapshot> {
        self.fear_and_greed.as_ref()
    }

    pub fn pentagon_pizza_index(&self) -> Option<&PentagonPizzaIndexSnapshot> {
        self.pentagon_pizza_index.as_ref()
    }

    pub fn shipping_keyframe(&self, area: ShippingArea) -> Option<ShippingUpdate> {
        self.shipping_areas
            .get(&area)
            .and_then(ShippingAreaState::synthesize_keyframe)
    }

    pub fn retain_topics(&mut self, active: &AHashSet<SubscriptionTopic>) {
        if !active.contains(&SubscriptionTopic::News) {
            self.news = None;
        }
        if !active.contains(&SubscriptionTopic::MarketIndicesCatalog) {
            self.market_indices_catalog = None;
        }
        if !active.contains(&SubscriptionTopic::CryptoEtf) {
            self.crypto_etf = None;
        }
        if !active.contains(&SubscriptionTopic::EconomicCalendar) {
            self.economic_calendar = None;
        }
        if !active.contains(&SubscriptionTopic::FearAndGreed) {
            self.fear_and_greed = None;
        }
        if !active.contains(&SubscriptionTopic::PentagonPizzaIndex) {
            self.pentagon_pizza_index = None;
        }
        self.market_index_quotes
            .retain(|code, _| active.contains(&SubscriptionTopic::MarketIndex(code.clone())));
        self.shipping_areas
            .retain(|area, _| active.contains(&SubscriptionTopic::ShippingChokepoints(*area)));
    }

    pub fn clear(&mut self) {
        self.news = None;
        self.market_indices_catalog = None;
        self.market_index_quotes.clear();
        self.crypto_etf = None;
        self.economic_calendar = None;
        self.fear_and_greed = None;
        self.pentagon_pizza_index = None;
        self.shipping_areas.clear();
    }
}
