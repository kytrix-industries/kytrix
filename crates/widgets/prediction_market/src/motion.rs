use std::time::Duration;

pub(crate) const DEPTH_ANIMATION_RESPONSE_PER_SECOND: f32 = 12.0;

pub(crate) const DEPTH_ANIMATION_SETTLE_EPSILON: f32 = 0.001;

#[must_use]
pub(crate) fn depth_is_active(span: f32) -> bool {
    span > DEPTH_ANIMATION_SETTLE_EPSILON
}

#[must_use]
pub(crate) fn depth_progress(elapsed: Duration, span: f32) -> f32 {
    let remaining_progress = (-DEPTH_ANIMATION_RESPONSE_PER_SECOND * elapsed.as_secs_f32()).exp();
    if span * remaining_progress <= DEPTH_ANIMATION_SETTLE_EPSILON {
        1.0
    } else {
        1.0 - remaining_progress
    }
}

#[must_use]
pub(crate) fn depth_settle_duration(span: f32) -> Duration {
    if !depth_is_active(span) {
        return Duration::ZERO;
    }
    let seconds =
        (span / DEPTH_ANIMATION_SETTLE_EPSILON).ln() / DEPTH_ANIMATION_RESPONSE_PER_SECOND;
    Duration::from_secs_f32(seconds.max(0.0))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        DEPTH_ANIMATION_SETTLE_EPSILON, depth_is_active, depth_progress, depth_settle_duration,
    };

    const FROZEN_SAMPLES: [(u64, f32); 5] = [
        (0, 0.0),
        (8, 0.091_535_985),
        (33, 0.326_993_3),
        (150, 0.834_701_1),
        (1000, 1.0),
    ];

    #[test]
    fn the_curve_matches_the_frozen_legacy_samples() {
        for (millis, expected) in FROZEN_SAMPLES {
            assert_eq!(
                depth_progress(Duration::from_millis(millis), 1.0),
                expected,
                "a {millis} ms sample drifted from the reviewed curve"
            );
        }
    }

    #[test]
    fn the_settle_duration_lands_on_the_end_of_the_curve() {
        let span = 0.75;
        let settled = depth_progress(depth_settle_duration(span), span);

        assert!(
            settled >= 1.0
                || (span * (1.0 - settled) - DEPTH_ANIMATION_SETTLE_EPSILON).abs() < 1e-6,
            "the animation duration covers the settle point"
        );
        assert!(depth_is_active(span));
        assert_eq!(
            depth_settle_duration(DEPTH_ANIMATION_SETTLE_EPSILON),
            Duration::ZERO
        );
        assert!(!depth_is_active(DEPTH_ANIMATION_SETTLE_EPSILON));
    }
}
