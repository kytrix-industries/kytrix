#[cfg(feature = "perf-probe")]
macro_rules! perf_frame_begin {
    ($window:expr) => {
        $crate::perf::begin_frame($window);
    };
}

#[cfg(not(feature = "perf-probe"))]
macro_rules! perf_frame_begin {
    ($window:expr) => {};
}

#[cfg(feature = "perf-probe")]
macro_rules! perf_frame_finish {
    ($committed:expr, $target:expr) => {{
        let perf_committed = $committed;
        let perf_target = $target;
        let perf_profile = $crate::perf::finish(perf_committed, perf_target.as_deref());
        if let (Some(perf_profile), Some(perf_target)) = (perf_profile, perf_target) {
            perf_target.install_frame_profile(perf_profile, perf_committed);
        }
    }};
}

#[cfg(not(feature = "perf-probe"))]
macro_rules! perf_frame_finish {
    ($committed:expr, $target:expr) => {};
}

#[cfg(feature = "perf-probe")]
macro_rules! perf_stage {
    ($segment:ident, $body:expr) => {{
        let perf_stage_started = ::std::time::Instant::now();
        let perf_stage_value = $body;
        $crate::perf::note_stage($crate::perf::Segment::$segment, perf_stage_started);
        perf_stage_value
    }};
}

#[cfg(not(feature = "perf-probe"))]
macro_rules! perf_stage {
    ($segment:ident, $body:expr) => {
        $body
    };
}

#[cfg(feature = "perf-probe")]
macro_rules! perf_mark {
    ($segment:ident, $cursor:ident) => {
        $crate::perf::mark($crate::perf::Segment::$segment, &mut $cursor);
    };
}

#[cfg(not(feature = "perf-probe"))]
macro_rules! perf_mark {
    ($segment:ident, $cursor:ident) => {};
}

#[cfg(feature = "perf-probe")]
macro_rules! perf_guard {
    ($segment:ident) => {
        let _perf_stage_guard = $crate::perf::StageGuard::new($crate::perf::Segment::$segment);
    };
}

#[cfg(not(feature = "perf-probe"))]
macro_rules! perf_guard {
    ($segment:ident) => {};
}

#[cfg(feature = "perf-probe")]
macro_rules! perf_class {
    ($class:ident) => {
        $crate::perf::promote_class($crate::perf::FrameClass::$class);
    };
}

#[cfg(not(feature = "perf-probe"))]
macro_rules! perf_class {
    ($class:ident) => {};
}
