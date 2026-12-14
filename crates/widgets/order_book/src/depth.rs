pub const UI_MAX_DEPTH: usize = 150;
pub const TARGET_DEFAULT_DEPTH: usize = 25;
pub const TARGET_MAX_DEPTH_OPTIONS: usize = 6;
pub const MAX_DEPTH_OPTIONS: usize = 8;

const PRESET_DENSE: [usize; 8] = [5, 10, 15, 20, 25, 50, 100, 150];
const PRESET_THINNED: [usize; 6] = [5, 10, 25, 50, 100, 150];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DepthLadder {
    steps: [u16; MAX_DEPTH_OPTIONS],
    len: u8,
}

impl Default for DepthLadder {
    fn default() -> Self {
        build_depth_ladder(UI_MAX_DEPTH as u16, None)
    }
}

impl DepthLadder {
    pub const fn empty() -> Self {
        Self {
            steps: [0; MAX_DEPTH_OPTIONS],
            len: 0,
        }
    }

    pub const fn len(&self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn first(&self) -> Option<usize> {
        (self.len > 0).then(|| usize::from(self.steps[0]))
    }

    pub fn last(&self) -> Option<usize> {
        let len = usize::from(self.len);
        (len > 0).then(|| usize::from(self.steps[len - 1]))
    }

    pub fn get(&self, index: usize) -> Option<usize> {
        let len = usize::from(self.len);
        (index < len).then(|| usize::from(self.steps[index]))
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = usize> + '_ {
        self.steps[..usize::from(self.len)]
            .iter()
            .map(|&v| usize::from(v))
    }

    pub fn contains(&self, count: usize) -> bool {
        let Ok(target) = u16::try_from(count) else {
            return false;
        };
        self.steps[..usize::from(self.len)].contains(&target)
    }

    pub fn position(&self, count: usize) -> Option<usize> {
        let target = u16::try_from(count).ok()?;
        self.steps[..usize::from(self.len)]
            .iter()
            .position(|&v| v == target)
    }

    pub fn default_option(&self) -> usize {
        for &raw in self.steps[..usize::from(self.len)].iter().rev() {
            let opt = usize::from(raw);
            if opt <= TARGET_DEFAULT_DEPTH {
                return opt;
            }
        }
        self.first().unwrap_or(1)
    }

    pub fn resolve_preference(&self, pref: Option<usize>) -> usize {
        let Some(target) = pref else {
            return self.default_option();
        };
        let len = usize::from(self.len);
        if len == 0 {
            return target.clamp(1, UI_MAX_DEPTH);
        }
        if self.contains(target) {
            return target;
        }
        let mut best = usize::from(self.steps[0]);
        let mut best_dist = best.abs_diff(target);
        for &raw in &self.steps[1..len] {
            let opt = usize::from(raw);
            let dist = opt.abs_diff(target);
            if dist < best_dist {
                best = opt;
                best_dist = dist;
            }
        }
        best
    }

    pub fn with_pinned(&self, count: usize) -> Self {
        if count == 0 || count > UI_MAX_DEPTH || self.contains(count) {
            return *self;
        }
        let len = usize::from(self.len);
        if len >= MAX_DEPTH_OPTIONS {
            return *self;
        }
        let val = count as u16;
        let mut out = *self;
        let insert_at = out.steps[..len]
            .iter()
            .position(|&v| v > val)
            .unwrap_or(len);
        out.steps.copy_within(insert_at..len, insert_at + 1);
        out.steps[insert_at] = val;
        out.len = (len + 1) as u8;
        out
    }

    fn push(&mut self, count: usize) -> bool {
        let len = usize::from(self.len);
        if len >= MAX_DEPTH_OPTIONS || count == 0 || count > UI_MAX_DEPTH {
            return false;
        }
        self.steps[len] = count as u16;
        self.len = (len + 1) as u8;
        true
    }
}

pub fn build_depth_ladder(route_depth: u16, observed_raw_depth: Option<usize>) -> DepthLadder {
    let route_cap = usize::from(route_depth).clamp(1, UI_MAX_DEPTH);
    let effective_cap = match observed_raw_depth {
        Some(raw) if raw > 0 && raw < route_cap => {
            let covering = PRESET_DENSE
                .iter()
                .copied()
                .find(|&preset| preset >= raw)
                .unwrap_or(UI_MAX_DEPTH);
            covering.min(route_cap)
        }
        _ => route_cap,
    };

    let dense = collect_depth_presets(&PRESET_DENSE, effective_cap);
    if dense.len() <= TARGET_MAX_DEPTH_OPTIONS {
        return dense;
    }
    collect_depth_presets(&PRESET_THINNED, effective_cap)
}

fn collect_depth_presets(presets: &[usize], effective_cap: usize) -> DepthLadder {
    let mut ladder = DepthLadder::empty();
    for &preset in presets {
        if preset <= effective_cap {
            ladder.push(preset);
        }
    }
    if ladder.last().is_none_or(|last| last < effective_cap) {
        ladder.push(effective_cap);
    }
    ladder
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DepthSyncOutcome {
    pub ladder_changed: bool,
    pub active_window_changed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdaptiveDepthState {
    route_cap: u16,
    base_ladder: DepthLadder,
    displayed_ladder: DepthLadder,
    anchored_raw_depth: Option<u16>,
    pinned_window: Option<u16>,
}

impl Default for AdaptiveDepthState {
    fn default() -> Self {
        Self::new(UI_MAX_DEPTH as u16)
    }
}

impl AdaptiveDepthState {
    pub fn new(route_depth: u16) -> Self {
        let route_cap = route_depth.clamp(1, UI_MAX_DEPTH as u16);
        let base_ladder = build_depth_ladder(route_cap, None);
        Self {
            route_cap,
            base_ladder,
            displayed_ladder: base_ladder,
            anchored_raw_depth: None,
            pinned_window: None,
        }
    }

    pub fn reset(&mut self, route_depth: u16) {
        *self = Self::new(route_depth);
    }

    pub const fn is_anchored(&self) -> bool {
        self.anchored_raw_depth.is_some()
    }

    pub const fn route_cap(&self) -> usize {
        self.route_cap as usize
    }

    pub const fn base_ladder(&self) -> DepthLadder {
        self.base_ladder
    }

    pub const fn displayed_ladder(&self) -> DepthLadder {
        self.displayed_ladder
    }

    pub fn pinned_window(&self) -> Option<usize> {
        self.pinned_window.map(usize::from)
    }

    pub fn active_window(&self, config_window: Option<usize>) -> usize {
        if let Some(pinned) = self.pinned_window {
            return usize::from(pinned);
        }
        self.displayed_ladder.resolve_preference(config_window)
    }

    pub fn on_initial_sync(
        &mut self,
        raw_depth: usize,
        config_window: Option<usize>,
    ) -> DepthSyncOutcome {
        if raw_depth == 0 {
            return DepthSyncOutcome {
                ladder_changed: false,
                active_window_changed: false,
            };
        }
        let prev_displayed = self.displayed_ladder;
        let prev_active = self.active_window(config_window);
        let clamped_raw = raw_depth.min(usize::from(self.route_cap)) as u16;
        self.anchored_raw_depth = Some(clamped_raw);
        self.base_ladder = build_depth_ladder(self.route_cap, Some(usize::from(clamped_raw)));
        self.pinned_window = None;
        self.displayed_ladder = self.base_ladder;
        let next_active = self.active_window(config_window);
        DepthSyncOutcome {
            ladder_changed: self.displayed_ladder != prev_displayed,
            active_window_changed: next_active != prev_active,
        }
    }

    pub fn on_live_book(
        &mut self,
        raw_depth: usize,
        config_window: Option<usize>,
    ) -> DepthSyncOutcome {
        if raw_depth == 0 {
            return DepthSyncOutcome {
                ladder_changed: false,
                active_window_changed: false,
            };
        }
        let Some(anchor) = self.anchored_raw_depth else {
            return self.on_initial_sync(raw_depth, config_window);
        };
        let clamped_raw = raw_depth.min(usize::from(self.route_cap)) as u16;
        if clamped_raw == anchor {
            return DepthSyncOutcome {
                ladder_changed: false,
                active_window_changed: false,
            };
        }
        let downward = usize::from(clamped_raw) * 2 < usize::from(anchor);
        let upward = usize::from(clamped_raw) * 2 >= usize::from(anchor) * 3
            || (clamped_raw == self.route_cap && anchor < self.route_cap);
        if !downward && !upward {
            return DepthSyncOutcome {
                ladder_changed: false,
                active_window_changed: false,
            };
        }

        let prev_displayed = self.displayed_ladder;
        let prev_active = self.active_window(config_window);
        self.anchored_raw_depth = Some(clamped_raw);
        self.base_ladder = build_depth_ladder(self.route_cap, Some(usize::from(clamped_raw)));

        let pin_target =
            config_window.filter(|&pref| pref == prev_active && !self.base_ladder.contains(pref));
        self.pinned_window = pin_target.map(|v| v as u16);
        self.displayed_ladder = match pin_target {
            Some(pinned) => self.base_ladder.with_pinned(pinned),
            None => self.base_ladder,
        };
        let next_active = self.active_window(config_window);
        DepthSyncOutcome {
            ladder_changed: self.displayed_ladder != prev_displayed,
            active_window_changed: next_active != prev_active,
        }
    }

    pub fn select_window(&mut self, chosen: usize, config_window: &mut Option<usize>) -> bool {
        if !self.displayed_ladder.contains(chosen) {
            return false;
        }
        let prev_active = self.active_window(*config_window);
        let prev_displayed = self.displayed_ladder;
        let prev_config = *config_window;

        let next_config = if chosen == self.base_ladder.default_option() {
            None
        } else {
            Some(chosen)
        };
        if self.base_ladder.contains(chosen) {
            self.pinned_window = None;
            self.displayed_ladder = self.base_ladder;
        }
        *config_window = next_config;
        let next_active = self.active_window(*config_window);
        *config_window != prev_config
            || self.displayed_ladder != prev_displayed
            || next_active != prev_active
    }
}
