mod a11y;
mod animation;
#[cfg(feature = "automation")]
mod automation;
#[cfg(test)]
mod cache_tests;
mod canvas_text;
#[cfg(feature = "hud")]
mod debug;
mod event_queue;
pub(crate) mod focus;
mod frame;
pub mod frame_hook;
mod geometry;
mod inherit;
mod input;
mod invalidate;
pub(crate) mod popup;
mod resources;
mod scroll;
pub(crate) mod scroll_motion;
mod signal_api;
mod style_pass;
mod text_pass;
mod timer;
mod virtual_list;
mod window_set;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::Bytes;
use frame_hook::{FrameHookTrigger, FrameHookTriggers};
pub(crate) use input::refresh_hover_under_pointer;

#[cfg(feature = "hud")]
use crate::debug_hud::DebugHudState;
use crate::{
    error::EngineError,
    event::{
        Action, ActionHandler, ActionSource, CloseHandler, Event, InputEvent, InputOutcome,
        KeyBinding, KeyCode, KeyState, Modifiers, PointerButton,
    },
    focus::FocusState,
    interaction::{
        ActionCtx, AnimatedValue, AnimationId, AnimationSpec, AnimationTarget, DragInfo, DragState,
        InputThresholds, ItemAlign, ScrollConfig, ScrollHandle, ScrollState, VirtualList,
        VirtualListConfig, VirtualListState,
    },
    layout::hit_test::HitResult,
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize},
    node::{
        builder::NodeBuilder,
        dependency::{DependencyGraph, EvalStack, ReadCtx},
        id::NodeId,
        signal::{Derived, Signal, SignalId, SignalRef, SignalScope, StateStore, Transient},
    },
    paint::{color::Color, style::Cursor},
    platform::dispatcher::{Dispatcher, UserTask},
    popup::{
        Anchor, DismissOutcome, DismissReason, PopupA11y, PopupDismiss, PopupError, PopupId,
        PopupRect, PopupSpec, PopupStackSnapshot, PopupState,
    },
    resources::{
        DecodeState, ImageDiagnostic, PendingResource, ResourceCache, ResourceId, ResourceImage,
    },
    text::{
        FontStack, FontStackStatus, TextContent, TextDiagnostic, TextLayoutReport, TextPassReport,
        TextStylePatch, atlas::GlyphAtlasPages, context::TextContext, raster::GlyphRasterizer,
    },
    window::{FrameOutcome, FramePresentation, FrameTicket, Window, WindowId, WindowOptions},
};

const A11Y_DIAGNOSTIC_CAPACITY: usize = 64;
const A11Y_THROTTLE: std::time::Duration = std::time::Duration::from_millis(100);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StylePassReport {
    pub evaluated: usize,
    pub layout_dirty: bool,
    pub paint_dirty: bool,
    pub wake_requested: bool,
    pub follow_up: bool,
    pub text_evaluated: usize,
    pub text_changed: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemoveOutcome {
    pub removed_nodes: usize,
    pub scoped_key_bindings: usize,
    pub timers: usize,
    pub animations: usize,
    pub released_values: usize,
}

pub struct App {
    store: StateStore,
    graph: DependencyGraph,
    windows: ahash::HashMap<WindowId, Window>,
    eval_stack: EvalStack,
    wake_requested: bool,
    next_window_id: u32,
    runtime: tokio::runtime::Handle,
    text: TextContext,
    raster: GlyphRasterizer,
    text_cache: crate::text::cache::TextCache,
    text_budget_frames: u8,
    resources: ResourceCache,
    pending_resource_results: Vec<(PendingResource, DecodeState)>,
    geometry: crate::paint::geometry_store::GeometryStore,
    glyph_atlas: GlyphAtlasPages,
    atlas_fanout: usize,
    atlas_epoch_seen: u32,
    color_atlas_epoch_seen: u32,
    text_dirty_scratch: Vec<crate::node::id::NodeId>,
    text_layout_scratch: Vec<crate::node::id::NodeId>,
    dpi_epochs: ahash::HashMap<WindowId, u32>,
    image_dpi_epochs: ahash::HashMap<WindowId, u32>,
    image_diagnostics: Vec<ImageDiagnostic>,
    #[cfg(feature = "perf-probe")]
    atlas_epoch_bumps_seen: u32,
    focused_window: Option<WindowId>,
    image_array_established: Option<crate::render::AtlasArraySpec>,
    image_growth_deferrals: u32,
    glyph_pages: Vec<Vec<u8>>,
    color_glyph_pages: Vec<Vec<u8>>,
    packed: Vec<u8>,
    dispatcher: Arc<Dispatcher>,
    events: event_queue::EventQueue,
    held_keys: ahash::HashMap<WindowId, ahash::HashSet<KeyCode>>,
    consumed_keys: ahash::HashMap<WindowId, ahash::HashSet<KeyCode>>,
    frame_hook: Option<Box<dyn FnMut(&mut App)>>,
    frame_hook_triggers: FrameHookTriggers,
    frame_hook_active: FrameHookTriggers,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    frame_hook_invocations: u64,
    handlers: ahash::HashMap<Action, ActionHandler>,
    close_handlers: ahash::HashMap<WindowId, CloseHandler>,
    bindings: Vec<KeyBinding>,
    scoped_bindings: Vec<ScopedKeyBinding>,
    thresholds: InputThresholds,
    clock: Instant,
    clock_live: bool,
    caret_blink: crate::text_edit::CaretBlink,
    a11y_delivered: ahash::HashMap<WindowId, Instant>,
    a11y_delivered_round: bool,
    last_click: Option<ClickRecord>,
    animations: Vec<AnimationSlot>,
    next_animation: u32,
    reduce_motion: bool,
    reduce_motion_source: Option<Signal<bool>>,
    next_motion_generation: u64,
    next_scroll_revision: u64,
    compositor_waker_installed: bool,
    animation_completions: std::collections::VecDeque<AnimationCompletion>,
    animation_complete_handler: Option<Box<dyn FnMut(&mut App, AnimationCompletion)>>,
    dispatching_animation_completions: bool,
    timers: Vec<timer::TimerEntry>,
    next_timer: u32,
    cursor_pending: Option<(WindowId, Cursor)>,
    capture_requests: ahash::HashMap<WindowId, bool>,
    ime_disabled: ahash::HashSet<WindowId>,
    window_control: Option<(WindowId, crate::window::WindowControl)>,
    a11y_handlers: ahash::HashMap<
        crate::a11y::A11yAction,
        Box<dyn FnMut(&mut crate::a11y::A11yActionCtx<'_>)>,
    >,
    a11y_diagnostics: Vec<crate::a11y::A11yDiagnostic>,
    #[cfg(feature = "hud")]
    debug_hud: ahash::HashMap<WindowId, DebugHudState>,
    window_scopes: ahash::HashMap<WindowId, SignalScope>,
    batch_depth: u32,
    batch_wake: bool,
    frame_requests: u64,
    window_schedule: crate::window::resources::WindowSchedule,
    window_gpu_budget_bytes: u64,
    #[cfg(feature = "test-support")]
    signal_write_calls: u64,
}

#[derive(Clone, Copy, Debug)]
struct ClickRecord {
    window: WindowId,
    node: Option<NodeId>,
    button: PointerButton,
    position: LogicalPoint,
    at: Instant,
    count: u8,
}

struct ScopedKeyBinding {
    window: WindowId,
    scope: NodeId,
    binding: KeyBinding,
}

struct AnimationSlot {
    id: u32,
    window: WindowId,
    track: AnimationTrack,
    start: Instant,
    curve: crate::interaction::MotionCurve,
    handoff: Option<crate::render::motion::MotionBinding>,
}

enum AnimationTrack {
    Transient {
        target: TransientTrack,
        nodes: Vec<NodeId>,
    },
    Node {
        node: NodeId,
        target: AnimationTarget,
        from: AnimatedFrom,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum AnimatedFrom {
    Opacity(f32),
    Fill(Option<Color>),
    Length(LogicalPx),
    Translate(crate::math::LogicalPoint),
    Scale(crate::math::Vec2),
}

enum TransientTrack {
    Scalar {
        transient: Transient<f32>,
        from: f32,
        to: f32,
    },
    Color {
        transient: Transient<Color>,
        from: Color,
        to: Color,
    },
}

impl TransientTrack {
    fn same_target(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Scalar {
                    transient: left, ..
                },
                Self::Scalar {
                    transient: right, ..
                },
            ) => left.id() == right.id(),
            (
                Self::Color {
                    transient: left, ..
                },
                Self::Color {
                    transient: right, ..
                },
            ) => left.id() == right.id(),
            _ => false,
        }
    }

    fn targets_any(&self, ids: &[SignalId]) -> bool {
        match self {
            Self::Scalar { transient, .. } => ids.contains(&transient.id()),
            Self::Color { transient, .. } => ids.contains(&transient.id()),
        }
    }
}

impl AnimationTrack {
    fn same_target(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Transient { target: left, .. }, Self::Transient { target: right, .. }) => {
                left.same_target(right)
            }
            (
                Self::Node {
                    node: left_node,
                    target: left_target,
                    ..
                },
                Self::Node {
                    node: right_node,
                    target: right_target,
                    ..
                },
            ) => left_node == right_node && left_target.property() == right_target.property(),
            _ => false,
        }
    }

    fn targets_any(&self, ids: &[SignalId]) -> bool {
        match self {
            Self::Transient { target, .. } => target.targets_any(ids),
            Self::Node { .. } => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AnimationEndKind {
    Finished,
    Cancelled,
    Replaced,
    Released,
    Removed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AnimationCompletion {
    pub id: AnimationId,
    pub kind: AnimationEndKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TimerId {
    window: WindowId,
    generation: u32,
}

impl TimerId {
    pub(crate) fn new(window: WindowId, generation: u32) -> Self {
        Self { window, generation }
    }

    #[must_use]
    pub fn window(&self) -> WindowId {
        self.window
    }

    pub(crate) fn generation(&self) -> u32 {
        self.generation
    }
}

fn default_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding {
            key: KeyCode::Tab,
            modifiers: Modifiers::empty(),
            action: Action::FocusNext,
        },
        KeyBinding {
            key: KeyCode::Tab,
            modifiers: Modifiers::SHIFT,
            action: Action::FocusPrev,
        },
        KeyBinding {
            key: KeyCode::Escape,
            modifiers: Modifiers::empty(),
            action: Action::Dismiss,
        },
    ]
}

#[derive(Clone)]
pub struct AppHandle {
    dispatcher: Arc<Dispatcher>,
    runtime: tokio::runtime::Handle,
}

impl AppHandle {
    pub fn wake(&self) {
        self.dispatcher.wake();
    }

    pub fn send(&self, task: impl FnOnce(&mut App) + Send + 'static) {
        self.dispatcher.push(UserTask::new(task));
    }

    pub fn spawn<F>(&self, future: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        self.runtime.spawn(future);
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Application;

impl Application {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    pub fn run(self, app: App) -> Result<(), EngineError> {
        crate::platform::native::run(app)
    }
}

#[cfg(all(target_os = "windows", feature = "perf-probe"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotionProbeReport {
    pub motion_frames: u64,
    pub cpu_evaluations: u64,
    pub dispatches: u64,
    pub readbacks: u64,
    pub report_present: bool,
    pub report_done: bool,
    pub report_generation: u64,
}

impl App {
    #[must_use]
    pub fn new(runtime: tokio::runtime::Handle) -> Self {
        let dispatcher = Dispatcher::new();

        Self {
            store: StateStore::with_capacity(64, 16),
            graph: DependencyGraph::new(),
            windows: ahash::HashMap::default(),
            eval_stack: EvalStack::new(),
            wake_requested: false,
            next_window_id: 1,
            runtime: runtime.clone(),
            text: TextContext::new(),
            raster: GlyphRasterizer::new(),
            text_cache: crate::text::cache::TextCache::new(),
            text_budget_frames: crate::text::atlas::RasterBudget::DPR_SWITCH_FRAMES as u8,
            resources: ResourceCache::new(runtime, Arc::clone(&dispatcher)),
            pending_resource_results: Vec::new(),
            geometry: crate::paint::geometry_store::GeometryStore::new(),
            glyph_atlas: GlyphAtlasPages::new(),
            atlas_fanout: 0,
            atlas_epoch_seen: 0,
            color_atlas_epoch_seen: 0,
            text_dirty_scratch: Vec::new(),
            text_layout_scratch: Vec::new(),
            dpi_epochs: ahash::HashMap::default(),
            image_dpi_epochs: ahash::HashMap::default(),
            image_diagnostics: Vec::new(),
            #[cfg(feature = "perf-probe")]
            atlas_epoch_bumps_seen: 0,
            focused_window: None,
            image_array_established: None,
            image_growth_deferrals: 0,
            glyph_pages: Vec::new(),
            color_glyph_pages: Vec::new(),
            packed: Vec::new(),
            dispatcher,
            events: event_queue::EventQueue::new(),
            held_keys: ahash::HashMap::default(),
            consumed_keys: ahash::HashMap::default(),
            frame_hook: None,
            frame_hook_triggers: FrameHookTriggers::NONE,
            frame_hook_active: FrameHookTriggers::NONE,
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            frame_hook_invocations: 0,
            handlers: ahash::HashMap::default(),
            close_handlers: ahash::HashMap::default(),
            bindings: default_bindings(),
            scoped_bindings: Vec::new(),
            thresholds: InputThresholds::platform_default(),
            clock: Instant::now(),
            clock_live: true,
            caret_blink: crate::text_edit::CaretBlink::new(Instant::now()),
            a11y_delivered: ahash::HashMap::default(),
            a11y_delivered_round: false,
            last_click: None,
            animations: Vec::new(),
            next_animation: 1,
            reduce_motion: false,
            reduce_motion_source: None,
            next_motion_generation: 1,
            next_scroll_revision: 1,
            compositor_waker_installed: false,
            animation_completions: std::collections::VecDeque::new(),
            animation_complete_handler: None,
            dispatching_animation_completions: false,
            timers: Vec::new(),
            next_timer: 1,
            cursor_pending: None,
            capture_requests: ahash::HashMap::default(),
            ime_disabled: ahash::HashSet::default(),
            window_control: None,
            a11y_handlers: ahash::HashMap::default(),
            a11y_diagnostics: Vec::new(),
            #[cfg(feature = "hud")]
            debug_hud: ahash::HashMap::default(),
            window_scopes: ahash::HashMap::default(),
            batch_depth: 0,
            batch_wake: false,
            frame_requests: 0,
            window_schedule: crate::window::resources::WindowSchedule::new(
                crate::window::resources::DEFAULT_MAX_WINDOWS_PER_TICK,
            ),
            window_gpu_budget_bytes: crate::window::resources::DEFAULT_WINDOW_GPU_BUDGET_BYTES,
            #[cfg(feature = "test-support")]
            signal_write_calls: 0,
        }
    }

    pub(crate) fn install_compositor_waker(&self) {
        crate::render::compositor_thread::compositor()
            .set_waker(std::sync::Arc::clone(&self.dispatcher));
    }

    pub fn on_frame(&mut self, hook: impl FnMut(&mut App) + 'static) {
        resources::on_frame(self, hook)
    }

    #[must_use]
    pub fn frame_hook_installed(&self) -> bool {
        self.frame_hook.is_some()
    }

    #[must_use]
    pub fn frame_hook_triggers(&self) -> FrameHookTriggers {
        if self.frame_hook_active.is_empty() {
            self.frame_hook_triggers
        } else {
            self.frame_hook_active
        }
    }

    pub fn request_frame_hook(&mut self) {
        self.note_frame_hook_trigger(FrameHookTrigger::Explicit);
        self.request_frame();
    }

    pub(crate) fn note_frame_hook_trigger(&mut self, trigger: FrameHookTrigger) {
        self.frame_hook_triggers.insert(trigger);
    }

    pub(crate) fn note_task_wake(&mut self) {
        self.note_frame_hook_trigger(FrameHookTrigger::AppDirty);
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    #[must_use]
    pub fn frame_hook_invocations(&self) -> u64 {
        self.frame_hook_invocations
    }

    #[cfg(feature = "test-support")]
    pub fn note_frame_hook_trigger_for_test(&mut self, trigger: FrameHookTrigger) {
        self.note_frame_hook_trigger(trigger);
    }

    #[cfg(feature = "test-support")]
    pub fn run_frame_hook_for_test(&mut self) {
        self.run_frame_hook();
    }

    #[cfg(feature = "perf-probe")]
    #[must_use]
    pub fn a11y_snapshot_for_probe(
        &mut self,
        window: WindowId,
    ) -> Option<crate::a11y::A11yTreeSnapshot> {
        self.a11y_take(window)
    }

    #[cfg(feature = "perf-probe")]
    pub fn set_a11y_capture_for_probe(&mut self, window: WindowId, on: bool) {
        a11y::set_a11y_capture(self, window, on);
    }

    pub(crate) fn run_frame_hook(&mut self) {
        timer::run_due(self);
        animation::dispatch_completions(self);
        resources::run_frame_hook(self);
        let triggers = self.frame_hook_triggers.take();
        if triggers.is_empty() {
            return;
        }
        self.frame_hook_active = triggers;
        self.invoke_frame_hook();
        self.frame_hook_active = FrameHookTriggers::NONE;
    }

    fn invoke_frame_hook(&mut self) {
        #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
        {
            self.frame_hook_invocations += 1;
        }
        if let Some(mut hook) = self.frame_hook.take() {
            hook(self);
            if self.frame_hook.is_none() {
                self.frame_hook = Some(hook);
            }
        }
    }

    #[cfg(feature = "perf-probe")]
    pub fn run_frame_hook_for_probe(&mut self) {
        self.run_frame_hook();
    }

    pub(crate) fn poll_resources(&mut self) {
        resources::poll_resources(self)
    }

    pub fn take_resource_results(&mut self) -> Vec<(PendingResource, DecodeState)> {
        resources::take_resource_results(self)
    }

    pub fn unload_resource(&mut self, id: crate::resources::ResourceId) -> bool {
        resources::unload_resource(self, id)
    }

    pub(crate) fn refresh_images(&mut self, window: WindowId) -> usize {
        resources::refresh_images(self, window)
    }

    pub(crate) fn prepare_image_variants(&mut self, window: WindowId) -> usize {
        resources::prepare_image_variants(self, window)
    }

    #[must_use]
    pub fn handle(&self) -> AppHandle {
        resources::handle(self)
    }

    pub(crate) fn dispatcher(&self) -> Arc<Dispatcher> {
        resources::dispatcher(self)
    }

    #[must_use]
    pub fn drain_events(&mut self) -> Vec<(WindowId, Event)> {
        resources::drain_events(self)
    }

    #[must_use]
    pub fn events_dropped(&self) -> u64 {
        self.events.dropped()
    }

    pub(crate) fn dispatch(&mut self, window: WindowId, event: Event) {
        resources::dispatch(self, window, event)
    }

    pub fn set_clipboard_text(&self, text: &str) -> Result<(), EngineError> {
        resources::set_clipboard_text(self, text)
    }

    pub fn clipboard_text(&self) -> Result<smol_str::SmolStr, EngineError> {
        resources::clipboard_text(self)
    }

    pub(crate) fn upload_atlas_pages(&mut self) {
        text_pass::upload_atlas_pages(self)
    }

    fn upload_glyph_page(&mut self) {
        text_pass::upload_glyph_page(self)
    }

    fn upload_color_glyph_page(&mut self) {
        text_pass::upload_color_glyph_page(self)
    }

    fn upload_image_page(&mut self) {
        text_pass::upload_image_page(self)
    }

    #[cfg(feature = "perf-probe")]
    pub fn force_atlas_rebuild(&mut self, kind: crate::paint::atlas::AtlasKind) -> bool {
        self.glyph_atlas.force_rebuild(kind)
    }

    #[cfg(any(test, feature = "perf-probe"))]
    pub fn evict_glyph_atlas_page_for_probe(
        &mut self,
        kind: crate::paint::atlas::AtlasKind,
        page: u16,
    ) -> bool {
        self.glyph_atlas.evict_page(kind, page)
    }

    #[cfg(any(test, feature = "perf-probe"))]
    #[must_use]
    pub fn glyph_atlas_page_epoch_for_probe(
        &self,
        kind: crate::paint::atlas::AtlasKind,
        page: u16,
    ) -> Option<u32> {
        self.glyph_atlas.page_epoch_of(kind, page)
    }

    #[cfg(test)]
    pub(crate) fn grow_glyph_atlas_for_test(&mut self) -> bool {
        self.glyph_atlas
            .grow_extent(crate::paint::atlas::AtlasKind::Glyph)
    }

    #[cfg(test)]
    pub(crate) fn force_glyph_atlas_extents_for_test(
        &mut self,
        mono_extent: u32,
        color_extent: u32,
        max_pages: u16,
    ) {
        self.glyph_atlas =
            crate::text::atlas::GlyphAtlasPages::with_extents(mono_extent, color_extent, max_pages);
    }

    #[cfg(test)]
    pub(crate) fn block_glyph_atlas_growth_for_test(&mut self) {
        self.glyph_atlas.block_growth();
    }

    #[cfg(test)]
    pub(crate) fn glyph_atlases_for_test(&self) -> crate::window::canvas_text::GlyphAtlases {
        crate::window::canvas_text::GlyphAtlases {
            mono_epoch: self.glyph_atlas.atlas_epoch(),
            color_epoch: self.glyph_atlas.color_atlas_epoch(),
        }
    }

    #[cfg(feature = "perf-probe")]
    #[must_use]
    pub fn atlas_epoch(&self) -> u32 {
        self.glyph_atlas.atlas_epoch()
    }

    #[cfg(feature = "perf-probe")]
    #[must_use]
    pub fn color_atlas_epoch(&self) -> u32 {
        self.glyph_atlas.color_atlas_epoch()
    }

    #[cfg(feature = "perf-probe")]
    #[must_use]
    pub fn atlas_page_count(&self) -> u16 {
        self.glyph_atlas.page_count()
    }

    #[cfg(feature = "perf-probe")]
    #[must_use]
    pub fn text_pending_for_probe(&self) -> (usize, usize) {
        let mut pending = 0usize;
        let mut total = 0usize;
        for window in self.windows.values() {
            let tree = window.tree();
            for node in tree.text_nodes() {
                total += 1;
                if tree
                    .text_slot(*node)
                    .is_some_and(|slot| slot.raster_pending())
                {
                    pending += 1;
                }
            }
        }
        (pending, total)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn glyph_page_pixels(&self) -> ((u32, u32), Vec<u8>) {
        text_pass::glyph_page_pixels(self)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn color_glyph_page_pixels(&self) -> Option<((u32, u32), Vec<u8>)> {
        text_pass::color_glyph_page_pixels(self)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn glyph_page_pixels_all(&self) -> Vec<((u32, u32), Vec<u8>)> {
        text_pass::glyph_page_pixels_all(self)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn color_glyph_page_pixels_all(&self) -> Vec<((u32, u32), Vec<u8>)> {
        text_pass::color_glyph_page_pixels_all(self)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn resource_page_pixels_all(&self) -> Vec<((u32, u32), &[u8])> {
        text_pass::resource_page_pixels_all(self)
    }

    #[must_use]
    pub fn resources(&self) -> &ResourceCache {
        resources::resources(self)
    }

    #[must_use]
    pub fn image_diagnostics(&self) -> &[ImageDiagnostic] {
        &self.image_diagnostics
    }

    pub fn prepare_image_variant(
        &mut self,
        window: WindowId,
        image: ResourceImage,
        target: LogicalSize,
        fit: crate::node::image::ImageFit,
    ) -> Option<crate::paint::atlas::AtlasTile> {
        resources::prepare_image_variant(self, window, image, target, fit)
    }

    pub(crate) fn record_image_diagnostic(&mut self, diagnostic: ImageDiagnostic) {
        let resource = diagnostic.resource();
        if let Some(existing) = self
            .image_diagnostics
            .iter_mut()
            .find(|existing| existing.resource() == resource)
        {
            *existing = diagnostic;
            return;
        }
        self.image_diagnostics.push(diagnostic);
    }

    pub(crate) fn clear_image_diagnostic(&mut self, resource: ResourceId) {
        self.image_diagnostics
            .retain(|diagnostic| diagnostic.resource() != resource);
    }

    pub(crate) fn has_image_diagnostic(&self, resource: ResourceId) -> bool {
        self.image_diagnostics
            .iter()
            .any(|diagnostic| diagnostic.resource() == resource)
    }

    pub fn insert_bitmap_for_window(
        &mut self,
        window: WindowId,
        bytes: &[u8],
    ) -> Result<ResourceImage, EngineError> {
        resources::insert_bitmap_for_window(self, window, bytes)
    }

    pub fn insert_svg_for_window(
        &mut self,
        window: WindowId,
        bytes: &[u8],
        intrinsic: LogicalSize,
    ) -> Result<ResourceImage, EngineError> {
        resources::insert_svg_for_window(self, window, bytes, intrinsic)
    }

    pub fn insert_bitmap_async_for_window(
        &mut self,
        window: WindowId,
        bytes: Bytes,
    ) -> Result<PendingResource, EngineError> {
        resources::insert_bitmap_async_for_window(self, window, bytes)
    }

    pub fn insert_svg_async_for_window(
        &mut self,
        window: WindowId,
        bytes: Bytes,
        intrinsic: LogicalSize,
    ) -> Result<PendingResource, EngineError> {
        resources::insert_svg_async_for_window(self, window, bytes, intrinsic)
    }

    #[must_use]
    pub fn geometry(&self) -> &crate::paint::geometry_store::GeometryStore {
        resources::geometry(self)
    }

    pub fn geometry_mut(&mut self) -> &mut crate::paint::geometry_store::GeometryStore {
        resources::geometry_mut(self)
    }

    pub fn set_geometry_transform(
        &mut self,
        window: WindowId,
        node: NodeId,
        transform: crate::math::Transform,
    ) -> Result<(), EngineError> {
        geometry::set_geometry_transform(self, window, node, transform)
    }

    pub fn update_geometry_vertices(
        &mut self,
        geometry: crate::paint::geometry::GeometryId,
        range: std::ops::Range<u32>,
        bytes: &[u8],
    ) -> Result<crate::paint::geometry::GeometryUpdate, EngineError> {
        geometry::update_vertices(self, geometry, range, bytes)
    }

    pub fn update_geometry_indices(
        &mut self,
        geometry: crate::paint::geometry::GeometryId,
        range: std::ops::Range<u32>,
        bytes: &[u8],
    ) -> Result<crate::paint::geometry::GeometryUpdate, EngineError> {
        geometry::update_indices(self, geometry, range, bytes)
    }

    pub fn truncate_geometry(
        &mut self,
        geometry: crate::paint::geometry::GeometryId,
        vertices: u32,
        indices: u32,
    ) -> Result<crate::paint::geometry::GeometryUpdate, EngineError> {
        geometry::truncate(self, geometry, vertices, indices)
    }

    #[cfg(feature = "test-support")]
    #[must_use]
    pub(crate) fn signal_slot_counts_for_test(&self) -> (usize, usize, usize) {
        (
            self.store.slot_count_for_test(),
            self.store.live_slot_count_for_test(),
            self.store.free_slot_count_for_test(),
        )
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn dependency_graph(&self) -> &DependencyGraph {
        signal_api::dependency_graph(self)
    }

    #[cfg(test)]
    pub(crate) fn dependency_edge_count_for_test(&self) -> usize {
        signal_api::dependency_edge_count(self)
    }

    #[cfg(all(test, windows))]
    pub(crate) fn image_array_established_for_test(&self) -> Option<crate::render::AtlasArraySpec> {
        self.image_array_established
    }

    #[cfg(test)]
    pub(crate) fn set_next_window_id_for_test(&mut self, next: u32) {
        self.next_window_id = next;
    }

    #[must_use]
    pub fn runtime_handle(&self) -> &tokio::runtime::Handle {
        resources::runtime_handle(self)
    }

    pub fn signal<T: Clone + 'static>(&mut self, initial: T) -> Signal<T> {
        signal_api::signal(self, initial)
    }

    #[must_use]
    pub fn signal_scope(&mut self) -> SignalScope {
        signal_api::signal_scope(self)
    }

    pub fn signal_scoped<T: Clone + 'static>(
        &mut self,
        scope: SignalScope,
        initial: T,
    ) -> Signal<T> {
        signal_api::signal_scoped(self, scope, initial)
    }

    pub fn window_signal<T: Clone + 'static>(&mut self, window: WindowId, initial: T) -> Signal<T> {
        let scope = *self
            .window_scopes
            .get(&window)
            .expect("window signal scope: window does not exist");
        signal_api::signal_scoped(self, scope, initial)
    }

    pub fn release_scope(&mut self, scope: SignalScope) -> usize {
        signal_api::release_scope(self, scope)
    }

    pub fn transient<T: Clone + 'static>(&mut self, initial: T) -> Transient<T> {
        signal_api::transient(self, initial)
    }

    pub fn transient_scoped<T: Clone + 'static>(
        &mut self,
        scope: SignalScope,
        initial: T,
    ) -> Transient<T> {
        signal_api::transient_scoped(self, scope, initial)
    }

    pub fn derived<T: Clone + 'static>(
        &mut self,
        compute: impl Fn(&mut ReadCtx<'_>) -> T + 'static,
    ) -> Derived<T> {
        signal_api::derived(self, compute)
    }

    pub fn write<T: Clone + PartialEq + 'static>(&mut self, signal: &Signal<T>, value: T) -> bool {
        signal_api::write(self, signal, value)
    }

    pub fn write_with<T: Clone + PartialEq + 'static>(
        &mut self,
        signal: &Signal<T>,
        body: impl FnOnce(&T) -> T,
    ) -> bool {
        signal_api::write_with(self, signal, body)
    }

    pub fn update<T: 'static>(&mut self, signal: &Signal<T>, update: impl FnOnce(&mut T)) -> bool {
        signal_api::update(self, signal, update)
    }

    pub fn update_with<T: 'static, R>(
        &mut self,
        signal: &Signal<T>,
        body: impl FnOnce(&mut T) -> R,
    ) -> Option<R> {
        signal_api::update_with(self, signal, body)
    }

    pub fn write_transient<T: 'static>(&mut self, transient: &Transient<T>, value: T) {
        signal_api::write_transient(self, transient, value)
    }

    pub fn batch<R>(&mut self, body: impl FnOnce(&mut App) -> R) -> R {
        self.batch_depth += 1;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(self)));
        self.batch_depth = self.batch_depth.saturating_sub(1);
        if self.batch_depth == 0 && self.batch_wake {
            self.batch_wake = false;
            self.request_frame();
        }
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    #[must_use]
    pub fn batching(&self) -> bool {
        self.batch_depth > 0
    }

    #[must_use]
    pub fn frame_requests(&self) -> u64 {
        self.frame_requests
    }

    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn signal_write_calls(&self) -> u64 {
        self.signal_write_calls
    }

    pub(crate) fn take_wake_request(&mut self) -> bool {
        frame::take_wake_request(self)
    }

    pub fn request_repaint(&mut self, window: WindowId) -> Result<(), EngineError> {
        invalidate::request_repaint(self, window)
    }

    pub fn request_node_repaint(
        &mut self,
        window: WindowId,
        node: NodeId,
    ) -> Result<bool, EngineError> {
        invalidate::request_node_repaint(self, window, node)
    }

    pub fn set_root_style(
        &mut self,
        window: WindowId,
        patch: crate::paint::style::StylePatch,
    ) -> Result<(), EngineError> {
        inherit::set_root_style(self, window, patch)
    }

    pub fn set_cache_mode(
        &mut self,
        window: WindowId,
        node: NodeId,
        mode: crate::node::cache::CacheMode,
    ) -> Result<(), EngineError> {
        let state = self
            .windows
            .get(&window)
            .ok_or(EngineError::UnknownWindow { window })?;
        state.tree().get(node)?;
        if mode.is_bitmap() {
            let tree = state.tree();
            let detail = if tree.subtree_has_scrolling_chunk(node) {
                Some(smol_str::SmolStr::new_static(
                    "a bitmap cache group cannot contain a scrolling chunk",
                ))
            } else {
                self.animations
                    .iter()
                    .filter(|slot| slot.window == window)
                    .find_map(|slot| match &slot.track {
                        AnimationTrack::Node { node: target, .. }
                            if *target == node || tree.is_ancestor(node, *target) =>
                        {
                            Some(smol_str::SmolStr::new_static(
                                "a bitmap cache group cannot contain an animation target",
                            ))
                        }
                        _ => None,
                    })
            };
            if let Some(detail) = detail {
                return Err(EngineError::CacheModeConflict { node, detail });
            }
        }
        let changed = self
            .windows
            .get_mut(&window)
            .is_some_and(|state| state.tree_mut().set_cache_mode(node, mode));
        if changed {
            self.request_repaint(window)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn cache_mode(
        &self,
        window: WindowId,
        node: NodeId,
    ) -> Option<crate::node::cache::CacheMode> {
        self.windows
            .get(&window)
            .map(|state| state.tree().cache_mode(node))
    }

    #[must_use]
    pub fn last_style_resolve(
        &self,
        window: WindowId,
    ) -> Option<crate::node::tree::style::StyleResolveStats> {
        inherit::last_style_resolve(self, window)
    }

    pub(crate) fn push_event(&mut self, window: WindowId, event: crate::event::Event) {
        self.note_frame_hook_trigger(FrameHookTrigger::AppDirty);
        self.events.push(window, event);
    }

    pub(crate) fn request_frame(&mut self) {
        if !self.frame_hook_active.is_empty() {
            self.note_frame_hook_trigger(FrameHookTrigger::AppDirty);
        }
        if self.batch_depth > 0 {
            self.batch_wake = true;
            return;
        }
        self.frame_requests = self.frame_requests.saturating_add(1);
        frame::request_frame(self)
    }

    pub fn on_action(&mut self, action: Action, handler: impl FnMut(&mut ActionCtx<'_>) + 'static) {
        style_pass::on_action(self, action, handler)
    }

    pub fn off_action(&mut self, action: &Action) -> bool {
        style_pass::off_action(self, action)
    }

    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn has_action_handler(&self, action: &Action) -> bool {
        style_pass::has_action_handler(self, action)
    }

    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn scoped_key_binding_count(&self, window: WindowId, scope: NodeId) -> usize {
        style_pass::scoped_binding_count(self, window, scope)
    }

    pub fn bind_key(&mut self, binding: KeyBinding) {
        style_pass::bind_key(self, binding)
    }

    pub fn bind_key_scoped(
        &mut self,
        window: WindowId,
        scope: NodeId,
        binding: KeyBinding,
    ) -> Result<(), EngineError> {
        style_pass::bind_key_scoped(self, window, scope, binding)
    }

    pub fn unbind_key_scoped(
        &mut self,
        window: WindowId,
        scope: NodeId,
        key: KeyCode,
        modifiers: Modifiers,
    ) -> bool {
        style_pass::unbind_key_scoped(self, window, scope, key, modifiers)
    }

    pub fn unbind_scope_keys(&mut self, window: WindowId, scope: NodeId) -> usize {
        style_pass::unbind_scope_keys(self, window, scope)
    }

    pub fn unbind_key(&mut self, key: KeyCode, modifiers: Modifiers) -> bool {
        style_pass::unbind_key(self, key, modifiers)
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn edit_menu_availability(
        &self,
        text_editing: bool,
    ) -> crate::platform::menu::EditAvailability {
        crate::platform::menu::EditAvailability::resolve(text_editing, |key, modifiers| {
            self.bindings.iter().any(|binding| {
                binding.key == key
                    && binding.modifiers == modifiers
                    && (matches!(
                        binding.action,
                        Action::FocusNext | Action::FocusPrev | Action::Dismiss
                    ) || self.handlers.contains_key(&binding.action))
            })
        })
    }

    #[must_use]
    pub fn read<T: 'static>(&self, signal: &Signal<T>) -> SignalRef<T> {
        signal_api::read(self, signal)
    }

    pub fn read_with<T: 'static, R>(&self, signal: &Signal<T>, body: impl FnOnce(&T) -> R) -> R {
        signal_api::read_with(self, signal, body)
    }

    pub fn set_input_thresholds(&mut self, thresholds: InputThresholds) {
        input::set_input_thresholds(self, thresholds)
    }

    #[must_use]
    pub fn read_transient<T: 'static>(&self, transient: &Transient<T>) -> SignalRef<T> {
        signal_api::read_transient(self, transient)
    }

    #[must_use]
    pub fn scroll_handle(&self, window: WindowId, node: NodeId) -> Option<ScrollHandle> {
        scroll::scroll_handle(self, window, node)
    }

    pub fn dispatch_action(
        &mut self,
        window: WindowId,
        node: NodeId,
        action: Action,
        source: ActionSource,
    ) -> bool {
        input::dispatch_action(self, window, node, action, source)
    }

    pub fn dispatch_action_focused(
        &mut self,
        window: WindowId,
        action: Action,
        source: ActionSource,
    ) -> bool {
        input::dispatch_action_focused(self, window, action, source)
    }

    pub(crate) fn dispatch_action_with_hit(
        &mut self,
        window: WindowId,
        node: NodeId,
        action: Action,
        source: ActionSource,
        hit: Option<HitResult>,
        modifiers: Modifiers,
    ) -> bool {
        input::dispatch_action_with_hit(self, window, node, action, source, hit, modifiers)
    }

    #[cfg(any(test, feature = "test-support", feature = "automation"))]
    pub(crate) fn dispatch_input(&mut self, window: WindowId, event: InputEvent) -> InputOutcome {
        self.note_frame_hook_trigger(FrameHookTrigger::Input);
        input::dispatch_input(self, window, event)
    }

    pub(crate) fn dispatch_input_tracked(
        &mut self,
        window: WindowId,
        event: InputEvent,
    ) -> (InputOutcome, bool) {
        self.note_frame_hook_trigger(FrameHookTrigger::Input);
        input::dispatch_input_tracked(self, window, event)
    }

    fn hit_at(&self, window: WindowId, position: LogicalPoint) -> Option<HitResult> {
        input::hit_at(self, window, position)
    }

    fn on_pointer_down(
        &mut self,
        window: WindowId,
        position: LogicalPoint,
        button: PointerButton,
        modifiers: Modifiers,
        timestamp: Instant,
        outcome: &mut InputOutcome,
    ) -> bool {
        input::on_pointer_down(
            self, window, position, button, modifiers, timestamp, outcome,
        )
    }

    fn on_pointer_move(
        &mut self,
        window: WindowId,
        position: LogicalPoint,
        modifiers: Modifiers,
        outcome: &mut InputOutcome,
    ) -> bool {
        input::on_pointer_move(self, window, position, modifiers, outcome)
    }

    fn on_pointer_up(
        &mut self,
        window: WindowId,
        position: LogicalPoint,
        button: PointerButton,
        modifiers: Modifiers,
        timestamp: Instant,
        outcome: &mut InputOutcome,
    ) -> bool {
        input::on_pointer_up(
            self, window, position, button, modifiers, timestamp, outcome,
        )
    }

    fn on_pointer_leave(&mut self, window: WindowId, modifiers: Modifiers) {
        input::on_pointer_leave(self, window, modifiers)
    }

    fn on_scroll(
        &mut self,
        window: WindowId,
        position: LogicalPoint,
        delta: LogicalPoint,
        unit: crate::event::ScrollUnit,
        phase: crate::event::ScrollPhase,
        modifiers: Modifiers,
        timestamp: Instant,
        outcome: &mut InputOutcome,
    ) {
        input::on_scroll(
            self, window, position, delta, unit, phase, modifiers, timestamp, outcome,
        )
    }

    fn on_key(
        &mut self,
        window: WindowId,
        code: KeyCode,
        state: KeyState,
        repeat: bool,
        modifiers: Modifiers,
        outcome: &mut InputOutcome,
    ) -> bool {
        input::on_key(self, window, code, state, repeat, modifiers, outcome)
    }

    fn click_count(
        &mut self,
        window: WindowId,
        node: NodeId,
        position: LogicalPoint,
        button: PointerButton,
        timestamp: Instant,
    ) -> u8 {
        input::click_count(self, window, node, position, button, timestamp)
    }

    fn apply_window_focus(&mut self, window: WindowId, focused: bool) {
        let was_active = self.windows.get(&window).map(Window::is_active);
        if !focused {
            input::on_window_focus_lost(self, window);
        }
        self.note_window_focus(window, focused);
        if was_active.is_some_and(|active| active != focused) {
            crate::focus::apply::note_window_active(self, window);
        }
    }

    fn cancel_pointer_session(&mut self, window: WindowId) {
        input::cancel_pointer_session(self, window)
    }

    #[must_use]
    pub fn focus(&self, window: WindowId) -> FocusState {
        focus::focus_state(self, window)
    }

    #[must_use]
    pub fn modal_scope(&self, window: WindowId) -> Option<NodeId> {
        focus::focus_scope(self, window)
    }

    #[must_use]
    pub fn hovered(&self, window: WindowId) -> Option<NodeId> {
        focus::hovered(self, window)
    }

    #[must_use]
    pub fn pointer_position(&self, window: WindowId) -> Option<LogicalPoint> {
        self.window(window).and_then(Window::pointer_position)
    }

    pub fn capture_pointer(&mut self, window: WindowId, node: NodeId) -> bool {
        input::capture_pointer(self, window, node)
    }

    pub fn release_pointer(&mut self, window: WindowId) -> bool {
        input::release_pointer(self, window)
    }

    #[must_use]
    pub fn pointer_captured(&self, window: WindowId) -> Option<NodeId> {
        input::pointer_captured(self, window)
    }

    #[must_use]
    pub fn key_down(&self, window: WindowId, code: KeyCode) -> bool {
        self.held_keys
            .get(&window)
            .is_some_and(|held| held.contains(&code))
    }

    pub fn set_focus(&mut self, window: WindowId, node: Option<NodeId>) -> bool {
        focus::set_focus(self, window, node)
    }

    pub fn set_active_descendant(&mut self, window: WindowId, node: Option<NodeId>) -> bool {
        focus::set_active_descendant(self, window, node)
    }

    pub fn focus_with(
        &mut self,
        window: WindowId,
        node: Option<NodeId>,
        opts: crate::focus::record::FocusOptions,
    ) -> bool {
        focus::focus_with(self, window, node, opts)
    }

    pub fn set_ime_cursor_area(
        &mut self,
        window: WindowId,
        node: NodeId,
        byte_index: usize,
    ) -> Result<(), EngineError> {
        focus::set_ime_cursor_area(self, window, node, byte_index)
    }

    pub fn clear_ime_cursor_area(&mut self, window: WindowId) {
        focus::clear_ime_cursor_area(self, window)
    }

    pub fn set_ime_enabled(&mut self, window: WindowId, enabled: bool) {
        let changed = focus::set_ime_enabled(self, window, enabled);
        if !enabled {
            crate::text_edit::clear_managed_ime_cursor_area(self, window);
        } else if changed {
            self.request_frame();
        }
    }

    pub fn ime_cursor_area(&self, window: WindowId) -> Result<Option<LogicalRect>, EngineError> {
        focus::ime_cursor_area(self, window)
    }

    pub fn focus_next(&mut self, window: WindowId) -> Option<NodeId> {
        focus::focus_next(self, window)
    }

    pub fn focus_prev(&mut self, window: WindowId) -> Option<NodeId> {
        focus::focus_prev(self, window)
    }

    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn focus_diagnostics(
        &self,
        window: WindowId,
    ) -> Vec<crate::focus::diagnostics::FocusDiagnostic> {
        self.windows
            .get(&window)
            .map_or_else(Vec::new, crate::focus::diagnostics::collect)
    }

    pub fn make_scroll(
        &mut self,
        window: WindowId,
        node: NodeId,
        config: ScrollConfig,
    ) -> Result<ScrollHandle, EngineError> {
        scroll::make_scroll(self, window, node, config)
    }

    pub fn set_scroll_proxy(
        &mut self,
        window: WindowId,
        node: NodeId,
        target: Option<NodeId>,
    ) -> Result<(), EngineError> {
        scroll::set_scroll_proxy(self, window, node, target)
    }

    pub fn set_scroll_thumb(
        &mut self,
        window: WindowId,
        container: NodeId,
        thumb: Option<NodeId>,
    ) -> Result<(), EngineError> {
        scroll::set_scroll_thumb(self, window, container, thumb)
    }

    pub fn set_scroll_content(
        &mut self,
        handle: &ScrollHandle,
        content: LogicalSize,
    ) -> Result<(), EngineError> {
        scroll::set_scroll_content(self, handle, content)
    }

    pub fn set_scroll_line_height(
        &mut self,
        handle: &ScrollHandle,
        line_height: LogicalPx,
    ) -> Result<(), EngineError> {
        scroll::set_scroll_line_height(self, handle, line_height)
    }

    pub fn scroll_to(
        &mut self,
        handle: &ScrollHandle,
        offset: LogicalPoint,
    ) -> Result<(), EngineError> {
        scroll::scroll_to(self, handle, offset)
    }

    #[must_use]
    pub fn scroll_visual_offset(&self, handle: &ScrollHandle) -> Option<LogicalPoint> {
        scroll_motion::current_visual(self, handle.window(), handle.node())
    }

    fn normalize_scroll_offsets(&mut self, window: WindowId) {
        scroll::normalize_scroll_offsets(self, window)
    }

    pub(crate) fn clamp_scroll_offsets(&mut self, window: WindowId) -> bool {
        scroll::clamp_scroll_offsets(self, window)
    }

    pub fn scroll_by(
        &mut self,
        handle: &ScrollHandle,
        delta: LogicalPoint,
    ) -> Result<(), EngineError> {
        scroll::scroll_by(self, handle, delta)
    }

    #[must_use]
    pub fn scroll_state(&self, handle: &ScrollHandle) -> Option<ScrollState> {
        scroll::scroll_state(self, handle)
    }

    pub fn clear_scroll(&mut self, handle: &ScrollHandle) -> Result<(), EngineError> {
        scroll::clear_scroll(self, handle)
    }

    pub fn make_virtual_list(
        &mut self,
        window: WindowId,
        container: NodeId,
        config: VirtualListConfig,
    ) -> Result<VirtualList, EngineError> {
        virtual_list::make_virtual_list(self, window, container, config)
    }

    pub fn set_virtual_items(
        &mut self,
        list: &VirtualList,
        count: usize,
        build: impl FnMut(usize) -> NodeBuilder + 'static,
    ) -> Result<(), EngineError> {
        virtual_list::set_virtual_items(self, list, count, build)
    }

    #[must_use]
    pub fn virtual_list_state(&self, list: &VirtualList) -> Option<VirtualListState> {
        virtual_list::virtual_list_state(self, list)
    }

    #[must_use]
    pub fn virtual_row_index(&self, list: &VirtualList, row: NodeId) -> Option<usize> {
        virtual_list::virtual_row_index(self, list, row)
    }

    pub fn set_virtual_extents(
        &mut self,
        list: &VirtualList,
        extents: &[LogicalPx],
    ) -> Result<(), EngineError> {
        virtual_list::set_virtual_extents(self, list, extents)
    }

    pub fn scroll_to_item(
        &mut self,
        list: &VirtualList,
        index: usize,
        align: ItemAlign,
    ) -> Result<(), EngineError> {
        virtual_list::scroll_to_item(self, list, index, align)
    }

    pub(crate) fn rewindow_virtuals(&mut self, window: WindowId) {
        virtual_list::rewindow_virtuals(self, window)
    }

    fn rewindow_virtual(&mut self, window: WindowId, node: NodeId) {
        virtual_list::rewindow_virtual(self, window, node)
    }

    pub fn open_popup(
        &mut self,
        window: WindowId,
        spec: PopupSpec,
        content: impl FnOnce(&mut App, WindowId, NodeId) -> Result<(), EngineError>,
        on_dismiss: Option<Box<dyn Fn(&mut App, PopupDismiss) -> DismissOutcome>>,
    ) -> Result<PopupId, PopupError> {
        popup::open_popup(self, window, spec, content, on_dismiss)
    }

    pub fn close_popup(&mut self, id: PopupId) -> Result<(), PopupError> {
        popup::close_popup(self, id)
    }

    pub fn close_popup_chain(&mut self, id: PopupId) -> Result<(), PopupError> {
        popup::close_popup_chain(self, id)
    }

    pub fn begin_close_popup(
        &mut self,
        id: PopupId,
        reason: DismissReason,
    ) -> Result<bool, PopupError> {
        popup::begin_close_popup(self, id, reason)
    }

    #[must_use]
    pub fn popup_state(&self, id: PopupId) -> Option<PopupState> {
        popup::popup_state(self, id)
    }

    pub fn set_popup_a11y(&mut self, id: PopupId, a11y: PopupA11y) -> Result<bool, PopupError> {
        popup::set_popup_a11y(self, id, a11y)
    }

    pub fn set_popup_initial_focus(
        &mut self,
        id: PopupId,
        node: NodeId,
    ) -> Result<bool, PopupError> {
        popup::set_popup_initial_focus(self, id, node)
    }

    pub fn raise_popup(&mut self, id: PopupId) -> Result<(), PopupError> {
        popup::raise_popup(self, id)
    }

    pub fn set_popup_anchor(&mut self, id: PopupId, anchor: Anchor) -> Result<(), PopupError> {
        popup::set_popup_anchor(self, id, anchor)
    }

    pub fn request_popup_measure(&mut self, id: PopupId) -> Result<(), PopupError> {
        popup::request_popup_measure(self, id)
    }

    #[must_use]
    pub fn popup_rect(&self, id: PopupId) -> Option<PopupRect> {
        popup::popup_rect(self, id)
    }

    #[must_use]
    pub fn popup_anchor_rect(&self, id: PopupId) -> Option<LogicalRect> {
        popup::popup_anchor_rect(self, id)
    }

    #[must_use]
    pub fn popup_anchor_visible(&self, id: PopupId) -> Option<bool> {
        popup::popup_anchor_visible(self, id)
    }

    #[must_use]
    pub fn window_scroll_epoch(&self, window: WindowId) -> Option<u64> {
        self.window(window).map(Window::scroll_epoch)
    }

    #[must_use]
    pub fn popup_stack(&self, window: WindowId) -> Option<PopupStackSnapshot> {
        popup::popup_stack(self, window)
    }

    #[must_use]
    pub fn popup_pointer(&self, window: WindowId) -> Option<LogicalPoint> {
        popup::popup_pointer(self, window)
    }

    pub fn dismiss_topmost(&mut self, window: WindowId, reason: DismissReason) -> bool {
        popup::dismiss_topmost(self, window, reason)
    }

    #[must_use]
    pub fn popup_diagnostics(&self, window: WindowId) -> Vec<crate::popup::PopupDiagnostic> {
        self.window(window)
            .map_or_else(Vec::new, |target| target.popups().diagnostics().to_vec())
    }

    #[cfg(feature = "test-support")]
    pub fn dispatch_input_tracked_for_test(
        &mut self,
        window: WindowId,
        event: crate::event::InputEvent,
    ) -> (crate::event::InputOutcome, bool) {
        input::dispatch_input_tracked(self, window, event)
    }

    pub fn window_focus_lost(&mut self, window: WindowId) {
        self.note_frame_hook_trigger(FrameHookTrigger::Input);
        self.apply_window_focus(window, false);
    }

    pub fn window_focus_gained(&mut self, window: WindowId) {
        self.note_frame_hook_trigger(FrameHookTrigger::Input);
        self.apply_window_focus(window, true);
    }

    pub fn remove_node(
        &mut self,
        window: WindowId,
        node: NodeId,
    ) -> Result<RemoveOutcome, EngineError> {
        window_set::remove_node(self, window, node)
    }

    #[must_use = "scope 错配会不可恢复地释放其它组件的值（引擎只能拒绝可证明的错配），必须检查返回的 RemoveOutcome"]
    pub fn remove_node_with_scope(
        &mut self,
        window: WindowId,
        node: NodeId,
        scope: SignalScope,
    ) -> Result<RemoveOutcome, EngineError> {
        window_set::remove_node_with_scope(self, window, node, scope)
    }

    #[must_use]
    pub fn drag_state(&self, window: WindowId) -> Option<DragState> {
        input::drag_state(self, window)
    }

    #[must_use]
    pub fn drag(&self, state: &DragState) -> Option<DragInfo> {
        input::drag(self, state)
    }

    pub fn cancel_drag(&mut self, state: &DragState) -> bool {
        input::cancel_drag(self, state)
    }

    pub fn animate_values(
        &mut self,
        window: WindowId,
        value: AnimatedValue,
        nodes: &[NodeId],
        spec: AnimationSpec,
    ) -> Result<AnimationId, EngineError> {
        animation::animate_values(self, window, value, nodes, spec)
    }

    pub fn set_reduce_motion(&mut self, reduce_motion: bool) {
        self.reduce_motion = reduce_motion;
        let Some(signal) = self.reduce_motion_source else {
            return;
        };
        let _ = self.write(&signal, reduce_motion);
    }

    pub fn bind_reduce_motion(&mut self, signal: Signal<bool>) {
        self.reduce_motion = *self.read(&signal);
        self.reduce_motion_source = Some(signal);
    }

    #[must_use]
    pub fn reduce_motion(&self) -> bool {
        match self.reduce_motion_source {
            Some(signal) => *self.read(&signal),
            None => self.reduce_motion,
        }
    }

    pub fn animate(
        &mut self,
        window: WindowId,
        node: NodeId,
        target: AnimationTarget,
        spec: AnimationSpec,
    ) -> Result<AnimationId, EngineError> {
        animation::animate_node(self, window, node, target, spec, false)
    }

    pub fn animate_layout(
        &mut self,
        window: WindowId,
        node: NodeId,
        target: AnimationTarget,
        spec: AnimationSpec,
    ) -> Result<AnimationId, EngineError> {
        animation::animate_node(self, window, node, target, spec, true)
    }

    pub fn on_animation_complete(
        &mut self,
        handler: impl FnMut(&mut App, AnimationCompletion) + 'static,
    ) {
        self.animation_complete_handler = Some(Box::new(handler));
    }

    pub fn after(
        &mut self,
        window: WindowId,
        delay: Duration,
        callback: impl FnOnce(&mut App) + 'static,
    ) -> Result<TimerId, EngineError> {
        timer::after(self, window, None, delay, callback)
    }

    pub fn after_scoped(
        &mut self,
        window: WindowId,
        scope: NodeId,
        delay: Duration,
        callback: impl FnOnce(&mut App) + 'static,
    ) -> Result<TimerId, EngineError> {
        timer::after(self, window, Some(scope), delay, callback)
    }

    pub fn cancel_timer(&mut self, id: &TimerId) -> bool {
        timer::cancel(self, id)
    }

    pub(crate) fn timer_live(&self, id: &TimerId) -> bool {
        timer::is_live(self, id)
    }

    #[must_use]
    pub(crate) fn caret_blink(&self) -> &crate::text_edit::CaretBlink {
        &self.caret_blink
    }

    pub(crate) fn caret_blink_mut(&mut self) -> &mut crate::text_edit::CaretBlink {
        &mut self.caret_blink
    }

    #[must_use]
    pub(crate) fn now(&self) -> Instant {
        if self.clock_live {
            Instant::now()
        } else {
            self.clock
        }
    }

    #[must_use]
    pub fn next_wake_deadline(&self) -> Option<Instant> {
        #[cfg(target_os = "linux")]
        {
            let frames = self
                .windows()
                .filter_map(|(_, window)| window.frame_budget_deadline())
                .min();
            match (timer::next_deadline(self), frames) {
                (Some(timer), Some(frame)) => Some(timer.min(frame)),
                (Some(timer), None) => Some(timer),
                (None, Some(frame)) => Some(frame),
                (None, None) => None,
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            timer::next_deadline(self)
        }
    }

    #[cfg(all(test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn timer_count_for_test(&self) -> usize {
        timer::count(self)
    }

    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn take_pump_wake_for_test(&self) -> bool {
        self.dispatcher.take_frame_wake()
    }

    #[cfg(all(test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn pending_animation_completions_for_test(&self) -> usize {
        self.animation_completions.len()
    }

    pub fn cancel_animation(&mut self, id: &AnimationId) -> bool {
        animation::cancel_animation(self, id)
    }

    #[must_use]
    pub fn animations_running(&self, window: WindowId) -> bool {
        animation::animations_running(self, window)
    }

    #[must_use]
    pub(crate) fn window_needs_service(&self, window: WindowId) -> bool {
        animation::needs_service(self, window)
    }

    #[cfg(test)]
    pub(crate) fn has_animations(&self) -> bool {
        animation::has_animations(self)
    }

    pub(crate) fn needs_continuous_frames(&self) -> bool {
        animation::needs_continuous_frames(self)
    }

    pub(crate) fn has_deferred_frames(&self) -> bool {
        self.windows()
            .any(|(_, window)| window.frame_budget_deferred())
    }

    fn tick_animations(&mut self, window: WindowId) {
        animation::tick_animations(self, window)
    }

    pub(crate) fn sync_clock(&mut self) {
        animation::sync_clock(self)
    }

    pub(crate) fn sync_clock_live(&mut self) {
        animation::sync_clock_live(self)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn use_engine_clock(&mut self) {
        self.clock_live = false;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn advance_clock(&mut self, by: Duration) {
        animation::advance_clock(self, by)
    }

    pub(crate) fn take_cursor_change(&mut self) -> Option<(WindowId, Cursor)> {
        input::take_cursor_change(self)
    }

    pub(crate) fn take_capture_requests(&mut self) -> Vec<(WindowId, bool)> {
        input::take_capture_requests(self)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn clock(&self) -> Instant {
        self.clock
    }

    #[must_use]
    pub fn ime_enabled(&self, window: WindowId) -> bool {
        focus::ime_enabled(self, window)
    }

    pub fn create_window(&mut self, options: WindowOptions) -> WindowId {
        match window_set::try_create_window(self, options) {
            Ok(id) => id,
            Err(error) => panic!("{error}"),
        }
    }

    pub fn try_create_window(&mut self, options: WindowOptions) -> Result<WindowId, EngineError> {
        window_set::try_create_window(self, options)
    }

    pub fn set_max_windows_per_tick(&mut self, max: u32) {
        self.window_schedule.set_max_windows_per_tick(max);
    }

    #[must_use]
    pub fn max_windows_per_tick(&self) -> u32 {
        self.window_schedule.max_windows_per_tick()
    }

    #[must_use]
    pub fn window_schedule_report(&self) -> crate::window::resources::WindowScheduleReport {
        self.window_schedule.report()
    }

    pub fn set_window_gpu_budget(&mut self, bytes: u64) {
        self.window_gpu_budget_bytes = bytes.max(1);
    }

    #[must_use]
    pub fn window_gpu_budget(&self) -> u64 {
        self.window_gpu_budget_bytes
    }

    #[must_use]
    pub fn window_gpu_budget_report(&self) -> crate::window::resources::WindowGpuBudgetReport {
        window_set::window_gpu_budget_report(self)
    }

    #[cfg(all(target_os = "windows", feature = "perf-probe"))]
    #[must_use]
    pub fn motion_probe(&self, window: WindowId) -> MotionProbeReport {
        let (motion_frames, cpu_evaluations) =
            crate::render::compositor_thread::compositor().motion_counters();
        let (dispatches, readbacks) = crate::render::windows::motion::pipeline_counters();
        let report = crate::render::compositor_thread::compositor().motion_report(window);
        MotionProbeReport {
            motion_frames,
            cpu_evaluations,
            dispatches,
            readbacks,
            report_present: report.is_some(),
            report_done: report.as_ref().is_some_and(|report| report.done),
            report_generation: report.map_or(0, |report| report.generation),
        }
    }

    pub fn frame_tick(
        &mut self,
        force: bool,
    ) -> Result<crate::window::resources::FrameTickReport, EngineError> {
        window_set::frame_tick(self, force)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn frame_tick_visible(
        &mut self,
        force: bool,
        visible: &[crate::window::WindowId],
    ) -> Result<crate::window::resources::FrameTickReport, EngineError> {
        window_set::frame_tick_visible(self, force, visible)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn begin_frame_windows(
        &self,
    ) -> Vec<(WindowId, crate::window::frame_clock::BeginFrame)> {
        window_set::begin_frame_windows(self)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn begin_frame_tick(
        &mut self,
        begin_frames: &[(WindowId, crate::window::frame_clock::BeginFrame)],
    ) -> Result<crate::window::resources::FrameTickReport, EngineError> {
        window_set::begin_frame_tick(self, begin_frames)
    }

    pub fn poll_window_resources(&mut self) {
        let mut ready: Vec<crate::window::WindowId> = Vec::new();
        for (id, window) in self.windows.iter_mut() {
            if window.poll_window_resources() {
                ready.push(*id);
            }
        }
        for id in ready {
            let _ = self.request_repaint(id);
        }
    }

    pub(crate) fn note_window_schedule_tick(&mut self, built: u32, deferred: u32, pending: u32) {
        self.window_schedule.note_tick(built, deferred, pending);
    }

    #[must_use]
    pub fn window(&self, id: WindowId) -> Option<&Window> {
        window_set::window(self, id)
    }

    #[must_use]
    pub fn last_frame_presentation(&self, window: WindowId) -> Option<FramePresentation> {
        self.window(window)
            .and_then(Window::last_frame_presentation)
    }

    pub fn window_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        window_set::window_mut(self, id)
    }

    pub fn set_drag_regions(&mut self, window: WindowId, regions: &[LogicalRect]) {
        window_set::set_drag_regions(self, window, regions)
    }

    pub fn on_close(&mut self, id: WindowId, handler: impl FnMut(&mut Self) -> bool + 'static) {
        window_set::on_close(self, id, handler)
    }

    pub(crate) fn request_close(&mut self, id: WindowId) -> bool {
        window_set::request_close(self, id)
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn request_close_all(&mut self, ids: &[WindowId]) -> bool {
        window_set::request_close_all(self, ids)
    }

    pub fn close_window(&mut self, id: WindowId) -> bool {
        window_set::close_window(self, id)
    }

    pub fn request_window_control(
        &mut self,
        window: WindowId,
        control: crate::window::WindowControl,
    ) -> Result<(), EngineError> {
        window_set::request_window_control(self, window, control)
    }

    pub(crate) fn take_window_control(
        &mut self,
    ) -> Option<(WindowId, crate::window::WindowControl)> {
        window_set::take_window_control(self)
    }

    pub fn set_title(
        &mut self,
        window: WindowId,
        title: smol_str::SmolStr,
    ) -> Result<(), EngineError> {
        window_set::set_title(self, window, title)
    }

    pub fn set_traffic_light_position(
        &mut self,
        window: WindowId,
        inset: crate::math::LogicalPoint,
    ) -> Result<(), EngineError> {
        window_set::set_traffic_light_position(self, window, inset)
    }

    #[must_use]
    pub fn traffic_light_inset(&self, window: WindowId) -> Option<crate::math::LogicalPoint> {
        window_set::traffic_light_inset(self, window)
    }

    pub fn windows(&self) -> impl Iterator<Item = (WindowId, &Window)> {
        window_set::windows(self)
    }

    #[cfg(feature = "hud")]
    pub fn set_debug_hud(&mut self, window: WindowId, enabled: bool) -> Result<(), EngineError> {
        debug::set_debug_hud(self, window, enabled)
    }

    #[cfg(feature = "hud")]
    #[must_use]
    pub fn debug_hud_enabled(&self, window: WindowId) -> bool {
        debug::debug_hud_enabled(self, window)
    }

    #[cfg(feature = "hud")]
    fn prepare_debug_hud(&mut self, window: WindowId) {
        debug::prepare_debug_hud(self, window)
    }

    #[cfg(feature = "hud")]
    fn apply_debug_hud(&mut self, window: WindowId) {
        debug::apply_debug_hud(self, window)
    }

    pub fn refresh_styles(&mut self, window: WindowId) -> Option<StylePassReport> {
        let report = style_pass::refresh_styles(self, window);
        if report.is_some() {
            self.refresh_a11y_bindings(window);
        }
        if report.is_some_and(|report| report.follow_up) {
            self.note_frame_hook_trigger(FrameHookTrigger::AppDirty);
            self.request_frame();
        }
        report
    }

    pub fn on_a11y_action(
        &mut self,
        action: crate::a11y::A11yAction,
        handler: impl FnMut(&mut crate::a11y::A11yActionCtx<'_>) + 'static,
    ) -> bool {
        a11y::on_a11y_action(self, action, handler)
    }

    pub fn off_a11y_action(&mut self, action: crate::a11y::A11yAction) -> bool {
        a11y::off_a11y_action(self, action)
    }

    pub fn set_a11y_patch(
        &mut self,
        window: WindowId,
        node: NodeId,
        patch: crate::a11y::A11yPatch,
    ) -> Result<(), EngineError> {
        a11y::set_a11y_patch(self, window, node, patch)
    }

    #[must_use]
    pub fn a11y_diagnostics(&self) -> &[crate::a11y::A11yDiagnostic] {
        a11y::a11y_diagnostics(self)
    }

    pub(crate) fn a11y_note(&mut self, diagnostic: crate::a11y::A11yDiagnostic) {
        a11y::a11y_note(self, diagnostic)
    }

    pub(crate) fn a11y_has_handler(&self, action: crate::a11y::A11yAction) -> bool {
        a11y::a11y_has_handler(self, action)
    }

    pub(crate) fn a11y_take_handler(
        &mut self,
        action: crate::a11y::A11yAction,
    ) -> Option<Box<dyn FnMut(&mut crate::a11y::A11yActionCtx<'_>)>> {
        a11y::a11y_take_handler(self, action)
    }

    pub(crate) fn a11y_put_handler(
        &mut self,
        action: crate::a11y::A11yAction,
        handler: Box<dyn FnMut(&mut crate::a11y::A11yActionCtx<'_>)>,
    ) {
        a11y::a11y_put_handler(self, action, handler)
    }

    #[must_use]
    pub(crate) fn a11y_pending(&self, window: WindowId) -> bool {
        a11y::a11y_pending(self, window)
    }

    #[must_use]
    pub(crate) fn window_a11y_epoch(
        &self,
        window: WindowId,
    ) -> Option<crate::a11y::adapter::A11yConsumerEpoch> {
        a11y::window_a11y_epoch(self, window)
    }

    pub(crate) fn a11y_retry_pending(&self) -> bool {
        a11y::a11y_retry_pending(self)
    }

    #[must_use]
    pub(crate) fn a11y_backlog_pending(&self) -> bool {
        a11y::a11y_backlog_pending(self)
    }

    pub(crate) fn wake_for_a11y_backlog(
        &mut self,
        dispatcher: &crate::platform::dispatcher::Dispatcher,
    ) {
        a11y::wake_for_a11y_backlog(self, dispatcher)
    }
    pub(crate) fn a11y_take(&mut self, window: WindowId) -> Option<crate::a11y::A11yTreeSnapshot> {
        a11y::a11y_take(self, window)
    }

    pub(crate) fn refresh_a11y_bindings(&mut self, window: WindowId) {
        a11y::refresh_a11y_bindings(self, window)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn set_a11y_capture(&mut self, window: WindowId, on: bool) {
        a11y::set_a11y_capture(self, window, on)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn attach_a11y(
        &mut self,
        window: WindowId,
        snapshot: crate::a11y::A11yTreeSnapshot,
    ) {
        a11y::attach_a11y(self, window, snapshot)
    }

    pub(crate) fn poll_renderers(&mut self) -> Result<(), EngineError> {
        resources::poll_renderers(self)
    }

    pub fn frame(&mut self, window: WindowId) -> Option<Result<FrameOutcome, EngineError>> {
        frame::frame(self, window, false)
    }

    #[must_use]
    pub fn frame_refresh_hz(&self, window: WindowId) -> Option<f32> {
        self.window(window).and_then(Window::frame_refresh_hz)
    }

    #[must_use]
    pub fn frame_budget_deferrals(&self, window: WindowId) -> u64 {
        self.window(window)
            .map_or(0, Window::frame_budget_deferrals)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn frame_forced(
        &mut self,
        window: WindowId,
    ) -> Option<Result<FrameOutcome, EngineError>> {
        frame::frame(self, window, true)
    }

    fn abort_frame(&mut self, window: WindowId, ticket: FrameTicket) {
        frame::abort_frame(self, window, ticket)
    }

    fn record_idle(&mut self, window: WindowId) {
        frame::record_idle(self, window)
    }

    pub fn refresh_text(
        &mut self,
        window: WindowId,
    ) -> Option<Result<TextPassReport, EngineError>> {
        text_pass::refresh_text(self, window)
    }

    pub fn layout_text(
        &mut self,
        window: WindowId,
    ) -> Option<Result<TextLayoutReport, EngineError>> {
        text_pass::layout_text(self, window)
    }

    pub fn text_edit_value(
        &self,
        window: WindowId,
        node: NodeId,
    ) -> Result<smol_str::SmolStr, EngineError> {
        crate::text_edit::value(self, window, node)
    }

    pub fn text_edit_set_value(
        &mut self,
        window: WindowId,
        node: NodeId,
        text: &str,
    ) -> Result<bool, EngineError> {
        crate::text_edit::set_value(self, window, node, text)
    }

    pub fn text_edit_snapshot(
        &self,
        window: WindowId,
        node: NodeId,
    ) -> Result<crate::text_edit::TextEditSnapshot, EngineError> {
        crate::text_edit::snapshot(self, window, node)
    }

    pub fn text_edit_composition(
        &self,
        window: WindowId,
        node: NodeId,
    ) -> Result<Option<crate::text_edit::TextEditComposition>, EngineError> {
        crate::text_edit::composition(self, window, node)
    }

    pub fn text_edit_undo(&mut self, window: WindowId, node: NodeId) -> Result<bool, EngineError> {
        crate::text_edit::undo(self, window, node)
    }

    pub fn text_edit_redo(&mut self, window: WindowId, node: NodeId) -> Result<bool, EngineError> {
        crate::text_edit::redo(self, window, node)
    }

    pub fn text_edit_metrics(
        &self,
        window: WindowId,
        node: NodeId,
    ) -> Result<crate::text_edit::TextEditMetrics, EngineError> {
        crate::text_edit::metrics(self, window, node)
    }

    pub fn text_edit_set_placeholder(
        &mut self,
        window: WindowId,
        node: NodeId,
        placeholder: &str,
    ) -> Result<bool, EngineError> {
        crate::text_edit::set_placeholder(self, window, node, placeholder)
    }

    pub fn text_edit_set_label(
        &mut self,
        window: WindowId,
        node: NodeId,
        label: impl Into<smol_str::SmolStr>,
    ) -> Result<bool, EngineError> {
        crate::text_edit::set_label(self, window, node, label.into())
    }

    pub fn text_edit_placeholder_color(
        &self,
        window: WindowId,
        node: NodeId,
    ) -> Result<Option<Color>, EngineError> {
        crate::text_edit::placeholder_color(self, window, node)
    }

    #[must_use]
    pub fn focused_editable(&self, window: WindowId) -> Option<NodeId> {
        crate::text_edit::focused_node(self, window)
    }

    #[must_use]
    pub fn text_edit_caret_visible(&self, window: WindowId) -> Option<bool> {
        crate::text_edit::caret_visible(self, window)
    }

    pub fn text_edit_set_a11y_invalid(
        &mut self,
        window: WindowId,
        node: NodeId,
        invalid: bool,
    ) -> Result<bool, EngineError> {
        crate::text_edit::set_a11y_invalid(self, window, node, invalid)
    }

    pub fn text_edit_set_placeholder_color(
        &mut self,
        window: WindowId,
        node: NodeId,
        color: Color,
    ) -> Result<bool, EngineError> {
        crate::text_edit::set_color(
            self,
            window,
            node,
            crate::text_edit::EditableColorSlot::Placeholder,
            color,
        )
    }

    pub fn text_edit_set_caret_color(
        &mut self,
        window: WindowId,
        node: NodeId,
        color: Color,
    ) -> Result<bool, EngineError> {
        crate::text_edit::set_color(
            self,
            window,
            node,
            crate::text_edit::EditableColorSlot::Caret,
            color,
        )
    }

    pub fn text_edit_set_selection_color(
        &mut self,
        window: WindowId,
        node: NodeId,
        color: Color,
    ) -> Result<bool, EngineError> {
        crate::text_edit::set_color(
            self,
            window,
            node,
            crate::text_edit::EditableColorSlot::Selection,
            color,
        )
    }

    pub fn text_edit_set_composition_color(
        &mut self,
        window: WindowId,
        node: NodeId,
        color: Color,
    ) -> Result<bool, EngineError> {
        crate::text_edit::set_color(
            self,
            window,
            node,
            crate::text_edit::EditableColorSlot::Composition,
            color,
        )
    }

    pub fn text_edit_set_text_style(
        &mut self,
        window: WindowId,
        node: NodeId,
        style: TextStylePatch,
    ) -> Result<bool, EngineError> {
        crate::text_edit::set_text_style(self, window, node, style)
    }

    #[must_use]
    pub fn measure_text(
        &mut self,
        content: &TextContent,
        max_width: Option<LogicalPx>,
    ) -> LogicalSize {
        canvas_text::measure_text(self, content, max_width)
    }

    pub(crate) fn resolve_canvas_text(
        &mut self,
        window: WindowId,
    ) -> Option<Result<canvas_text::CanvasTextReport, EngineError>> {
        canvas_text::resolve_canvas_text(self, window)
    }

    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn shape_count_for_test(&self) -> u32 {
        self.text.shape_count()
    }

    #[cfg(test)]
    pub(crate) fn consumed_key_window_count_for_test(&self) -> usize {
        self.consumed_keys.len()
    }

    #[must_use]
    pub(crate) fn focused_window(&self) -> Option<WindowId> {
        self.focused_window
    }

    pub(crate) fn note_window_focus(&mut self, window: WindowId, focused: bool) {
        if let Some(target) = self.windows.get_mut(&window) {
            target.note_active(focused);
        }
        if focused {
            self.focused_window = Some(window);
        } else if self.focused_window == Some(window) {
            self.focused_window = None;
        }
        crate::text_edit::sync_window_focus(self, window, focused);
    }

    #[must_use]
    pub fn font_stack(&self) -> &FontStack {
        text_pass::font_stack(self)
    }

    #[must_use]
    pub fn font_stack_version(&self) -> u32 {
        text_pass::font_stack_version(self)
    }

    #[must_use]
    pub fn text_diagnostics(&self) -> &[TextDiagnostic] {
        text_pass::text_diagnostics(self)
    }

    pub fn font_stack_status(&mut self) -> FontStackStatus {
        text_pass::font_stack_status(self)
    }

    pub fn set_font_stack(&mut self, stack: FontStack) -> u32 {
        text_pass::set_font_stack(self, stack)
    }

    pub fn reload_system_fonts(&mut self) -> u32 {
        text_pass::reload_system_fonts(self)
    }

    pub fn set_digit_fast_path(&mut self, enabled: bool) {
        text_pass::set_digit_fast_path(self, enabled);
    }

    #[must_use]
    pub fn digit_fast_path_enabled(&self) -> bool {
        text_pass::digit_fast_path_enabled(self)
    }

    fn repaint_text_if_atlas_changed(&mut self) {
        text_pass::repaint_text_if_atlas_changed(self);
    }

    fn invalidate_all_text(&mut self) {
        text_pass::invalidate_all_text(self)
    }

    fn invalidate(&mut self, signal: SignalId) {
        style_pass::invalidate(self, signal)
    }

    #[cfg(test)]
    pub(crate) fn eval_stack_is_empty_for_test(&self) -> bool {
        signal_api::eval_stack_is_empty_for_test(self)
    }

    #[cfg(feature = "automation")]
    pub fn inject_input(
        &mut self,
        window: WindowId,
        event: crate::event::InputEvent,
    ) -> crate::event::InputOutcome {
        automation::inject_input(self, window, event)
    }

    #[cfg(feature = "automation")]
    #[must_use]
    pub fn frame_index(&self, window: WindowId) -> Option<crate::window::FrameIndex> {
        automation::frame_index(self, window)
    }

    #[cfg(feature = "automation")]
    #[must_use]
    pub fn painted_primitives(&self, window: WindowId) -> usize {
        automation::painted_primitives(self, window)
    }

    #[cfg(feature = "automation")]
    #[must_use]
    pub fn texts(&self, window: WindowId) -> Vec<smol_str::SmolStr> {
        automation::texts(self, window)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod multi_window_tests;

#[cfg(test)]
mod text_edit_tests;

#[cfg(all(test, feature = "test-support"))]
mod text_edit_pointer_tests;

#[cfg(all(test, feature = "test-support"))]
mod text_edit_p3_tests;

#[cfg(test)]
mod focus_tests;
#[cfg(test)]
mod interaction_tests;

#[cfg(test)]
mod resources_tests;

#[cfg(test)]
mod invalidate_tests;

#[cfg(all(test, feature = "test-support"))]
mod image_tests;
#[cfg(test)]
mod scoped_tests;

#[cfg(all(test, feature = "perf-probe"))]
mod input_latency_tests;

#[cfg(all(test, feature = "test-support"))]
mod e10_tests;

#[cfg(all(test, feature = "test-support"))]
mod e17_tests;

#[cfg(all(test, feature = "test-support"))]
mod removal_tests;
#[cfg(all(test, feature = "test-support", windows))]
mod scroll_motion_tests;

#[cfg(all(test, feature = "automation"))]
mod automation_tests;
