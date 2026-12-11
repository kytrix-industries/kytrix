use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use parking_lot::Mutex;

use crate::{
    error::PlatformError,
    math::{LogicalRect, LogicalSize, px},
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
            borderless_chrome: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditorImeSnapshot {
    pub editor_id: u64,
    pub text: String,
    pub caret_rect: LogicalRect,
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
        *self.inner.waker.lock() = Some(Arc::clone(&waker));
        if self.inner.pending_wake.swap(false, Ordering::SeqCst) {
            waker();
        }
    }
    pub fn detach_waker(&self) {
        *self.inner.waker.lock() = None;
    }
    pub fn post(&self, task: impl FnOnce() + Send + 'static) {
        self.inner.queue.lock().push(Box::new(task));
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
    pub fn run_pending(&self) -> usize {
        let tasks = std::mem::take(&mut *self.inner.queue.lock());
        let n = tasks.len();
        tasks.into_iter().for_each(|t| t());
        n
    }
    pub fn has_pending(&self) -> bool {
        !self.inner.queue.lock().is_empty()
    }
}

pub trait Clipboard {
    fn get_text(&mut self) -> Result<String, PlatformError>;
    fn set_text(&mut self, text: &str) -> Result<(), PlatformError>;
}

impl Clipboard for String {
    fn get_text(&mut self) -> Result<String, PlatformError> {
        Ok(self.clone())
    }
    fn set_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.clear();
        self.push_str(text);
        Ok(())
    }
}
