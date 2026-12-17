use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use parking_lot::Mutex;
use smol_str::SmolStr;

use crate::{
    app::Window,
    event::InputKind,
    math::{LogicalSize, px},
    reactive::ReactiveRuntime,
    style::Cursor,
    tree::NodeId,
};

pub type WakeFn = Arc<dyn Fn() + Send + Sync>;
pub type TaskFn = Box<dyn FnOnce() + Send + 'static>;

#[derive(Clone, Debug, PartialEq)]
pub struct WindowConfig {
    pub title: String,
    pub size: LogicalSize,
    pub min_size: Option<LogicalSize>,
    pub max_size: Option<LogicalSize>,
    pub resizable: bool,
    pub borderless_chrome: bool,
    pub dark_mode: bool,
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
            dark_mode: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChromeRegions {
    pub titlebar_height: f32,
    pub resize_border: f32,
    pub maximize_button: Option<NodeId>,
    pub drag_nodes: Vec<NodeId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostCommand {
    OpenUrl(SmolStr),
    CopyClipboard(SmolStr),
    Minimize,
    ToggleMaximize,
    CloseWindow,
    SetTitle(SmolStr),
    SetDarkMode(bool),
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

pub struct RuntimeContext {
    dispatcher: Dispatcher,
    macos_chrome: bool,
    macos_traffic_light_inset: f32,
}

impl RuntimeContext {
    pub(crate) fn new(
        dispatcher: Dispatcher,
        macos_chrome: bool,
        macos_traffic_light_inset: f32,
    ) -> Self {
        Self {
            dispatcher,
            macos_chrome,
            macos_traffic_light_inset,
        }
    }
    pub fn dispatcher(&self) -> &Dispatcher {
        &self.dispatcher
    }
    pub const fn uses_macos_chrome(&self) -> bool {
        self.macos_chrome
    }
    pub const fn macos_traffic_light_inset(&self) -> f32 {
        self.macos_traffic_light_inset
    }
}

pub trait WindowDelegate {
    fn mount(&mut self, window: &mut Window, reactive: &mut ReactiveRuntime, ctx: &RuntimeContext);
    fn handle_input(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        input: &InputKind,
    ) -> bool;
    fn tick(&mut self, window: &mut Window, reactive: &mut ReactiveRuntime, dt_s: f64) -> bool;
    fn chrome_regions(&self, window: &Window) -> ChromeRegions;
    fn current_cursor(&self) -> Cursor;
    fn set_maximized(&mut self, maximized: bool);
    fn drain_host_commands(&mut self) -> Vec<HostCommand>;
    fn shutdown(&mut self);
}
