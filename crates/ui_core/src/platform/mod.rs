#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use parking_lot::Mutex;
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

use crate::{
    error::PlatformError,
    math::{LogicalRect, LogicalSize, ScaleFactor, px},
    style::Cursor,
};

pub type WakeFn = Arc<dyn Fn() + Send + Sync>;
pub type TaskFn = Box<dyn FnOnce() + Send + 'static>;

#[derive(Clone, Debug)]
pub struct WindowConfig {
    pub title: String,
    pub size: LogicalSize,
    pub min_size: Option<LogicalSize>,
    pub max_size: Option<LogicalSize>,
    pub resizable: bool,
    pub decorated: bool,
    pub borderless_chrome: bool,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: String::from("kytrix"),
            size: LogicalSize::new(px(1280.0), px(800.0)),
            min_size: Some(LogicalSize::new(px(320.0), px(240.0))),
            max_size: None,
            resizable: true,
            decorated: true,
            borderless_chrome: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImeInputPurpose {
    #[default]
    Disabled,
    Text,
    Numeric,
    Password,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditorImeSnapshot {
    pub editor_id: u64,
    pub purpose: ImeInputPurpose,
    pub text: String,
    pub selection_start_byte: usize,
    pub selection_end_byte: usize,
    pub caret_rect: LogicalRect,
    pub field_rect: LogicalRect,
}

#[derive(Clone, Default)]
pub struct Dispatcher {
    inner: Arc<DispatcherInner>,
}

#[derive(Default)]
struct DispatcherInner {
    queue: Mutex<Vec<TaskFn>>,
    waker: Mutex<Option<WakeFn>>,
    pending_wake: AtomicBool,
}

impl Dispatcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn attach_waker(&self, waker: WakeFn) {
        {
            let mut guard = self.inner.waker.lock();
            *guard = Some(Arc::clone(&waker));
        }
        if self.inner.pending_wake.swap(false, Ordering::SeqCst) {
            waker();
        }
    }

    pub fn detach_waker(&self) {
        let mut guard = self.inner.waker.lock();
        *guard = None;
    }

    pub fn post(&self, task: impl FnOnce() + Send + 'static) {
        {
            let mut q = self.inner.queue.lock();
            q.push(Box::new(task));
        }
        self.wake();
    }

    pub fn wake(&self) {
        self.inner.pending_wake.store(true, Ordering::SeqCst);
        let waker = self.inner.waker.lock().clone();
        if let Some(w) = waker
            && self.inner.pending_wake.swap(false, Ordering::SeqCst)
        {
            w();
        }
    }

    pub fn drain(&self) -> Vec<TaskFn> {
        let mut q = self.inner.queue.lock();
        std::mem::take(&mut *q)
    }

    pub fn run_pending(&self) -> usize {
        let tasks = self.drain();
        let count = tasks.len();
        for task in tasks {
            task();
        }
        count
    }

    pub fn has_pending(&self) -> bool {
        !self.inner.queue.lock().is_empty()
    }
}

pub trait PlatformWindow {
    fn raw_window_handle(&self) -> Result<RawWindowHandle, PlatformError>;
    fn raw_display_handle(&self) -> Result<RawDisplayHandle, PlatformError>;
    fn size(&self) -> LogicalSize;
    fn scale_factor(&self) -> ScaleFactor;
    fn refresh_rate_hz(&self) -> f64;
    fn set_title(&mut self, title: &str);
    fn set_cursor(&mut self, cursor: Cursor);
    fn set_ime_spot(&mut self, rect: LogicalRect);
    fn request_redraw(&self);
    fn close(&mut self);
}

pub trait Clipboard {
    fn get_text(&mut self) -> Result<String, PlatformError>;
    fn set_text(&mut self, text: &str) -> Result<(), PlatformError>;
}

#[derive(Default)]
pub struct MemoryClipboard {
    text: String,
}

impl MemoryClipboard {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Clipboard for MemoryClipboard {
    fn get_text(&mut self) -> Result<String, PlatformError> {
        Ok(self.text.clone())
    }

    fn set_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.text.clear();
        self.text.push_str(text);
        Ok(())
    }
}
