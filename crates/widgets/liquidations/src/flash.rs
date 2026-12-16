use std::collections::VecDeque;

use ahash::AHashMap;

use crate::engine::{LiquidationTier, RawOrder, StreamLane};

pub const NORMAL_FLASH_PEAK_OPACITY: f32 = 0.24;
pub const LARGE_FLASH_PEAK_OPACITY: f32 = 0.36;
pub const WHALE_FLASH_PEAK_OPACITY: f32 = 0.48;
pub const NORMAL_FLASH_DURATION_S: f64 = 0.34;
pub const LARGE_FLASH_DURATION_S: f64 = 0.48;
pub const WHALE_FLASH_DURATION_S: f64 = 0.68;
pub const BURST_WINDOW_S: f64 = 0.50;
pub const BURST_SOFT_RATE_HZ: f64 = 20.0;
pub const BURST_HARD_RATE_HZ: f64 = 80.0;
pub const BURST_MIN_OPACITY_SCALE: f32 = 0.50;
pub const BURST_MIN_DURATION_SCALE: f64 = 0.62;
const MAX_RECENT_TRIGGERS: usize = 64;
const MAX_TRACKED_GATES: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlashCandidate {
    pub id: u64,
    pub is_positive_impact: bool,
    pub tier: LiquidationTier,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlashReconcileFlags {
    pub now_s: f64,
    pub allow_trigger: bool,
    pub reduce_motion: bool,
    pub impact_filter: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SlotFlashAction {
    TriggerFresh {
        is_positive_impact: bool,
        peak_opacity: f32,
        duration_s: f64,
    },
    KeepRunning,
    TransferRemaining {
        is_positive_impact: bool,
        from_opacity: f32,
        remaining_s: f64,
    },
    EnsureOff,
}

#[derive(Clone, Copy, Debug)]
struct FlashGate {
    start_s: f64,
    duration_s: f64,
    active_until_s: f64,
    peak_opacity: f32,
    is_positive_impact: bool,
    trigger_seq: u64,
}

impl FlashGate {
    fn opacity_at(self, now_s: f64) -> f32 {
        if self.duration_s <= 0.0 {
            return 0.0;
        }
        let elapsed = (now_s - self.start_s).max(0.0);
        let t = (elapsed / self.duration_s).clamp(0.0, 1.0) as f32;
        let remain = 1.0 - t;
        self.peak_opacity * remain * remain * remain
    }
}

#[derive(Default)]
struct LaneFlashState {
    gates: AHashMap<u64, FlashGate>,
    recent_triggers: VecDeque<f64>,
    triggers: u64,
    attenuated_triggers: u64,
    reconcile_seq: u64,
}

impl LaneFlashState {
    fn clear(&mut self) {
        self.gates.clear();
        self.recent_triggers.clear();
    }

    fn clear_gates(&mut self) {
        self.gates.clear();
    }

    fn burst_scales(&mut self, now_s: f64, tier: LiquidationTier) -> (f32, f64, bool) {
        let cutoff = now_s - BURST_WINDOW_S;
        while self.recent_triggers.front().is_some_and(|&t| t < cutoff) {
            self.recent_triggers.pop_front();
        }
        if tier == LiquidationTier::Whale {
            return (1.0, 1.0, false);
        }
        let rate_hz = self.recent_triggers.len() as f64 / BURST_WINDOW_S;
        if rate_hz <= BURST_SOFT_RATE_HZ {
            return (1.0, 1.0, false);
        }
        let t = ((rate_hz - BURST_SOFT_RATE_HZ) / (BURST_HARD_RATE_HZ - BURST_SOFT_RATE_HZ))
            .clamp(0.0, 1.0);
        let op_scale = 1.0 + (BURST_MIN_OPACITY_SCALE - 1.0) * (t as f32);
        let dur_scale = 1.0 + (BURST_MIN_DURATION_SCALE - 1.0) * t;
        (op_scale, dur_scale, true)
    }

    fn record_trigger_time(&mut self, now_s: f64) {
        if self.recent_triggers.len() >= MAX_RECENT_TRIGGERS {
            self.recent_triggers.pop_front();
        }
        self.recent_triggers.push_back(now_s);
    }

    fn reconcile(
        &mut self,
        visible_rows: &[RawOrder],
        prev_slot_ids: &[Option<u64>],
        candidates: &[FlashCandidate],
        flags: FlashReconcileFlags,
        out_actions: &mut Vec<SlotFlashAction>,
    ) {
        let FlashReconcileFlags {
            now_s,
            allow_trigger,
            reduce_motion,
            impact_filter,
        } = flags;
        out_actions.clear();
        self.reconcile_seq = self.reconcile_seq.wrapping_add(1);
        let cur_seq = self.reconcile_seq;

        if reduce_motion {
            self.clear();
            out_actions.resize(visible_rows.len(), SlotFlashAction::EnsureOff);
            return;
        }

        if allow_trigger && !candidates.is_empty() {
            for cand in candidates {
                if impact_filter.is_some_and(|want_pos| want_pos != cand.is_positive_impact) {
                    continue;
                }
                let (op_scale, dur_scale, attenuated) = self.burst_scales(now_s, cand.tier);
                let (base_peak, base_dur) = match cand.tier {
                    LiquidationTier::Normal => (NORMAL_FLASH_PEAK_OPACITY, NORMAL_FLASH_DURATION_S),
                    LiquidationTier::Large => (LARGE_FLASH_PEAK_OPACITY, LARGE_FLASH_DURATION_S),
                    LiquidationTier::Whale => (WHALE_FLASH_PEAK_OPACITY, WHALE_FLASH_DURATION_S),
                };
                let peak_opacity = base_peak * op_scale;
                let duration_s = base_dur * dur_scale;
                self.gates.insert(
                    cand.id,
                    FlashGate {
                        start_s: now_s,
                        duration_s,
                        active_until_s: now_s + duration_s,
                        peak_opacity,
                        is_positive_impact: cand.is_positive_impact,
                        trigger_seq: cur_seq,
                    },
                );
                self.record_trigger_time(now_s);
                self.triggers = self.triggers.wrapping_add(1);
                if attenuated {
                    self.attenuated_triggers = self.attenuated_triggers.wrapping_add(1);
                }
            }
        }

        for (slot_idx, row) in visible_rows.iter().enumerate() {
            let same_slot = prev_slot_ids
                .get(slot_idx)
                .copied()
                .flatten()
                .is_some_and(|prev| prev == row.id);
            match self.gates.get(&row.id).copied() {
                Some(gate) if now_s < gate.active_until_s => {
                    if gate.trigger_seq == cur_seq {
                        out_actions.push(SlotFlashAction::TriggerFresh {
                            is_positive_impact: gate.is_positive_impact,
                            peak_opacity: gate.peak_opacity,
                            duration_s: gate.duration_s,
                        });
                    } else if same_slot {
                        out_actions.push(SlotFlashAction::KeepRunning);
                    } else {
                        let remaining_s = (gate.active_until_s - now_s).max(0.0);
                        out_actions.push(SlotFlashAction::TransferRemaining {
                            is_positive_impact: gate.is_positive_impact,
                            from_opacity: gate.opacity_at(now_s),
                            remaining_s,
                        });
                    }
                }
                _ => out_actions.push(SlotFlashAction::EnsureOff),
            }
        }

        if self.gates.len() > MAX_TRACKED_GATES {
            self.gates.retain(|_, gate| now_s < gate.active_until_s);
        }
    }
}

#[derive(Default)]
pub struct LiquidationsFlashTracker {
    primary: LaneFlashState,
    split_short: LaneFlashState,
    split_long: LaneFlashState,
}

impl LiquidationsFlashTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.primary.clear();
        self.split_short.clear();
        self.split_long.clear();
    }

    pub fn clear_gates(&mut self) {
        self.primary.clear_gates();
        self.split_short.clear_gates();
        self.split_long.clear_gates();
    }

    pub fn reconcile_lane(
        &mut self,
        lane: StreamLane,
        visible_rows: &[RawOrder],
        prev_slot_ids: &[Option<u64>],
        candidates: &[FlashCandidate],
        flags: FlashReconcileFlags,
        out_actions: &mut Vec<SlotFlashAction>,
    ) {
        let state = match lane {
            StreamLane::Primary => &mut self.primary,
            StreamLane::SplitShort => &mut self.split_short,
            StreamLane::SplitLong => &mut self.split_long,
        };
        state.reconcile(visible_rows, prev_slot_ids, candidates, flags, out_actions);
    }

    pub fn triggers_for(&self, lane: StreamLane) -> u64 {
        match lane {
            StreamLane::Primary => self.primary.triggers,
            StreamLane::SplitShort => self.split_short.triggers,
            StreamLane::SplitLong => self.split_long.triggers,
        }
    }

    pub fn triggers_total(&self) -> u64 {
        self.primary
            .triggers
            .wrapping_add(self.split_short.triggers)
            .wrapping_add(self.split_long.triggers)
    }

    pub fn attenuated_triggers_total(&self) -> u64 {
        self.primary
            .attenuated_triggers
            .wrapping_add(self.split_short.attenuated_triggers)
            .wrapping_add(self.split_long.attenuated_triggers)
    }
}
