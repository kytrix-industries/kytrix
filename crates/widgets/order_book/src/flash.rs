use ahash::AHashMap;
use data_core::decimal::Decimal;

use crate::book::{BookSide, GroupedLevel};

pub const DEPTH_BAR_REST_OPACITY: f32 = 0.32;
pub const DEPTH_BAR_FLASH_PEAK_OPACITY: f32 = 1.0;
pub const DEPTH_FLASH_DURATION_S: f64 = 0.34;
pub const DEPTH_FLASH_COOLDOWN_S: f64 = 0.50;
const MAX_TRACKED_GATES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SlotFlashAction {
    TriggerFresh,
    KeepRunning,
    TransferRemaining { from_opacity: f32, remaining_s: f64 },
    EnsureRest,
}

#[derive(Clone, Copy, Debug)]
struct FlashGate {
    start_s: f64,
    active_until_s: f64,
    cooldown_until_s: f64,
    trigger_seq: u64,
}

impl FlashGate {
    fn opacity_at(self, now_s: f64) -> f32 {
        let elapsed = (now_s - self.start_s).max(0.0);
        let t = (elapsed / DEPTH_FLASH_DURATION_S).clamp(0.0, 1.0) as f32;
        let eased = 1.0 - (1.0 - t).powi(3);
        DEPTH_BAR_FLASH_PEAK_OPACITY
            + (DEPTH_BAR_REST_OPACITY - DEPTH_BAR_FLASH_PEAK_OPACITY) * eased
    }
}

#[derive(Default)]
struct SideFlashState {
    prev_sizes: AHashMap<Decimal, Decimal>,
    next_sizes: AHashMap<Decimal, Decimal>,
    gates: AHashMap<Decimal, FlashGate>,
    triggers: u64,
    reconcile_seq: u64,
}

#[derive(Clone, Copy)]
struct ReconcileFlags {
    now_s: f64,
    allow_flash: bool,
    reduce_motion: bool,
}

impl SideFlashState {
    fn clear(&mut self) {
        self.prev_sizes.clear();
        self.next_sizes.clear();
        self.gates.clear();
    }

    fn clear_gates(&mut self) {
        self.gates.clear();
    }

    fn seed(&mut self, levels: &[GroupedLevel]) {
        self.prev_sizes.clear();
        for level in levels {
            self.prev_sizes.insert(level.price, level.amount);
        }
    }

    fn reconcile(
        &mut self,
        all_levels: &[GroupedLevel],
        visible_levels: &[GroupedLevel],
        prev_slot_prices: &[Option<Decimal>],
        flags: ReconcileFlags,
        out_actions: &mut Vec<SlotFlashAction>,
    ) {
        let ReconcileFlags {
            now_s,
            allow_flash,
            reduce_motion,
        } = flags;
        out_actions.clear();
        self.reconcile_seq = self.reconcile_seq.wrapping_add(1);
        let cur_seq = self.reconcile_seq;
        if reduce_motion {
            self.gates.clear();
        }
        if allow_flash && !reduce_motion {
            for level in all_levels {
                let changed = self.prev_sizes.get(&level.price) != Some(&level.amount);
                if !changed {
                    continue;
                }
                let blocked = self
                    .gates
                    .get(&level.price)
                    .is_some_and(|gate| now_s < gate.cooldown_until_s);
                if !blocked {
                    self.gates.insert(
                        level.price,
                        FlashGate {
                            start_s: now_s,
                            active_until_s: now_s + DEPTH_FLASH_DURATION_S,
                            cooldown_until_s: now_s + DEPTH_FLASH_COOLDOWN_S,
                            trigger_seq: cur_seq,
                        },
                    );
                    self.triggers = self.triggers.wrapping_add(1);
                }
            }
        }

        for (slot_idx, level) in visible_levels.iter().enumerate() {
            if reduce_motion {
                out_actions.push(SlotFlashAction::EnsureRest);
                continue;
            }
            let same_slot = prev_slot_prices
                .get(slot_idx)
                .copied()
                .flatten()
                .is_some_and(|prev_p| prev_p == level.price);
            match self.gates.get(&level.price).copied() {
                Some(gate) if now_s < gate.active_until_s => {
                    if gate.trigger_seq == cur_seq {
                        out_actions.push(SlotFlashAction::TriggerFresh);
                    } else if same_slot {
                        out_actions.push(SlotFlashAction::KeepRunning);
                    } else {
                        let remaining_s = (gate.active_until_s - now_s).max(0.0);
                        out_actions.push(SlotFlashAction::TransferRemaining {
                            from_opacity: gate.opacity_at(now_s),
                            remaining_s,
                        });
                    }
                }
                _ => out_actions.push(SlotFlashAction::EnsureRest),
            }
        }

        self.next_sizes.clear();
        for level in all_levels {
            self.next_sizes.insert(level.price, level.amount);
        }
        std::mem::swap(&mut self.prev_sizes, &mut self.next_sizes);

        if self.gates.len() > MAX_TRACKED_GATES {
            self.gates.retain(|_, gate| now_s < gate.cooldown_until_s);
        }
    }
}

#[derive(Default)]
pub struct DepthFlashTracker {
    asks: SideFlashState,
    bids: SideFlashState,
}

impl DepthFlashTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.asks.clear();
        self.bids.clear();
    }

    pub fn clear_gates(&mut self) {
        self.asks.clear_gates();
        self.bids.clear_gates();
    }

    pub fn seed(&mut self, asks: &[GroupedLevel], bids: &[GroupedLevel]) {
        self.asks.seed(asks);
        self.bids.seed(bids);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn reconcile_side(
        &mut self,
        side: BookSide,
        all_levels: &[GroupedLevel],
        visible_levels: &[GroupedLevel],
        prev_slot_prices: &[Option<Decimal>],
        now_s: f64,
        allow_flash: bool,
        reduce_motion: bool,
        out_actions: &mut Vec<SlotFlashAction>,
    ) {
        let state = match side {
            BookSide::Ask => &mut self.asks,
            BookSide::Bid => &mut self.bids,
        };
        state.reconcile(
            all_levels,
            visible_levels,
            prev_slot_prices,
            ReconcileFlags {
                now_s,
                allow_flash,
                reduce_motion,
            },
            out_actions,
        );
    }

    pub fn triggers_for(&self, side: BookSide) -> u64 {
        match side {
            BookSide::Ask => self.asks.triggers,
            BookSide::Bid => self.bids.triggers,
        }
    }

    pub fn triggers_total(&self) -> u64 {
        self.asks.triggers.wrapping_add(self.bids.triggers)
    }
}
