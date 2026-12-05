use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicUsize, Ordering},
};

use crate::render::{
    chain::Palettes,
    frame::{FrameRequest, FrameSink},
};

#[derive(Clone)]
pub(crate) struct RecordedRequest {
    pub palette: Option<Arc<Palettes>>,
    pub bounds_reliable: bool,
}

#[derive(Default)]
pub(crate) struct RecordingSink {
    frames: AtomicUsize,
    requests: Mutex<Vec<RecordedRequest>>,
}

impl RecordingSink {
    pub(crate) fn frames(&self) -> usize {
        self.frames.load(Ordering::Acquire)
    }

    pub(crate) fn requests(&self) -> Vec<RecordedRequest> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn last_palette(&self) -> Option<Arc<Palettes>> {
        self.requests()
            .last()
            .and_then(|request| request.palette.clone())
    }

    pub(crate) fn palettes(&self) -> Vec<Option<Arc<Palettes>>> {
        self.requests()
            .into_iter()
            .map(|request| request.palette)
            .collect()
    }

    pub(crate) fn first_alphas(&self) -> Vec<f32> {
        self.palettes()
            .into_iter()
            .map(|palette| {
                palette.map_or(1.0, |palette| {
                    palette.alphas().first().copied().unwrap_or(1.0)
                })
            })
            .collect()
    }
}

impl FrameSink for RecordingSink {
    fn submit(&self, request: FrameRequest) -> bool {
        let expanded = request
            .expand(std::time::Instant::now())
            .expect("test frame must expand");
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(RecordedRequest {
                palette: expanded.payload.palette().cloned(),
                bounds_reliable: expanded.payload.bounds_reliable(),
            });
        self.frames.fetch_add(1, Ordering::AcqRel);
        true
    }
}

pub(crate) fn recording_sink() -> Arc<RecordingSink> {
    Arc::new(RecordingSink::default())
}
