use std::collections::BTreeMap;

use ahash::{AHashMap, AHashSet};
use data_core::time::UnixMillis;
use kytrix_model::domains::{
    FinancialIndexTick, ShippingArea, ShippingPosition, ShippingShip, ShippingUpdate,
};
use smol_str::SmolStr;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShippingSyncError {
    SequenceGap,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ShippingSnapshot {
    epoch: u64,
    sequence: u64,
    timestamp: UnixMillis,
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
                sequence: update.sequence,
                timestamp: update.timestamp,
                ships,
                positions,
            });
            return Ok(());
        }

        let Some(snap) = &mut self.snapshot else {
            return Err(ShippingSyncError::SequenceGap);
        };
        if update.epoch != snap.epoch
            || update.base != snap.sequence
            || update.sequence < snap.sequence
        {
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
        snap.sequence = update.sequence;
        snap.timestamp = update.timestamp;
        Ok(())
    }

    pub fn synthesize_keyframe(&self) -> Option<ShippingUpdate> {
        let snap = self.snapshot.as_ref()?;
        Some(ShippingUpdate {
            area: self.area,
            epoch: snap.epoch,
            sequence: snap.sequence,
            base: 0,
            keyframe: true,
            ships: snap.ships.values().cloned().collect(),
            positions: snap.positions.values().copied().collect(),
            removed: Vec::new(),
            timestamp: snap.timestamp,
        })
    }

    pub fn reset(&mut self) {
        self.snapshot = None;
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FinancialIndexCache {
    ticks: AHashMap<SmolStr, FinancialIndexTick>,
}

impl FinancialIndexCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, tick: FinancialIndexTick) {
        self.ticks.insert(tick.code.clone(), tick);
    }

    pub fn get(&self, code: &str) -> Option<FinancialIndexTick> {
        self.ticks.get(code).cloned()
    }

    pub fn retain_codes(&mut self, active: &AHashSet<SmolStr>) {
        self.ticks.retain(|code, _| active.contains(code));
    }

    pub fn clear(&mut self) {
        self.ticks.clear();
    }
}
