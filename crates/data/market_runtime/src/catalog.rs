use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use ahash::AHashMap;
use arc_swap::ArcSwap;
use market_model::{
    instrument::{CatalogSnapshot, ListingInfo},
    venue::{ScopeDescriptor, VenueId},
};
use parking_lot::Mutex;
use tokio::sync::watch;

use crate::adapter::LoadedCatalog;

pub struct CatalogStore {
    by_venue: Mutex<AHashMap<VenueId, LoadedCatalog>>,
    snapshot: ArcSwap<CatalogSnapshot>,
    generation: AtomicU64,
    gen_tx: watch::Sender<u64>,
}

impl Default for CatalogStore {
    fn default() -> Self {
        Self::new()
    }
}

impl CatalogStore {
    pub fn new() -> Self {
        let initial = Arc::new(CatalogSnapshot::new(1, Vec::new(), Vec::new()));
        let (gen_tx, _) = watch::channel(1u64);
        Self {
            by_venue: Mutex::new(AHashMap::with_capacity(5)),
            snapshot: ArcSwap::from(initial),
            generation: AtomicU64::new(1),
            gen_tx,
        }
    }

    pub fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.snapshot.load_full()
    }

    pub fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.gen_tx.subscribe()
    }

    pub fn replace_venue(&self, venue: VenueId, loaded: LoadedCatalog) -> u64 {
        let mut map = self.by_venue.lock();
        map.insert(venue, loaded);
        self.rebuild_locked(&map)
    }

    pub fn remove_venue(&self, venue: VenueId) -> u64 {
        let mut map = self.by_venue.lock();
        map.remove(&venue);
        self.rebuild_locked(&map)
    }

    fn rebuild_locked(&self, map: &AHashMap<VenueId, LoadedCatalog>) -> u64 {
        let mut total_scopes = 0usize;
        let mut total_listings = 0usize;
        for entry in map.values() {
            total_scopes += entry.scopes.len();
            total_listings += entry.listings.len();
        }
        let mut scopes: Vec<ScopeDescriptor> = Vec::with_capacity(total_scopes);
        let mut listings: Vec<ListingInfo> = Vec::with_capacity(total_listings);
        for &venue in &VenueId::ALL {
            if let Some(entry) = map.get(&venue) {
                scopes.extend(entry.scopes.iter().cloned());
                listings.extend(entry.listings.iter().cloned());
            }
        }
        let next_gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let next = Arc::new(CatalogSnapshot::new(next_gen, scopes, listings));
        self.snapshot.store(next);
        let _ = self.gen_tx.send(next_gen);
        next_gen
    }
}
