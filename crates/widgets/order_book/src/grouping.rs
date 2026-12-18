use data_core::decimal::Decimal;
use market_model::venue::VenueId;
use smol_str::{SmolStr, format_smolstr};

pub const TARGET_MAX_OPTIONS: usize = 7;
pub const MAX_STEP_OPTIONS: usize = 12;

const MAX_TIER_SCRATCH: usize = 64;
const MAX_STEP_PRICE_RATIO: Decimal = Decimal::from_parts(8, 0, 0, false, 3);
const SPAN_BUCKET_DIVISOR: Decimal = Decimal::from_parts(3, 0, 0, false, 0);
const FALLBACK_TICK: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepLadder {
    steps: [Decimal; MAX_STEP_OPTIONS],
    len: u8,
}

impl Default for StepLadder {
    fn default() -> Self {
        Self::single(FALLBACK_TICK)
    }
}

impl StepLadder {
    pub const fn empty() -> Self {
        Self {
            steps: [Decimal::ZERO; MAX_STEP_OPTIONS],
            len: 0,
        }
    }

    pub fn single(step: Decimal) -> Self {
        let mut out = Self::empty();
        out.steps[0] = step.normalize();
        out.len = 1;
        out
    }

    pub fn as_slice(&self) -> &[Decimal] {
        &self.steps[..usize::from(self.len)]
    }

    pub const fn len(&self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn first(&self) -> Option<Decimal> {
        self.as_slice().first().copied()
    }

    pub fn last(&self) -> Option<Decimal> {
        self.as_slice().last().copied()
    }

    pub fn get(&self, index: usize) -> Option<Decimal> {
        self.as_slice().get(index).copied()
    }

    pub fn contains(&self, step: Decimal) -> bool {
        self.as_slice().contains(&step)
    }

    pub fn position(&self, step: Decimal) -> Option<usize> {
        self.as_slice().iter().position(|&s| s == step)
    }

    pub fn with_pinned(&self, step: Decimal) -> Self {
        let norm = step.normalize();
        if self.contains(norm) || usize::from(self.len) >= MAX_STEP_OPTIONS {
            return *self;
        }
        let mut out = *self;
        let len = usize::from(out.len);
        let insert_at = out.steps[..len]
            .iter()
            .position(|&s| s > norm)
            .unwrap_or(len);
        out.steps.copy_within(insert_at..len, insert_at + 1);
        out.steps[insert_at] = norm;
        out.len = (len + 1) as u8;
        out
    }

    fn push(&mut self, step: Decimal) -> bool {
        let len = usize::from(self.len);
        if len >= MAX_STEP_OPTIONS {
            return false;
        }
        self.steps[len] = step.normalize();
        self.len = (len + 1) as u8;
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LadderAnchor {
    mid_price: Decimal,
    raw_span: Decimal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InitialSyncOutcome {
    pub config_changed: bool,
    pub ladder_changed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveBookOutcome {
    pub config_changed: bool,
    pub ladder_changed: bool,
    pub effective_min_changed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdaptiveGroupingState {
    venue: VenueId,
    catalog_tick: Decimal,
    effective_min: Decimal,
    base_ladder: StepLadder,
    displayed_ladder: StepLadder,
    anchor: Option<LadderAnchor>,
}

impl Default for AdaptiveGroupingState {
    fn default() -> Self {
        Self::new(VenueId::Binance, FALLBACK_TICK)
    }
}

impl AdaptiveGroupingState {
    pub fn new(venue: VenueId, catalog_tick: Decimal) -> Self {
        let tick = normalize_positive_tick(catalog_tick);
        let ladder = StepLadder::single(tick);
        Self {
            venue,
            catalog_tick: tick,
            effective_min: tick,
            base_ladder: ladder,
            displayed_ladder: ladder,
            anchor: None,
        }
    }

    pub fn reset(&mut self, venue: VenueId, catalog_tick: Decimal, saved_step: Option<Decimal>) {
        let tick = normalize_positive_tick(catalog_tick);
        let base = StepLadder::single(tick);
        let displayed = match saved_step {
            Some(step) if step > tick && is_exact_multiple(step, tick) => base.with_pinned(step),
            _ => base,
        };
        self.venue = venue;
        self.catalog_tick = tick;
        self.effective_min = tick;
        self.base_ladder = base;
        self.displayed_ladder = displayed;
        self.anchor = None;
    }

    pub const fn is_anchored(&self) -> bool {
        self.anchor.is_some()
    }

    pub const fn effective_min(&self) -> Decimal {
        self.effective_min
    }

    pub const fn base_ladder(&self) -> StepLadder {
        self.base_ladder
    }

    pub const fn displayed_ladder(&self) -> StepLadder {
        self.displayed_ladder
    }

    pub fn active_step(&self, config_step: Option<Decimal>) -> Decimal {
        match config_step {
            Some(step) if is_exact_multiple(step, self.effective_min) => step.normalize(),
            _ => self.effective_min,
        }
    }

    pub fn on_initial_sync(
        &mut self,
        mid_price: Option<Decimal>,
        raw_span: Decimal,
        config_step: &mut Option<Decimal>,
    ) -> InitialSyncOutcome {
        let Some(mid) = mid_price.filter(|&m| m > Decimal::ZERO) else {
            return InitialSyncOutcome {
                config_changed: false,
                ladder_changed: false,
            };
        };

        let prev_displayed = self.displayed_ladder;
        let clamped_span = raw_span.max(Decimal::ZERO);
        self.effective_min = effective_min_step(self.venue, self.catalog_tick, Some(mid));
        self.base_ladder = build_adaptive_ladder(self.effective_min, Some(mid), clamped_span);
        self.anchor = Some(LadderAnchor {
            mid_price: mid,
            raw_span: clamped_span,
        });

        let mut config_changed = false;
        if let Some(saved) = *config_step {
            let norm = saved.normalize();
            if norm == self.effective_min {
                *config_step = None;
                config_changed = true;
            } else if self.base_ladder.contains(norm) {
                if norm.scale() != saved.scale() {
                    *config_step = Some(norm);
                }
            } else {
                *config_step = None;
                config_changed = true;
            }
        }
        self.displayed_ladder = self.base_ladder;

        InitialSyncOutcome {
            config_changed,
            ladder_changed: self.displayed_ladder != prev_displayed,
        }
    }

    pub fn on_live_book(
        &mut self,
        mid_price: Option<Decimal>,
        raw_span: Decimal,
        config_step: &mut Option<Decimal>,
    ) -> LiveBookOutcome {
        let Some(mid) = mid_price.filter(|&m| m > Decimal::ZERO) else {
            return LiveBookOutcome {
                config_changed: false,
                ladder_changed: false,
                effective_min_changed: false,
            };
        };

        let Some(anc) = self.anchor else {
            let prev_min = self.effective_min;
            let outcome = self.on_initial_sync(Some(mid), raw_span, config_step);
            return LiveBookOutcome {
                config_changed: outcome.config_changed,
                ladder_changed: outcome.ladder_changed,
                effective_min_changed: self.effective_min != prev_min,
            };
        };

        let next_min = effective_min_step(self.venue, self.catalog_tick, Some(mid));
        let min_changed = next_min != self.effective_min;
        let mid_outside = !within_ratio_band(mid, anc.mid_price, 1, 2, 2, 1);
        let span_outside = if raw_span <= Decimal::ZERO {
            false
        } else if anc.raw_span <= Decimal::ZERO {
            true
        } else {
            !within_ratio_band(raw_span, anc.raw_span, 2, 5, 5, 2)
        };

        if !min_changed && !mid_outside && !span_outside {
            return LiveBookOutcome {
                config_changed: false,
                ladder_changed: false,
                effective_min_changed: false,
            };
        }

        let effective_span = if raw_span > Decimal::ZERO {
            raw_span
        } else {
            anc.raw_span
        };
        let prev_displayed = self.displayed_ladder;
        self.effective_min = next_min;
        self.base_ladder = build_adaptive_ladder(next_min, Some(mid), effective_span);
        self.anchor = Some(LadderAnchor {
            mid_price: mid,
            raw_span: effective_span,
        });

        let mut config_changed = false;
        let mut next_displayed = self.base_ladder;
        if let Some(selected) = *config_step {
            let norm = selected.normalize();
            if norm == self.effective_min {
                *config_step = None;
                config_changed = true;
            } else if is_exact_multiple(norm, self.effective_min) {
                next_displayed = self.base_ladder.with_pinned(norm);
            } else {
                *config_step = None;
                config_changed = true;
            }
        }
        self.displayed_ladder = next_displayed;

        LiveBookOutcome {
            config_changed,
            ladder_changed: self.displayed_ladder != prev_displayed,
            effective_min_changed: min_changed,
        }
    }

    pub fn select_step(&mut self, step: Decimal, config_step: &mut Option<Decimal>) -> bool {
        let norm = step.normalize();
        if !is_exact_multiple(norm, self.effective_min) {
            return false;
        }
        let next_config = if norm == self.effective_min {
            None
        } else {
            Some(norm)
        };
        let next_displayed = match next_config {
            Some(s) => self.base_ladder.with_pinned(s),
            None => self.base_ladder,
        };
        let changed = *config_step != next_config || self.displayed_ladder != next_displayed;
        *config_step = next_config;
        self.displayed_ladder = next_displayed;
        changed
    }
}

pub fn format_step_text(step: Decimal) -> SmolStr {
    format_smolstr!("{}", step.normalize())
}

pub fn is_exact_multiple(step: Decimal, base_tick: Decimal) -> bool {
    if step <= Decimal::ZERO || base_tick <= Decimal::ZERO || step < base_tick {
        return false;
    }
    step.checked_rem(base_tick).is_some_and(|rem| rem.is_zero())
}

pub fn effective_min_step(
    venue: VenueId,
    catalog_tick: Decimal,
    mid_price: Option<Decimal>,
) -> Decimal {
    let tick = normalize_positive_tick(catalog_tick);
    if venue != VenueId::Hyperliquid {
        return tick;
    }
    let Some(mid) = mid_price.filter(|&m| m > Decimal::ZERO) else {
        return tick;
    };
    let sig_fig_exp = (decimal_floor_log10(mid) - 4).min(0);
    let Some(sig_fig_tick) = pow10_decimal(sig_fig_exp) else {
        return tick;
    };
    if sig_fig_tick > tick && is_exact_multiple(sig_fig_tick, tick) {
        sig_fig_tick
    } else {
        tick
    }
}

pub fn build_adaptive_ladder(
    effective_min: Decimal,
    mid_price: Option<Decimal>,
    raw_span: Decimal,
) -> StepLadder {
    let min_step = normalize_positive_tick(effective_min);
    let Some(mid) = mid_price.filter(|&m| m > Decimal::ZERO) else {
        return StepLadder::single(min_step);
    };
    if raw_span <= Decimal::ZERO {
        return StepLadder::single(min_step);
    }
    let Some(price_cap) = mid.checked_mul(MAX_STEP_PRICE_RATIO) else {
        return StepLadder::single(min_step);
    };
    let Some(span_cap) = raw_span.checked_div(SPAN_BUCKET_DIVISOR) else {
        return StepLadder::single(min_step);
    };
    let upper_bound = price_cap.min(span_cap);
    if upper_bound < min_step {
        return StepLadder::single(min_step);
    }

    let canonical = has_only_factors_2_and_5(min_step);
    if let Some(ladder) = collect_grid(
        min_step,
        upper_bound,
        &[1, 2, 5],
        canonical,
        TARGET_MAX_OPTIONS,
    ) {
        return ladder;
    }
    if let Some(ladder) = collect_grid(
        min_step,
        upper_bound,
        &[1, 5],
        canonical,
        TARGET_MAX_OPTIONS,
    ) {
        return ladder;
    }
    collect_thinned_wide_ladder(min_step, upper_bound, canonical)
}

fn normalize_positive_tick(tick: Decimal) -> Decimal {
    if tick > Decimal::ZERO {
        tick.normalize()
    } else {
        FALLBACK_TICK
    }
}

fn decimal_floor_log10(value: Decimal) -> i32 {
    let mantissa = value.mantissa().unsigned_abs();
    (mantissa.ilog10() as i32) - (value.scale() as i32)
}

fn pow10_decimal(exp: i32) -> Option<Decimal> {
    if exp >= 0 {
        let p = u32::try_from(exp).ok()?;
        if p > 28 {
            return None;
        }
        let value = 10i128.checked_pow(p)?;
        Decimal::try_from_i128_with_scale(value, 0).ok()
    } else {
        let scale = u32::try_from(-exp).ok()?;
        if scale > 28 {
            return None;
        }
        Some(Decimal::new(1, scale))
    }
}

fn scaled_decimal(mantissa: u32, exp: i32) -> Option<Decimal> {
    let base = pow10_decimal(exp)?;
    base.checked_mul(Decimal::from(mantissa))
        .map(|d| d.normalize())
}

fn has_only_factors_2_and_5(value: Decimal) -> bool {
    let mut m = value.normalize().mantissa().unsigned_abs();
    if m == 0 {
        return false;
    }
    while m.is_multiple_of(2) {
        m /= 2;
    }
    while m.is_multiple_of(5) {
        m /= 5;
    }
    m == 1
}

fn is_five_mantissa(value: Decimal) -> bool {
    let mut m = value.normalize().mantissa().unsigned_abs();
    while m > 0 && m.is_multiple_of(10) {
        m /= 10;
    }
    m == 5
}

fn within_ratio_band(
    current: Decimal,
    anchor: Decimal,
    low_num: u32,
    low_den: u32,
    high_num: u32,
    high_den: u32,
) -> bool {
    let low_ok = current
        .checked_mul(Decimal::from(low_den))
        .zip(anchor.checked_mul(Decimal::from(low_num)))
        .is_some_and(|(lhs, rhs)| lhs >= rhs);
    let high_ok = current
        .checked_mul(Decimal::from(high_den))
        .zip(anchor.checked_mul(Decimal::from(high_num)))
        .is_some_and(|(lhs, rhs)| lhs <= rhs);
    low_ok && high_ok
}

fn collect_grid(
    min_step: Decimal,
    upper_bound: Decimal,
    mantissas: &[u32],
    canonical: bool,
    limit: usize,
) -> Option<StepLadder> {
    let mut ladder = StepLadder::single(min_step);
    if canonical {
        let min_exp = decimal_floor_log10(min_step);
        let max_exp = decimal_floor_log10(upper_bound);
        for exp in min_exp..=max_exp {
            for &m in mantissas {
                let Some(cand) = scaled_decimal(m, exp) else {
                    continue;
                };
                if cand <= min_step {
                    continue;
                }
                if cand > upper_bound {
                    break;
                }
                if !is_exact_multiple(cand, min_step) {
                    continue;
                }
                if ladder.len() >= limit {
                    return None;
                }
                ladder.push(cand);
            }
        }
    } else {
        let max_ratio = upper_bound.checked_div(min_step)?;
        if max_ratio < Decimal::ONE {
            return Some(ladder);
        }
        let max_exp = decimal_floor_log10(max_ratio).max(0);
        for exp in 0..=max_exp {
            for &m in mantissas {
                let Some(mult) = scaled_decimal(m, exp) else {
                    continue;
                };
                let Some(cand) = min_step.checked_mul(mult).map(|d| d.normalize()) else {
                    continue;
                };
                if cand <= min_step {
                    continue;
                }
                if cand > upper_bound {
                    break;
                }
                if ladder.len() >= limit {
                    return None;
                }
                ladder.push(cand);
            }
        }
    }
    Some(ladder)
}

fn collect_thinned_wide_ladder(
    min_step: Decimal,
    upper_bound: Decimal,
    canonical: bool,
) -> StepLadder {
    let mut buf = [Decimal::ZERO; MAX_TIER_SCRATCH];
    let mut len = fill_scratch(min_step, upper_bound, &[1, 5], canonical, &mut buf);
    if len == 0 {
        len = fill_scratch(min_step, upper_bound, &[1], canonical, &mut buf);
    }
    if len == 0 {
        return StepLadder::single(min_step);
    }

    if len > TARGET_MAX_OPTIONS {
        let mut idx = 1usize;
        while len > TARGET_MAX_OPTIONS && idx < len {
            let candidate = buf[idx];
            let removable = if canonical {
                is_five_mantissa(candidate)
            } else {
                candidate
                    .checked_div(min_step)
                    .is_some_and(is_five_mantissa)
            };
            if removable {
                buf.copy_within((idx + 1)..len, idx);
                len -= 1;
            } else {
                idx += 1;
            }
        }
    }

    if len <= TARGET_MAX_OPTIONS {
        let mut out = StepLadder::empty();
        for &step in &buf[..len] {
            out.push(step);
        }
        return out;
    }

    let mut out = StepLadder::empty();
    let slots = TARGET_MAX_OPTIONS;
    for i in 0..slots {
        let pick = (i * (len - 1)) / (slots - 1);
        out.push(buf[pick]);
    }
    out
}

fn fill_scratch(
    min_step: Decimal,
    upper_bound: Decimal,
    mantissas: &[u32],
    canonical: bool,
    buf: &mut [Decimal; MAX_TIER_SCRATCH],
) -> usize {
    buf[0] = min_step;
    let mut len = 1usize;
    if canonical {
        let min_exp = decimal_floor_log10(min_step);
        let max_exp = decimal_floor_log10(upper_bound);
        for exp in min_exp..=max_exp {
            for &m in mantissas {
                let Some(cand) = scaled_decimal(m, exp) else {
                    continue;
                };
                if cand <= min_step {
                    continue;
                }
                if cand > upper_bound {
                    break;
                }
                if !is_exact_multiple(cand, min_step) {
                    continue;
                }
                if len >= MAX_TIER_SCRATCH {
                    return 0;
                }
                buf[len] = cand;
                len += 1;
            }
        }
    } else {
        let Some(max_ratio) = upper_bound.checked_div(min_step) else {
            return len;
        };
        if max_ratio < Decimal::ONE {
            return len;
        }
        let max_exp = decimal_floor_log10(max_ratio).max(0);
        for exp in 0..=max_exp {
            for &m in mantissas {
                let Some(mult) = scaled_decimal(m, exp) else {
                    continue;
                };
                let Some(cand) = min_step.checked_mul(mult).map(|d| d.normalize()) else {
                    continue;
                };
                if cand <= min_step {
                    continue;
                }
                if cand > upper_bound {
                    break;
                }
                if len >= MAX_TIER_SCRATCH {
                    return 0;
                }
                buf[len] = cand;
                len += 1;
            }
        }
    }
    len
}
