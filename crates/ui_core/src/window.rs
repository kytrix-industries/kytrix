mod a11y;
pub(crate) mod canvas_text;
mod focus;
mod frame;
#[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
pub(crate) mod frame_clock;
mod paint;
pub(crate) mod record;
pub mod resources;
mod scale;
mod surface;
#[cfg(test)]
mod tests;

use std::{
    cell::Cell,
    collections::VecDeque,
    rc::Rc,
    time::{Duration, Instant},
};

use bytes::Bytes;
use smol_str::SmolStr;

#[cfg(any(test, feature = "test-support"))]
use self::resources::WindowResourceReport;
use self::{
    canvas_text::ResolvedCanvasText,
    frame::{FrameScheduler, FrameState},
    resources::WindowResources,
    surface::covering_surface,
};
#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
use crate::paint::color::ColorResolver;
#[cfg(feature = "test-support")]
use crate::paint::instance::InstanceBuffer;
#[cfg(any(target_os = "linux", test))]
use crate::render::present_evidence::clamp_presented_at;
#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
use crate::render::{compose::WindowComposer, delta::SceneDelta};
#[cfg(feature = "test-support")]
use crate::test_support::record::{FrameRecord, FrameStats};
use crate::{
    error::EngineError,
    focus::{modality::Modality, record::FocusRecord},
    interaction::PointerState,
    layout::LayoutReport,
    math::{DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, LogicalSize, px},
    node::{id::NodeId, tree::NodeTree},
    paint::{
        atlas::{AtlasKind, MAX_GLYPH_PAGES, MAX_IMAGE_PAGES},
        color::Color,
        pass::PaintReport,
        scene::ChunkStore,
    },
    popup::PopupStack,
    render::{backend::Renderer, damage::DamageAccumulator, timer::FrameTimings},
};

pub(crate) const MAX_WINDOW_ID: u32 = crate::node::id::MAX_WINDOW_TAG;
const MIN_REFRESH_HZ: f32 = 24.0;
const MAX_REFRESH_HZ: f32 = 480.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowId(u32);

impl WindowId {
    pub(crate) fn from_raw(value: u32) -> Self {
        debug_assert!(value != 0, "WindowId 0 是非法句柄");
        debug_assert!(
            value <= MAX_WINDOW_ID,
            "WindowId 超出 NodeId 的 12 位窗口 tag 空间"
        );
        Self(value)
    }

    #[must_use]
    pub const fn to_bits(self) -> u32 {
        self.0
    }

    #[cfg(test)]
    pub(crate) const fn for_test(value: u32) -> Self {
        Self(value)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Decorations {
    #[default]
    Native,
    None,
}

pub(crate) const MAX_WINDOW_ICON_DIM: u32 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowControl {
    Minimize,
    ToggleMaximize,
    ToggleFullscreen,
    BeginMove,
    BeginResize(WindowResizeEdge),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowState {
    pub client_decoration: bool,
    pub maximized: bool,
    pub fullscreen: bool,
    pub can_maximize: bool,
    pub can_minimize: bool,
    pub can_fullscreen: bool,
}

impl WindowState {
    #[must_use]
    pub(crate) const fn for_decorations(decorations: Decorations) -> Self {
        Self {
            client_decoration: matches!(decorations, Decorations::None)
                && !cfg!(target_os = "macos"),
            maximized: false,
            fullscreen: false,
            can_maximize: true,
            can_minimize: true,
            can_fullscreen: !cfg!(target_os = "windows"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowResizeEdge {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ImeContentType {
    #[default]
    Text,
    Password,
    Pin,
    Number,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowOptions {
    pub title: SmolStr,
    pub size: LogicalSize,
    pub position: Option<LogicalPoint>,
    pub min_size: Option<LogicalSize>,
    pub max_size: Option<LogicalSize>,
    pub owner: Option<WindowId>,
    pub modal: bool,
    pub always_on_top: bool,
    pub decorations: Decorations,
    pub icon: Option<Bytes>,
    pub background: Color,
}

impl Default for WindowOptions {
    fn default() -> Self {
        Self {
            title: SmolStr::new_static(""),
            size: LogicalSize::new(px(800.0), px(600.0)),
            position: None,
            min_size: None,
            max_size: None,
            owner: None,
            modal: false,
            always_on_top: false,
            decorations: Decorations::Native,
            icon: None,
            background: Color::BLACK,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FrameIndex(u32);

impl FrameIndex {
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) const fn at_least_one(value: u32) -> Self {
        assert!(value >= 1, "FrameIndex 0 从未提交");
        Self(value)
    }

    #[cfg(any(test, feature = "test-support", not(feature = "perf-probe")))]
    pub(crate) const fn from_raw(value: u32) -> Self {
        debug_assert!(value >= 1, "FrameIndex 0 从未提交");
        Self(value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresentFlip {
    pub at: Instant,
    pub present_count: u32,
    pub present_refresh_count: u32,
    pub sync_refresh_count: u32,
    pub sync_qpc_time: i64,
    pub sync_gpu_time: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramePresentation {
    pub index: FrameIndex,
    pub published_at: Instant,
    pub completed_at: Instant,
    pub presented_at: Option<Instant>,
    pub flip: Option<PresentFlip>,
    pub latency: Duration,
}

impl FramePresentation {
    #[must_use]
    pub fn publish_to_presented(&self) -> Option<Duration> {
        self.presented_at
            .map(|presented| presented.saturating_duration_since(self.published_at))
    }

    #[must_use]
    pub fn completion_to_presented(&self) -> Option<Duration> {
        self.presented_at
            .map(|presented| presented.saturating_duration_since(self.completed_at))
    }
}

const FRAME_PRESENTATION_HISTORY: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameOutcome {
    Idle,
    Committed(FrameIndex),
}

pub(crate) struct FrameTicket {
    state: Rc<Cell<FrameState>>,
    consumed: bool,
}

impl Drop for FrameTicket {
    fn drop(&mut self) {
        if self.consumed {
            return;
        }
        if self.state.get() == FrameState::Draining {
            self.state.set(FrameState::Idle);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImeCursorRequest {
    node: NodeId,
    byte_index: usize,
}

pub struct Window {
    id: WindowId,
    options: WindowOptions,
    tree: NodeTree,
    popups: PopupStack,
    scale: DevicePixelRatio,
    surface: (u32, u32),
    surface_from_platform: bool,
    #[cfg(target_os = "linux")]
    buffer_scale: i32,
    dpi_epoch: u32,
    scroll_epoch: u64,
    canvas_text_pending_frames: u8,
    canvas_text_skip_frames: u8,
    refresh_hz: Option<f32>,
    #[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
    frame_clock: frame_clock::FrameClock,
    input_frame_pending: bool,
    frame_present_deadline: Option<std::time::Instant>,
    #[cfg(any(test, not(any(feature = "test-support", feature = "perf-probe"))))]
    last_present_deadline: Option<std::time::Instant>,
    #[cfg(any(test, not(any(feature = "test-support", feature = "perf-probe"))))]
    pump_index: u32,
    #[cfg(any(test, not(any(feature = "test-support", feature = "perf-probe"))))]
    pump_deadline: Option<std::time::Instant>,
    scheduler: FrameScheduler,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    composer: Option<WindowComposer>,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pending_delta: Option<SceneDelta>,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pending_payload: Option<crate::render::compose::ComposedFrame>,
    pending_publish: Option<crate::window::frame::PublishDecision>,
    pending_scene: Option<std::sync::Arc<crate::paint::scene::Scene>>,
    published_scene: Option<std::sync::Arc<crate::paint::scene::Scene>>,
    motion: Option<std::sync::Arc<crate::render::motion::MotionTable>>,
    motion_scale: f32,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    delta_builder: crate::render::delta::DeltaBuilder,
    scroll_slots: Vec<crate::render::delta::ScrollSlotPaint>,
    scroll_slot_nodes: Vec<crate::node::id::NodeId>,
    scroll_handoffs: Vec<crate::render::motion::ScrollHandoff>,
    scroll_thumbs: Vec<(crate::node::id::NodeId, crate::node::id::NodeId)>,
    scroll_slides_dirty: bool,
    scroll_handoffs_stale: bool,
    resync: crate::render::frame::ResyncGate,
    #[cfg(any(test, feature = "test-support"))]
    test_frame_sink: Option<std::sync::Arc<dyn crate::render::frame::FrameSink>>,
    damage: DamageAccumulator,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    resolver: ColorResolver,
    renderer: Option<Renderer>,
    resources: WindowResources,
    resource_worker: Option<resources::ResourceReceiver>,
    resource_error: Option<EngineError>,
    presentation: VecDeque<FramePresentation>,
    glyph_array: Option<crate::render::AtlasArraySpec>,
    glyph_layers_received: [bool; MAX_GLYPH_PAGES as usize],
    color_glyph_array: Option<crate::render::AtlasArraySpec>,
    color_glyph_layers_received: [bool; MAX_GLYPH_PAGES as usize],
    image_page_received: Option<crate::render::AtlasArraySpec>,
    image_layers_received: [bool; MAX_IMAGE_PAGES as usize],
    image_drawable_layers: u32,
    #[cfg(test)]
    atlas_participating_override: Option<bool>,
    #[cfg(all(test, windows))]
    atlas_upload_failure_from: Option<u16>,
    glyph_atlas_rects: [crate::render::DirtyRects; MAX_GLYPH_PAGES as usize],
    color_glyph_atlas_rects: [crate::render::DirtyRects; MAX_GLYPH_PAGES as usize],
    image_atlas_rects: [crate::render::DirtyRects; MAX_IMAGE_PAGES as usize],
    atlas_deferrals: u8,
    canvas_text: ahash::HashMap<NodeId, ResolvedCanvasText>,
    timings: FrameTimings,
    full_damage_pending: bool,
    #[cfg(feature = "perf-probe")]
    pending_resubmit_chunks: u32,
    #[cfg(feature = "test-support")]
    stats: FrameStats,
    #[cfg(feature = "test-support")]
    record: Option<FrameRecord>,
    inline_box_image_diagnostics: Vec<crate::text::TextDiagnostic>,
    focus: FocusRecord,
    focus_order: crate::focus::traversal::OrderCache,
    pending_initial: bool,
    pending_reveal: Option<NodeId>,
    modality: Modality,
    active: bool,
    pointer: PointerState,
    pointer_position: Option<LogicalPoint>,
    pending_damage: Option<LogicalRect>,
    a11y: crate::a11y::adapter::A11yBridge,
    ime_cursor: Option<ImeCursorRequest>,
    titlebar_drag_regions: Vec<LogicalRect>,
    #[cfg(target_os = "linux")]
    ime_content: ImeContentType,
    state: WindowState,
    #[cfg(target_os = "macos")]
    traffic_light_inset: Option<LogicalPoint>,
    #[cfg(target_os = "macos")]
    traffic_light_position: Option<LogicalPoint>,
    #[cfg(feature = "hud")]
    render_stats: crate::render::RenderStats,
    #[cfg(feature = "perf-probe")]
    frame_profiles: crate::perf::FrameProfiles,
    #[cfg(feature = "hud")]
    last_frame_latency: Option<std::time::Duration>,
    #[cfg(feature = "hud")]
    completed_frames: u64,
    #[cfg(feature = "hud")]
    frame_cpu: Option<std::time::Duration>,
    #[cfg(feature = "hud")]
    frame_started_at: Option<std::time::Instant>,
}

impl Window {
    pub(crate) fn new(id: WindowId, options: WindowOptions) -> Self {
        let scale = DevicePixelRatio::ONE;
        let surface = covering_surface(options.size, scale);
        let initial_size = options.size;
        let state = WindowState::for_decorations(options.decorations);
        let mut tree = NodeTree::new();
        tree.bind_window(id);
        let popup_root = tree.install_popup_root();
        let popups = PopupStack::install(id, popup_root);
        Self {
            id,
            options,
            tree,
            popups,
            scale,
            surface,
            surface_from_platform: false,
            #[cfg(target_os = "linux")]
            buffer_scale: 1,
            dpi_epoch: 0,
            scroll_epoch: 0,
            refresh_hz: None,
            #[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
            frame_clock: frame_clock::FrameClock::default(),
            input_frame_pending: false,
            frame_present_deadline: None,
            #[cfg(any(test, not(any(feature = "test-support", feature = "perf-probe"))))]
            last_present_deadline: None,
            #[cfg(any(test, not(any(feature = "test-support", feature = "perf-probe"))))]
            pump_index: 0,
            #[cfg(any(test, not(any(feature = "test-support", feature = "perf-probe"))))]
            pump_deadline: None,
            scheduler: FrameScheduler::new(),
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            composer: Some(WindowComposer::new()),
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            pending_delta: None,
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            pending_payload: None,
            pending_publish: None,
            pending_scene: None,
            published_scene: None,
            motion: None,
            motion_scale: 1.0,
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            delta_builder: crate::render::delta::DeltaBuilder::new(),
            scroll_slots: Vec::new(),
            scroll_slot_nodes: Vec::new(),
            scroll_handoffs: Vec::new(),
            scroll_thumbs: Vec::new(),
            scroll_slides_dirty: false,
            scroll_handoffs_stale: false,
            resync: crate::render::frame::ResyncGate::default(),
            #[cfg(any(test, feature = "test-support"))]
            test_frame_sink: None,
            damage: DamageAccumulator::new(scale),
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            resolver: ColorResolver,
            renderer: None,
            resources: WindowResources::new(initial_size, scale),
            resource_worker: None,
            resource_error: None,
            presentation: VecDeque::with_capacity(FRAME_PRESENTATION_HISTORY),
            glyph_array: None,
            glyph_layers_received: [false; MAX_GLYPH_PAGES as usize],
            color_glyph_array: None,
            color_glyph_layers_received: [false; MAX_GLYPH_PAGES as usize],
            image_page_received: None,
            image_layers_received: [false; MAX_IMAGE_PAGES as usize],
            image_drawable_layers: u32::MAX,
            #[cfg(test)]
            atlas_participating_override: None,
            #[cfg(all(test, windows))]
            atlas_upload_failure_from: None,
            glyph_atlas_rects: std::array::from_fn(|_| crate::render::DirtyRects::default()),
            color_glyph_atlas_rects: std::array::from_fn(|_| crate::render::DirtyRects::default()),
            image_atlas_rects: std::array::from_fn(|_| crate::render::DirtyRects::default()),
            atlas_deferrals: 0,
            canvas_text: ahash::HashMap::default(),
            canvas_text_pending_frames: 0,
            canvas_text_skip_frames: 0,
            timings: FrameTimings::new(),
            full_damage_pending: false,
            #[cfg(feature = "perf-probe")]
            pending_resubmit_chunks: 0,
            #[cfg(feature = "test-support")]
            stats: FrameStats::default(),
            #[cfg(feature = "test-support")]
            record: None,
            inline_box_image_diagnostics: Vec::new(),
            focus: FocusRecord::default(),
            focus_order: crate::focus::traversal::OrderCache::default(),
            pending_initial: false,
            pending_reveal: None,
            modality: Modality::default(),
            active: true,
            pointer: PointerState::new(),
            pointer_position: None,
            pending_damage: None,
            a11y: crate::a11y::adapter::A11yBridge::new(),
            ime_cursor: None,
            titlebar_drag_regions: Vec::new(),
            #[cfg(target_os = "linux")]
            ime_content: ImeContentType::default(),
            state,
            #[cfg(target_os = "macos")]
            traffic_light_inset: None,
            #[cfg(target_os = "macos")]
            traffic_light_position: None,
            #[cfg(feature = "hud")]
            render_stats: crate::render::RenderStats::default(),
            #[cfg(feature = "perf-probe")]
            frame_profiles: crate::perf::FrameProfiles::default(),
            #[cfg(feature = "hud")]
            last_frame_latency: None,
            #[cfg(feature = "hud")]
            completed_frames: 0,
            #[cfg(feature = "hud")]
            frame_cpu: None,
            #[cfg(feature = "hud")]
            frame_started_at: None,
        }
    }

    #[must_use]
    pub fn id(&self) -> WindowId {
        self.id
    }

    #[must_use]
    pub fn last_frame_presentation(&self) -> Option<FramePresentation> {
        self.presentation.back().copied()
    }

    pub fn recent_frame_presentations(&self) -> impl Iterator<Item = FramePresentation> + '_ {
        self.presentation.iter().copied()
    }

    pub(crate) fn note_frame_presentation(&mut self, presentation: FramePresentation) {
        if self.presentation.len() >= FRAME_PRESENTATION_HISTORY {
            let _ = self.presentation.pop_front();
        }
        self.presentation.push_back(presentation);
    }

    #[cfg(any(windows, test))]
    pub(crate) fn note_frame_flip(&mut self, index: FrameIndex, flip: PresentFlip) {
        if let Some(entry) = self
            .presentation
            .iter_mut()
            .find(|entry| entry.index == index)
        {
            entry.flip = Some(flip);
        }
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn note_frame_presented(
        &mut self,
        index: FrameIndex,
        presented_at: Option<Instant>,
    ) {
        if let Some(entry) = self
            .presentation
            .iter_mut()
            .find(|entry| entry.index == index)
        {
            entry.presented_at = clamp_presented_at(presented_at, entry.completed_at);
        }
    }

    #[must_use]
    pub fn tree(&self) -> &NodeTree {
        &self.tree
    }

    pub fn tree_mut(&mut self) -> &mut NodeTree {
        &mut self.tree
    }

    pub(crate) fn popups(&self) -> &PopupStack {
        &self.popups
    }

    pub(crate) fn popups_mut(&mut self) -> &mut PopupStack {
        &mut self.popups
    }

    pub(crate) fn popups_and_tree(&mut self) -> (&mut PopupStack, &mut NodeTree) {
        (&mut self.popups, &mut self.tree)
    }

    #[must_use]
    pub fn node_screen_rect(&self, node: NodeId) -> Option<LogicalRect> {
        self.tree.node_screen_rect(node)
    }

    pub fn set_max_size(
        &mut self,
        node: NodeId,
        max: crate::node::tree::MaxSize,
    ) -> Result<(), EngineError> {
        self.tree.set_max_size(node, max)?;
        let popup = self
            .popups
            .order()
            .iter()
            .copied()
            .find(|id| self.popups.entry(*id).is_ok_and(|entry| entry.node == node));
        if let Some(id) = popup {
            self.popups.forget_max_size(id);
        }
        Ok(())
    }

    pub fn set_canvas(
        &mut self,
        node: NodeId,
        canvas: crate::paint::canvas::Canvas,
    ) -> Result<bool, EngineError> {
        if self.tree.get(node).is_err() {
            return Err(EngineError::StaleNode { node });
        }
        Ok(self.tree.set_canvas(node, canvas))
    }

    pub fn set_image_resource(
        &mut self,
        node: NodeId,
        resource: crate::resources::ResourceId,
    ) -> Result<bool, EngineError> {
        if self.tree.get(node).is_err() {
            return Err(EngineError::StaleNode { node });
        }
        Ok(self.tree.set_image_resource(node, resource))
    }

    #[must_use]
    pub fn pointer_position(&self) -> Option<LogicalPoint> {
        self.pointer_position
    }

    pub(crate) fn note_pointer_position(&mut self, position: LogicalPoint) {
        self.pointer_position = Some(position);
    }

    pub(crate) fn pointer(&self) -> &PointerState {
        &self.pointer
    }

    pub(crate) fn pointer_mut(&mut self) -> &mut PointerState {
        &mut self.pointer
    }

    #[must_use]
    pub(crate) fn press_style_target(&self) -> Option<crate::node::id::NodeId> {
        self.pointer
            .press
            .filter(|press| press.button.is_primary())
            .and_then(|press| press.node)
    }

    #[must_use]
    pub(crate) fn a11y_pending(&self) -> bool {
        a11y::a11y_pending(self)
    }
    pub(crate) fn a11y_take(
        &mut self,
        diagnostics: &mut Vec<crate::a11y::A11yDiagnostic>,
    ) -> Option<crate::a11y::A11yTreeSnapshot> {
        a11y::a11y_take(self, diagnostics)
    }
    pub(crate) fn a11y_note_scroll(&mut self, container: crate::node::id::NodeId) {
        a11y::a11y_note_scroll(self, container)
    }
    #[must_use]
    pub(crate) fn a11y_focus_pending(&self) -> bool {
        a11y::a11y_focus_pending(self)
    }
    #[must_use]
    pub(crate) fn a11y_consumer_epoch(&self) -> crate::a11y::adapter::A11yConsumerEpoch {
        a11y::a11y_consumer_epoch(self)
    }
    #[must_use]
    pub(crate) fn a11y_consumer_epoch_pending(&self) -> bool {
        a11y::a11y_consumer_epoch_pending(self)
    }
    #[must_use]
    pub(crate) fn a11y_backlog_pending(&self) -> bool {
        a11y::a11y_backlog_pending(self)
    }
    #[must_use]
    pub(crate) fn a11y_rebuild_pending(&self) -> bool {
        a11y::a11y_rebuild_pending(self)
    }
    #[must_use]
    pub(crate) fn a11y_engine_of(
        &self,
        id: crate::a11y::A11yNodeId,
    ) -> Option<crate::node::id::NodeId> {
        a11y::a11y_engine_of(self, id)
    }
    #[cfg(test)]
    #[must_use]
    pub(crate) fn a11y_stable_id(
        &self,
        node: crate::node::id::NodeId,
    ) -> Option<crate::a11y::A11yNodeId> {
        a11y::a11y_stable_id(self, node)
    }
    pub(crate) fn a11y_force_full(&mut self) {
        a11y::a11y_force_full(self);
    }
    pub(crate) fn a11y_note_binding(&mut self, node: crate::node::id::NodeId) -> bool {
        a11y::a11y_note_binding(self, node)
    }
    #[must_use]
    pub(crate) fn a11y_binding_work(&self) -> bool {
        a11y::a11y_binding_work(self)
    }
    pub(crate) fn a11y_take_bindings(&mut self) -> Vec<crate::node::id::NodeId> {
        a11y::a11y_take_bindings(self)
    }
    pub(crate) fn a11y_recycle_bindings(&mut self, buffer: Vec<crate::node::id::NodeId>) {
        a11y::a11y_recycle_bindings(self, buffer)
    }
    #[must_use]
    pub(crate) fn a11y_only_frame(&self) -> bool {
        a11y::a11y_only_frame(self)
    }
    #[cfg(feature = "test-support")]
    pub(crate) fn record_a11y_only_frame(&mut self) {
        a11y::record_a11y_only_frame(self)
    }
    #[cfg(feature = "test-support")]
    #[must_use]
    pub(crate) fn a11y_only_frames(&self) -> usize {
        a11y::a11y_only_frames(self)
    }
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn set_a11y_capture(&mut self, on: bool) {
        a11y::set_a11y_capture(self, on)
    }

    pub(crate) fn needs_frame(&self, wake: bool) -> bool {
        frame::needs_frame(self, wake)
    }

    pub(crate) fn set_frame_refresh_hz(&mut self, hz: f32) {
        self.refresh_hz =
            (hz.is_finite() && (MIN_REFRESH_HZ..=MAX_REFRESH_HZ).contains(&hz)).then_some(hz);
    }
    #[must_use]
    pub(crate) fn frame_refresh_hz(&self) -> Option<f32> {
        self.refresh_hz
    }
    pub(crate) fn note_input_frame_pending(&mut self) {
        self.input_frame_pending = true;
    }
    pub(crate) fn take_input_frame_pending(&mut self) -> bool {
        core::mem::take(&mut self.input_frame_pending)
    }
    #[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
    pub(crate) fn frame_clock(&self) -> &frame_clock::FrameClock {
        &self.frame_clock
    }
    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn sync_begin_frame_clock(
        &self,
        minimized: bool,
        animating: bool,
        wants_frame: bool,
        refresh_hz: Option<f32>,
    ) {
        if let Some(hz) = refresh_hz
            && let Some(renderer) = self.renderer.as_ref()
        {
            renderer.note_refresh_hz(hz);
        }
        if minimized {
            if self.frame_clock.pause() {
                self.wake_renderer();
            }
            return;
        }
        let resumed = self.frame_clock.resume();
        let animating_changed = self.frame_clock.set_animating(animating);
        let requested = wants_frame && self.frame_clock.request_frame();
        if resumed || requested || (animating_changed && animating) {
            self.wake_renderer();
        }
    }
    #[cfg(any(windows, target_os = "macos"))]
    fn wake_renderer(&self) {
        if let Some(renderer) = self.renderer.as_ref() {
            renderer.wake();
        }
    }
    pub(crate) fn begin_frame(&mut self) -> Option<FrameTicket> {
        frame::begin_frame(self)
    }
    pub(crate) fn force_full_republish(&mut self) {
        frame::force_full_republish(self);
    }
    pub(crate) fn layout_if_dirty(&mut self) -> Result<Option<LayoutReport>, EngineError> {
        frame::layout_if_dirty(self)
    }
    pub(crate) fn commit_frame(
        &mut self,
        ticket: FrameTicket,
        report: PaintReport,
    ) -> FrameOutcome {
        frame::commit_frame(self, ticket, report)
    }
    fn submit_gpu(
        &mut self,
        renderer: &mut Renderer,
        index: FrameIndex,
    ) -> Option<crate::render::RenderStats> {
        frame::submit_gpu(self, renderer, index)
    }
    pub(crate) fn abort_frame(&mut self, ticket: FrameTicket) {
        frame::abort_frame(self, ticket)
    }
    pub fn frame(&mut self) -> Result<FrameOutcome, EngineError> {
        frame::frame(self)
    }
    #[must_use]
    pub fn inline_box_image_diagnostics(&self) -> &[crate::text::TextDiagnostic] {
        &self.inline_box_image_diagnostics
    }
    pub(crate) fn note_skipped_inline_images(&mut self, ids: &[u64]) {
        self.inline_box_image_diagnostics.clear();
        self.inline_box_image_diagnostics.extend(
            ids.iter()
                .map(|id| crate::text::TextDiagnostic::InlineBoxImageMissing { id: *id }),
        );
    }
    #[must_use]
    pub fn frame_index(&self) -> FrameIndex {
        frame::frame_index(self)
    }
    #[cfg(feature = "perf-probe")]
    #[must_use]
    pub fn frame_profile(&self) -> Option<&crate::perf::FrameProfile> {
        self.frame_profiles.latest()
    }
    #[cfg(feature = "perf-probe")]
    #[must_use]
    pub fn frame_profile_at(&self, index: FrameIndex) -> Option<&crate::perf::FrameProfile> {
        self.frame_profiles.at(index)
    }
    #[cfg(feature = "perf-probe")]
    #[must_use]
    pub fn gpu_timings(&self) -> Option<crate::perf::profile::GpuTimingsSnapshot> {
        let timings = record::gpu_timings(self)?;
        Some(crate::perf::profile::GpuTimingsSnapshot {
            upload_cpu_ns: timings.upload_cpu_ns,
            gpu_ns: timings.gpu_ns,
            present_cpu_ns: timings.present_cpu_ns,
        })
    }
    #[cfg(feature = "perf-probe")]
    pub(crate) fn note_resubmitted_chunks(&mut self, count: usize) {
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        self.pending_resubmit_chunks = self.pending_resubmit_chunks.saturating_add(count);
    }
    #[cfg(feature = "perf-probe")]
    pub(crate) fn take_resubmitted_chunks(&mut self) -> u32 {
        core::mem::take(&mut self.pending_resubmit_chunks)
    }
    #[cfg(feature = "perf-probe")]
    pub(crate) fn install_frame_profile(
        &mut self,
        profile: crate::perf::FrameProfile,
        committed: bool,
    ) {
        let index = self.frame_index();
        self.frame_profiles.install(index, profile, committed);
    }
    #[cfg(feature = "perf-probe")]
    pub(crate) fn apply_frame_feedback(
        &mut self,
        index: FrameIndex,
        stats: crate::render::RenderStats,
        timings: Option<crate::render::timer::GpuTimings>,
    ) {
        let Some(profile) = self.frame_profiles.committed_mut(index) else {
            return;
        };
        crate::perf::apply_observation(profile, stats, index);
        crate::perf::apply_timings(profile, timings, index);
    }
    #[cfg(feature = "perf-probe")]
    pub fn tag_next_frame_class(&mut self, class: crate::perf::FrameClass) {
        crate::perf::probe::tag_next_frame_class(self.id(), class);
    }
    pub fn compute_layout(&mut self) -> Result<LayoutReport, EngineError> {
        frame::compute_layout(self)
    }

    pub(crate) fn paint_frame(
        &mut self,
        geometry: &crate::paint::geometry_store::GeometryStore,
        atlases: Option<crate::window::canvas_text::GlyphAtlases>,
        resources: Option<&crate::resources::ResourceCache>,
    ) -> Result<PaintReport, EngineError> {
        paint::paint_frame(self, geometry, atlases, resources)
    }
    fn needs_node_repaint(&self) -> bool {
        paint::needs_node_repaint(self)
    }

    #[must_use]
    pub(crate) fn frame_sink(&self) -> Option<std::sync::Arc<dyn crate::render::frame::FrameSink>> {
        if let Some(sink) = self
            .renderer
            .as_ref()
            .and_then(|renderer| renderer.frame_sink())
        {
            return Some(sink);
        }

        #[cfg(any(test, feature = "test-support"))]
        {
            self.test_frame_sink.clone()
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            None
        }
    }

    #[must_use]
    pub(crate) fn frames_via_sink(&self) -> bool {
        self.frame_sink().is_some()
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn test_frame_sink(
        &self,
    ) -> Option<std::sync::Arc<dyn crate::render::frame::FrameSink>> {
        self.test_frame_sink.clone()
    }

    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn attach_frame_sink(
        &mut self,
        sink: std::sync::Arc<dyn crate::render::frame::FrameSink>,
    ) {
        self.test_frame_sink = Some(sink);
    }

    #[cfg(test)]
    pub(crate) fn composer_motion(
        &self,
    ) -> Option<std::sync::Arc<crate::render::motion::MotionTable>> {
        self.composer
            .as_ref()
            .map(|composer| composer.motion_table())
    }

    #[cfg(test)]
    pub(crate) fn composer_scroll_slides(
        &self,
    ) -> std::sync::Arc<[crate::render::motion::ScrollSlide]> {
        self.composer.as_ref().map_or_else(
            || std::sync::Arc::from([]),
            |composer| composer.scroll_slides(),
        )
    }

    pub(crate) fn set_motion(&mut self, table: std::sync::Arc<crate::render::motion::MotionTable>) {
        self.motion_scale = self.scale().factor();
        self.motion = Some(table);
    }

    #[must_use]
    pub(crate) fn motion_scale_stale(&self) -> bool {
        self.motion_scale != self.scale().factor()
    }

    pub(crate) fn take_motion(
        &mut self,
    ) -> Option<std::sync::Arc<crate::render::motion::MotionTable>> {
        self.motion.take()
    }

    pub(crate) fn set_frame_present_deadline(&mut self, deadline: std::time::Instant) {
        #[cfg(any(test, not(any(feature = "test-support", feature = "perf-probe"))))]
        {
            self.last_present_deadline = Some(deadline);
        }
        self.frame_present_deadline = Some(deadline);
    }

    pub(crate) fn take_frame_present_deadline(&mut self) -> Option<std::time::Instant> {
        self.frame_present_deadline.take()
    }

    #[cfg(not(any(test, feature = "test-support", feature = "perf-probe")))]
    pub(crate) fn pump_scene_frame(&mut self) {
        frame::pump_scene_frame(self);
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn pump_motion_frame(&mut self, now: std::time::Instant) {
        frame::pump_motion_frame(self, now);
    }

    #[cfg(feature = "test-support")]
    #[must_use]
    pub(crate) fn instance_buffer(&self) -> Option<&InstanceBuffer> {
        paint::instance_buffer(self)
    }
    #[must_use]
    pub fn scene(&self) -> &ChunkStore {
        paint::scene(self)
    }
    #[must_use]
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn pending_scene(&self) -> Option<&std::sync::Arc<crate::paint::scene::Scene>> {
        self.pending_scene.as_ref()
    }
    #[cfg(all(windows, test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn pending_delta(&self) -> Option<&crate::render::delta::SceneDelta> {
        self.pending_delta.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn encoded_geometry(&self) -> &[crate::paint::instance::GeometryDrawGpu] {
        paint::encoded_geometry(self)
    }
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    #[cfg(test)]
    pub(crate) fn scroll_slots(&self) -> &[crate::render::delta::ScrollSlotPaint] {
        &self.scroll_slots
    }
    #[must_use]
    pub(crate) fn scroll_slot_nodes(&self) -> &[crate::node::id::NodeId] {
        &self.scroll_slot_nodes
    }
    #[must_use]
    pub(crate) fn scroll_handoffs(&self) -> &[crate::render::motion::ScrollHandoff] {
        &self.scroll_handoffs
    }
    #[must_use]
    pub(crate) fn scroll_handoff(&self, node: crate::node::id::NodeId) -> bool {
        self.scroll_handoffs
            .iter()
            .any(|handoff| handoff.node == node)
    }
    #[must_use]
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn scroll_slot_has_nested(&self, slot: u32) -> bool {
        let Some(container) = slot
            .checked_sub(1)
            .and_then(|index| self.scroll_slot_nodes.get(index as usize))
            .copied()
        else {
            return false;
        };
        self.scroll_slot_nodes
            .iter()
            .copied()
            .any(|other| other != container && self.tree.is_ancestor(container, other))
    }
    pub(crate) fn replace_scroll_handoff(&mut self, handoff: crate::render::motion::ScrollHandoff) {
        match self
            .scroll_handoffs
            .iter_mut()
            .find(|active| active.slide.slot == handoff.slide.slot)
        {
            Some(active) => *active = handoff,
            None => self.scroll_handoffs.push(handoff),
        }
    }
    pub(crate) fn remove_scroll_handoff(&mut self, node: crate::node::id::NodeId) -> bool {
        let before = self.scroll_handoffs.len();
        self.scroll_handoffs.retain(|handoff| handoff.node != node);
        self.scroll_handoffs.len() != before
    }
    pub(crate) fn note_scroll_slides(&mut self) {
        self.scroll_slides_dirty = true;
    }
    #[must_use]
    pub(crate) fn scroll_slides_dirty(&self) -> bool {
        self.scroll_slides_dirty
    }
    pub(crate) fn clear_scroll_slides_dirty(&mut self) {
        self.scroll_slides_dirty = false;
    }
    pub(crate) fn note_scroll_handoffs_stale(&mut self) {
        self.scroll_handoffs_stale = true;
    }
    pub(crate) fn set_scroll_thumb(
        &mut self,
        container: crate::node::id::NodeId,
        thumb: Option<crate::node::id::NodeId>,
    ) {
        let existing = self
            .scroll_thumbs
            .iter()
            .position(|(node, _)| *node == container);
        if existing.is_some_and(|index| Some(self.scroll_thumbs[index].1) == thumb) {
            return;
        }
        if let Some(index) = existing {
            self.scroll_thumbs.swap_remove(index);
        }
        if let Some(thumb) = thumb {
            self.scroll_thumbs.push((container, thumb));
        }
    }
    pub(crate) fn take_scroll_handoffs_stale(&mut self) -> bool {
        std::mem::take(&mut self.scroll_handoffs_stale)
    }
    pub(crate) fn request_damage(&mut self, rect: LogicalRect) {
        paint::request_damage(self, rect)
    }
    pub(crate) fn request_repaint(&mut self) {
        paint::request_repaint(self)
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn request_composition_rebuild(&mut self) {
        surface::request_composition_rebuild(self)
    }
    #[must_use]
    pub fn options(&self) -> &WindowOptions {
        surface::options(self)
    }
    pub fn set_background_color(&mut self, color: Color) {
        surface::set_background_color(self, color)
    }
    #[must_use]
    pub fn size(&self) -> LogicalSize {
        surface::size(self)
    }
    #[must_use]
    pub fn scroll_epoch(&self) -> u64 {
        self.scroll_epoch
    }
    pub(crate) fn bump_scroll_epoch(&mut self) {
        self.scroll_epoch = self.scroll_epoch.wrapping_add(1);
    }
    pub fn set_size(&mut self, size: LogicalSize) {
        surface::set_size(self, size)
    }
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    pub(crate) fn set_surface(&mut self, surface: (u32, u32)) {
        surface::set_surface(self, surface)
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn set_max_frame_rate(&mut self, max_frame_rate: f32) {
        surface::set_max_frame_rate(self, max_frame_rate)
    }
    #[cfg(target_os = "linux")]
    pub(crate) fn set_buffer_scale(&mut self, scale: i32) {
        surface::set_buffer_scale(self, scale)
    }
    pub(crate) fn has_renderer(&self) -> bool {
        surface::has_renderer(self)
    }
    pub(crate) fn glyph_layer_received(&self, layer: u16) -> bool {
        surface::glyph_layer_received(self, AtlasKind::Glyph, layer)
    }
    pub(crate) fn color_glyph_layer_received(&self, layer: u16) -> bool {
        surface::glyph_layer_received(self, AtlasKind::ColorGlyph, layer)
    }
    pub(crate) fn mark_glyph_layer_received(&mut self, kind: AtlasKind, layer: u16) {
        surface::mark_glyph_layer_received(self, kind, layer)
    }
    #[cfg(test)]
    pub(crate) fn image_page_received(&self) -> bool {
        surface::image_page_received(self)
    }
    pub(crate) fn image_array_spec(&self) -> Option<crate::render::AtlasArraySpec> {
        self.image_page_received
    }
    pub(crate) fn image_layer_received(&self, layer: u16) -> bool {
        surface::image_layer_received(self, layer)
    }
    #[cfg(all(test, windows))]
    pub(crate) fn image_drawable_layers(&self) -> u32 {
        self.image_drawable_layers
    }
    pub(crate) fn set_image_drawable_layers(&mut self, layers: u32) {
        self.image_drawable_layers = layers;
    }
    pub(crate) fn atlas_participating(&self) -> bool {
        #[cfg(test)]
        if let Some(participating) = self.atlas_participating_override {
            return participating;
        }
        self.renderer
            .as_ref()
            .is_some_and(|renderer| renderer.atlas_participating())
    }
    #[cfg(all(test, windows))]
    pub(crate) fn set_atlas_participating_for_test(&mut self, participating: bool) {
        self.atlas_participating_override = Some(participating);
    }

    #[cfg(all(test, windows))]
    pub(crate) fn set_atlas_upload_failure_for_test(&mut self, from: Option<u16>) {
        self.atlas_upload_failure_from = from;
    }
    pub(crate) fn atlas_page_matches(
        &self,
        kind: AtlasKind,
        spec: crate::render::AtlasArraySpec,
    ) -> bool {
        surface::atlas_page_matches(self, kind, spec)
    }
    pub(crate) fn mark_atlas_page_received(
        &mut self,
        kind: AtlasKind,
        spec: crate::render::AtlasArraySpec,
    ) {
        surface::mark_atlas_page_received(self, kind, spec)
    }
    pub(crate) fn mark_image_layer_received(&mut self, layer: u16) {
        surface::mark_image_layer_received(self, layer)
    }
    pub(crate) fn mark_atlas_page_stale(&mut self, kind: AtlasKind) {
        surface::mark_atlas_page_stale(self, kind)
    }
    pub(crate) fn atlas_rects(&self, kind: AtlasKind, layer: u16) -> &crate::render::DirtyRects {
        surface::atlas_rects(self, kind, layer)
    }
    pub(crate) fn atlas_rects_mut(
        &mut self,
        kind: AtlasKind,
        layer: u16,
    ) -> &mut crate::render::DirtyRects {
        surface::atlas_rects_mut(self, kind, layer)
    }
    pub(crate) fn clear_atlas_rects(&mut self, kind: AtlasKind, layer: u16) {
        surface::clear_atlas_rects(self, kind, layer)
    }
    pub(crate) fn clear_all_atlas_rects(&mut self, kind: AtlasKind) {
        surface::clear_all_atlas_rects(self, kind)
    }
    pub(crate) fn atlas_rects_pending(&self) -> bool {
        surface::atlas_rects_pending(self)
    }
    pub(crate) fn note_atlas_deferral(&mut self) -> bool {
        surface::note_atlas_deferral(self)
    }
    pub(crate) fn reset_atlas_deferrals(&mut self) {
        surface::reset_atlas_deferrals(self)
    }
    pub(crate) fn canvas_text(&self) -> &ahash::HashMap<NodeId, ResolvedCanvasText> {
        &self.canvas_text
    }
    pub(crate) fn canvas_text_mut(&mut self) -> &mut ahash::HashMap<NodeId, ResolvedCanvasText> {
        &mut self.canvas_text
    }
    pub(crate) fn canvas_text_pending_frames(&self) -> u8 {
        self.canvas_text_pending_frames
    }
    pub(crate) fn note_canvas_text_pending(&mut self) -> bool {
        self.canvas_text_pending_frames = self.canvas_text_pending_frames.saturating_add(1);
        self.canvas_text_pending_frames >= crate::text::atlas::ATLAS_FULL_ESCALATION_FRAMES as u8
    }
    pub(crate) fn reset_canvas_text_pending(&mut self) {
        self.canvas_text_pending_frames = 0;
    }
    pub(crate) fn note_canvas_text_skip(&mut self) -> bool {
        if self.canvas_text_skip_frames >= crate::text::atlas::ATLAS_FULL_ESCALATION_FRAMES as u8 {
            return false;
        }
        self.canvas_text_skip_frames += 1;
        true
    }
    pub(crate) fn reset_canvas_text_skip(&mut self) {
        self.canvas_text_skip_frames = 0;
    }
    pub(crate) fn queue_atlas_upload(
        &mut self,
        kind: AtlasKind,
        layer: u16,
        spec: crate::render::AtlasArraySpec,
        pixels: &[u8],
        rects: crate::render::DirtyRects,
    ) -> bool {
        surface::queue_atlas_upload(self, kind, layer, spec, pixels, rects)
    }
    pub(crate) fn atlas_idle(&self, kind: AtlasKind) -> bool {
        surface::atlas_idle(self, kind)
    }
    #[cfg(all(test, windows))]
    pub(crate) fn atlas_pending_layers(&self, kind: AtlasKind) -> Option<Vec<u16>> {
        surface::atlas_pending_layers(self, kind)
    }
    pub(crate) fn set_renderer(&mut self, renderer: Renderer) {
        surface::set_renderer(self, renderer)
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn take_renderer(&mut self) -> Option<Renderer> {
        surface::take_renderer(self)
    }
    pub(crate) fn poll_renderer(&mut self) -> Result<(), EngineError> {
        surface::poll_renderer(self)
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn sync_pacing(&mut self, continuous: bool) {
        surface::sync_pacing(self, continuous)
    }
    pub fn enable_offscreen_renderer(&mut self) -> Result<(), EngineError> {
        surface::enable_offscreen_renderer(self)
    }
    #[cfg(all(windows, feature = "perf-probe"))]
    pub fn enable_warp_offscreen_renderer(&mut self) -> Result<(), EngineError> {
        surface::enable_warp_offscreen_renderer(self)
    }
    #[cfg(all(windows, feature = "perf-probe"))]
    #[must_use]
    pub fn offscreen_gpu_adapter_name(&self) -> Option<SmolStr> {
        self.renderer.as_ref()?.offscreen_adapter_name()
    }
    #[cfg(all(windows, feature = "perf-probe"))]
    #[must_use]
    pub fn offscreen_gpu_adapter_warp(&self) -> Option<bool> {
        self.renderer.as_ref()?.offscreen_adapter_warp()
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn request_offscreen_resources(
        &mut self,
        backend: resources::OffscreenBackend,
    ) -> Result<(), EngineError> {
        resources::request_offscreen(self, backend)
    }
    pub(crate) fn poll_window_resources(&mut self) -> bool {
        resources::poll(self)
    }
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn window_resources(&self) -> WindowResourceReport {
        resources::submit_state(self)
    }
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn layer_pool_report(&self) -> Option<crate::window::resources::LayerPoolReport> {
        resources::window_layer_pool_report(self)
    }
    pub(crate) fn resources_estimate_bytes(&self) -> u64 {
        self.resources.estimate_bytes()
    }
    pub(crate) fn take_resource_error(&mut self) -> Option<EngineError> {
        self.resource_error.take()
    }
    #[must_use]
    pub(crate) fn renderer_ready(&self) -> bool {
        self.renderer.as_ref().is_none_or(Renderer::resources_ready)
    }
    pub(crate) fn wants_frame(&self) -> bool {
        if self.resource_error.is_some() {
            return true;
        }
        self.renderer_ready() && (self.input_frame_pending || frame::needs_frame(self, false))
    }
    #[must_use]
    pub(crate) fn input_frame_pending(&self) -> bool {
        self.input_frame_pending
    }
    pub(crate) fn attach_renderer(&mut self, renderer: Renderer, worker_thread: bool) {
        surface::attach_renderer(self, renderer, worker_thread)
    }
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn physical_surface(&self) -> (u32, u32) {
        self.surface
    }
    #[cfg(windows)]
    pub(crate) fn presented_surface(&self) -> (u32, u32) {
        surface::presented_surface(self)
    }
    #[cfg(windows)]
    pub(crate) fn take_composition_pending(&self) -> bool {
        surface::take_composition_pending(self)
    }
    fn frame_rect(&self) -> DeviceRect {
        surface::frame_rect(self)
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn device_pixel_ratio(&self) -> DevicePixelRatio {
        self.scale
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_device_pixel_ratio(&mut self, dpr: DevicePixelRatio) {
        scale::set_scale(self, dpr)
    }
    #[must_use]
    pub(crate) fn scale(&self) -> DevicePixelRatio {
        scale::scale(self)
    }
    #[must_use]
    pub(crate) fn dpi_epoch(&self) -> u32 {
        scale::dpi_epoch(self)
    }
    pub(crate) fn set_scale(&mut self, scale: DevicePixelRatio) {
        scale::set_scale(self, scale)
    }

    #[must_use]
    pub(crate) fn focus_record(&self) -> &FocusRecord {
        focus::focus_record(self)
    }

    #[must_use]
    pub(crate) fn pending_initial(&self) -> bool {
        self.pending_initial
    }

    pub(crate) fn set_pending_initial(&mut self, pending: bool) {
        self.pending_initial = pending;
    }

    #[must_use]
    pub(crate) fn take_pending_reveal(&mut self) -> Option<NodeId> {
        self.pending_reveal.take()
    }

    pub(crate) fn set_pending_reveal(&mut self, node: Option<NodeId>) {
        self.pending_reveal = node;
    }

    #[must_use]
    pub(crate) fn modality(&self) -> &Modality {
        &self.modality
    }

    pub(crate) fn modality_mut(&mut self) -> &mut Modality {
        &mut self.modality
    }

    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active
    }

    pub(crate) fn note_active(&mut self, active: bool) {
        self.active = active;
    }

    #[must_use]
    pub(crate) fn effective_focus(&self) -> Option<NodeId> {
        focus::effective_focus(self)
    }
    #[must_use]
    pub(crate) fn paint_target(&self) -> Option<NodeId> {
        focus::paint_target(self)
    }
    pub(crate) fn ensure_focus_order(&mut self) {
        let Self {
            tree, focus_order, ..
        } = self;
        focus_order.ensure(tree);
    }
    #[must_use]
    pub(crate) fn focus_order(&self) -> &[NodeId] {
        self.focus_order.ids()
    }
    pub(crate) fn focus_record_mut(&mut self) -> &mut FocusRecord {
        focus::focus_record_mut(self)
    }
    pub fn text_caret_rect(
        &self,
        node: NodeId,
        byte_index: usize,
    ) -> Result<LogicalRect, EngineError> {
        focus::text_caret_rect(self, node, byte_index)
    }
    pub fn text_byte_index_at(
        &self,
        node: NodeId,
        local_point: LogicalPoint,
    ) -> Result<usize, EngineError> {
        focus::text_byte_index_at(self, node, local_point)
    }
    pub(crate) fn set_ime_cursor_request(&mut self, node: NodeId, byte_index: usize) -> bool {
        focus::set_ime_cursor_request(self, node, byte_index)
    }
    pub(crate) fn clear_ime_cursor_request(&mut self) -> bool {
        focus::clear_ime_cursor_request(self)
    }
    pub(crate) fn ime_cursor_node(&self) -> Option<NodeId> {
        focus::ime_cursor_node(self)
    }
    pub(crate) fn ime_cursor_area(&self) -> Result<Option<LogicalRect>, EngineError> {
        focus::ime_cursor_area(self)
    }

    pub fn set_drag_regions(&mut self, regions: &[LogicalRect]) {
        if self.titlebar_drag_regions == regions {
            return;
        }
        self.titlebar_drag_regions.clear();
        self.titlebar_drag_regions.extend_from_slice(regions);
    }

    #[must_use]
    pub(crate) fn drag_regions(&self) -> &[LogicalRect] {
        &self.titlebar_drag_regions
    }

    #[cfg(target_os = "linux")]
    pub fn set_ime_content_type(&mut self, content: ImeContentType) {
        self.ime_content = content;
    }

    #[cfg(target_os = "linux")]
    #[must_use]
    pub(crate) fn ime_content_type(&self) -> ImeContentType {
        self.ime_content
    }

    #[must_use]
    pub fn state(&self) -> WindowState {
        self.state
    }

    pub(crate) fn set_state(&mut self, state: WindowState) -> bool {
        if self.state == state {
            return false;
        }
        self.state = state;
        let root = self.tree.root();
        self.tree.mark_paint(root);
        true
    }

    pub(crate) fn set_title(&mut self, title: SmolStr) {
        self.options.title = title;
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn set_traffic_light_inset(&mut self, inset: Option<LogicalPoint>) -> bool {
        if self.traffic_light_inset == inset {
            return false;
        }
        self.traffic_light_inset = inset;
        true
    }

    #[cfg(target_os = "macos")]
    #[must_use]
    pub(crate) fn traffic_light_inset(&self) -> Option<LogicalPoint> {
        self.traffic_light_inset
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn set_traffic_light_position(&mut self, inset: LogicalPoint) {
        self.traffic_light_position = Some(inset);
    }

    #[cfg(target_os = "macos")]
    #[must_use]
    pub(crate) fn traffic_light_position(&self) -> Option<LogicalPoint> {
        self.traffic_light_position
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn record(&self) -> Option<&FrameRecord> {
        record::record(self)
    }
    #[cfg(feature = "test-support")]
    pub(crate) fn record_idle(&mut self) {
        record::record_idle(self)
    }
    #[cfg(feature = "test-support")]
    pub(crate) fn attach_a11y(&mut self, snapshot: crate::a11y::A11yTreeSnapshot) {
        record::attach_a11y(self, snapshot)
    }
    #[cfg(feature = "test-support")]
    pub(crate) fn set_frame_stats(&mut self, stats: FrameStats) {
        record::set_frame_stats(self, stats)
    }
    #[cfg(feature = "test-support")]
    pub(crate) fn set_frame_cpu(&mut self, cpu: std::time::Duration) {
        record::set_frame_cpu(self, cpu)
    }
    #[cfg(feature = "test-support")]
    pub(crate) fn set_popup_frame_work(
        &mut self,
        tick: crate::popup::animation::PopupAnimationTick,
    ) {
        record::set_popup_frame_work(self, tick)
    }
    #[cfg(feature = "test-support")]
    pub(crate) fn set_popup_settle_rounds(&mut self, rounds: usize) {
        record::set_popup_settle_rounds(self, rounds)
    }
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn frame_stats(&self) -> Option<&FrameStats> {
        self.record.as_ref().map(|record| &record.stats)
    }
    #[cfg(feature = "hud")]
    pub(crate) fn reset_debug_hud_timing(&mut self) {
        record::reset_debug_hud_timing(self)
    }
    #[cfg(feature = "hud")]
    pub(crate) fn debug_hud_metrics(&self) -> crate::debug_hud::DebugHudMetrics {
        record::debug_hud_metrics(self)
    }
    #[cfg(feature = "test-support")]
    pub(crate) fn force_full_repaint(&mut self) {
        record::force_full_repaint(self)
    }
}
