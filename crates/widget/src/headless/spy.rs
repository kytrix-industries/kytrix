use std::collections::VecDeque;

use market_model::instrument::InstrumentSelection;
use parking_lot::Mutex;
use smol_str::SmolStr;

use crate::{
    persistence::WorkspacesDocument,
    services::{InstrumentPickerRequest, VenueHostRequest},
};

#[derive(Default)]
pub struct HostSpy {
    open_urls: Mutex<Vec<SmolStr>>,
    clipboard: Mutex<Vec<SmolStr>>,
    picker_requests: Mutex<Vec<InstrumentPickerRequest>>,
    auto_pick_queue: Mutex<VecDeque<InstrumentSelection>>,
    saved_documents: Mutex<Vec<WorkspacesDocument>>,
    venue_requests: Mutex<Vec<VenueHostRequest>>,
}

impl HostSpy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_open_url(&self, url: &str) {
        self.open_urls.lock().push(SmolStr::new(url));
    }

    pub fn open_urls(&self) -> Vec<SmolStr> {
        self.open_urls.lock().clone()
    }

    pub fn clear_open_urls(&self) {
        self.open_urls.lock().clear();
    }

    pub fn record_clipboard(&self, text: &str) {
        self.clipboard.lock().push(SmolStr::new(text));
    }

    pub fn clipboard(&self) -> Vec<SmolStr> {
        self.clipboard.lock().clone()
    }

    pub fn clear_clipboard(&self) {
        self.clipboard.lock().clear();
    }

    pub fn queue_picker_selection(&self, selection: InstrumentSelection) {
        self.auto_pick_queue.lock().push_back(selection);
    }

    pub fn record_picker_request(
        &self,
        request: InstrumentPickerRequest,
    ) -> Option<InstrumentSelection> {
        self.picker_requests.lock().push(request);
        self.auto_pick_queue.lock().pop_front()
    }

    pub fn picker_requests(&self) -> Vec<InstrumentPickerRequest> {
        self.picker_requests.lock().clone()
    }

    pub fn record_saved_document(&self, doc: WorkspacesDocument) {
        self.saved_documents.lock().push(doc);
    }

    pub fn saved_documents(&self) -> Vec<WorkspacesDocument> {
        self.saved_documents.lock().clone()
    }

    pub fn last_saved_document(&self) -> Option<WorkspacesDocument> {
        self.saved_documents.lock().last().cloned()
    }

    pub fn record_venue_request(&self, request: VenueHostRequest) {
        self.venue_requests.lock().push(request);
    }

    pub fn venue_requests(&self) -> Vec<VenueHostRequest> {
        self.venue_requests.lock().clone()
    }

    pub fn clear_venue_requests(&self) {
        self.venue_requests.lock().clear();
    }
}
