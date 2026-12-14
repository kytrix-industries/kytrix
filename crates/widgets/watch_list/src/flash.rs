use std::collections::VecDeque;

use ahash::AHashMap;

pub const NORMAL_FLASH_PEAK_OPACITY: f32 = 0.26;
pub const NORMAL_FLASH_DURATION_S: f64 = 0.42;
pub const BURST_WINDOW_S: f64 = 0.50;
pub const BURST_SOFT_RATE_HZ: f64 = 20.0;
pub const BURST_HARD_RATE_HZ: f64 = 80.0;
pub const BURST_MIN_OPACITY_SCALE: f32 = 0.50;
pub const BURST_MIN_DURATION_SCALE: f64 = 0.62;
const MAX_RECENT_TRIGGERS: usize = 64;
const MAX_TRACKED_GATES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlashCandidate {
    pub key: u16,
    pub is_up: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlashReconcileFlags {
    pub now_s: f64,
    pub allow_trigger: bool,
    pub reduce_motion: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SlotFlashAction {
    TriggerFresh {
        is_up: bool,
        peak_opacity: f32,
        duration_s: f64,
    },
    KeepRunning,
    TransferRemaining {
        is_up: bool,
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
    is_up: bool,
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
pub struct WatchListFlashTracker {
    gates: AHashMap<u16, FlashGate>,
    recent_triggers: VecDeque<f64>,
    triggers: u64,
    attenuated_triggers: u64,
    reconcile_seq: u64,
}

impl WatchListFlashTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.gates.clear();
        self.recent_triggers.clear();
    }

    pub fn clear_gates(&mut self) {
        self.gates.clear();
    }

    pub fn remove_key(&mut self, key: u16) {
        self.gates.remove(&key);
    }

    fn burst_scales(&mut self, now_s: f64) -> (f32, f64, bool) {
        let cutoff = now_s - BURST_WINDOW_S;
        while self.recent_triggers.front().is_some_and(|&t| t < cutoff) {
            self.recent_triggers.pop_front();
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

    pub fn reconcile(
        &mut self,
        visible_keys: &[u16],
        prev_slot_keys: &[Option<u16>],
        candidates: &[FlashCandidate],
        flags: FlashReconcileFlags,
        out_actions: &mut Vec<SlotFlashAction>,
    ) {
        let FlashReconcileFlags {
            now_s,
            allow_trigger,
            reduce_motion,
        } = flags;
        out_actions.clear();
        self.reconcile_seq = self.reconcile_seq.wrapping_add(1);
        let cur_seq = self.reconcile_seq;

        if reduce_motion {
            self.clear();
            out_actions.resize(visible_keys.len(), SlotFlashAction::EnsureOff);
            return;
        }

        if allow_trigger && !candidates.is_empty() {
            for cand in candidates {
                let (op_scale, dur_scale, attenuated) = self.burst_scales(now_s);
                let peak_opacity = NORMAL_FLASH_PEAK_OPACITY * op_scale;
                let duration_s = NORMAL_FLASH_DURATION_S * dur_scale;
                self.gates.insert(
                    cand.key,
                    FlashGate {
                        start_s: now_s,
                        duration_s,
                        active_until_s: now_s + duration_s,
                        peak_opacity,
                        is_up: cand.is_up,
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

        for (slot_idx, &key) in visible_keys.iter().enumerate() {
            let same_slot = prev_slot_keys
                .get(slot_idx)
                .copied()
                .flatten()
                .is_some_and(|prev| prev == key);
            match self.gates.get(&key).copied() {
                Some(gate) if now_s < gate.active_until_s => {
                    if gate.trigger_seq == cur_seq {
                        out_actions.push(SlotFlashAction::TriggerFresh {
                            is_up: gate.is_up,
                            peak_opacity: gate.peak_opacity,
                            duration_s: gate.duration_s,
                        });
                    } else if same_slot {
                        out_actions.push(SlotFlashAction::KeepRunning);
                    } else {
                        let remaining_s = (gate.active_until_s - now_s).max(0.0);
                        out_actions.push(SlotFlashAction::TransferRemaining {
                            is_up: gate.is_up,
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

    pub const fn triggers_total(&self) -> u64 {
        self.triggers
    }

    pub const fn attenuated_triggers_total(&self) -> u64 {
        self.attenuated_triggers
    }
}
